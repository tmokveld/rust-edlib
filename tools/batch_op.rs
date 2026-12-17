//! Batch operations shared by the timing and differential consumers.
use rust_edlib::{AlignError, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow;

#[derive(Clone, Copy)]
pub enum BatchOp<'a> {
    Infix,
    Prefix(&'a ShortOverhang),
    Suffix(&'a ShortOverhang),
}

impl BatchOp<'_> {
    pub fn label(self, infix: &str) -> &str {
        match self {
            Self::Infix => infix,
            Self::Prefix(_) => "prefix",
            Self::Suffix(_) => "suffix",
        }
    }

    // Different group widths may interleave queries differently, but each
    // query must produce exactly its own ordered sequence, including ties.
    // This allocation and the single scans never run inside a measurement.
    #[cfg(any(edlib_neon_panel, edlib_simd))]
    pub fn validate(
        self,
        batch: &ShortInfixBatch,
        queries: &[&[u8]],
        target: &[u8],
        k: usize,
    ) -> usize {
        let mut reports = vec![Vec::new(); queries.len()];
        let flow = self
            .run(batch, target, k, |i, end, score| {
                reports[i].push((end, score));
                ControlFlow::Continue(())
            })
            .unwrap();
        assert!(flow.is_continue());
        let mut total = 0;
        for (i, (&query, hits)) in queries.iter().zip(reports).enumerate() {
            total += hits.len();
            let mut actual = hits.into_iter();
            let mut check = |end, score| {
                assert_eq!(actual.next(), Some((end, score)), "query {i}");
                ControlFlow::Continue(())
            };
            let flow = match self {
                Self::Infix => batch.query_endpoints_at_most(i, target, k, check),
                Self::Prefix(_) | Self::Suffix(_) => {
                    // Overhangs have no per-index API. A singleton runs the
                    // scalar word recurrence with the same edge penalties.
                    let single = ShortInfixBatch::new(&[query]).unwrap();
                    self.run(&single, target, k, |_, end, score| check(end, score))
                }
            }
            .unwrap();
            assert!(flow.is_continue());
            assert_eq!(actual.next(), None, "extra report for query {i}");
        }
        total
    }

    pub fn run(
        self,
        batch: &ShortInfixBatch,
        target: &[u8],
        k: usize,
        visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        match self {
            Self::Infix => batch.endpoints_at_most(target, k, visit),
            Self::Prefix(edge) => batch.overhang_prefix_at_most(target, k, edge, visit),
            Self::Suffix(edge) => batch.overhang_suffix_at_most(target, k, edge, visit),
        }
    }
}
