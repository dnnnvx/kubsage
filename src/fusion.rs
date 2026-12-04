//! Merges the keyword and the semantic ranking: each catches questions the other misses.

use std::collections::HashMap;

/// Damps the top positions so one list's first place doesn't outweigh agreement between lists.
/// 60 is the value from the RRF paper (Cormack et al., 2009).
const DAMPING: f64 = 60.0;

/// Reciprocal Rank Fusion: the `k` best items of `rankings` (each best first), by position only.
///
/// Each item scores Σ 1 / (60 + rank) over the lists it's in, so one in both lists beats one that's
/// first in only one. Positions, because BM25 and cosine scores aren't on comparable scales.
/// Ties go to the lower index, so results are stable between runs.
pub fn rrf(rankings: &[Vec<usize>], k: usize) -> Vec<usize> {
    let mut scores: HashMap<usize, f64> = HashMap::new();
    for ranking in rankings {
        for (rank, &item) in (1_u32..).zip(ranking) {
            *scores.entry(item).or_default() += 1.0 / (DAMPING + f64::from(rank));
        }
    }
    let mut scored: Vec<(usize, f64)> = scores.into_iter().collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.into_iter().take(k).map(|(item, _)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agreement_beats_a_single_first_place() {
        // 7 is second in both lists; 1 and 5 are each first in only one.
        let fused = rrf(&[vec![1, 7, 2], vec![5, 7, 3]], 3);
        assert_eq!(fused, [7, 1, 5]);
    }

    #[test]
    fn one_list_or_none() {
        assert_eq!(rrf(&[vec![4, 2, 9]], 2), [4, 2]);
        assert_eq!(rrf(&[vec![], vec![3]], 3), [3]);
        assert!(rrf(&[], 3).is_empty());
    }
}
