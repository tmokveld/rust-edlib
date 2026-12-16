#!/bin/sh
# Build the same standalone consumer against each supplied source tree.
set -eu
usage() {
    echo 'usage: sh tools/controls.sh [--smoke] [--panel profiles|shortcuts|budgets|trace|history|width|reuse|regressions] [--native] [--repeat N] [--heap|--counters] [source-root ...]' >&2
    echo '       sh tools/controls.sh --panel neon [--smoke] [--repeat N] [--heap|--counters] [portable-baseline ...]  # appends current portable and current neon' >&2
    exit 2
}

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mode=time
backend=portable
smoke=
panel=default
repeat=1
while [ "$#" -gt 0 ]; do
    case $1 in
        --smoke) smoke=--smoke ;;
        --native) backend=avx512 ;;
        --panel) shift; panel=${1:-}; case $panel in profiles|shortcuts|budgets|trace|history|width|reuse|regressions|neon) ;; *) usage ;; esac ;;
        --repeat) shift; repeat=${1:-} ;;
        --heap|--counters) [ "$mode" = time ] || usage; mode=${1#--} ;;
        --) shift; break ;;
        -*) usage ;;
        *) break ;;
    esac
    shift
done
case $repeat in ''|*[!0-9]*|0*) usage ;; esac
if [ "$panel" = neon ]; then
    [ "$backend" = portable ] || usage
    case $(uname -m) in
        aarch64|arm64) ;;
        *) echo 'the neon panel requires a native ARM64 host' >&2; exit 1 ;;
    esac
    # Explicit directories are portable controls, e.g. a frozen source
    # followed by "." for a second, independently built current portable.
    set -- "$@" "$root" "$root"
    backend=neon
elif [ "$#" -eq 0 ]; then
    set -- "$root"
fi
if [ "$backend" = avx512 ]; then
    [ "$panel" = width ] || usage
    if [ "$(uname -m)" != x86_64 ]; then
        echo 'the native width panel requires x86-64 and observed AVX-512F execution' >&2
        exit 1
    fi
fi

scratch=$(mktemp -d "${TMPDIR:-/tmp}/edlib-controls.XXXXXXXX")
trap 'rm -rf "$scratch"' 0
scratch=$(CDPATH= cd -- "$scratch" && pwd)
origin=$PWD
cd "$root"
if [ "$panel" = neon ]; then
    if ! rustc -vV | grep -q '^host: aarch64-'; then
        echo 'the neon panel requires a native ARM64 rustc' >&2
        exit 1
    fi
    printf '%s; rustc --edition=2024 -O; portable controls, then feature="neon" (audit separately with differential.sh)\n' "$(uname -sr)" >&2
fi
printf '%s; %s; %s; %s %s %s\n' "$(rustc --version)" "$(uname -sm)" "$backend" "$mode" "$panel" "$smoke" >&2
case $(uname -s) in
    Darwin) sysctl -n machdep.cpu.brand_string >&2 || : ;;
    Linux) awk -F ': ' '/^(model name|Hardware)[[:space:]]*:/{ print $2; exit }' /proc/cpuinfo >&2 || : ;;
esac

cfg=
if [ "$mode" != time ]; then cfg="--cfg=edlib_$mode"; fi
id=0
for src do
    id=$((id + 1))
    case $src in /*) ;; *) src=$origin/$src ;; esac
    printf 'source %s: %s\n' "$id" "$src" >&2
    if [ ! -f "$src/src/lib.rs" ]; then echo 'missing src/lib.rs' >&2; exit 2; fi
    if [ "$mode" = counters ] && [ ! -f "$src/src/counters.rs" ]; then
        echo '  skipping work counts: no src/counters.rs' >&2
        continue
    fi
    # The heap allocator is diagnostic driver code only. Counter builds need
    # the cfg on both sides of the library boundary.
    libcfg=
    if [ "$mode" = counters ]; then libcfg=$cfg; fi
    if [ "$panel" = neon ] && [ "$id" -eq "$#" ]; then
        libcfg="$libcfg --cfg=feature=\"neon\""
    fi
    if [ "$backend" = avx512 ]; then
        # Verify each source with an untimed twin. Compile the actual timing
        # binary separately: neither audit printing nor counters belong in it.
        libcfg="$libcfg --cfg=feature=\"avx512\""
        lib="$scratch/librust_edlib.rlib"
        rustc --edition=2024 -O --cfg 'feature="avx512"' --cfg 'feature="avx512-audit"' \
            --cfg edlib_counters --crate-name rust_edlib --crate-type rlib "$src/src/lib.rs" -o "$lib"
        rustc --edition=2024 -O --cfg edlib_counters tools/controls.rs \
            --extern "rust_edlib=$lib" -o "$scratch/check"
        "$scratch/check" width > "$scratch/audit-rows" 2> "$scratch/audit" || { cat "$scratch/audit" >&2; exit 1; }
        cat "$scratch/audit" >&2
        for kind in distance trace; do
            for local in true false; do
                if ! grep -q "executed avx512f $kind .* local=$local" "$scratch/audit"; then
                    echo "no observed AVX-512F $kind execution (local=$local)" >&2
                    exit 1
                fi
            done
        done
    fi
    rustc --edition=2024 -O $libcfg --crate-name rust_edlib --crate-type rlib \
        "$src/src/lib.rs" -o "$scratch/librust_edlib.rlib"
    schedule=
    if [ "$mode" = counters ] && grep -q 'pub fn take_passes' "$src/src/counters.rs"; then
        schedule=--cfg=edlib_schedule
    fi
    if [ "$panel" = reuse ]; then schedule="$schedule --cfg=edlib_reuse"; fi
    if [ "$panel" = neon ]; then schedule="$schedule --cfg=edlib_neon_panel"; fi
    rustc --edition=2024 -O $cfg $schedule tools/controls.rs \
        --extern "rust_edlib=$scratch/librust_edlib.rlib" -o "$scratch/run$id"
done

# Rotate the first source in each independent process replicate. Scores,
# hit/miss status and cardinality must match; tied paths may differ.
fields=1-7
variant=
heading=
if [ "$panel" = neon ]; then
    # Include the order-independent checksum of all callback arguments.
    fields=1-8
    heading='backend\t'
fi
round=1
while [ "$round" -le "$repeat" ]; do
    i=0
    while [ "$i" -lt "$#" ]; do
        id=$(( (round - 1 + i) % $# + 1 ))
        i=$((i + 1))
        [ -x "$scratch/run$id" ] || continue
        "$scratch/run$id" "$panel" $smoke > "$scratch/rows"
        if [ "$panel" = neon ]; then
            variant='portable\t'
            if [ "$id" -eq "$#" ]; then variant='neon\t'; fi
        fi
        cut -f"$fields" "$scratch/rows" > "$scratch/observed"
        if [ -f "$scratch/reference" ]; then
            diff -u "$scratch/reference" "$scratch/observed" >&2
        else
            mv "$scratch/observed" "$scratch/reference"
            printf 'source\treplicate\t%b' "$heading"
            head -n 1 "$scratch/rows"
        fi
        awk -v id="$id" -v round="$round" -v variant="$variant" 'NR > 1 {print id "\t" round "\t" variant $0}' "$scratch/rows"
    done
    round=$((round + 1))
done
