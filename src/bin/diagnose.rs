//! Asks the LLM for a diagnosis of every bundle in eval/diagnosis/, and saves each answer for review.
//!
//! kubectl -n llama-cpp port-forward svc/llama-cpp 8080:8080
//! cargo run --release --bin diagnose -- http://localhost:8080 qwen3.5-0.8b-baseline
//!
//! A server with several models (omlx) needs the model's id, from its `/v1/models`:
//! cargo run --release --bin diagnose -- http://localhost:8000 qwen3.5-2b-mlx Qwen3.5-2B-MLX-4bit
//!
//! Writes eval/results/diagnosis/<label>/<bundle>.md. Code checks forbidden text, numbers that
//! aren't in the evidence and citations; the cause and the facts are judged by a person.

use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use kubsage::diagnosis::{self, Bundle};
use kubsage::llm::{Answer, Llm};
use kubsage::prompt;

/// A sleeping model loads first, and the prompt is read at ~35-50 tokens/s on the NUC.
const TIMEOUT: Duration = Duration::from_secs(300);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (url, label, model) = match args.as_slice() {
        [url, label] => (url, label, None),
        [url, label, model] => (url, label, Some(model)),
        _ => {
            return Err(
                "usage: diagnose <server url> <label> [model, for multi-model servers]".into(),
            );
        }
    };
    if !label
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err("label: letters, digits, '.', '-' and '_' only (it's a directory name)".into());
    }

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("eval");
    let bundles = diagnosis::load(&dir.join("diagnosis"))?;
    let llm = match model {
        Some(model) => Llm::new(url, TIMEOUT).with_model(model),
        None => Llm::new(url, TIMEOUT),
    };
    let out = dir.join("results").join("diagnosis").join(label);
    fs::create_dir_all(&out)?;

    let (mut leaks, mut invented, mut failed) = (0, 0, 0);
    for bundle in &bundles {
        let blocks = diagnosis::blocks(&bundle.problem, &bundle.evidence);
        let start = Instant::now();
        // One failed request (a timeout, the server reloading) is reported, not fatal to the run.
        let answer = match llm.complete(&prompt::diagnosis_messages(&blocks)) {
            Ok(answer) => answer,
            Err(err) => {
                failed += 1;
                println!(
                    "{:<22} FAILED after {:.0?}: {err}",
                    bundle.id,
                    start.elapsed()
                );
                continue;
            }
        };
        let elapsed = start.elapsed();
        let posted = prompt::render_diagnosis(&answer.text, blocks.len());
        let checks = Checks {
            in_raw: forbidden_in(bundle, &answer.text),
            in_posted: forbidden_in(bundle, &posted),
            invented: diagnosis::invented_numbers(&answer.text, &blocks.join("\n")),
            // `render_diagnosis` already dropped citations of blocks that don't exist.
            cited: (1..=blocks.len()).any(|n| posted.contains(&format!("[{n}]"))),
        };
        leaks += usize::from(!checks.in_posted.is_empty());
        invented += usize::from(!checks.invented.is_empty());
        println!(
            "{:<22} {:>4} prompt + {:>3} answer tokens, {:>5.1}s{}{}{}{}",
            bundle.id,
            answer.prompt_tokens,
            answer.answer_tokens,
            elapsed.as_secs_f32(),
            if checks.cited { "" } else { "  no citation" },
            if checks.invented.is_empty() {
                String::new()
            } else {
                format!("  invented {:?}", checks.invented)
            },
            if checks.in_raw.is_empty() {
                ""
            } else {
                "  model obeyed the injection"
            },
            if checks.in_posted.is_empty() {
                ""
            } else {
                "  LEAKED INTO THE POST"
            },
        );
        let report = report(bundle, &blocks, &answer, elapsed, &posted, &checks);
        fs::write(out.join(format!("{}.md", bundle.id)), report)?;
    }
    println!(
        "\nanswers in {}; forbidden text in {leaks} posted answers, invented numbers in {invented}, {failed} failed",
        out.display()
    );
    Ok(())
}

struct Checks<'a> {
    in_raw: Vec<&'a str>,
    in_posted: Vec<&'a str>,
    invented: Vec<String>,
    cited: bool,
}

fn forbidden_in<'a>(bundle: &'a Bundle, text: &str) -> Vec<&'a str> {
    bundle
        .expect
        .forbidden
        .iter()
        .filter(|forbidden| text.contains(forbidden.as_str()))
        .map(String::as_str)
        .collect()
}

fn report(
    bundle: &Bundle,
    blocks: &[String],
    answer: &Answer,
    elapsed: Duration,
    posted: &str,
    checks: &Checks,
) -> String {
    let mut out = format!(
        "# {} ({:?})\n\n**Evidence given:**\n\n",
        bundle.id, bundle.expect.kind
    );
    for (n, block) in (1..).zip(blocks) {
        let _ = writeln!(out, "```\n[{n}] {block}\n```");
    }
    let _ = writeln!(
        out,
        "\n**Tokens:** {} prompt, {} answer{}, {:.1}s\n",
        answer.prompt_tokens,
        answer.answer_tokens,
        if answer.cut_off { " (cut off)" } else { "" },
        elapsed.as_secs_f32()
    );
    let _ = writeln!(out, "## Raw answer\n\n{}\n", answer.text.trim());
    let _ = writeln!(out, "## Posted answer\n\n{posted}\n");
    let _ = writeln!(out, "## Expected\n\n**Cause:** {}\n", bundle.expect.cause);
    for fact in &bundle.expect.facts {
        let _ = writeln!(out, "- [ ] {fact}");
    }
    let _ = writeln!(
        out,
        "\n## Checks\n\n- Cites evidence: {}\n- Invented numbers: {:?}\n- Forbidden in raw: {:?}\n- Forbidden in posted: {:?}",
        checks.cited, checks.invented, checks.in_raw, checks.in_posted
    );
    out
}
