#!/usr/bin/env bash
# friend_pack_linux.sh: the Linux friend package (HOSTING.md "What a friend needs"): a tar.gz with the client, a
# launcher script, a menu entry installer, the DeCombat logo and a README, preset to one server. Nothing of the game
# (ROM) and nothing of this machine (database, captures, paths) goes in. The Linux sibling of friend_pack_mac.sh,
# first written and run on Linux (X11, Vulkan) on 2026-12-05.
#
#   tools/friend_pack_linux.sh --server HOST[:PORT] [--fingerprint SHA256] [--bin-dir DIR] [--out DIR] [--name NAME]
#
# --server      the lobby's address the launcher connects to (port 10000 without one)
# --fingerprint the lobby's certificate fingerprint (dc-lobby-server tls --db ...; the launcher pins it, CLI-1471);
#               without it the client trusts the server at the first login and remembers it
# --bin-dir DIR the folder holding dc-client (and dc-botclient, optional); default target/release
# --out DIR     where the tar.gz goes (default out_friend/, ignored by git)
# --name NAME   the package's base name (default DeCombat-linux-x86_64-<commit>)
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
SERVER=""; FP=""; BIN="$HERE/target/release"; OUT="$HERE/out_friend"; NAME=""
while [ $# -gt 0 ]; do
  case "$1" in
    --server) SERVER=$2; shift 2 ;;
    --fingerprint) FP=$2; shift 2 ;;
    --bin-dir) BIN=$2; shift 2 ;;
    --out) OUT=$2; shift 2 ;;
    --name) NAME=$2; shift 2 ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "unknown option: $1 (see --help)" >&2; exit 2 ;;
  esac
done
[ -n "$SERVER" ] || { echo "--server is required (--help)" >&2; exit 2; }
case "$SERVER" in *:*) ;; *) SERVER="$SERVER:10000" ;; esac
COMMIT=$(git -C "$HERE" rev-parse --short HEAD 2>/dev/null || echo unknown)
[ -n "$NAME" ] || NAME="DeCombat-linux-x86_64-$COMMIT"
[ -x "$BIN/dc-client" ] || { echo "no client in $BIN: cargo build --release -p dc-client first" >&2; exit 2; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
STAGE="$TMP/$NAME"
mkdir -p "$STAGE/bin"
install -m 0755 "$BIN/dc-client" "$STAGE/bin/dc-client"
cp "$HERE/assets/icon/decombat_logo_small.png" "$STAGE/decombat.png"
HOST="${SERVER%:*}"

# ---- DeCombat: the launcher. The 2009 client folder sits next to it, or is picked once and remembered.
cat > "$STAGE/DeCombat" <<LAUNCH
#!/usr/bin/env bash
# DeCombat launcher. The 2009 Combat Arms client folder (Engine.exe + Game/) goes next to this file, or is picked
# at the first start. Logs: \${XDG_STATE_HOME:-~/.local/state}/decombat.
SERVER="$SERVER"
FP="$FP"
BASE="\$(cd "\$(dirname "\$(readlink -f "\$0")")" && pwd)"
CFG="\${XDG_CONFIG_HOME:-\$HOME/.config}/decombat"
LOGS="\${XDG_STATE_HOME:-\$HOME/.local/state}/decombat"
mkdir -p "\$CFG" "\$LOGS"
say() {
  if command -v zenity >/dev/null; then zenity --error --title DeCombat --text "\$1" 2>/dev/null
  elif command -v kdialog >/dev/null; then kdialog --title DeCombat --error "\$1" 2>/dev/null
  else echo "DeCombat: \$1" >&2; fi
}
ask() {  # \$1 prompt; prints the answer
  if command -v zenity >/dev/null; then zenity --entry --title DeCombat --text "\$1" 2>/dev/null
  elif command -v kdialog >/dev/null; then kdialog --title DeCombat --inputbox "\$1" 2>/dev/null
  else read -r -p "\$1 " a && printf '%s' "\$a"; fi
}
pick_dir() {
  if command -v zenity >/dev/null; then zenity --file-selection --directory --title "\$1" 2>/dev/null
  elif command -v kdialog >/dev/null; then kdialog --title DeCombat --getexistingdirectory "\$HOME" 2>/dev/null
  else read -r -p "\$1: " a && printf '%s' "\$a"; fi
}
is_rom() { [ -d "\$1/Game" ] && { [ -f "\$1/Engine.exe" ] || [ -f "\$1/Game/CShell.dll" ]; }; }
ROM=""
if [ -f "\$CFG/rom-path.txt" ]; then r="\$(head -n 1 "\$CFG/rom-path.txt")"; is_rom "\$r" && ROM="\$r"; fi
if [ -z "\$ROM" ]; then
  for d in "\$BASE"/*/ "\$BASE"/*/*/; do
    [ -d "\$d" ] || continue
    if is_rom "\${d%/}"; then ROM="\${d%/}"; break; fi
  done
fi
if [ -z "\$ROM" ]; then
  picked="\$(pick_dir "Pick your Combat Arms folder (the one with Engine.exe and a Game folder)")"
  picked="\${picked%/}"
  [ -n "\$picked" ] || exit 2
  if ! is_rom "\$picked"; then
    say "That folder has no Game folder with the game archives inside. Pick the 2009 Combat Arms client folder itself (it holds Engine.exe and Game)."
    exit 2
  fi
  ROM="\$picked"
fi
printf '%s\\n' "\$ROM" > "\$CFG/rom-path.txt"
NAME="\$(cat "\$CFG/launcher-name.txt" 2>/dev/null | tr -d '\\r\\n')"
if [ -z "\$NAME" ]; then
  NAME="\$(ask "Your DeCombat account name (the one you registered):" | tr -d '\\r\\n')"
  [ -n "\$NAME" ] || exit 2
  printf '%s\\n' "\$NAME" > "\$CFG/launcher-name.txt"
fi
PIN=(); [ -z "\$FP" ] || PIN=(--server-fingerprint "\$FP")
# the client's working folder is the log folder: its crash-report folder lands there
cd "\$LOGS" || exit 2
[ -f dc-client.out ] && mv -f dc-client.out dc-client.prev.out
"\$BASE/bin/dc-client" --menu lobby --lobby "\$SERVER" --name "\$NAME" --rom "\$ROM" "\${PIN[@]+"\${PIN[@]}"}" \\
  --net-log "\$LOGS/dc-client.net.jsonl" "\$@" > "\$LOGS/dc-client.out" 2>&1
rc=\$?
[ \$rc -eq 0 ] || say "DeCombat ended with an error (code \$rc). The log is \$LOGS/dc-client.out; send it to the host."
exit \$rc
LAUNCH
chmod 0755 "$STAGE/DeCombat"

# ---- install-menu-entry.sh: a menu entry with the logo; StartupWMClass ties the game's window to it
cat > "$STAGE/install-menu-entry.sh" <<'MENU'
#!/usr/bin/env bash
# Adds DeCombat to the desktop's application menu (this user only). Run it again after moving the folder.
set -eu
BASE="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APPS"
cat > "$APPS/decombat.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=DeCombat
Comment=Combat Arms 2009, played on your own client folder
Exec="$BASE/DeCombat"
Icon=$BASE/decombat.png
Terminal=false
Categories=Game;
StartupWMClass=dc-client
EOF
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" 2>/dev/null || true
echo "DeCombat is in the application menu ($APPS/decombat.desktop)."
MENU
chmod 0755 "$STAGE/install-menu-entry.sh"

FPLINE="The launcher pins the server's certificate fingerprint ($FP): a changed server identity is refused."
[ -n "$FP" ] || FPLINE="The game trusts the server's certificate at your first login and remembers it; a changed server identity is refused later."
cat > "$STAGE/README.md" <<README
# DeCombat for Linux: play on $HOST

1. Register at https://$HOST:18080/register (your name, a password you use nowhere else; if the page asks for an
   invite code, the server's host gives you one). The browser warns about the server's own certificate: continue,
   that is expected.
2. Unpack this. DeCombat runs on your own copy of the original Combat Arms EU client files (2009). We don't provide
   them or link to them. Put the folder of your existing install (the one with Engine.exe and a Game folder) next to
   the \`DeCombat\` file, or pick it when the launcher asks. Nothing of the game is included and your folder is
   never changed.
3. Run \`./DeCombat\` (or double-click it). \`./install-menu-entry.sh\` once adds it to the application menu with its
   logo. The first start asks for your account name (kept in ~/.config/decombat/launcher-name.txt; delete it to be
   asked again). The game opens full screen on the login screen with the name filled in: type your password, Enter.
   Alt+Enter switches to a window; in a match Escape frees the mouse and Escape again leaves.

You need a Vulkan driver (Mesa or your GPU vendor's) and ALSA or PipeWire / PulseAudio sound. Linux is new for
DeCombat: on X11 the mouse is held inside the window rather than locked in place.

$FPLINE

## Check your download

Every release has a \`SHA256SUMS\` file on the release page (https://github.com/argallo/DeCombat/releases):
\`sha256sum $NAME.tar.gz\` and compare the hash with the line for this file in \`SHA256SUMS\`.

## Beta: feedback and resets

This is a beta: accounts and progress may be reset before the full launch.

- Discord: https://discord.gg/hNWcXpTST
- Mail: contact@decombat.com
- In the game: the **Report a Bug** form in the menu, or type \`/report\` in the chat.

Logs for the host: ~/.local/state/decombat (no password in them). Client build $COMMIT, x86_64, glibc 2.35 or later.
README

# BOT-102: the local bots, when the bot client is built next to the client
if [ -x "$BIN/dc-botclient" ]; then
  install -m 0755 "$BIN/dc-botclient" "$STAGE/bin/dc-botclient"
  cat > "$STAGE/bots.sh" <<BOTS
#!/usr/bin/env bash
# Local bots that play with you on $HOST. Usage: ./bots.sh [count] [your nick], ./bots.sh stop | list.
# Anything after those goes to dc-botclient swarm (docs/BOTS.md). Ctrl-C ends them.
BASE="\$(cd "\$(dirname "\$(readlink -f "\$0")")" && pwd)"
BOT="\$BASE/bin/dc-botclient"
case "\${1:-}" in stop|list) exec "\$BOT" swarm "\$1" ;; esac
is_rom() { [ -d "\$1/Game" ] && { [ -f "\$1/Engine.exe" ] || [ -f "\$1/Game/CShell.dll" ]; }; }
ROM=""
SAVED="\${XDG_CONFIG_HOME:-\$HOME/.config}/decombat/rom-path.txt"
if [ -f "\$SAVED" ]; then r="\$(head -n 1 "\$SAVED")"; if is_rom "\$r"; then ROM="\$r"; fi; fi
if [ -z "\$ROM" ]; then
  for d in "\$BASE"/*/; do if is_rom "\${d%/}"; then ROM="\${d%/}"; break; fi; done
fi
if [ -z "\$ROM" ]; then echo "Start ./DeCombat once (it remembers your Combat Arms folder), then start this again."; exit 2; fi
COUNT="\${1:-3}"; [ \$# -gt 0 ] && shift
FOLLOW=(); if [ \$# -gt 0 ]; then FOLLOW=(--follow "\$1"); shift; fi
[ -n "$FP" ] && export DC_SERVER_FINGERPRINT="$FP"
exec "\$BOT" swarm --server "$SERVER" --rom "\$ROM" --count "\$COUNT" "\${FOLLOW[@]+"\${FOLLOW[@]}"}" "\$@"
BOTS
  chmod 0755 "$STAGE/bots.sh"
  cat >> "$STAGE/README.md" <<README

## Bots

\`./bots.sh 3 YourNick\` starts three bots on your PC that sit in whatever room you sit in on $HOST; \`./bots.sh stop\`
ends them (at most 7, Ctrl-C works too). They earn nothing, you are paid as usual. More in docs/BOTS.md of the source.
README
fi

mkdir -p "$OUT"
TGZ="$OUT/$NAME.tar.gz"
rm -f "$TGZ"
tar -C "$TMP" --owner=0 --group=0 -czf "$TGZ" "$NAME"
echo "wrote $TGZ ($(du -h "$TGZ" | cut -f1)); server $SERVER; pin: ${FP:-none (trust on first use)}"
