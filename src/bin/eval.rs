//! Measures retrieval: for each case with expected sources, is one of them in the top 3 chunks?
//!
//! cargo run --release --bin eval -- keyword
//! cargo run --release --bin eval -- semantic|hybrid models/potion-base-8M  # scripts/fetch-models.sh
//!
//! For peak memory, run the built binary under `/usr/bin/time -l`.

use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kubsage::chunk::Chunk;
use kubsage::eval;
use kubsage::retrieve::{Mode, Retriever};

const K: usize = 3;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, model) = match args.as_slice() {
        [mode] => (mode.parse::<Mode>()?, None),
        [mode, model] => (mode.parse()?, Some(Path::new(model))),
        _ => return Err("usage: eval keyword | eval semantic|hybrid <model dir>".into()),
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("eval");
    let set = eval::load(&dir.join("cases.toml"))?;
    let chunks = eval::corpus(&dir)?;

    let start = Instant::now();
    let retriever = Retriever::build(mode, model, &chunks)?;
    let name = match model {
        Some(model) => format!("{mode:?} {}", model.display()),
        None => format!("{mode:?}"),
    };
    println!(
        "{name}: {} chunks ready in {:?}\n",
        chunks.len(),
        start.elapsed()
    );

    let (mut hits, mut total) = (0, 0);
    let start = Instant::now();
    for case in set.cases.iter().filter(|case| !case.sources.is_empty()) {
        let found: Vec<&Chunk> = retriever
            .top(&case.question, K)?
            .into_iter()
            .filter_map(|i| chunks.get(i))
            .collect();
        let hit = found.iter().any(|chunk| case.sources.contains(&chunk.file));
        total += 1;
        hits += usize::from(hit);
        println!("{} {}", if hit { "HIT " } else { "MISS" }, case.id);
        for chunk in found {
            println!("       {} > {}", chunk.file, chunk.path);
        }
    }
    let per_query = start.elapsed() / u32::try_from(total.max(1))?;
    println!("\n{name}: recall@{K} {hits}/{total}, {per_query:?} per question");
    Ok(())
}
