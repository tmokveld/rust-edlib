# Global score scheduling on ARM64

The largest common saving was avoiding a heap-backed multiword pass when a feasible script already fit in one moving word. On the three mixed reference pairs with distances 7, 36 and 7 this made unbounded scoring 2.4–2.7× faster and loose scoring 3.1–6.3× faster. Tight mixed results were close to unchanged. The main exceptions were the cost of an unsuccessful script just above 56 and a periodic shift whose script overestimated the optimum. See [tradeoffs](#gains-regressions-and-limits).

Baseline: `2895d0c8ff1a8f69a737dea3109c0bdd6ba88cf0` (0.11.1). The comparison is **within rust-edlib**. The independent Rattle report, native CSV and benchmark were read for the input definitions and motivating observations only. No Rattle code, dependency, executable or proof is used to score these inputs. The measurements below are not x86 results or a formal verification.

## What was being paid for

- Literal global scores trim the common prefix and then the remaining common suffix, and orient the shorter core as the query. Zero cutoff is equality; a cutoff below the absolute length difference is impossible; one at least as large as the longer core is vacuous, including after trimming. The empty-core answer is the gap, and one byte needs only membership. At the mandatory gap a nonempty match must be an ordered embedding. Otherwise the automatic embedding check is reserved for a longer core at least twice the shorter one.
- The old automatic diagonal proof required an equal-length core of at least 256 bytes and a first budget of at least 32. The budget was the cutoff, the clamped estimate, or the unbounded first band. The proof cancels matched symbols and checks that no mismatched source symbol is also a mismatched destination symbol. Each surplus symbol then requires an edit; substitutions attain the bound. `GlobalProbe` eagerly tries this even on short inputs and remembers an inconclusive result. On the 512-byte substitution pair, a cutoff of 24 disabled a proof that worked without a cutoff. Conversely, a cutoff of 32 could trigger a whole-core scan on completely disjoint inputs.
- Up to 64 query bytes use stack masks and either a split score or a last-row bounded pass. For longer cores, a hard bound through 56 uses a moving word (64 rows, eight rows per full slide). A small hint tries all 56 and, on failure, drops the estimate. Ordinary unbounded slack starts at `max(64, min(gap, overlap) / 4)`, capped at the overlap. Thus **ordinary unbounded search never selected sliding**, even if the subsequent script established an upper bound below 56.
- Unbounded cores of at least 4,096 bytes with gap at most 1/16 of the overlap could reconnect matching runs using four-byte anchors up to 16 bytes away. This gives a feasible script, not necessarily an optimal one. Only equality with the gap ended the search. All other results went to a heap profile and scratch. Restrictive cutoffs bypassed this script entirely. A 4,102 × 4,096 pair in the reference panel has only 3,872 columns after trimming; the original input length is not the scheduling length.
- The multiword pass prunes by accumulated score and unavoidable remaining imbalance. Attempts share a profile and scratch but start again at column zero. For a cutoff or estimate of at least 512, overlap at least 1,024 and gap below a quarter of the request, the old pilot samples one center word. It tries `gap + max(128, projection)` only if at most a quarter of the request. This can miss low divergence when indels offset the sample. On failure the cutoff pass spends the full request. A hint instead seeds an exact widening search.
- Unbounded widening doubles slack above the gap, not the gap itself. A nearby script cap is used directly; farther intermediate bands are spaced back from the cap. Without a script, the first miss can use 256-byte prefix, suffix and center projections, with stricter support for larger jumps. Progress can modify the estimate after at least 4,096 columns. An isolated late miss with slack at least 256 can grow by a third rather than doubling. Repeated late misses resume faster growth. The progress and script policy dates to `7e1bd70`.
- The portable column loop updates pairs of words with a scalar tail. NEON keeps the same pruning and needs at least 16 profile blocks, 64 columns and budget 768 (32 blocks and 1,024 for sparse masks), then at least 8 or 16 active words respectively. On supported x86-64 builds the strip selector considers CPU support, stop, width, recording and local carries before choosing AVX2 or AVX-512. A feature build does not imply vector execution on a small band. No backend threshold, recurrence, shared retry loop or traceback planner changed.

## Selected policy

1. **Use the certificate on tight literal scores too.** Retain the 256-byte floor. Below 32, skip contiguous equal runs with the existing common-end search to limit the cost of late conflicts. Use the ordinary scan for larger estimates. Only a hard cutoff permits early rejection. For a disjoint prefix with more than `k` mismatches the prefix proof suffices: `D(i+1,i+1) >= D(i,i)` because either off-diagonal predecessor can be at most one cheaper and requires one edit. A symbol conflict before a proof means *continue*, never *miss*. A small hint is not a cutoff. `GlobalProbe` and run reconstruction still request full certificates. The old oversized-dimension bypass is retained only for a complete proof at the old threshold.
2. **Look for a useful script before building a heap profile.** Keep direct tight passes and caller-requested small hints first. On the way to multiword scoring, including after a failed hint, allow the existing script on shorter cores too. For a restrictive cutoff above 56 insist on a cost at most `max(56, floor(k/2))`: avoid the profile or aim to halve the band. Limit reconnection work by the smaller of that ceiling and `floor(shorter / 16)`; a small tail can take the script over the density limit but not over the ceiling. On short or bounded attempts halve the lookahead to eight (reconnection is quadratic in the radius). Allow one window of headroom over the rate needed to fit the limit, then abandon an expensive prefix. Long unbounded calls keep the original tolerance for a dense prefix.
3. **Don't mistake a repeated anchor for evidence of many edits.** If the chosen step is entirely substitutions, a gap of the same length costs exactly as much. At most one shift can start with a match, because the two original bytes differ and the anchor bytes agree. Prefer it only when the matching run consumes at least as many bytes on both sides. The two scans together thus cost at most twice the progress made. The resulting script still charges real substitutions, gaps and a feasible tail. It can overestimate the distance.
4. **Only proven information changes acceptance.** At the gap the script proves optimality. Through 56 it guarantees a sliding hit, but return the exact Myers score, **not** the script cost. Above 56, an unbounded or hinted search widens toward the proven upper bound as before. For a hard cutoff, keep the pilot selected for the original request only if it is narrower than the new ceiling. On a miss, go directly to the feasible cost, not back to the ordinary seed or out to the original cutoff. Without a script keep the old pilot and retries. Additional equalities still take the mask-aware path; run reconstruction, unit traceback and semiglobal searches keep their own policies.

## Alternatives not retained

Development used small, separate builds of the frozen sources and the control driver. These are screening observations, separate from the rotated comparison. Pass counts give the reason for the decision; small one-process timing differences are not evidence of speedups.

- **Always start at 56.** At 2,048 × 2,049, distance 57, this added a full 2,049-word miss before the same 3,220-word hit at 65 (about 10.3 → 14.9 µs in the screen). With a genuine low hint, failure cost varied from 61 to 4,097 words for the early and late bursts. Use the caller's small estimate or a script, not just a small gap.
- **Lower the pilot floor to 64 and the request/overlap gates to 256/512.** On the late burst at distance 72, the old pilot hit at 129. The smaller pilot failed at 65 after 8,184 updates and then spent 39,190 at 584, or 165,965 at 4,097 for a maximum hint. A cheap center was not enough reason to narrow. Setting the lookahead to four also lost the seven-byte protein shift and the 4,096-byte 1% and 2% seed-3 mixed cases.
- **Apply the progress forecast after 128 columns on sub-1,024-byte cores.** It removed a retry on the 1,005 × 1,000 20% DNA fixture (69, 133, 261 → 69, 200). But a burst starting one quarter into 1,000 bytes at distance 255 changed 65, 129, 257 to 65, 241, 481. Word updates rose from 4,048 to 8,155 and the screen from 9.8 to 13.8 µs. Keeping the original doubling rule avoids turning a concentrated burst into a second nearly complete miss.
- **Scan every equal run the same way.** A bytewise scan before a late conflict added about 25 µs to a 65,536-byte tight hit. Always calling the bulk skipper instead hurt dense alternating mismatches. Restrict the new traversal to the small-budget cases. For the expensive gap-dominated cases, neither a 56-wide pass nor an extrapolation of the entire gap is justified.
- **Always go back to the seed after finding a script.** In a rotated four-build NEON stress sweep, 8,192 × 8,193 with distance 160 concentrated at the back and cutoff 320 took 68.7 µs originally, 83.9 µs with a failed 65 pass before 160, and 56.3 µs going directly to 160. Dropping a hint just because it exceeds the script was similarly expensive: 53.0 → 82.4 µs with hint 161. Keep the hint, clamped to the proven ceiling.
- **Replace the request before choosing a pilot.** On a 16,384-byte periodic string with isolated markers, a 12-byte shift costs 24 but the script costs 502. With cutoff 1,024, suppressing the quiet-center pilot changed 128 / 49,101 pass words to 502 / 143,273. A separate four-way NEON screen measured baseline 106.0 µs, script without original pilot 189.7 µs, with it 107.8 µs. Another ambiguity, rotating 8,192 bytes of 48-byte repeated runs by two, fell from 82.7 to 24.1 µs when equal-cost gap comparisons covered more than one byte. These trials motivated the marker, repeated-run and backloaded controls.
- **Budget every prefix at one edit per 16 bytes.** This kept hunting anchors on the 511–513 tight misses even though the script had to fit half the cutoff. In a same-binary NEON ablation on the 513 miss, enabling that search cost 66.7 → 68.4 µs at unchanged Myers work. Scaling the allowed prefix cost to the actual script limit removed most of this search. The experimental switch was not retained.

## Measurement and reproduction

Apple M5 Pro, native ARM64, Darwin 25.6.0, rustc 1.89.0 (`29483883e`, LLVM 20.1.7), Cargo 1.89.0. The host also has translated toolchains; no native x86-64 machine was available for this comparison. Portable and `feature="neon"` are separate builds of the same source on the same CPU. The controls compile library and driver with `rustc --edition=2024 -O`, not Cargo LTO, `target-cpu=native` or the audit features.

The source archive and two read-only extracts were frozen before editing. Run from the candidate checkout, using its driver for all sources:

```sh
export RUSTUP_TOOLCHAIN=1.89.0
base=2895d0c8ff1a8f69a737dea3109c0bdd6ba88cf0
lab=$(mktemp -d)
mkdir "$lab/a" "$lab/b"
git archive "$base" src > "$lab/src.tar"
for side in a b; do tar xf "$lab/src.tar" -C "$lab/$side"; done
chmod -R a-w "$lab/a" "$lab/b" "$lab/src.tar"
for mode in heap counters; do
  sh tools/controls.sh --panel schedule "--$mode" \
    "$lab/a" . "neon:$lab/a" neon:. > "$lab/$mode.tsv" 2> "$lab/$mode.log"
done
for isa in portable neon; do
  sh tools/controls.sh --panel schedule --repeat 4 \
    "$isa:$lab/a" "$isa:$lab/b" "$isa:." \
    > "$lab/time-$isa.tsv" 2> "$lab/time-$isa.log"
done
```

The timing series ran serially with independent processes and rotating first source: ABC, BCA, CAB, ABC (A and B identical sources built separately, C candidate). Each case doubles repetitions until a batch takes at least 1 ms, then reports the median of five batches per call. Tables use the median of process medians for rounds 2–4, leaving one full warm rotation. Compare C to A; B measures noise, not a second vote for improvement. The allocator and diagnostic builds were separate from timing. No CPU affinity or frequency lock. The driver compares dimensions, cutoffs, scores, status and checksums outside the timed loop. The 67 comparison rows also matched the external CSV's multiset of dimensions, distances, regimes and cutoffs.

`ref-` uses the comparison input streams. `band-` plants an insertion and missing symbols so trimming and the diagonal proof cannot remove the boundary being tested. `dna-` uses mixed edits with seeds 3, 19 and 101; 19 and 101 were held out of the initial screen. `trap-` includes misleading center samples, late conflicts, embedded zeros, shifts, an unrelated pair, a mandatory gap, clustered edits and short trimmed cores. Loose means `d + min(shorter, 10000)/8` rounded down. `wide` is the longer input minus one and can become vacuous after trimming. `max` is `usize::MAX`. `probe` includes construction. These are controlled observations, not estimates of a production workload mix.

## Timing results

732 cases per build. Median absolute A/A difference `abs(B/A - 1)` was 0.87% portable and 0.86% NEON; the 95th percentiles were 5.68% and 4.38%. Median within-case warm spread (`max/min - 1`) for A/B/C was 3.01/2.87/2.18% portable and 1.96/2.17/2.22% NEON. Small shifts, especially in the tiny cases, are not evidence of improvement. No thermal or performance warning was reported before or after the run.

### Reference inputs

Median **ns/call, baseline → candidate**, rounded after aggregation. Miss is `d-1`, hit is `d`. Mixed rows give the nominal mutation rate; the edit distance is measured, not inferred from that rate. The 63–65 inputs trim down to the single-word path.

| Portable, query × target | d | Unbounded | Miss | Hit | Loose |
|---|---:|---:|---:|---:|---:|
| Sub 63 × 63 | 8 | 121 → 122 | 160 → 164 | 161 → 161 | 160 → 163 |
| Sub 64 × 64 | 8 | 126 → 124 | 162 → 164 | 162 → 163 | 160 → 164 |
| Sub 65 × 65 | 8 | 123 → 124 | 161 → 163 | 162 → 166 | 160 → 163 |
| Sub 512 × 512 | 24 | 147 → 148 | 1,082 → 179 | 1,060 → 178 | 147 → 150 |
| Sub 4096 × 4096 | 160 | 1,245 → 1,222 | 1,230 → 1,231 | 1,240 → 1,228 | 1,238 → 1,214 |
| 1% 500 × 500 | 1 | 24 → 23 | 5 → 5 | 25 → 24 | 25 → 24 |
| 1% 1005 × 1000 | 7 | 3,899 → 1,461 | 1,143 → 1,129 | 1,394 → 1,396 | 4,491 → 1,443 |
| 1% 4102 × 4096 | 36 | 20,387 → 7,759 | 6,957 → 7,000 | 7,418 → 7,452 | 49,000 → 7,736 |
| Identical 4096 × 4096 | 0 | 66 → 69 | — | 76 → 75 | 68 → 71 |
| 0.1% 4095 × 4096 | 3 | 9,466 → 3,471 | 3,383 → 3,377 | 3,391 → 3,392 | 19,906 → 3,420 |
| 20% 4094 × 4096 | 746 | 64,618 → 63,208 | 43,496 → 44,311 | 43,680 → 43,288 | 76,583 → 76,375 |
| 0.1% 9999 × 10000 | 7 | 37,219 → 15,368 | 11,785 → 11,787 | 15,193 → 15,163 | 50,523 → 15,349 |
| Quarter 1005 × 4000 | 2995 | 1,958 → 1,953 | 2 → 1 | 1,774 → 1,962 | 1,953 → 1,949 |
| Reversed 4000 × 1005 | 2995 | 1,961 → 1,972 | 2 → 1 | 1,872 → 1,969 | 1,908 → 1,954 |
| 20% 1005 × 1000 binary | 144 | 14,980 → 14,714 | 5,822 → 5,869 | 5,780 → 5,812 | 7,810 → 7,834 |
| 20% 1005 × 1000 DNA | 158 | 14,054 → 14,256 | 5,893 → 5,868 | 5,868 → 6,012 | 7,667 → 7,717 |
| 20% 1005 × 1000 bytes | 165 | 13,866 → 13,459 | 6,213 → 6,289 | 6,291 → 6,132 | 8,064 → 8,136 |

| NEON build, query × target | d | Unbounded | Miss | Hit | Loose |
|---|---:|---:|---:|---:|---:|
| Sub 63 × 63 | 8 | 125 → 122 | 162 → 158 | 165 → 160 | 160 → 160 |
| Sub 64 × 64 | 8 | 126 → 124 | 162 → 161 | 162 → 161 | 161 → 162 |
| Sub 65 × 65 | 8 | 124 → 125 | 162 → 161 | 161 → 161 | 162 → 160 |
| Sub 512 × 512 | 24 | 147 → 148 | 1,088 → 182 | 1,080 → 184 | 146 → 147 |
| Sub 4096 × 4096 | 160 | 1,234 → 1,223 | 1,215 → 1,228 | 1,228 → 1,230 | 1,226 → 1,233 |
| 1% 500 × 500 | 1 | 24 → 23 | 5 → 5 | 25 → 25 | 25 → 25 |
| 1% 1005 × 1000 | 7 | 3,806 → 1,454 | 1,177 → 1,139 | 1,493 → 1,439 | 4,603 → 1,469 |
| 1% 4102 × 4096 | 36 | 20,387 → 7,832 | 7,370 → 6,985 | 7,600 → 7,568 | 46,214 → 7,906 |
| Identical 4096 × 4096 | 0 | 68 → 66 | — | 78 → 77 | 70 → 70 |
| 0.1% 4095 × 4096 | 3 | 9,073 → 3,475 | 3,454 → 3,427 | 3,454 → 3,411 | 21,428 → 3,494 |
| 20% 4094 × 4096 | 746 | 53,415 → 52,410 | 42,057 → 41,781 | 42,310 → 42,419 | 57,039 → 56,702 |
| 0.1% 9999 × 10000 | 7 | 37,736 → 15,369 | 12,319 → 11,942 | 15,363 → 15,337 | 51,388 → 15,520 |
| Quarter 1005 × 4000 | 2995 | 1,938 → 1,930 | 2 → 1 | 1,836 → 1,847 | 2,087 → 1,976 |
| Reversed 4000 × 1005 | 2995 | 2,086 → 1,948 | 2 → 1 | 1,834 → 1,869 | 1,971 → 2,001 |
| 20% 1005 × 1000 binary | 144 | 14,137 → 14,231 | 5,877 → 5,704 | 5,887 → 5,765 | 7,515 → 7,488 |
| 20% 1005 × 1000 DNA | 158 | 13,294 → 13,358 | 5,947 → 5,757 | 5,954 → 5,725 | 8,220 → 7,527 |
| 20% 1005 × 1000 bytes | 165 | 13,450 → 13,277 | 6,197 → 6,128 | 6,165 → 6,181 | 7,824 → 7,805 |

For example, warm portable ranges on the 512 tight hit were 1,058–1,064 vs 177–189 ns; the duplicate baseline median was 1,074. For 4102 × 4096 loose, ranges were 47,934–50,469 vs 7,703–7,746 ns (duplicate 48,273); NEON 46,150–50,949 vs 7,756–8,181 (duplicate 49,550).

### Mixed edits beyond the reference fixtures

Median of three **per-seed speedups** (baseline/candidate), portable / NEON; above 1 is faster. Distances follow seed order, not sorted order.

| Target length, mutation rate | d | Unbounded | Miss | Hit | Loose |
|---|---|---:|---:|---:|---:|
| 128, 5% | 6/10/9 | 1.01 / 1.00 | 1.00 / 1.01 | 1.00 / 0.99 | 0.99 / 1.02 |
| 512, 2% | 4/13/11 | 2.59 / 2.53 | 1.00 / 0.99 | 1.00 / 1.00 | 2.55 / 2.61 |
| 1024, 5% | 47/54/57 | 0.98 / 0.97 | 1.00 / 1.00 | 0.99 / 1.00 | 1.32 / 1.27 |
| 4096, 1% | 33/41/32 | 2.63 / 2.59 | 1.00 / 1.00 | 1.00 / 1.01 | 6.64 / 6.01 |
| 4096, 2% | 69/85/78 | 2.13 / 2.11 | 1.00 / 1.00 | 1.00 / 0.99 | 2.42 / 2.38 |
| 4096, 20% | 741/726/752 | 0.99 / 0.99 | 1.01 / 0.99 | 1.02 / 1.03 | 1.04 / 1.00 |
| 10000, 0.1% | 11/14/12 | 2.51 / 2.43 | 1.00 / 1.02 | 0.99 / 0.99 | 11.54 / 8.12 |
| 65536, 0.3% | 193/200/182 | 1.02 / 0.99 | 1.01 / 1.01 | 1.01 / 1.02 | 3.95 / 2.84 |
| 100000, 1% | 1020/994/974 | 1.01 / 1.03 | 1.04 / 1.00 | 1.05 / 0.99 | 2.47 / 1.97 |
| 1000000, 40 ppm | 44/38/33 | 2.53 / 2.53 | 1.00 / 1.01 | 1.01 / 1.00 | 12.18 / 8.52 |

On **held-out seeds only**, the 20 mixed inputs had median unbounded speedups 1.59 / 1.57 and loose speedups 2.48 / 2.32. Median tight misses and hits were within 0.3% of parity. Among the ten held-out cases with extended controls, `d+1`, hints 0, 56 and `d`, and `GlobalProbe` at `d` were all within 1% of parity at the median. The wide cutoff gave 2.24 / 2.16, vacuous maximum 2.22 / 2.14 and maximum hint 2.53 / 2.46. Those medians hide both unchanged cases and large wins.

### Boundaries, failed guesses and adverse cases

Median ns/call. `s19` and `s101` identify seeds. At 85 edits, `probe` asks for a tight hit; it is not an unbounded control.

| Input and regime | d | Portable | NEON build |
|---|---:|---:|---:|
| 8 bytes reversed, unbounded | 6 | 45 → 45 | 46 → 47 |
| 2048 + gap, unbounded | 31 | 10,709 → 4,349 | 10,723 → 4,354 |
| Same | 32 | 11,091 → 4,329 | 10,720 → 4,382 |
| Same | 55 | 10,694 → 4,272 | 10,500 → 4,240 |
| Same | 56 | 10,601 → 4,215 | 10,543 → 4,286 |
| Same | 57 | 10,622 → 10,831 | 10,436 → 10,705 |
| Same, hint 0 | 57 | 14,301 → 14,876 | 14,673 → 14,898 |
| Same, tight hit | 63 | 10,522 → 11,036 | 10,481 → 11,125 |
| Same, tight hit | 64 | 10,451 → 10,942 | 10,373 → 11,231 |
| Same, tight hit | 65 | 10,396 → 11,166 | 10,585 → 11,122 |
| Same, unbounded | 96 | 20,219 → 11,915 | 19,256 → 11,649 |
| Same, unbounded | 129 | 18,665 → 12,457 | 18,068 → 12,266 |
| 8192 + gap, tight miss | 511 | 70,268 → 71,518 | 66,508 → 66,779 |
| Same, tight hit | 512 | 69,438 → 74,109 | 66,253 → 68,245 |
| Same, tight miss | 513 | 69,885 → 68,443 | 66,742 → 67,766 |
| Same, loose | 513 | 189,766 → 77,555 | 134,708 → 70,208 |
| 4096 2% s19, unbounded | 85 | 50,503 → 21,699 | 47,254 → 21,335 |
| Same, hint 0 | 85 | 53,256 → 26,385 | 51,986 → 26,301 |
| Same, hint 85 | 85 | 21,238 → 21,697 | 20,737 → 21,304 |
| Same, maximum hint | 85 | 58,438 → 21,611 | 57,715 → 21,470 |
| Same, probe | 85 | 21,094 → 21,084 | 21,180 → 20,905 |
| 65536 s19, loose | 200 | 1,890,291 → 683,042 | 1,422,084 → 682,292 |
| 100000 s101, loose | 974 | 3,068,875 → 1,240,250 | 2,184,916 → 1,113,250 |
| 1000000 s101, unbounded | 33 | 4,689,792 → 1,895,458 | 4,778,291 → 1,910,625 |
| Same, loose | 33 | 22,637,791 → 1,874,750 | 16,270,667 → 1,921,666 |
| 4096, gap 512, unbounded | 513 | 29,387 → 29,043 | 29,644 → 30,324 |
| Same, maximum hint | 513 | 202,182 → 199,177 | 142,318 → 142,573 |
| Early burst, hint 0 | 71 | 32,867 → 32,840 | 30,677 → 32,387 |
| Middle burst, hint 0 | 72 | 39,641 → 38,423 | 38,650 → 38,753 |
| Late burst, hint 0 | 72 | 55,370 → 55,345 | 53,621 → 54,525 |
| Backloaded 8192, cutoff 320 | 160 | 71,531 → 55,686 | 68,047 → 53,789 |
| Backloaded 8192, hint 161 | 160 | 56,001 → 56,078 | 53,139 → 53,861 |
| Quarter burst 1000, unbounded | 255 | 9,890 → 9,848 | 9,874 → 9,602 |
| Disjoint 4096, tight hit | 24 | 7,840 → 208 | 7,795 → 196 |
| Overlap 4096, tight hit | 25 | 7,763 → 7,966 | 7,930 → 7,941 |
| Late conflict 65536, tight hit | 24 | 124,292 → 125,953 | 129,323 → 130,312 |
| Dense disjoint 65536, cutoff 32 | 65536 | 43,042 → 28 | 45,279 → 28 |
| Periodic 4096, unbounded | 2 | 21,872 → 7,232 | 21,348 → 7,312 |
| Repeated runs 4096, maximum hint | 2 | 30,255 → 9,739 | 29,430 → 9,719 |
| Protein alphabet 2048, unbounded | 15 | 11,012 → 3,687 | 10,831 → 3,754 |
| Unrelated DNA 2048, unbounded | 1063 | 41,552 → 40,384 | 32,397 → 32,586 |
| Same, cutoff 57 | 1063 | 1,656 → 1,661 | 1,697 → 1,707 |
| Markers 16384, cutoff 1024 | 24 | 106,490 → 110,073 | 102,878 → 105,133 |
| Markers 4096, unbounded | 24 | 21,478 → 26,694 | 21,317 → 25,552 |
| Same, cutoff 4095 | 24 | 21,907 → 26,677 | 21,577 → 25,548 |
| Same, maximum cutoff | 24 | 21,504 → 26,786 | 21,655 → 25,619 |

## Heap and algorithmic work

One call per case, **not weighted by timing repetitions**. Both backends gave identical work and heap results for each source. Peak is the largest simultaneous requested heap allocation total within one call, not RSS, allocator metadata or stack. Profiles include stack masks. Columns and active 64-bit word updates include sample work, not trimming, certificates or script construction. Timings include all of those.

| Family (cases) | Allocations | Max peak bytes | Profiles | Attempts | Columns | Word updates |
|---|---:|---:|---:|---:|---:|---:|
| Reference (67) | 48 → 32 | 32,768 → 32,768 | 46 → 44 | 53 → 51 | 90,312 → 89,138 | 337,476 → 269,898 |
| Planted boundaries (73) | 120 → 100 | 8,192 → 8,192 | 76 → 76 | 82 → 80 | 266,665 → 263,518 | 1,344,606 → 866,612 |
| Mixed ≤2%, d ≤56 (96) | 84 → 0 | 966,080 → 0 | 96 → 96 | 96 → 96 | 11,430,927 → 11,430,159 | 69,316,892 → 11,430,159 |
| Other mixed below 20% (108) | 168 → 156 | 99,968 → 99,968 | 116 → 116 | 139 → 123 | 2,387,534 → 2,313,967 | 23,550,976 → 13,547,950 |
| Mixed 20% (36) | 72 → 72 | 4,096 → 4,096 | 42 → 42 | 57 → 57 | 167,110 → 167,110 | 1,914,155 → 1,914,155 |
| Adversarial and controls (352) | 350 → 260 | 73,728 → 18,432 | 319 → 301 | 348 → 330 | 2,493,975 → 2,461,807 | 6,556,438 → 4,623,044 |
| All (732) | 842 → 620 | 966,080 → 99,968 | 695 → 675 | 775 → 737 | 16,836,523 → 16,725,699 | 103,020,543 → 32,651,818 |

Heap-free cases rose from 311 to 422; no case increased allocations or peak. All 111 newly heap-free cases used sliding. The multiword profile and scratch disappeared, not the stack masks. The million-byte pairs dominate the 68.3% drop in word updates. Excluding those 12 cases still gives 34,825,384 → 21,654,900 words. The much smaller change in columns is expected: most savings come from *narrower* passes.

The existing `passes` field reports `budget+words` for a hit and `budget-words` for a miss. A failed attempt followed by another pass is wasted retry work; the last miss is an answer to a hard cutoff. The 32 short-query attempts without per-pass records are in the totals above, not the breakdown below. No new instrumentation runs in the library.

| Logged passes | Hits | Misses followed by a retry | Words on those misses | Terminal misses |
|---|---:|---:|---:|---:|
| Sliding | 168 → 246 | 29 → 29 | 51,243 → 51,243 | 67 → 58 |
| Multiword | 360 → 271 | 80 → 62 | 519,074 → 398,623 | 39 → 39 |

The 0 and 56 hint controls started 33 → 31 successful speculative slides and 29 → 29 failed ones; two successes became proofs. All other newly selected slides were backed by a script. Across all logged budgets, retry work went from 570,317 to 449,866 words (−21.1%); terminal misses used 6,200,804 → 6,192,529. Sample words are not assigned to a failed pass.

| Case | Before passes | After passes | Total words | Allocations / peak bytes |
|---|---|---|---:|---|
| 512 sub, hit | `24+491` | proof | 491 → 0 | 0 / 0 both |
| 1005 × 1000, exact | `69+1431` | `7+713` | 1,431 → 713 | 2 / 768 → 0 / 0 |
| 4102 × 4096, exact | `70+7029` | `36+3872` | 7,029 → 3,872 | 2 / 3,904 → 0 / 0 |
| Same, cutoff 548 | `548+34467` | `36+3872` | 34,531 → 3,872 | 2 / 3,904 → 0 / 0 |
| 9999 × 10000, exact | `7+8532` | `7+7972` | 8,532 → 7,972 | 2 / 8,000 → 0 / 0 |
| Same, cutoff 1256 | `129+23633` | `7+7972` | 23,697 → 7,972 | 2 / 8,000 → 0 / 0 |
| 4096 2% s19, hint 0 | `56-2448,72-4960,264+17583` | `56-2448,85+6532` | 27,039 → 8,980 | 2 / 4,032 both |
| 65536 s19, cutoff 1450 | `143-111515,1450+1447080` | `143-111515,203+181715` | 1,558,659 → 293,294 | 2 / 65,408 both |
| 100000 s3, exact | `87-14988,152-32221,1051+961053` | `87-14988,1046+953252` | 1,008,262 → 968,240 | 2 / 99,712 both |
| 1000000 s101, cutoff 1283 | `1283+20070323` | `33+966085` | 20,070,387 → 966,085 | 2 / 966,080 → 0 / 0 |
| Unrelated 2048, cutoff 57 | `57-156` | `57-156` | 156 → 156 | 2 / 2,048 both |
| Markers 4096, exact | `64+7517` | `118+11516` | 7,517 → 11,516 | 2 / 4,608 both |

## Gains, regressions and limits

- **Largest relative saving:** dense disjoint 65,536-byte rejection at 32, about 43–45 µs to 28 ns. This is an extreme change in work: only 33 disjoint mismatches are required, not a full scan. Neither version runs Myers here. **Largest absolute saving:** loose million-byte seed 101, 20.76 ms portable and 14.35 ms NEON saved per call. The 512 tight hit was 5.94× / 5.89× faster; the unbounded proof already worked.
- **Worst reproducible loss:** screen for ≥15% and ≥500 ns slower, greater than twice the A/A relative difference and slower than both controls in all three warm rounds. Exactly three rows per build qualified, all the same 4,096-byte marker shift: unbounded, cutoff 4095 (vacuous after trimming) and maximum cutoff. They cost 21.8–24.6% more portable and 18.3–19.9% more NEON. Portable unbounded warm ranges were 21,062–23,815 vs 26,617–26,727 ns; NEON 21,111–21,356 vs 25,398–25,560. A 12-byte shift costs 24, but more distant than the cheap lookahead, it looks like 118 substitutions. The existing within-doubling policy spends 118 instead of 64.
- **Why keep that policy?** In a separate three-way rotated NEON comparison, using new short scripts only after a miss improved the marker case from 25.6 to 22.8 µs (original 21.5). But it reinstated the 66, 72 and 74 misses on *all three* 2% mixed 4,096 inputs, raising 20.9/21.4/21.1 µs to 38.4/35.2/38.4. At planted distance 96 it raised 11.6 to 17.7 µs. Avoiding a nearly complete replay wins on those families; a script alone cannot distinguish them from every shift. No special periodicity detector was added.
- **Crossover cost:** tight hits at 57–65 can pay for a failed script before the same pass, up to 8.3% here. In six alternating on/off runs of the same NEON executable, enabling the script cost 10.06 → 10.73 µs at 65, but cut 10.13 → 4.16 µs at distance 56 with cutoff 57. At the 513 miss it gave 65.97 → 64.83 µs, not a material difference. The temporary switch was removed. Two accurate estimates also did slightly more work: 69 → 72 and 57 → 60, adding 185 and 47 words. Apart from these and the three marker rows, no case increased word updates.
- **Other variation:** the portable mandatory-gap hit rose by 187 ns (10.6%) on the quarter pair. It returns from the same embedding test before any script or profile. The NEON build moved by 11 ns. The largest absolute increases were +31.4 µs on a 100,000-byte portable exact call and +28.9 µs on a NEON tight hit, both under 3%; these differences do not establish a scheduling loss. The unchanged unrelated and 20% pass counts provide stronger evidence than small timing fluctuations.

## Correctness checks

Run from the repository root on native ARM64 with the pinned compiler. The test-only LTO override keeps these targeted builds quick and is not used to compile timing controls.

```sh
export RUSTUP_TOOLCHAIN=1.89.0 CC=false CXX=false
scores() {
  CARGO_PROFILE_RELEASE_LTO=off cargo test --locked --offline --release "$@" \
    --lib --test global_score --test alignment --test run_alignment
}
scores
scores --features neon
RUSTFLAGS='--cfg edlib_counters' scores
bash tools/differential.sh current neon-native
```

113 portable, 116 NEON and 114 counter-build tests passed. The native audit observed NEON distance, trace, split and checkpoint work, including sparse profile execution. Its 13 tests and portable/native differential passed; zero alternative optimal unit paths among 3,368 comparisons. `rustfmt +1.100.1 --edition 2024 --config skip_children=true --check` on the touched Rust files and `sh -n tools/controls.sh` passed.

The independent scalar DP in `tests/common` checks manageable cases, including randomized bytes, direct additional equalities, empty inputs, modes and path callers. `tests/global_score.rs` adds tight proofs with late conflicts at lengths 255/256/257, tied gap choices in both orientations, false anchors that overprice a shift, randomized scripts around 8/16-byte lookahead, 4095/4096/4097 cores, small and oversized hints and inclusive boundary cutoffs. The controls also compare all 732 semantic rows against the frozen version; that comparison is not an independent oracle. No formal verification is claimed.

## Remaining work

- A failed low hint still throws away the sliding state. An early and a late burst cost 61 and 4,097 failed word updates respectively at the same hint. Continuing in a wider band would require preserving or reconstructing pruned boundary information, not simply reusing the last column. Measure the extra storage and bookkeeping against the cost of the discarded passes.
- The script can still miss long shifts or fail on clusters. A stronger lower bound or an inexpensive way to distinguish reliable anchors from coincidental ones could avoid the marker tradeoff. A large mandatory gap also keeps an overestimate expensive: at gap 512 and distance 513, a maximum hint still runs a 4,608 pass.
- Run the same frozen comparison on native x86-64 with `portable:`, `avx2:`, `avx512:` and `auto:` and use `bash tools/differential.sh current native-avx2` / `native` on supporting hosts. SIMD changes the cost of the discarded wide pass, not the validity of the proofs. No x86 speedup or threshold recommendation follows from the ARM64 data.
