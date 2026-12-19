//! A proposal supplies geometry, an attainable upper bound limits the scope
//! of exclusions, and only a settled first-exit pass can certify the pilot.

mod compact;
mod evidence;
mod forward;
mod grid;
mod recover;
#[cfg(test)]
mod tests;

use super::Answer;
use evidence::Proof;
use forward::Search;
use grid::Profile;

const STEP: usize = 512;

#[derive(Clone, Copy)]
struct Budget {
    words: usize,
    transitions: usize,
    // Bytes remaining for descriptors, stored lanes AND refill signs.
    history: usize,
    refill: usize,
    #[cfg(test)]
    audit: bool,
}

const BUDGET: Budget = Budget {
    words: 1 << 31,
    transitions: 1 << 31,
    history: crate::path::TRACE_BYTES,
    refill: 1 << 27,
    #[cfg(test)]
    audit: false,
};

// Hold back enough signs for an ordinary refill and one doubling.
const REFILL_RESERVE: usize = (STEP + 1) * (STEP / grid::W + 2) * 2 * size_of::<grid::V>();

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_NEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn alloc<T>(n: usize) -> Option<Vec<T>> {
    #[cfg(test)]
    if FAIL_NEXT.replace(false) {
        return None;
    }
    crate::kernel::buffer(n).ok()
}

fn solve(
    q: &[u8],
    t: &[u8],
    limit: usize,
    path: bool,
    mut proof: Proof,
    reverse: bool,
    mut budget: Budget,
) -> Option<Answer> {
    let (mut rq, mut rt);
    let (q, t) = if reverse {
        rq = alloc(q.len())?;
        rt = alloc(t.len())?;
        rq.extend(q.iter().rev().copied());
        rt.extend(t.iter().rev().copied());
        proof.mirror(q.len(), t.len());
        count!(reflections: 1);
        (&rq[..], &rt[..])
    } else {
        (q, t)
    };
    // A reflected guide retains its feasibility ceiling, not its exclusions.
    measure!(evidence_ns, proof.build(q, t, &mut budget.transitions))?;
    if proof.lower() > limit {
        return Some(Answer::Miss);
    }
    proof.steer();
    let profile = Profile::new(t)?;
    let search = Search {
        q,
        t,
        profile: &profile,
        proof,
    };
    let pilot = measure!(pilot_ns, search.pass(None, None, &mut budget))?;
    let mut answer = finish(search, pilot, limit, path, budget)?;
    if reverse && let Answer::Path(hit) = &mut answer {
        hit.runs.reverse();
    }
    Some(answer)
}

fn finish(
    search: Search<'_>,
    pilot: usize,
    limit: usize,
    path: bool,
    mut budget: Budget,
) -> Option<Answer> {
    let certified = measure!(settle_ns, search.certify(pilot, limit, path, &mut budget));
    count!(bound_terms: BUDGET.transitions - budget.transitions);
    let (d, sites) = certified?;
    if d > limit {
        return Some(Answer::Miss);
    }
    if !path {
        return Some(Answer::Score(d));
    }
    drop(search.proof);
    let result = measure!(
        refill_ns,
        recover::trace(search.q, search.t, search.profile, sites, d, budget)
    );
    if result.is_none() {
        count!(refill_failures: 1);
    }
    result.map(Answer::Path)
}

pub(super) fn attempt(
    q: &[u8],
    t: &[u8],
    limit: usize,
    path: bool,
    upper: usize,
) -> Option<Answer> {
    if q.len().max(t.len()) < super::LONG {
        return compact::solve(q, t, limit, path, upper, BUDGET);
    }
    let (mut proof, reverse) = measure!(guide_ns, evidence::guide(q, t))?;
    // The external script supplies no cuts or recoverable path. Its tie
    // remains in scope even if the guide is steered or reflected.
    proof.upper = proof.upper.min(upper);
    solve(q, t, limit, path, proof, reverse, BUDGET)
}
