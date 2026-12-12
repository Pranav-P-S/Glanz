#!/bin/sh
# Install (or remove) a Glanz release tarball.
#
#   tar xf glanz-<version>-<arch>-linux.tar.gz
#   cd glanz-<version>-<arch>-linux
#   sudo ./install.sh              # installs under /usr/local
#   sudo ./install.sh --uninstall  # removes it again
#
# Set PREFIX to install elsewhere (e.g. PREFIX=/usr). DESTDIR stages the files without touching the
# running system (used by CI).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
PREFIX=${PREFIX:-/usr/local}
DESTDIR=${DESTDIR:-}
APP_ID=io.github.Pranav_P_S.Glanz
POLICY=io.github.pranav-p-s.glanz.policy

bindir=$PREFIX/bin
datadir=$PREFIX/share
helper=$PREFIX/libexec/glanz/glanz-helper
# polkit only reads policies from /usr/share, and systemd units for local installs go in /etc.
policydir=/usr/share/polkit-1/actions
if [ "$PREFIX" = /usr ]; then unitdir=/usr/lib/systemd/system; else unitdir=/etc/systemd/system; fi

say() { printf '%s\n' "$*"; }

if [ -z "$DESTDIR" ] && [ "$(id -u)" -ne 0 ]; then
    say "Please run as root: sudo $0 $*"
    exit 1
fi

live() { [ -z "$DESTDIR" ] && command -v systemctl >/dev/null 2>&1; }

if [ "${1:-}" = "--uninstall" ]; then
    live && systemctl disable glanz-restore.service >/dev/null 2>&1 || true
    rm -f "$DESTDIR$bindir/glanz" "$DESTDIR$helper" \
        "$DESTDIR$policydir/$POLICY" "$DESTDIR$unitdir/glanz-restore.service" \
        "$DESTDIR$datadir/applications/$APP_ID.desktop" \
        "$DESTDIR$datadir/metainfo/$APP_ID.metainfo.xml" \
        "$DESTDIR$datadir/icons/hicolor/scalable/apps/$APP_ID.svg"
    rmdir "$DESTDIR$PREFIX/libexec/glanz" 2>/dev/null || true
    live && systemctl daemon-reload || true
    say "Glanz removed. Saved charge settings stay in /etc/glanz (delete that folder to forget them)."
    exit 0
fi

src=$here/usr
[ -x "$src/bin/glanz" ] || { say "Run this script from the extracted release folder."; exit 1; }

install -Dm755 "$src/bin/glanz" "$DESTDIR$bindir/glanz"
install -Dm755 "$src/libexec/glanz/glanz-helper" "$DESTDIR$helper"
install -d "$DESTDIR$policydir" "$DESTDIR$unitdir"
# The policy and the unit name the helper by absolute path: point them at this install.
sed "s#/usr/libexec/glanz/glanz-helper#$helper#" "$src/share/polkit-1/actions/$POLICY" \
    > "$DESTDIR$policydir/$POLICY"
sed "s#/usr/libexec/glanz/glanz-helper#$helper#" "$src/lib/systemd/system/glanz-restore.service" \
    > "$DESTDIR$unitdir/glanz-restore.service"
chmod 644 "$DESTDIR$policydir/$POLICY" "$DESTDIR$unitdir/glanz-restore.service"
install -Dm644 "$src/share/applications/$APP_ID.desktop" "$DESTDIR$datadir/applications/$APP_ID.desktop"
install -Dm644 "$src/share/metainfo/$APP_ID.metainfo.xml" "$DESTDIR$datadir/metainfo/$APP_ID.metainfo.xml"
install -Dm644 "$src/share/icons/hicolor/scalable/apps/$APP_ID.svg" \
    "$DESTDIR$datadir/icons/hicolor/scalable/apps/$APP_ID.svg"

if live; then
    systemctl daemon-reload || true
    systemctl enable glanz-restore.service >/dev/null 2>&1 || true
    gtk-update-icon-cache -q -t "$datadir/icons/hicolor" 2>/dev/null || true
fi

say "Glanz installed to $PREFIX. Start it from your app menu or run: glanz"
