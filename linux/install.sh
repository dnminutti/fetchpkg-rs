#!/bin/sh
# Installs FetchPkg for the current user, without root. "./install.sh --uninstall" removes it.
set -eu
cd "$(dirname "$0")"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/fetchpkg-gui.desktop"
icon="$data/icons/hicolor/scalable/apps/fetchpkg-gui.svg"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin/fetchpkg-gui" "$desktop" "$icon"
    echo "Removed. Settings remain in ${XDG_CONFIG_HOME:-$HOME/.config}/fetchpkg-gui."
    exit 0
fi

if [ -x dist/fetchpkg-gui ]; then
    binary=dist/fetchpkg-gui
else
    cargo build --release
    binary=target/release/fetchpkg-gui
fi
install -Dm755 "$binary" "$bin/fetchpkg-gui"
install -Dm644 packaging/fetchpkg-gui.svg "$icon"
mkdir -p "$(dirname "$desktop")"
# Menus do not always have ~/.local/bin in their PATH.
sed "s|^Exec=.*|Exec=\"$bin/fetchpkg-gui\" %U|" packaging/fetchpkg-gui.desktop > "$desktop"
echo "Installed $bin/fetchpkg-gui"
