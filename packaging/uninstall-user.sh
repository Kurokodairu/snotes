#!/usr/bin/env bash
# Remove what install-user.sh installed. Notes in the library are not touched.
set -euo pipefail
id=dev.snotes.SnoteS
share="${XDG_DATA_HOME:-$HOME/.local/share}"

rm -fv "$HOME/.local/bin/snotes" \
  "$share/applications/$id.desktop" \
  "$share/icons/hicolor/scalable/apps/$id.svg" \
  "$share/icons/hicolor/symbolic/apps/$id-symbolic.svg"

command -v update-desktop-database >/dev/null && update-desktop-database "$share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -f -t "$share/icons/hicolor" || true
echo "Uninstalled. Your notes (\$SNOTES_ROOT or ~/Documents/SnoteS) were left alone."
