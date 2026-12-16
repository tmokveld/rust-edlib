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
