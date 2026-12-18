#!/usr/bin/env bash
# Check stderr from a libFuzzer fixed-input replay. For an archived log,
# supply the replay host's CPU flags, e.g. 'avx2 avx512f avx512bw' or 'asimd'.
set -euo pipefail
usage() {
    echo 'usage: bash tools/check-fuzz-dispatch.sh alignment|search avx2|avx512|both|neon LOG [CPU_FLAGS]' >&2
    exit 2
}
[[ $# == 3 || $# == 4 ]] || usage
case $1 in alignment|search) ;; *) usage ;; esac
case $2 in avx2|avx512|both|neon) ;; *) usage ;; esac
if [[ $# == 4 ]]; then
    flags=$4
elif [[ -r /proc/cpuinfo ]]; then
    flags=$(awk '/^(flags|Features)[[:space:]]*:/ { print; exit }' /proc/cpuinfo)
    [[ -n $flags ]] || { echo 'Cannot determine CPU flags from /proc/cpuinfo' >&2; exit 1; }
elif [[ $(uname -sm) == 'Darwin arm64' ]]; then
    flags=neon
else
    echo 'Supply CPU_FLAGS for the replay host' >&2
    exit 2
fi

# Scope each assertion to one input. In particular a normal 32-bit batch
# cannot prove that short queries used the F-only fallback without BW.
awk -v target="$1" -v backend="$2" -v flags="$flags" '
/^Running: / { current = $0; sub(/^Running: /, "", current); sub(/^.*\//, "", current); next }
/^Executed / { current = ""; next }
current && /^rust-edlib: executed / { events[current] = events[current] "\n" $0 }

function supported(isa) {
    if (cpu[isa]) return 1
    print "::notice::" target "/" backend ": " isa " unavailable; skipping native " isa " checks"
    return 0
}
function need(seed, label, pattern,    lines) {
    seed = "seed-" seed
    lines = events[seed] "\n"
    if (!match(lines, "\nrust-edlib: executed " pattern "\n")) {
        print "::error::" target "/" backend " " seed ": missing " label " execution"
        failed = 1
    } else {
        print seed ": " substr(lines, RSTART + 1, RLENGTH - 2)
    }
}
function batch(seed, isa, width,    i, key) {
    for (i = 1; i <= 3; i++) {
        key = isa " " roles[i]
        if (isa == "neon") {
            key = key "-u" width
            need(seed, key, key " m=" width " vectors=[124]")
        } else {
            key = key " lanes=" width
            need(seed, key, key)
        }
    }
}
function columns(seed, isa, role, mode, words,    fields, key) {
    key = isa " " role
    if (isa == "neon") {
        fields = " words=" (words ? words : "[1-9][0-9]*") " stop=[1-9][0-9]* k=[0-9]+"
        if (mode == "sparse") fields = fields " sparse=true"
    } else {
        fields = words ? " words=" words : " m=[1-9][0-9]* n=[1-9][0-9]* stop=[1-9][0-9]* k=[0-9]+"
        fields = fields " local=" (mode == "dense" ? "true" : "false")
    }
    need(seed, key " " mode (words ? " words=" words : ""), key fields)
}
function alignment() {
    if (avx2 && f) {
        # Small profiles and recorded leaves stay on AVX2. All seed
        # checkpoints and fresh splits are wide enough for AVX-512F.
        columns("four-words-minus-one", "avx2", "distance", "dense")
        columns("four-words", "avx2", "distance", "sparse")
        columns("dense-trace", "avx2", "trace", "dense")
        columns("sparse-trace", "avx2", "trace", "sparse")
    }
    columns("dense-checkpoint", primary, "distance", "dense")
    columns("checkpoint-carry", primary, "distance", "sparse")
    columns("dense-checkpoint", primary, "checkpoint", "dense")
    columns("checkpoint-carry", primary, "checkpoint", "sparse")
    columns("dense-before-checkpoint", primary, "trace", "dense")
    # Sparse leaves have <32 words and tied split children have k<768,
    # below the respective NEON thresholds. The uniform motif allows the
    # deletion on either side of a cut, forcing fresh splits on x86.
    if (!neon) {
        columns("before-checkpoint", primary, "trace", "sparse")
        columns("split-ties", primary, "split", "dense")
    }
}
function search() {
    # Nine 65-byte windows: one eight-lane carry chain and a scalar tail.
    need("incremental-fork", primary " incremental", primary " incremental lanes=8 words=2")
    split("batch prefix suffix", roles)
    if (avx2) {
        batch("three-wide-lanes", "avx2", 4)
        batch("four-narrow-lanes", "avx2", 8)
        # With BW, 32 halfwords go to a ZMM. Without BW, packing the
        # same 32 into one AVX2 group avoids a second F-only group.
        batch(bw ? "nine-half-lanes" : "half-full", "avx2", 16)
        batch("dense-duplicates", "avx2", 32)
        columns("fifteen-word-infix", "avx2", "infix", "dense", 15)
    }
    if (f || neon) {
        batch("batch-word", primary, neon ? 64 : 8)
        batch("full-narrow-group", primary, neon ? 32 : 16)
        columns("dense-infix", primary, "infix", "dense", 16)
    }
    if (neon) {
        batch("half-full", "neon", 16)
        batch("byte-full", "neon", 8)
    } else if (bw) {
        batch("half-full", "avx512bw", 32)
        batch("byte-full", "avx512bw", 64)
    } else if (!avx2) {
        batch("half-full", "avx512f", 16)
        batch("byte-full", "avx512f", 16)
    }
    # The optimum cutoff (2048) starts with 33 active words, independent
    # of earlier widening attempts or the intermediate-band dispatcher.
    columns("wide-infix-hit", primary, "infix", "sparse", 33)
}
END {
    n = split(tolower(flags), tokens, /[[:space:],]+/)
    for (i = 1; i <= n; i++) cpu[tokens[i]] = 1
    cpu["neon"] = cpu["neon"] || cpu["asimd"]
    avx2 = (backend == "avx2" || backend == "both") && supported("avx2")
    f = (backend == "avx512" || backend == "both") && supported("avx512f")
    bw = f && target == "search" && supported("avx512bw")
    neon = backend == "neon" && supported("neon")
    primary = neon ? "neon" : (f ? "avx512f" : "avx2")
    if (avx2 || f || neon) {
        if (target == "alignment") alignment()
        else search()
    }
    exit failed
}' < "$3"
