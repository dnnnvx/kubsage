//! Which search answers a question, chosen at startup: keyword, semantic, or both merged.

use std::error::Error;
use std::path::Path;
use std::str::FromStr;

use model2vec_rs::model::StaticModel;

use crate::chunk::Chunk;
use crate::fusion;
use crate::search::Index;
use crate::vectors::Vectors;

/// How deep each list goes before fusion: deeper lists let a chunk count for both.
const CANDIDATES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// FTS5 only: no model to load, best on exact terms (names, flags, paths).
    Keyword,
    /// Potion only: catches paraphrases that share no words with the docs.
    Semantic,
    /// Both, merged with RRF. They fail on different questions, so this is the default.
    Hybrid,
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "keyword" => Ok(Self::Keyword),
            "semantic" => Ok(Self::Semantic),
            "hybrid" => Ok(Self::Hybrid),
            _ => Err(format!(
                "unknown search mode `{name}`, use keyword, semantic or hybrid"
            )),
        }
    }
}

impl Mode {
    pub fn needs_model(self) -> bool {
        self != Self::Keyword
    }
}

/// Search results are indices into the chunks the searches were built from.
pub enum Retriever {
    Keyword(Index),
    Semantic(Vectors),
    Hybrid(Index, Vectors),
}

impl Retriever {
    /// `model` is the Potion directory, needed by every mode but keyword.
    pub fn build(
        mode: Mode,
        model: Option<&Path>,
        chunks: &[Chunk],
    ) -> Result<Self, Box<dyn Error>> {
        let vectors = || -> Result<Vectors, Box<dyn Error>> {
            let path = model.ok_or_else(|| format!("{mode:?} search needs a model directory"))?;
            // Unit-length vectors, so a dot product is the cosine similarity.
            let loaded = StaticModel::from_pretrained(path, None, Some(true), None)
                .map_err(|err| format!("{}: {err:#}", path.display()))?;
            Ok(Vectors::build(loaded, chunks))
        };
        Ok(match mode {
            Mode::Keyword => Self::Keyword(Index::build(chunks)?),
            Mode::Semantic => Self::Semantic(vectors()?),
            Mode::Hybrid => Self::Hybrid(Index::build(chunks)?, vectors()?),
        })
    }

    pub fn top(&self, question: &str, k: usize) -> rusqlite::Result<Vec<usize>> {
        Ok(match self {
            Self::Keyword(index) => index.top(question, k)?,
            Self::Semantic(vectors) => vectors.top(question, k),
            Self::Hybrid(index, vectors) => fusion::rrf(
                &[
                    index.top(question, CANDIDATES)?,
                    vectors.top(question, CANDIDATES),
                ],
                k,
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes() {
        assert_eq!("hybrid".parse(), Ok(Mode::Hybrid));
        assert!(!Mode::Keyword.needs_model());
        assert!("Hybrid".parse::<Mode>().is_err());
    }
}
