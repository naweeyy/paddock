#!/bin/sh
# Build Paddock.app (and the CLI) in release mode.
#
#   scripts/build-mac.sh          -> target/release/bundle/macos/Paddock.app
#   scripts/build-mac.sh --test   -> "Paddock test.app" (identifier dev.paddock.test),
#                                    which can run next to the installed app
#
# Nothing is installed: copy the .app to /Applications yourself.
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p paddock-cli
cd app
[ -d node_modules ] || npm ci
if [ "${1:-}" = "--test" ]; then
    npx tauri build --bundles app --config '{"identifier":"dev.paddock.test","productName":"Paddock test"}'
    APP="Paddock test.app"
else
    npx tauri build --bundles app
    APP="Paddock.app"
fi
cd ..
echo
echo "App: target/release/bundle/macos/$APP"
echo "CLI: target/release/paddock"
