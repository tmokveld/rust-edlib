use rust_edlib::EqualityPair;

#[path = "../../tests/common/mod.rs"]
pub mod common;
#[path = "../../tests/common/one_edit.rs"]
pub mod one_edit;

pub struct Input<'a> {
    pub flags: u8,
    pub query: &'a [u8],
    pub target: &'a [u8],
    pub limit: usize,
    extra: Option<[EqualityPair; 2]>,
}

impl<'a> Input<'a> {
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        let (&[flags, split, limit], bytes) = data.split_first_chunk::<3>()?;
        // Keep empty inputs and whole words reachable, but bound scalar DP even
        // on large artifacts. Appending target bytes need not move the split.
        let (query, target) = bytes.split_at(usize::from(split) % (bytes.len() + 1));
        let target = &target[..target.len().min(512)];
        // Pick bytes present in the inputs so both directions and the absence
        // of transitive equality are observable even with a large alphabet.
        let extra = if flags & 0x10 != 0 && !query.is_empty() && !target.is_empty() {
            Some([
                EqualityPair::new(query[0], target[0]),
                EqualityPair::new(target[0], target[target.len() - 1]),
            ])
        } else {
            None
        };
        Some(Self {
            flags,
            query,
            target,
            limit: if limit == u8::MAX {
                usize::MAX
            } else {
                limit.into()
            },
            extra,
        })
    }

    pub fn pairs(&self) -> &[EqualityPair] {
        self.extra.as_slice().as_flattened()
    }

    pub fn cutoff(&self, distance: usize) -> Option<usize> {
        match (self.flags >> 2) & 3 {
            0 => None,
            1 => Some(distance),
            2 => Some(distance.saturating_sub(1)),
            _ => Some(self.limit),
        }
    }
}
