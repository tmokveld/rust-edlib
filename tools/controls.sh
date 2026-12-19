#!/bin/sh
# Build the same standalone consumer against each supplied source tree.
set -eu
usage() {
    echo 'usage: sh tools/controls.sh [--smoke] [--panel profiles|shortcuts|budgets|schedule|trace|history|width|simd|search|reuse|regressions|incremental] [--filter SUBSTRING] [--native|--native-avx2] [--repeat N] [--heap|--counters] [[portable:|avx2:|avx512:|neon:|auto:]source-root ...]' >&2
    echo '       sh tools/controls.sh --panel neon [--smoke] [--repeat N] [--heap|--counters] [portable-baseline ...]  # appends current portable and current neon' >&2
    exit 2
}

build() {
    printf '  rustc --edition=2024 -O' >&2
    printf ' %s' "$@" >&2
    printf '\n' >&2
    rustc --edition=2024 -O "$@"
}

fingerprint() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" >&2
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" >&2
    fi
}

unset CDPATH
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
mode='time'
strict=
smoke=
filter=
panel=default
repeat=1
while [ "$#" -gt 0 ]; do
    case $1 in
        --smoke) smoke=--smoke ;;
        --native|--native-avx2)
            [ -z "$strict" ] || usage
            if [ "$1" = --native ]; then strict=avx512; isa=avx512f; else strict=avx2; isa=avx2; fi
            ;;
        --panel) shift; panel=${1:-}; case $panel in profiles|shortcuts|budgets|schedule|trace|history|width|simd|search|reuse|regressions|incremental|neon) ;; *) usage ;; esac ;;
        --filter) shift; filter=${1:-}; [ -n "$filter" ] || usage ;;
        --repeat) shift; repeat=${1:-} ;;
        --heap|--counters) [ "$mode" = time ] || usage; mode=${1#--} ;;
        --) shift; break ;;
        -*) usage ;;
        *) break ;;
    esac
    shift
done
case $repeat in ''|*[!0-9]*|0*) usage ;; esac
if [ -n "$filter" ]; then
    case $panel in width|simd|search|schedule|incremental) ;; *) usage ;; esac
fi
if [ "$panel" = incremental ] && [ "$mode" = counters ]; then
    echo 'the incremental panel supports timing and --heap, not --counters' >&2
    exit 2
fi
if [ "$panel" = neon ]; then
    [ -z "$strict" ] || usage
    case $(uname -m) in
        aarch64|arm64) ;;
        *) echo 'the neon panel requires a native ARM64 host' >&2; exit 1 ;;
    esac
    # Append current portable and current NEON after the portable controls.
    set -- "$@" "$root" "$root"
elif [ "$#" -eq 0 ]; then
    set -- "$root"
fi
if [ -n "$strict" ]; then
    [ "$panel" = width ] || usage
    if [ "$(uname -m)" != x86_64 ]; then
        echo "the native width panel requires x86-64 and observed $isa execution" >&2
        exit 1
    fi
fi

scratch=$(mktemp -d "${TMPDIR:-/tmp}/edlib-controls.XXXXXXXX")
trap 'rm -rf "$scratch"' 0
scratch=$(cd -- "$scratch" && pwd)
origin=$PWD
cd "$root"
compiler=$(rustc -Vv)
printf '%s\n' "$compiler" >&2
printf '%s; %s %s %s filter=%s repeat=%s\n' "$(uname -sm)" "$mode" "$panel" "$smoke" "$filter" "$repeat" >&2
if [ "$panel" = neon ]; then
    if ! printf '%s\n' "$compiler" | grep -q '^host: aarch64-'; then
        echo 'the neon panel requires a native ARM64 rustc' >&2
        exit 1
    fi
    printf '%s; rustc --edition=2024 -O; portable controls, then feature="neon" (audit separately with differential.sh)\n' "$(uname -sr)" >&2
fi
case $(uname -s) in
    Darwin) sysctl -n machdep.cpu.brand_string >&2 || : ;;
    Linux) awk -F ': ' '/^(model name|Hardware)[[:space:]]*:/{ print $2; exit }' /proc/cpuinfo >&2 || : ;;
esac

lib="$scratch/librust_edlib.rlib"
build_library() {
    case $backend in
        avx2|avx512|neon) set -- --cfg "feature=\"$backend\"" "$@" ;;
        auto) set -- --cfg 'feature="avx2"' --cfg 'feature="avx512"' --cfg 'feature="neon"' "$@" ;;
    esac
    build "$@" --crate-name rust_edlib --crate-type rlib "$src/src/lib.rs" -o "$lib"
}

# Historical tiles counted refill words and recomputation, but not the
# corresponding columns. Correct only that hook, in a private counters-only
# copy. Other kinds of recomputation already contribute to column counts.
build_counters() {
    tiles=$src/src/kernel/tiles.rs
    if [ -f "$tiles" ] && grep -Fq 'count!(recomputed_columns:text.len(),words:width*text.len(),' "$tiles"; then
        snapshot=$scratch/counters$id
        if [ ! -d "$snapshot" ]; then
            echo '  normalizing historical checkpoint refill columns (counters only)' >&2
            mkdir "$snapshot"
            cp -RL "$src/src" "$snapshot/"
            sed 's/count!(recomputed_columns:text\.len(),/count!(columns:text.len(),recomputed_columns:text.len(),/' \
                "$tiles" > "$snapshot/src/kernel/tiles.rs"
        fi
        (src=$snapshot; build_library --cfg edlib_counters "$@")
    else
        build_library --cfg edlib_counters "$@"
    fi
}

build_driver() {
    case $panel in
        reuse|simd|incremental) set -- --cfg "edlib_$panel" ;;
        schedule) set -- --cfg edlib_schedule_panel ;;
        neon|search) set -- --cfg edlib_neon_panel ;;
    esac
    if [ "$mode" != time ]; then set -- "$@" --cfg "edlib_$mode"; fi
    if [ "$mode" = counters ]; then
        for hook in 'edlib_schedule:pub fn take_passes' \
                    'edlib_start_counters:pub start_probes:' \
                    'edlib_exact_counters:pub exact_windows:' \
                    'edlib_direct_counters:pub direct_tracebacks:' \
                    'edlib_phase_counters:pub replay_words:'; do
            if grep -Fq "${hook#*:}" "$src/src/counters.rs"; then
                set -- "$@" --cfg "${hook%%:*}"
            fi
        done
    fi
    build "$@" tools/controls.rs --extern "rust_edlib=$lib" -o "$scratch/run$id"
}

id=0
for src do
    id=$((id + 1))
    backend=${strict:-portable}
    case $src in
        portable:*|avx2:*|avx512:*|neon:*|auto:*)
            backend=${src%%:*}
            src=${src#*:}
            [ -n "$src" ] || usage
            [ -z "$strict" ] || [ "$strict" = "$backend" ] || usage
            ;;
    esac
    if [ "$panel" = neon ]; then
        [ "$backend" = portable ] || usage
        if [ "$id" -eq "$#" ]; then backend=neon; fi
    fi
    case $src in /*) ;; *) src=$origin/$src ;; esac
    src=$(cd -- "$src" && pwd -P)
    printf 'source %s: %s:%s\n' "$id" "$backend" "$src" >&2
    if [ ! -f "$src/src/lib.rs" ]; then echo 'missing src/lib.rs' >&2; exit 2; fi
    printf '%s:%s\n' "$backend" "$src" >> "$scratch/sources"
    if [ "$mode" = counters ] && [ ! -f "$src/src/counters.rs" ] && [ -z "$strict" ]; then
        echo '  skipping work counts: no src/counters.rs' >&2
        continue
    fi
    # Duplicate controls launch exactly the same executable, not a rebuild.
    first=$(grep -Fnx "$backend:$src" "$scratch/sources")
    first=${first%%:*}
    if [ "$first" != "$id" ]; then
        printf '  reusing executable from source %s\n' "$first" >&2
        ln "$scratch/run$first" "$scratch/run$id"
        continue
    fi

    if [ -n "$strict" ]; then
        # Audit the whole width sweep even for a filtered timing run. The
        # measured executable is always built separately without logging.
        build_counters --cfg "feature=\"$backend-audit\""
        build --cfg edlib_counters tools/controls.rs --extern "rust_edlib=$lib" -o "$scratch/check"
        "$scratch/check" width > "$scratch/audit-rows" 2> "$scratch/audit" || { cat "$scratch/audit" >&2; exit 1; }
        cat "$scratch/audit" >&2
        if ! grep -q "^runtime .* $isa=true" "$scratch/audit"; then
            echo "runtime CPU/OS support for $isa is required" >&2
            exit 1
        fi
        if [ "$strict" = avx2 ]; then
            if ! grep -Fqx 'rust-edlib: propagated avx2 carry' "$scratch/audit"; then
                echo 'no observed AVX2 carry propagation' >&2
                exit 1
            fi
            if grep -q '^rust-edlib: executed avx2 trace m=1024 n=95 ' "$scratch/audit"; then
                echo 'unexpected AVX2 trace below 96 columns' >&2
                exit 1
            fi
            for n in 96 97; do
                for local in true false; do
                    pass="m=1024 n=$n stop=$n k=$((1024 - n + 2)) local=$local"
                    if ! grep -Fqx "rust-edlib: executed avx2 trace $pass" "$scratch/audit"; then
                        echo "no observed AVX2 strip trace ($pass)" >&2
                        exit 1
                    fi
                done
            done
        fi
        # Require the configured distance, full leaf and checkpoint passes
        # themselves, not incidental calls used to establish fixture scores.
        for kind in distance trace checkpoint; do
            case $kind in
                trace) pass='m=1536 n=1536 stop=1536 k=1024' ;;
                *) pass='m=8192 n=8192 stop=8192 k=2048' ;;
            esac
            for local in true false; do
                if ! grep -qx "rust-edlib: executed $isa $kind $pass local=$local" "$scratch/audit"; then
                    echo "no observed $isa $kind execution ($pass local=$local)" >&2
                    exit 1
                fi
            done
        done
        awk -F '\t' '/^[^[:space:]]+\/bound\t/ { print $1 ": mean_words=" $NF }' "$scratch/audit-rows" >&2
    fi
    # Only the diagnostic counter build instruments the library.
    if [ "$mode" = counters ]; then build_counters; else build_library; fi
    build_driver
    fingerprint "$scratch/run$id"
done

# Compare all workload and result columns, including the cutoff and callback
# checksum. Only successful paths and runs may replay different optimal edits.
semantic_rows() {
    case $panel in
        neon|search) cut -f1-8 "$1" ;;
        incremental) cut -f1-10 "$1" ;;
        *) awk -F '\t' '
            BEGIN { OFS = FS }
            $6 == "hit" && $1 ~ /\/path(\/|$)|\/runs$/ { $8 = "-" }
            { print $1, $2, $3, $4, $5, $6, $7, $8, $9, $10 }
        ' "$1" ;;
    esac
}

# Rotate the first source in each independent process replicate.
variant=
heading=
if [ "$panel" = neon ]; then heading='backend\t'; fi
round=1
while [ "$round" -le "$repeat" ]; do
    i=0
    while [ "$i" -lt "$#" ]; do
        id=$(( (round - 1 + i) % $# + 1 ))
        i=$((i + 1))
        [ -x "$scratch/run$id" ] || continue
        "$scratch/run$id" "$panel" "$smoke" "$filter" > "$scratch/rows"
        if [ "$(wc -l < "$scratch/rows")" -lt 2 ]; then
            echo "no $panel fixtures matched '$filter'" >&2
            exit 2
        fi
        if [ "$panel" = neon ]; then
            variant='portable\t'
            if [ "$id" -eq "$#" ]; then variant='neon\t'; fi
        fi
        semantic_rows "$scratch/rows" > "$scratch/observed"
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
