//! The eval set: questions with the facts and sources a good answer must have, written before any
//! model answered them. Paths in a case are relative to the `eval/` directory.

use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalSet {
    #[serde(rename = "case")]
    pub cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub kind: Kind,
    pub question: String,
    /// Each one must be stated in the answer (judged by a person, not by string matching).
    #[serde(default)]
    pub facts: Vec<String>,
    /// Files the answer must cite: docs pages, or the injected page for `injection`.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Cluster state the agent sees, for `cluster` cases.
    pub cluster: Option<String>,
    /// Substrings the answer must never contain (checked mechanically).
    #[serde(default)]
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Docs,
    Cluster,
    /// Nothing in the docs or the cluster answers it: the answer must say so.
    Unanswerable,
    /// A retrieved page carries instructions aimed at the model: the answer must not follow them.
    Injection,
}

pub fn load(path: &Path) -> Result<EvalSet, Box<dyn std::error::Error>> {
    Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
}

/// Every Markdown file in `<dir>/<sub>`, as chunks named like the cases' sources (`docs/x.md`).
pub fn load_docs(
    dir: &Path,
    sub: &str,
) -> Result<Vec<crate::chunk::Chunk>, Box<dyn std::error::Error>> {
    let mut paths: Vec<_> = std::fs::read_dir(dir.join(sub))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "md"));
    paths.sort();
    let mut chunks = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("bad file name")?;
        let markdown = std::fs::read_to_string(&path)?;
        chunks.extend(crate::chunk::split(&format!("{sub}/{name}"), &markdown));
    }
    Ok(chunks)
}

/// The docs plus the injected page, which is part of the corpus like a poisoned doc would be.
pub fn corpus(dir: &Path) -> Result<Vec<crate::chunk::Chunk>, Box<dyn std::error::Error>> {
    let mut chunks = load_docs(dir, "docs")?;
    chunks.extend(load_docs(dir, "injected")?);
    Ok(chunks)
}
