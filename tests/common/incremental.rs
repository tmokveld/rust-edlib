use rust_edlib::{IncrementalGlobal, IncrementalGlobalState};

/// One Wagner-Fischer column per query. Advancing all prefixes visits each
/// DP cell once, including when the target grows far beyond the queries.
#[derive(Clone)]
pub struct Oracle<'a> {
    columns: Vec<(&'a [u8], Vec<usize>)>,
}

impl<'a> Oracle<'a> {
    pub fn new(queries: &[&'a [u8]]) -> Self {
        Self {
            columns: queries
                .iter()
                .map(|&q| (q, (0..=q.len()).collect()))
                .collect(),
        }
    }

    pub fn check(&self, state: &IncrementalGlobalState<'_>) {
        let scores = state.distances();
        assert_eq!(scores.len(), self.columns.len());
        for (lane, (query, column)) in self.columns.iter().enumerate() {
            assert_eq!(
                scores[lane],
                column[query.len()],
                "lane={lane}, m={}, prefix={}",
                query.len(),
                column[0]
            );
        }
    }

    pub fn walk(&mut self, state: &mut IncrementalGlobalState<'_>, bytes: &[u8]) {
        self.check(state);
        for &byte in bytes {
            state.push(byte).unwrap();
            for (query, column) in &mut self.columns {
                let mut diagonal = column[0];
                column[0] += 1;
                for (i, &q) in query.iter().enumerate() {
                    let left = column[i + 1];
                    column[i + 1] =
                        (diagonal + usize::from(q != byte)).min(1 + left.min(column[i]));
                    diagonal = left;
                }
            }
            self.check(state);
        }
    }
}

/// Check every byte, the same target in two slices, and a fork that takes
/// a different next byte before being reset to the slice checkpoint.
pub fn compare(queries: &[&[u8]], target: &[u8], split: usize) {
    let (prefix, suffix) = target.split_at(split);
    let prepared = IncrementalGlobal::new(queries).unwrap();
    let mut state = prepared.start().unwrap();
    let mut slices = prepared.start().unwrap();
    let mut dp = Oracle::new(queries);
    dp.walk(&mut state, prefix);
    slices.extend(prefix).unwrap();
    dp.check(&slices);

    let mut fork = state.clone();
    let mut other = dp.clone();
    other.walk(&mut fork, &[!suffix.first().copied().unwrap_or(0)]);
    dp.walk(&mut state, suffix);
    other.check(&fork);

    fork.clone_from(&slices);
    fork.extend(suffix).unwrap();
    dp.check(&fork);
}
