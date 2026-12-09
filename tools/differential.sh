#!/usr/bin/env bash
# bash tools/differential.sh /path/to/pristine-v0.5.1 [default|avx512|native]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
baseline=$(cd "${1:?supply pristine v0.5.1 source directory}" && pwd)
mode=${2:-avx512}
case $mode in
    default) features=() ;;
    avx512) features=(--features avx512) ;;
    native) features=(--features avx512-audit) ;;
    *) echo 'expected default, avx512 or native' >&2; exit 2 ;;
esac
tmp=$(mktemp -d "${TMPDIR:-/tmp}/rust-edlib.XXXXXXXX")
tmp=$(cd "$tmp" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
# Materialize regular files only; Cargo must never discover configuration or
# a build script in the caller's tree. Authenticate what will actually build.
cp "$root/rust-toolchain.toml" "$tmp/"
cd "$tmp"
mkdir snapshot
files=(Cargo.lock Cargo.toml src/{aligner.rs,aligner/global.rs,aligner/infix.rs,kernel.rs,lib.rs,myers.rs,path.rs,path/cuts.rs,word.rs})
for file in "${files[@]}"; do
    install -Dm600 "$baseline/$file" "snapshot/$file"
done
actual=$(cd snapshot && sha256sum "${files[@]}" | sha256sum)
[[ ${actual%% *} == 55ea875ddbab7e05ce80404a04a663f0cf4cf748377ab2972c6031a705f2a24c ]] || { echo 'not pristine v0.5.1 library sources' >&2; exit 1; }
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET
function build_driver {
    local tag=$1 dir=$2; shift 2
    cargo build --manifest-path "$dir/Cargo.toml" --offline --locked --release --lib --target-dir "$tmp/$tag" "$@"
    rustc --edition=2024 -O "$root/tools/differential.rs" --extern "rust_edlib=$tmp/$tag/release/librust_edlib.rlib" -o "$tmp/$tag/check"
}
build_driver baseline "$tmp/snapshot"
build_driver candidate "$root" "${features[@]}"
"$tmp/baseline/check" > "$tmp/expected"
if [[ $mode == native ]]; then
    "$tmp/candidate/check" > "$tmp/actual" 2> "$tmp/dispatch" || { tail -20 "$tmp/dispatch" >&2; exit 1; }
    # Require actual SIMD column updates and SIMD traceback (not a path score).
    for role in distance trace checkpoint; do
        grep -qm1 "^rust-edlib: executed avx512f $role " "$tmp/dispatch" || { echo "no SIMD $role observed" >&2; exit 1; }
    done
else
    "$tmp/candidate/check" > "$tmp/actual"
fi
diff -u "$tmp/expected" "$tmp/actual"
echo "v0.5.1 differential passed ($mode)"
