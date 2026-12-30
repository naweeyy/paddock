#!/bin/sh
# Install or update Paddock on this Mac from the latest GitHub release:
#
#   curl -fsSL https://github.com/{{REPO}}/releases/latest/download/install-mac.sh | sh
#   curl -fsSL https://github.com/{{REPO}}/releases/latest/download/install-mac.sh | sh -s uninstall
#
# A download made by curl carries no quarantine flag, so macOS opens the app
# without the warning a browser download of an unsigned app gets.
set -eu

BASE="https://github.com/{{REPO}}/releases/latest/download"
if [ -w /Applications ]; then DIR=/Applications; else DIR="$HOME/Applications"; fi
APP="$DIR/Paddock.app"

quit_app() {
    osascript -e 'quit app id "dev.paddock.app"' > /dev/null 2>&1 || true
    i=0
    while pgrep -qx paddock-app && [ $i -lt 20 ]; do sleep 0.5; i=$((i + 1)); done
}

if [ "${1:-}" = uninstall ]; then
    quit_app
    rm -rf "/Applications/Paddock.app" "$HOME/Applications/Paddock.app"
    echo "Paddock désinstallé."
    echo "Réglages et appairage gardés dans ~/Library/Application Support/paddock (supprime ce dossier pour les effacer)."
    exit 0
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
echo "Téléchargement de Paddock…"
curl -fsSL "$BASE/paddock-macos.app.tar.gz" -o "$TMP/paddock.tar.gz"
tar -xzf "$TMP/paddock.tar.gz" -C "$TMP"
[ -d "$TMP/Paddock.app" ] || { echo "Archive inattendue : pas de Paddock.app" >&2; exit 1; }

quit_app
mkdir -p "$DIR"
rm -rf "$APP"
mv "$TMP/Paddock.app" "$APP"
echo "Paddock installé dans $DIR."
open "$APP"
