//! Assertions shared by current tests and fuzzing, not the legacy differential driver.

use crate::common::{Expected, Snapshot, assert_snapshot, check_cigar, replay_runs};
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentStats, CigarFormat, EditOperation, GlobalProbe, Run,
    align, align_runs,
};

pub struct ExpectedEdit {
    pub op: EditOperation,
    pub unit_at: usize,
    /// Rightmost valid gap (or the unique mismatch), before any logical splits.
    pub leaf_at: usize,
}

impl ExpectedEdit {
    pub fn check(
        &self,
        query: &[u8],
        target: &[u8],
        config: &AlignConfig<'_>,
        expected: &Expected,
    ) {
        use EditOperation::*;

        let pairs = config.additional_equalities;
        let report = align(query, target, config).unwrap();
        let snapshot = Snapshot::capture(&report);
        assert_snapshot(query, target, config, expected, &snapshot);
        let runs = align_runs(query, target, config.mode, config.max_distance, pairs).unwrap();
        // Literal Global runs trim the common prefix before splitting. Other
        // one-edit runs follow the unit tie policy on these selected spans.
        let run_at = if config.mode == AlignmentMode::Global && pairs.is_empty() {
            let probe = GlobalProbe::new(query, target);
            assert_eq!(probe.align_runs(config.max_distance).unwrap(), runs);
            self.leaf_at
        } else {
            self.unit_at
        };
        if config.max_distance == Some(0) {
            assert_eq!(report.stats(), None);
            assert_eq!(runs, None);
            return;
        }

        let hit = runs.unwrap();
        assert_eq!(hit.score, 1);
        let span = expected.starts[0]..(expected.ends[0] + 1) as usize;
        assert_eq!(hit.target, span);
        replay_runs(query, target, pairs, &hit);

        // Replay already proves every other unit is a match.
        let mut path = snapshot.path.unwrap();
        assert_eq!(path[self.unit_at], self.op as u8, "{config:?}");
        let wanted = [
            Run {
                op: Match,
                len: run_at,
            },
            Run {
                op: self.op,
                len: 1,
            },
            Run {
                op: Match,
                len: path.len() - run_at - 1,
            },
        ];
        assert!(
            wanted
                .into_iter()
                .filter(|r| r.len != 0)
                .eq(hit.runs.iter().copied()),
            "{config:?} expected {wanted:?}, got {hit:?}"
        );
        path.swap(self.unit_at, run_at);
        for format in [CigarFormat::Standard, CigarFormat::Extended] {
            let cigar = hit.cigar(format).to_string();
            check_cigar(&cigar, &path, format == CigarFormat::Extended).unwrap();
        }
        let stats = AlignmentStats {
            matches: path.len() - 1,
            mismatches: usize::from(self.op == Mismatch),
            insertions: usize::from(self.op == Insert),
            deletions: usize::from(self.op == Delete),
            insertion_runs: usize::from(self.op == Insert),
            deletion_runs: usize::from(self.op == Delete),
        };
        assert_eq!(report.stats(), Some(stats));
        assert_eq!(hit.stats(), stats);
    }
}
