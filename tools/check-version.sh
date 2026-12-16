#!/usr/bin/env bash
# All release workflows use this gate. Reading manifests without dependencies
# also works on the Rust library's MSRV with C and C++ compilers disabled.
set -euo pipefail

package_version() {
    cargo metadata --locked --no-deps --format-version 1 --manifest-path "$1" |
        jq -er --arg name "$2" '.packages[] | select(.name == $name) | .version'
}

version=$(package_version Cargo.toml rust-edlib)
for package in rust-edlib-py rust-edlib-c; do
    bindings=$(package_version "$package/Cargo.toml" "$package")
    if [[ "$bindings" != "$version" ]]; then
        echo "$package $bindings does not match rust-edlib $version" >&2
        exit 1
    fi
done
if [[ "$GITHUB_EVENT_NAME" == release || ( "$GITHUB_EVENT_NAME" == push && "$GITHUB_REF_TYPE" == tag ) ]]; then
    if [[ "$GITHUB_REF_NAME" != "v$version" || ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "Expected a stable release tagged v$version, got $GITHUB_REF_NAME" >&2
        exit 1
    fi
fi
echo "version=$version" >> "$GITHUB_OUTPUT"
