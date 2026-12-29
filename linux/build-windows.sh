#!/bin/sh
# Builds dist/fetchpkg-gui-windows-x64.zip from Linux.
# Needs MinGW-w64, Python 3 and: rustup target add x86_64-pc-windows-gnu
# On Windows itself, "cargo build --release" is enough.
set -eu
cd "$(dirname "$0")"
target=x86_64-pc-windows-gnu
out=${CARGO_TARGET_DIR:-target}/$target/release
folder=dist/fetchpkg-gui-windows-x64
cargo build --release --target "$target"
# MinGW cannot link Microsoft's static WebView2 loader, so the program needs this DLL beside it.
loader=$(find "$out" -path '*/x64/WebView2Loader.dll' -print -quit)
mkdir -p "$folder"
cp "$out/fetchpkg-gui.exe" "$loader" "$folder/"
cp ../LICENSE "$folder/LICENSE.txt"
rm -f "$folder.zip"
(cd dist && python3 -m zipfile -c fetchpkg-gui-windows-x64.zip fetchpkg-gui-windows-x64)
echo "Built $folder.zip"
