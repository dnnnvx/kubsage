//! Semantic search over the chunks: Potion static embeddings, compared by cosine similarity.
//!
//! About 100 chunks, so every one is compared (exact search): no vector database or ANN index.

use model2vec_rs::model::StaticModel;

use crate::chunk::Chunk;

/// Search results are indices into the chunks the vectors were built from.
pub struct Vectors {
    model: StaticModel,
    embeddings: Vec<Vec<f32>>,
}

impl Vectors {
    /// `model` must return unit-length vectors (load it with `normalize: Some(true)`),
    /// so a dot product is the cosine similarity.
    pub fn build(model: StaticModel, chunks: &[Chunk]) -> Self {
        // The heading path gives short sections the context their text lacks.
        let texts: Vec<String> = chunks
            .iter()
            .map(|chunk| format!("{}\n{}", chunk.path, chunk.text))
            .collect();
        let embeddings = model.encode(&texts);
        Self { model, embeddings }
    }

    /// The `k` chunks closest in meaning to `question`, best first.
    pub fn top(&self, question: &str, k: usize) -> Vec<usize> {
        best(&self.model.encode_single(question), &self.embeddings, k)
    }
}

/// Indices of the `k` embeddings with the highest dot product with `query`, highest first.
fn best(query: &[f32], embeddings: &[Vec<f32>], k: usize) -> Vec<usize> {
    let mut scored: Vec<(f32, usize)> = embeddings
        .iter()
        .enumerate()
        .map(|(index, embedding)| (dot(query, embedding), index))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(k).map(|(_, index)| index).collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_by_similarity() {
        let embeddings = vec![vec![0.0, 1.0], vec![1.0, 0.0], vec![0.6, 0.8]];
        assert_eq!(best(&[1.0, 0.0], &embeddings, 2), [1, 2]);
        assert_eq!(best(&[0.0, 1.0], &embeddings, 5), [0, 2, 1]);
        assert!(best(&[1.0, 0.0], &embeddings, 0).is_empty());
    }
}
