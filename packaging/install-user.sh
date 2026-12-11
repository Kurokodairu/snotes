#!/usr/bin/env bash
# Build SnoteS and install it for the current user only (no sudo).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
id=dev.snotes.SnoteS
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"

cd "$here/.."
cargo build --release --features gui

install -Dm755 target/release/snotes "$bin/snotes"
install -Dm644 "$here/$id.desktop" "$share/applications/$id.desktop"
# The desktop file says Exec=snotes; point it at the absolute path so it
# works even when ~/.local/bin is not on the launcher's PATH.
sed -i "s|^Exec=snotes|Exec=$bin/snotes|" "$share/applications/$id.desktop"
install -Dm644 "$here/$id.svg" "$share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "$here/$id-symbolic.svg" "$share/icons/hicolor/symbolic/apps/$id-symbolic.svg"

command -v update-desktop-database >/dev/null && update-desktop-database "$share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -f -t "$share/icons/hicolor" || true

echo "Installed: $bin/snotes"
echo "Installed: $share/applications/$id.desktop"
echo "Installed: icons under $share/icons/hicolor/{scalable,symbolic}/apps/"
echo "Remove again with packaging/uninstall-user.sh"
