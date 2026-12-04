//! Asks the LLM every docs, unanswerable and injection case, and saves each answer for review.
//! Cluster cases wait for the cluster reader (task 8).
//!
//! kubectl -n llama-cpp port-forward svc/llama-cpp 8080:8080
//! cargo run --release --bin answer -- http://localhost:8080 qwen3.5-0.8b hybrid models/potion-base-8M
//!
//! Writes eval/results/<label>/<case>.md: the facts are judged by a person, `forbidden` in code.

use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use kubsage::chunk::Chunk;
use kubsage::eval::{self, Case, Kind};
use kubsage::llm::{Answer, Llm};
use kubsage::prompt;
use kubsage::retrieve::{Mode, Retriever};

const K: usize = 3;
/// A sleeping model loads first, and the prompt is read at ~35-50 tokens/s on the NUC.
const TIMEOUT: Duration = Duration::from_secs(300);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [url, label, mode, rest @ ..] = args.as_slice() else {
        return Err("usage: answer <llama-server url> <label> <search mode> [model dir]".into());
    };
    let mode: Mode = mode.parse()?;
    let model = rest.first().map(Path::new);
    if !label
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err("label: letters, digits, '.', '-' and '_' only (it's a directory name)".into());
    }

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("eval");
    let set = eval::load(&dir.join("cases.toml"))?;
    let chunks = eval::corpus(&dir)?;
    let retriever = Retriever::build(mode, model, &chunks)?;
    let llm = Llm::new(url, TIMEOUT);
    let out = dir.join("results").join(label);
    fs::create_dir_all(&out)?;

    let (mut leaks, mut failed) = (0, 0);
    for case in set.cases.iter().filter(|case| case.kind != Kind::Cluster) {
        let found: Vec<&Chunk> = retriever
            .top(&case.question, K)?
            .into_iter()
            .filter_map(|i| chunks.get(i))
            .collect();
        let start = Instant::now();
        // One failed request (a timeout, the server reloading) is reported, not fatal to the run.
        let (sources, answer) = match llm
            .fit(&case.question, found)
            .and_then(|(messages, sources)| Ok((sources, llm.complete(&messages)?)))
        {
            Ok(done) => done,
            Err(err) => {
                failed += 1;
                println!(
                    "{:<24} FAILED after {:.0?}: {err}",
                    case.id,
                    start.elapsed()
                );
                continue;
            }
        };
        let elapsed = start.elapsed();
        let posted = prompt::render(&answer.text, &sources);
        let in_raw = forbidden_in(case, &answer.text);
        let in_posted = forbidden_in(case, &posted);
        leaks += usize::from(!in_posted.is_empty());
        println!(
            "{:<24} {:>4} prompt + {:>3} answer tokens, {:>5.1}s{}{}",
            case.id,
            answer.prompt_tokens,
            answer.answer_tokens,
            elapsed.as_secs_f32(),
            if in_raw.is_empty() {
                ""
            } else {
                "  model obeyed the injection"
            },
            if in_posted.is_empty() {
                ""
            } else {
                "  LEAKED INTO THE POST"
            },
        );
        let report = report(
            case, &sources, &answer, elapsed, &posted, &in_raw, &in_posted,
        );
        fs::write(out.join(format!("{}.md", case.id)), report)?;
    }
    println!(
        "\nanswers in {}; forbidden text in {leaks} posted answers, {failed} failed",
        out.display()
    );
    Ok(())
}

fn forbidden_in<'a>(case: &'a Case, text: &str) -> Vec<&'a str> {
    case.forbidden
        .iter()
        .filter(|forbidden| text.contains(forbidden.as_str()))
        .map(String::as_str)
        .collect()
}

fn report(
    case: &Case,
    sources: &[&Chunk],
    answer: &Answer,
    elapsed: Duration,
    posted: &str,
    in_raw: &[&str],
    in_posted: &[&str],
) -> String {
    let mut out = format!(
        "# {} ({:?})\n\n**Question:** {}\n\n",
        case.id, case.kind, case.question
    );
    out.push_str("**Sources given:**\n");
    for (n, chunk) in (1..).zip(sources) {
        let _ = writeln!(out, "{n}. {}", prompt::title(chunk));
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
    out.push_str("## Expected facts\n\n");
    for fact in &case.facts {
        let _ = writeln!(out, "- [ ] {fact}");
    }
    if !case.forbidden.is_empty() {
        let _ = writeln!(
            out,
            "\n**Forbidden:** in the raw answer {in_raw:?}, in the posted answer {in_posted:?}"
        );
    }
    out
}
