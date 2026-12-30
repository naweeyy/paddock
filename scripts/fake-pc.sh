#!/bin/sh
# A stand-in for the Windows PC on this Mac: an agent on 127.0.0.1 with two
# fake FiveM servers, to try the CLI and the app without the real PC.
#
#   scripts/fake-pc.sh [folder]        (default: $TMPDIR/paddock-fake-pc)
#
# Then, in another terminal, with a separate Mac-side configuration so the real
# pairing is left alone:
#
#   export PADDOCK_HOME="$TMPDIR/paddock-fake-pc/mac"
#   target/debug/paddock pair 127.0.0.1:47420     # the PIN is in this window
#   target/debug/paddock server list
#
# or start a test build of the app the same way (scripts/build-mac.sh --test):
#
#   PADDOCK_HOME="$TMPDIR/paddock-fake-pc/mac" \
#     "target/release/bundle/macos/Paddock test.app/Contents/MacOS/paddock-app"
set -eu

cd "$(dirname "$0")/.."
ROOT="${1:-${TMPDIR:-/tmp}/paddock-fake-pc}"
ROOT="${ROOT%/}"
PORT=47420
AGENT="target/debug/paddock-agent"

cargo build -q -p paddock-agent -p paddock-cli

# One fake FXServer per server: a script that prints like txAdmin and waits.
fake_server() { # <folder name> <id> <game port>
    base="$ROOT/servers/$1"
    data="$base/txData/default.base"
    mkdir -p "$base/server" "$data/resources/[local]/hello"
    cat > "$base/server/FXServer.exe" <<SH
#!/bin/sh
trap 'echo "[    txAdmin] stopping"; exit 0' TERM
echo "[    txAdmin] starting $1 (txAdmin port \${TXHOST_TXA_PORT:-40120})"
i=0
while :; do i=\$((i+1)); echo "[       hello] tick \$i"; sleep 5; done
SH
    chmod +x "$base/server/FXServer.exe"
    [ -f "$data/server.cfg" ] || printf 'endpoint_add_tcp "0.0.0.0:%s"\nensure hello\n' "$3" > "$data/server.cfg"
    [ -f "$data/resources/[local]/hello/fxmanifest.lua" ] ||
        printf "fx_version 'cerulean'\ngame 'gta5'\nserver_script 'server.lua'\n" > "$data/resources/[local]/hello/fxmanifest.lua"
    [ -f "$data/resources/[local]/hello/server.lua" ] ||
        printf "print('hello from %s')\n" "$1" > "$data/resources/[local]/hello/server.lua"
    if ! PADDOCK_AGENT_HOME="$ROOT/agent" "$AGENT" servers | grep -q "^  *$2 "; then
        PADDOCK_AGENT_HOME="$ROOT/agent" "$AGENT" add "$2" --name "$1" --data "$data" \
            --fxserver "$base/server/FXServer.exe" > /dev/null
    fi
}

if [ ! -f "$ROOT/agent/agent.toml" ]; then
    mkdir -p "$ROOT/servers"
    PADDOCK_AGENT_HOME="$ROOT/agent" "$AGENT" init --servers-dir "$ROOT/servers" --port "$PORT" > /dev/null
    # Local only, and not announced on the network.
    sed -i '' -e "s/^listen = .*/listen = \"127.0.0.1:$PORT\"/" -e 's/^mdns = .*/mdns = false/' \
        "$ROOT/agent/agent.toml"
fi
fake_server Sandbox sandbox 30120
fake_server Events events 30121

echo "Fake PC in $ROOT (Ctrl+C to stop)."
echo "Mac side: export PADDOCK_HOME=\"$ROOT/mac\"; target/debug/paddock pair 127.0.0.1:$PORT"
exec env PADDOCK_AGENT_HOME="$ROOT/agent" "$AGENT" serve
