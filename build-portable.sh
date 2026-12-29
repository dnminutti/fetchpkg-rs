#!/bin/sh
# Builds dist/fetchpkg-gui for any glibc distribution (2.17 or newer).
# Needs Rust, plus Zig and cargo-zigbuild: pip install ziglang cargo-zigbuild
set -eu
cd "$(dirname "$0")"
arch=${1:-x86_64}
cargo zigbuild --release --target "$arch-unknown-linux-gnu.2.17"
mkdir -p dist
cp "target/$arch-unknown-linux-gnu/release/fetchpkg-gui" dist/
echo "Built dist/fetchpkg-gui"
