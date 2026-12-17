#!/usr/bin/env bash
# Run an installed SDK consumer or wheel interpreter directly under QEMU.
# /proc/cpuinfo describes the host, not the emulated process.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cc -x c - -o "$tmp/features" <<'C'
#include <stdio.h>
int main(void) {
    printf("avx2=%d avx512f=%d avx512bw=%d\n", !!__builtin_cpu_supports("avx2"),
           !!__builtin_cpu_supports("avx512f"), !!__builtin_cpu_supports("avx512bw"));
}
C

export RAYON_NUM_THREADS=2
for cpu in Nehalem max,-avx512bw; do
    features=$(qemu-x86_64 -cpu "$cpu" "$tmp/features")
    echo "$cpu: $features: $*"
    case "$cpu $features" in
        'Nehalem avx2=0 avx512f=0 avx512bw=0'|'max,-avx512bw avx2=1 avx512f=1 avx512bw=0') ;;
        'max,-avx512bw avx2=1 avx512f=0 avx512bw=0')
            echo '::notice::This QEMU lacks AVX-512F; testing AVX2 fallback, not F without BW.' ;;
        *) echo 'Unexpected emulated CPU capabilities' >&2; exit 1 ;;
    esac
    qemu-x86_64 -cpu "$cpu" "$@"
done
