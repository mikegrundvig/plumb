#!/bin/bash
# Build the release archives that can be built here: Linux x86_64 and
# Windows x86_64 (cross, with mingw). macOS comes from CI
# (.github/workflows/release.yml, once this is its own repository).
#   tools/release.sh        archives and their sha256 sums in target/dist/
# Each archive holds the one binary (the Python half is inside it), the
# README and the licence. Nothing is uploaded.
set -e
here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"
version="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')"
dist="target/dist"
mkdir -p "$dist"
cargo test --release --quiet
cargo build --release --features mcp
cargo build --release --features mcp --target x86_64-pc-windows-gnu
pack() {   # name, binary, format
    local stage="$dist/$1"
    mkdir -p "$stage"
    cp "$2" README.md LICENSE "$stage"/
    if [ "$3" = zip ]; then
        (cd "$dist" && rm -f "$1.zip" && zip -qr "$1.zip" "$1")
    else
        tar -C "$dist" -czf "$dist/$1.tar.gz" "$1"
    fi
}
pack "plumb-$version-x86_64-linux" target/release/plumb tar
pack "plumb-$version-x86_64-windows" target/x86_64-pc-windows-gnu/release/plumb.exe zip
(cd "$dist" && sha256sum plumb-"$version"-*.tar.gz plumb-"$version"-*.zip > "plumb-$version.sha256")
ls -la "$dist"/plumb-"$version"*
