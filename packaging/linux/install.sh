#!/bin/sh
# Installs PhotoMagic for you alone, in ~/.local. No password needed.
#
#   ./install.sh                             install, or update an older version
#   ./install.sh --remove                    uninstall
#   sudo PREFIX=/usr/local ./install.sh      for everyone on this computer
#
# Your library and edits are kept elsewhere, and stay in all of these cases.
set -eu
cd "$(dirname "$0")"
to=${PREFIX:-"${HOME:?}/.local"}

case "${1:-}" in
"") ;;
--remove)
    # Only the files that this package brings, by name.
    find bin share -type f | while IFS= read -r file; do rm -f "${to:?}/${file:?}"; done
    rmdir "${to:?}/share/doc/photomagic" 2>/dev/null || true
    echo "PhotoMagic is gone. Your library is still in ${XDG_DATA_HOME:-$HOME/.local/share}/PhotoMagic."
    exit
    ;;
*)
    echo "Use it alone, or with --remove." >&2
    exit 1
    ;;
esac

find share -type f | while IFS= read -r file; do install -D -m 644 "$file" "$to/$file"; done
install -D -m 755 bin/photomagic "$to/bin/photomagic"
# With its whole path, as not every system looks for programs in ~/.local/bin.
sed "s|^Exec=photomagic|Exec=\"$to/bin/photomagic\"|" share/applications/photomagic.desktop \
    >"$to/share/applications/photomagic.desktop"
if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t "$to/share/icons/hicolor" 2>/dev/null || true
fi

missing=$(ldd "$to/bin/photomagic" | grep "not found" || true)
if [ -n "$missing" ]; then
    echo "PhotoMagic is installed, but these libraries are missing on this computer:"
    echo "$missing"
    exit 1
fi
echo "PhotoMagic is installed: $to/bin/photomagic"
