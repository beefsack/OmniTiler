#!/usr/bin/env bash
set -euo pipefail

# Focused hermetic checks for the GNOME autostart staging and the
# marked-install restage in scripts/dev-gnome.sh: ordinary --live
# stages a marked install with no autostart entry and never builds
# the planner; only --live --shortcut-recovery-autostart stages a
# collision-safe, ownership-tagged entry pointing at the
# worktree-built planner binary, the flag is refused with every other
# mode (including --live-restage, which only replaces the extension
# install), --live-remove-autostart (unconditional) removes only that
# tagged regular file, and --nested/--devkit never touch the autostart
# area.
# --live stays non-overwriting; --live-restage replaces only a
# non-symlink install this script staged and marked (exact marker
# content, top-level metadata UUID parsed with jq, no symlink in the
# gnome-shell/extensions path under the XDG data root), never
# blessing an unmarked legacy install, never traversing a symlink,
# using no-clobber renames, preserving the previous install (in a
# reported backup) when a restore cannot happen, and never
# commanding the running Shell.
# All tools that would launch a Shell, build the real bundle or
# run the planner are faked; the planner binary created by the fake
# cargo build is never executed by the live path and exits immediately
# when the nested path spawns it.
# The foreground cases at the end (bare/verbose/trace) additionally fake
# busctl, gsettings and journalctl, run a fake Shell and the fake broker
# as real private children, and signal the script under test.
REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
AUTOSTART_NAME=omnitiler-gnome-shortcuts-recover.desktop
OWNER_TAG='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh --live'
SETTINGS_NAME=com.omnitiler.Settings.desktop
SETTINGS_OWNER_TAG='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh'
UUID=omnitiler@omnitiler.com
export UUID
INSTALL_OWNER='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh'
INSTALL_OWNER_FILE=.omnitiler-staged-owner
WORK="$(mktemp -d)"
PASS=0

cleanup() {
  if [[ -n "${FG_SCRIPT_PID:-}" ]]; then kill "$FG_SCRIPT_PID" 2>/dev/null || true; wait "$FG_SCRIPT_PID" 2>/dev/null || true; fi
  if [[ -n "${FG_SHELL_PID:-}" ]]; then kill "$FG_SHELL_PID" 2>/dev/null || true; wait "$FG_SHELL_PID" 2>/dev/null || true; fi
  rm -rf -- "$WORK"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}

ok() {
  PASS=$((PASS + 1))
  printf 'ok %d - %s\n' "$PASS" "$1"
}

assert_contains() {
  grep -Fq -- "$2" "$1" || fail "expected $1 to contain: $2"
}

assert_not_contains() {
  if grep -Fxq -- "$2" "$1"; then
    fail "expected $1 not to contain: $2"
  fi
}

assert_file_line() {
  [[ -f "$1" && ! -L "$1" ]] || fail "expected a regular non-symlink file: $1"
  grep -Fxq -- "$2" "$1" || fail "expected $1 to contain exact line: $2"
}

FAKE_BIN="$WORK/bin"
FAKE_TARGET="$WORK/target"
mkdir -p -- "$FAKE_BIN" "$FAKE_TARGET" "$WORK/home"
export DEV_GNOME_TEST_BROKER_FIFO="$WORK/broker-fifo"
mkfifo -- "$DEV_GNOME_TEST_BROKER_FIFO"

cat > "$FAKE_BIN/gnome-shell" <<'EOF'
#!/usr/bin/env bash
case "${1:-}" in
  --version) printf 'GNOME Shell 51.1\n' ;;
  --help) printf '%s\n' 'Usage:' '  --nested   run a nested instance' '  --devkit   run a devkit instance' ;;
  *) if [[ -n "${DEV_GNOME_TEST_SHELL_ENV_LOG:-}" ]]; then
       printf 'owned=%s\n' "${OMNITILER_DEV_OWNED_MODE:-unset}" >> "$DEV_GNOME_TEST_SHELL_ENV_LOG"
       printf 'backend=%s config=%s data=%s bus=%s\n' "${GSETTINGS_BACKEND:-}" "${XDG_CONFIG_HOME:-}" "${XDG_DATA_HOME:-}" "${DBUS_SESSION_BUS_ADDRESS:-}" >> "$DEV_GNOME_TEST_SHELL_ENV_LOG"
       settings_desktop="${XDG_DATA_HOME:-}/applications/com.omnitiler.Settings.desktop"
       printf 'settings-desktop=%s\n' "$settings_desktop" >> "$DEV_GNOME_TEST_SHELL_ENV_LOG"
       if [[ -f "$settings_desktop" ]]; then grep '^Exec=' -- "$settings_desktop" >> "$DEV_GNOME_TEST_SHELL_ENV_LOG"; grep -Fxq -- 'X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh' "$settings_desktop" && printf 'settings-owned=1\n' >> "$DEV_GNOME_TEST_SHELL_ENV_LOG"; fi
     fi ;;
esac
EOF
cat > "$FAKE_BIN/gnome-extensions" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DEV_GNOME_TEST_EXTENSIONS_LOG:-/dev/null}"
state="${DEV_GNOME_TEST_STATE:-}"; uuid="${UUID:-omnitiler@omnitiler.com}"
enabled_file="$state/gsettings/org.gnome.shell__enabled-extensions"
case "${1:-}" in
  list) if [[ -n "${DEV_GNOME_TEST_EXTENSIONS_LIST:-}" ]]; then printf '%s\n' "$DEV_GNOME_TEST_EXTENSIONS_LIST"; elif [[ -n "$state" ]]; then printf '%s\n' "$uuid"; fi ;;
  info) printf '  UUID: %s\n  Path: %s\n  State: %s\n' "$uuid" "${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$uuid" "$([[ -f "$enabled_file" ]] && grep -Fq -- "$uuid" "$enabled_file" 2>/dev/null && echo ACTIVE || echo INACTIVE)" ;;
  enable) [[ -n "$state" ]] && { mkdir -p -- "$(dirname -- "$enabled_file")"; printf "['%s']\n" "$uuid" > "$enabled_file"; } ;;
  disable) [[ -n "$state" ]] && { mkdir -p -- "$(dirname -- "$enabled_file")"; printf '[]\n' > "$enabled_file"; printf 'gnome-extensions disable\n' >> "$state/order.log"; } ;;
esac
exit 0
EOF
cat > "$FAKE_BIN/npm" <<'EOF'
#!/usr/bin/env bash
if [[ -n "${DEV_GNOME_TEST_BUNDLE_FAIL:-}" ]]; then
  printf 'fake bundle build failure\n' >&2
  exit 7
fi
bundle_content='fake extension bundle'
[[ -n "${DEV_GNOME_TEST_BUNDLE_VERSION:-}" ]] && bundle_content="fake extension bundle v${DEV_GNOME_TEST_BUNDLE_VERSION}"
[[ -n "${DEV_GNOME_TEST_BUNDLE_SCOPE:-}" ]] && bundle_content="$bundle_content scope=${OMNITILER_SCOPE_CLASS:-}"
printf '%s\n' "$bundle_content" > "$OMNITILER_GNOME_BUNDLE"
# Race simulation: the bundle build runs after the live preflight, so
# DEV_GNOME_TEST_RACE creates the autostart destination here, between
# preflight and the staging link.
race_dest="$XDG_CONFIG_HOME/autostart/omnitiler-gnome-shortcuts-recover.desktop"
case "${DEV_GNOME_TEST_RACE:-}" in
  dir) mkdir -p -- "$race_dest" ;;
  symlink-dir)
    mkdir -p -- "$XDG_CONFIG_HOME/race-target" "$(dirname -- "$race_dest")"
    ln -s -- "$XDG_CONFIG_HOME/race-target" "$race_dest"
    ;;
esac
EOF
cat > "$FAKE_BIN/glib-compile-schemas" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
cat > "$FAKE_BIN/cargo" <<'EOF'
#!/usr/bin/env bash
case "${1:-}" in
  build)
    [[ -n "${DEV_GNOME_TEST_CARGO_LOG:-}" ]] && printf '%s\n' "$*" >> "$DEV_GNOME_TEST_CARGO_LOG"
    mkdir -p -- "__FAKE_TARGET__/debug"
    cat > "__FAKE_TARGET__/debug/omnitiler-settings" <<'SETTINGS_EOF'
#!/usr/bin/env bash
log="${DEV_GNOME_TEST_SETTINGS_LOG:-/dev/null}"
{ printf 'argv0=%s\n' "$0"; for a in "$@"; do printf 'arg=[%s]\n' "$a"; done; printf 'PATH=%s\n' "$PATH"; printf 'LD_LIBRARY_PATH=%s\n' "${LD_LIBRARY_PATH:-}"; } >> "$log"
SETTINGS_EOF
    chmod +x "__FAKE_TARGET__/debug/omnitiler-settings"
    if [[ -n "${DEV_GNOME_TEST_STATE:-}" ]]; then
      cat > "__FAKE_TARGET__/debug/omnitiler" <<'BROKER_EOF'
#!/usr/bin/env bash
state="$DEV_GNOME_TEST_STATE"
if [[ "${1:-}" == gnome-shortcuts-recover ]]; then
  printf 'shortcuts-recover\n' >> "$state/order.log"; [[ ! -f "$state/recover-fail" ]]; exit
fi
printf 'broker-start pid=%s args=%s trace=%s scope=%s\n' "$$" "$*" "${OMNITILER_TRACE:-}" "${OMNITILER_SCOPE_CLASS:-}" >> "$state/broker.log"
printf '%s\n' "$$" > "$state/broker.pid"; printf 'broker-started\n' >> "$state/order.log"
trap 'printf "broker-term\n" >> "$state/order.log"; exit 0' TERM INT
printf 'fake broker stdout line\n'; printf 'fake broker stderr line\n' >&2
mkdir -p -- "${XDG_STATE_HOME:-$state}/omnitiler/logs" && printf 'fake broker stdout line\nfake broker stderr line\n' > "${XDG_STATE_HOME:-$state}/omnitiler/logs/broker.log"
if [[ -f "$state/broker-flood" ]]; then for ((i=1;i<=3000;i++)); do printf 'flood-line-%04d xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n' "$i"; done; fi
if [[ -f "$state/broker-die" ]]; then sleep 2; printf 'broker-dying\n' >> "$state/broker.log"; exit 3; fi
while :; do sleep 0.2; done
BROKER_EOF
    else
      printf '%s\n' '#!/usr/bin/env bash' 'exec 9<>"$DEV_GNOME_TEST_BROKER_FIFO"' 'read -r -u 9' > "__FAKE_TARGET__/debug/omnitiler"
    fi
    [[ -n "${DEV_GNOME_TEST_RUST_VERSION:-}" ]] && printf '# rust version\n' >> "__FAKE_TARGET__/debug/omnitiler"
    chmod +x "__FAKE_TARGET__/debug/omnitiler"
    ;;
  metadata)
    printf '{"target_directory":"__FAKE_TARGET__"}\n'
    ;;
  *) printf 'fake cargo: unexpected arguments: %s\n' "$*" >&2; exit 1 ;;
esac
EOF
sed -i "s|__FAKE_TARGET__|$FAKE_TARGET|g" "$FAKE_BIN/cargo"
REAL_JQ="$(type -a jq 2>/dev/null | sed -n 's|.* is \(/[^ ]*\).*|\1|p' | head -n 1)"
REAL_MV="$(type -a mv 2>/dev/null | sed -n 's|.* is \(/[^ ]*\).*|\1|p' | head -n 1)"
REAL_CP="$(type -a cp 2>/dev/null | sed -n 's|.* is \(/[^ ]*\).*|\1|p' | head -n 1)"
REAL_RM="$(type -P rm)"
REAL_CMP="$(type -P cmp)"
[[ -n "$REAL_JQ" && -n "$REAL_CMP" ]] || fail 'test harness needs real jq and cmp on the host PATH'
cat > "$FAKE_BIN/rm" <<'EOF'
#!/usr/bin/env bash
if [[ -n "${DEV_GNOME_TEST_BACKUP_REMOVE_FAIL:-}" && "${*: -1}" == */.omnitiler-restage-old.* ]]; then
  exit 1
fi
exec "__REAL_RM__" "$@"
EOF
sed -i "s|__REAL_RM__|$REAL_RM|g" "$FAKE_BIN/rm"
cat > "$FAKE_BIN/jq" <<'EOF'
#!/usr/bin/env bash
if [[ -n "${DEV_GNOME_TEST_JQ_FAIL:-}" ]]; then
  printf 'fake jq parse failure\n' >&2
  exit 3
fi
if [[ "$*" == *"target_directory"* ]]; then
  sed -n 's/.*"target_directory"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p'
  exit 0
fi
exec "__REAL_JQ__" "$@"
EOF
sed -i "s|__REAL_JQ__|$REAL_JQ|g" "$FAKE_BIN/jq"
cat > "$FAKE_BIN/mv" <<'EOF'
#!/usr/bin/env bash
# Test-only race injection between the two restage renames: after the
# previous install has been moved aside, DEV_GNOME_TEST_MV_RACE=foreign
# creates a foreign directory at the install path. The target
# directory follows XDG_DATA_HOME into the temp case root. The second
# restage rename (staged bundle -> install) is recognised by its
# -Tn flags, a restage-new source and a .../extensions/<uuid>
# destination basename.
if [[ "${DEV_GNOME_TEST_MV_RACE:-}" == @(foreign|backup) && ! -e "$DEV_GNOME_TEST_MV_RACE_MARKER" ]]; then
  case " $* " in
    *" -Tn "*) ;;
    *) exec __REAL_MV__ "$@" ;;
  esac
  prev=
  for arg in "$@"; do
    if [[ "$prev" == -- && "$arg" == *".omnitiler-restage-new."* ]]; then
      root="$(dirname -- "$arg")"
      : > "$DEV_GNOME_TEST_MV_RACE_MARKER"
      if [[ "$DEV_GNOME_TEST_MV_RACE" == backup ]]; then
        for previous in "$root"/.omnitiler-restage-old.*/previous; do
          "__REAL_MV__" -T -- "$previous" "$previous.saved"
          mkdir -- "$previous"
          printf 'foreign sentinel\n' > "$previous/foreign.txt"
        done
        exit 1
      fi
      mkdir -p -- "$root/$UUID"
      printf 'foreign sentinel\n' > "$root/$UUID/foreign.txt"
    fi
    prev="$arg"
  done
fi
exec __REAL_MV__ "$@"
EOF
cat > "$FAKE_BIN/cp" <<'EOF'
#!/usr/bin/env bash
# DEV_GNOME_TEST_CP_RACE=ancestor: swap the gnome-shell ancestor for
# a symlink to a foreign tree during the staging copy, after the
# staging directory exists.
if [[ "${DEV_GNOME_TEST_CP_RACE:-}" == ancestor && ! -e "$DEV_GNOME_TEST_CP_RACE_MARKER" ]]; then
  dest=
  seen=
  for arg in "$@"; do
    if [[ -n "$seen" ]]; then
      dest="$arg"
    fi
    if [[ "$arg" == -- ]]; then
      seen=1
    fi
  done
  root="$XDG_DATA_HOME/gnome-shell/extensions"
  if [[ "$dest" == *".omnitiler-restage-new."* && -d "$root" && ! -L "$XDG_DATA_HOME/gnome-shell" ]]; then
    : > "$DEV_GNOME_TEST_CP_RACE_MARKER"
    mkdir -p -- "$XDG_DATA_HOME/foreign-tree/extensions"
    mv -- "$XDG_DATA_HOME/gnome-shell" "$XDG_DATA_HOME/real-gnome-shell"
    cp -R -- "$XDG_DATA_HOME/real-gnome-shell/." "$XDG_DATA_HOME/foreign-tree/"
    ln -s -- "$XDG_DATA_HOME/foreign-tree" "$XDG_DATA_HOME/gnome-shell"
    printf 'foreign tree sentinel\n' > "$XDG_DATA_HOME/foreign-tree/extensions/$UUID/foreign.txt"
  fi
fi
exec __REAL_CP__ "$@"
EOF
sed -i "s|__REAL_MV__|$REAL_MV|g" "$FAKE_BIN/mv"
sed -i "s|__REAL_CP__|$REAL_CP|g" "$FAKE_BIN/cp"
cat > "$FAKE_BIN/dbus-run-session" <<'EOF'
#!/usr/bin/env bash
while [[ "${1:-}" != -- ]]; do shift; done
shift
export DBUS_SESSION_BUS_ADDRESS="unix:path=$DEV_GNOME_TEST_BROKER_FIFO"
exec "$@"
EOF
cat > "$FAKE_BIN/gsettings" <<'EOF'
#!/usr/bin/env bash
state="${DEV_GNOME_TEST_STATE:-}"
[[ "${1:-}" == --schemadir ]] && shift 2
[[ -n "$state" ]] && printf 'gsettings %s\n' "$*" >> "$state/order.log"
file="$state/gsettings/${2:-}__${3:-}"
case "${1:-}" in
  get) if [[ -n "$state" && -f "$file" ]]; then cat -- "$file"; elif [[ "${3:-}" == debug-logging ]]; then printf 'false\n'; else printf '[]\n'; fi ;;
  set) [[ -n "$state" ]] && { mkdir -p -- "$(dirname -- "$file")"; printf '%s\n' "${4:-}" > "$file"; } ;;
  reset) [[ -n "$state" ]] && rm -f -- "$file" ;;
esac
exit 0
EOF
cat > "$FAKE_BIN/busctl" <<'EOF'
#!/usr/bin/env bash
state="${DEV_GNOME_TEST_STATE:-}"; json=0
case " $* " in *" --json"*) json=1 ;; esac
alive() { local p=""; [[ -f "$state/$1" ]] && p="$(cat -- "$state/$1")"; [[ "$p" =~ ^[0-9]+$ ]] && kill -0 "$p" 2>/dev/null && printf '%s\n' "$p"; }
shell_pid="$(alive shell.pid)"; broker_pid="$(alive broker.pid)"
u() { if [[ "$json" -eq 1 ]]; then printf '{"type":"u","data":[%s]}\n' "$1"; else printf 'u %s\n' "$1"; fi; }
s() { if [[ "$json" -eq 1 ]]; then printf '{"type":"s","data":["%s"]}\n' "$1"; else printf 's "%s"\n' "$1"; fi; }
case "$*" in
  *NameHasOwner*org.gnome.Shell*) [[ -n "$shell_pid" ]] && printf 'b true\n' || printf 'b false\n' ;;
  *NameHasOwner*com.omnitiler.Planner*) [[ -n "$broker_pid" || -f "$state/broker-other-owner" ]] && printf 'b true\n' || printf 'b false\n' ;;
  *GetNameOwner*org.gnome.Shell*) [[ -n "$shell_pid" ]] && s :1.42 || exit 1 ;;
  *GetNameOwner*com.omnitiler.Planner*) if [[ -f "$state/broker-other-owner" ]]; then s :1.99; elif [[ -n "$broker_pid" ]]; then s :1.77; else exit 1; fi ;;
  *GetConnectionUnixProcessID*":1.42"*) [[ -n "$shell_pid" ]] && u "$shell_pid" || exit 1 ;;
  *GetConnectionUnixProcessID*":1.77"*) [[ -n "$broker_pid" ]] && u "$broker_pid" || exit 1 ;;
  *GetConnectionUnixProcessID*":1.99"*) u 999999 ;;
  *) exit 1 ;;
esac
exit 0
EOF
cat > "$FAKE_BIN/journalctl" <<'EOF'
#!/usr/bin/env bash
state="${DEV_GNOME_TEST_STATE:-}"
if [[ -n "$state" ]]; then printf 'journalctl %s\n' "$*" >> "$state/journalctl.log"; printf '%s\n' "$$" > "$state/journalctl.pid"; fi
case " $* " in *" --show-cursor "*) printf -- '-- cursor: s=test;42\n'; exit 0 ;; esac
shell_pid=""; [[ -f "$state/shell.pid" ]] && shell_pid="$(cat -- "$state/shell.pid")"
pat=""; for a in "$@"; do case "$a" in --grep=*) pat="${a#--grep=}" ;; esac; done
for line in "fake-gnome-shell[$shell_pid]: [omnitiler] fake extension marker line" "fake-gnome-shell[$shell_pid]: unrelated shell line"; do [[ -z "$pat" || "$line" =~ $pat ]] && printf '%s\n' "$line"; done
case " $* " in *" -f "*|*" --follow "*) exec sleep 300 ;; esac
exit 0
EOF
chmod +x "$FAKE_BIN"/*
# The harness shell may define jq/mv/cp as builtin functions that
# shadow PATH fakes in any child bash; run the script under test
# with the real bash binary resolved before PATH games so the
# fakes above are actually reached.
REAL_BASH="$(type -a bash 2>/dev/null | sed -n 's|.* is \(/[^ ]*\).*|\1|p' | head -n 1)"
export REAL_BASH
run_script() {
  local data="$1" config="$2" runtime="$3" display="$4"
  shift 4
  local test_path
  if [[ -n "${DEV_GNOME_TEST_ISOLATED_BIN:-}" ]]; then
    test_path="$DEV_GNOME_TEST_ISOLATED_BIN"
  else
    test_path="$FAKE_BIN:$PATH"
  fi
  env PATH="$test_path" \
    HOME="$WORK/home" \
    XDG_DATA_HOME="$data" \
    XDG_CONFIG_HOME="$config" \
    XDG_RUNTIME_DIR="$runtime" \
    XDG_CURRENT_DESKTOP=GNOME \
    XDG_SESSION_TYPE=wayland \
    WAYLAND_DISPLAY="$display" \
    DEV_GNOME_TEST_RACE="${DEV_GNOME_TEST_RACE:-}" \
    DEV_GNOME_TEST_CARGO_LOG="${DEV_GNOME_TEST_CARGO_LOG:-$WORK/cargo.log}" \
    DEV_GNOME_TEST_SETTINGS_LOG="${DEV_GNOME_TEST_SETTINGS_LOG:-$WORK/settings-exec.log}" \
    DEV_GNOME_TEST_BUNDLE_FAIL="${DEV_GNOME_TEST_BUNDLE_FAIL:-}" \
    DEV_GNOME_TEST_JQ_FAIL="${DEV_GNOME_TEST_JQ_FAIL:-}" \
    DEV_GNOME_TEST_MV_RACE="${DEV_GNOME_TEST_MV_RACE:-}" \
    DEV_GNOME_TEST_MV_RACE_MARKER="$WORK/mv-race.marker" \
    DEV_GNOME_TEST_BACKUP_REMOVE_FAIL="${DEV_GNOME_TEST_BACKUP_REMOVE_FAIL:-}" \
    DEV_GNOME_TEST_CP_RACE="${DEV_GNOME_TEST_CP_RACE:-}" \
    DEV_GNOME_TEST_CP_RACE_MARKER="$WORK/cp-race.marker" \
    DEV_GNOME_TEST_EXTENSIONS_LIST="${DEV_GNOME_TEST_EXTENSIONS_LIST:-}" \
    DEV_GNOME_TEST_EXTENSIONS_LOG="$WORK/extensions.log" \
    DEV_GNOME_TEST_ISOLATED_BIN="${DEV_GNOME_TEST_ISOLATED_BIN:-}" \
    DEV_GNOME_TEST_EXPECT_MISSING="${DEV_GNOME_TEST_EXPECT_MISSING:-}" \
    "$REAL_BASH" -uc '
      missing="${DEV_GNOME_TEST_EXPECT_MISSING:-}"
      if [[ -n "$missing" ]] && command -v "$missing" >/dev/null 2>&1; then
        printf "isolated test unexpectedly found %s\n" "$missing" >&2
        exit 1
      fi
      exec "$REAL_BASH" "$@"' _ "$REPO_ROOT/scripts/dev-gnome.sh" "$@"
}

make_isolated_bin() {
  # Isolated PATH of host-tool symlinks with one tool omitted.
  local dir="$1" omit="$2" tool path
  mkdir -- "$dir"
  ln -s -- "$REAL_BASH" "$dir/bash"
  for tool in chmod cmp cp dirname env find grep ln mkdir mktemp mv rm rmdir sed stat; do
    [[ "$tool" != "$omit" ]] || continue
    path="$(type -P "$tool")"
    [[ -n "$path" ]] || fail "isolated bin: host tool missing: $tool"
    ln -s -- "$path" "$dir/$tool"
  done
  for tool in gnome-shell gnome-extensions npm glib-compile-schemas cargo; do
    ln -s -- "$FAKE_BIN/$tool" "$dir/$tool"
  done
  if [[ "$omit" != jq ]]; then
    ln -s -- "$FAKE_BIN/jq" "$dir/jq"
  fi
}

OUT="$WORK/out.log"
CODE=0
invoke() {
  set +e
  run_script "$DATA" "$CONFIG" "$RUNTIME" "${DISPLAY_VALUE:-}" "$@" > "$OUT" 2>&1
  CODE=$?
  set -e
}

fresh_case() {
  rm -f -- "$WORK/mv-race.marker" "$WORK/cp-race.marker"
  CASE="$WORK/$1"
  DATA="$CASE/data"
  CONFIG="$CASE/config"
  RUNTIME="$CASE/runtime"
  DEST="$CONFIG/autostart/$AUTOSTART_NAME"
  SETTINGS_DEST="$DATA/applications/$SETTINGS_NAME"
  INSTALL="$DATA/gnome-shell/extensions/$UUID"
  mkdir -p -- "$DATA" "$CONFIG" "$RUNTIME"
}

bash -n "$REPO_ROOT/scripts/dev-gnome.sh" || fail 'dev-gnome.sh fails bash -n'
ok 'dev-gnome.sh syntax'

TEMPLATE="$REPO_ROOT/packaging/autostart/$AUTOSTART_NAME"
assert_file_line "$TEMPLATE" 'OnlyShowIn=GNOME;'
assert_file_line "$TEMPLATE" 'Exec=omnitiler gnome-shortcuts-recover'
assert_not_contains "$TEMPLATE" 'X-OmniTiler-Staged-Owner='
ok 'checked-in template is GNOME-only with generic Exec and no staging owner'

# Ordinary --live stages no autostart entry, builds the broker and
# Settings UI, and stages the owned Settings desktop entry pointing
# at the persistent worktree Settings binary.
fresh_case live-ordinary
: > "$WORK/cargo.log"
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "ordinary live exited $CODE"; }
assert_contains "$OUT" 'Installed omnitiler@omnitiler.com (not enabled)'
assert_not_contains "$OUT" 'Staged GNOME autostart shortcut recovery'
[[ -f "$INSTALL/metadata.json" ]] || fail 'ordinary live did not install the extension'
[[ ! -e "$CONFIG/autostart" ]] || fail 'ordinary live created the autostart area'
grep -Fq -- '-p tiler-settings-ui' "$WORK/cargo.log" || fail 'ordinary live did not build tiler-settings-ui with the broker'
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
assert_file_line "$SETTINGS_DEST" 'OnlyShowIn=GNOME;'
assert_file_line "$SETTINGS_DEST" 'StartupWMClass=com.omnitiler.Settings'
assert_file_line "$SETTINGS_DEST" "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch"
if grep -Fq -- 'OMNITILER_GNOME_SCHEMADIR=' "$SETTINGS_DEST"; then fail 'staged entry pins a schemadir instead of inheriting XDG discovery'; fi
if grep -Fq -- 'LD_LIBRARY_PATH=' "$SETTINGS_DEST"; then fail 'staged entry pins LD_LIBRARY_PATH instead of the wrapper supplying it'; fi
if grep -Fq -- 'env ' "$SETTINGS_DEST"; then fail 'staged entry pins an env binary'; fi
ok 'ordinary live builds broker+settings and stages the owned Settings entry'

# Ordinary --live does not even look at the autostart area: a foreign
# entry there neither blocks the staging nor is modified.
fresh_case live-ordinary-foreign
mkdir -p -- "$(dirname -- "$DEST")"
printf 'foreign entry\n' > "$DEST"
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "ordinary live with foreign entry exited $CODE"; }
[[ -f "$INSTALL/metadata.json" ]] || fail 'ordinary live did not install the extension beside a foreign entry'
[[ "$(cat "$DEST")" == 'foreign entry' ]] || fail 'ordinary live modified a foreign autostart entry'
ok 'ordinary live ignores a foreign autostart entry'

# Settings desktop entry: reinstall refreshes only an owned entry,
# a foreign entry is left intact with a warning, a packaged entry
# in XDG_DATA_DIRS is warned about before it is shadowed, paths
# with spaces are quoted in Exec, and removal touches only the
# owned regular file.
fresh_case settings-reinstall
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "settings reinstall setup live exited $CODE"; }
sed -i 's|/debug/omnitiler-settings|/stale/omnitiler-settings|' -- "$SETTINGS_DEST"
invoke --live-restage
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "settings reinstall restage exited $CODE"; }
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
assert_file_line "$SETTINGS_DEST" "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch"
if grep -Fq -- '/stale/omnitiler-settings' "$SETTINGS_DEST"; then fail 'restage did not refresh the stale owned Exec'; fi
ok 'restage refreshes an owned Settings entry'

fresh_case settings-remove
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "settings remove setup live exited $CODE"; }
invoke --live-remove-settings-desktop
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "settings removal exited $CODE"; }
assert_contains "$OUT" "Removed staged Settings desktop entry $SETTINGS_DEST"
[[ ! -e "$SETTINGS_DEST" && ! -L "$SETTINGS_DEST" ]] || fail 'settings removal did not remove the owned entry'
invoke --live-remove-settings-desktop
[[ "$CODE" -eq 0 ]] || fail "second settings removal exited $CODE"
assert_contains "$OUT" 'nothing removed'
ok 'settings removal removes only the owned entry and then is a no-op'

fresh_case settings-remove-foreign
mkdir -p -- "$(dirname -- "$SETTINGS_DEST")"
printf 'foreign packaged entry\n' > "$SETTINGS_DEST"
invoke --live-remove-settings-desktop
[[ "$CODE" -eq 1 ]] || fail "foreign settings removal exited $CODE, expected 1"
[[ "$(cat "$SETTINGS_DEST")" == 'foreign packaged entry' ]] || fail 'settings removal touched a foreign entry'
ok 'settings removal leaves a foreign entry alone'

fresh_case settings-remove-symlink
mkdir -p -- "$(dirname -- "$SETTINGS_DEST")"
printf '%s\n' "$SETTINGS_OWNER_TAG" > "$CASE/elsewhere.desktop"
ln -s -- "$CASE/elsewhere.desktop" "$SETTINGS_DEST"
invoke --live-remove-settings-desktop
[[ "$CODE" -eq 1 ]] || fail "symlink settings removal exited $CODE, expected 1"
[[ -L "$SETTINGS_DEST" && -f "$CASE/elsewhere.desktop" ]] || fail 'settings removal touched a symlink or its target'
ok 'settings removal leaves a symlink to a tagged file alone'

fresh_case settings-remove-scope
mkdir -p -- "$(dirname -- "$SETTINGS_DEST")"
printf '%s\n' "$SETTINGS_OWNER_TAG" > "$SETTINGS_DEST"
invoke --live-remove-settings-desktop --scope-class OmniTilerTestWindow
[[ "$CODE" -eq 1 ]] || fail "scoped settings removal exited $CODE, expected 1"
assert_contains "$OUT" '--scope-class cannot be combined with --live-remove-settings-desktop'
[[ -f "$SETTINGS_DEST" ]] || fail 'scoped settings removal removed the entry'
ok 'settings removal refuses --scope-class without touching the entry'

fresh_case settings-foreign
mkdir -p -- "$(dirname -- "$SETTINGS_DEST")"
printf 'foreign entry\n' > "$SETTINGS_DEST"
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live with foreign settings entry exited $CODE"; }
assert_contains "$OUT" 'leaving it alone'
[[ "$(cat "$SETTINGS_DEST")" == 'foreign entry' ]] || fail 'live overwrote a foreign Settings entry'
[[ -f "$INSTALL/metadata.json" ]] || fail 'live did not install the extension beside a foreign Settings entry'
ok 'live leaves a foreign Settings entry intact with a warning'

fresh_case settings-shadow
mkdir -p -- "$CASE/pkgsys/applications"
printf 'packaged entry\n' > "$CASE/pkgsys/applications/$SETTINGS_NAME"
export XDG_DATA_DIRS="$CASE/pkgsys"
invoke --live
unset XDG_DATA_DIRS
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live shadowing packaged entry exited $CODE"; }
assert_contains "$OUT" "will shadow the packaged entry at $CASE/pkgsys/applications/$SETTINGS_NAME"
ok 'live warns before a packaged Settings entry is shadowed'

# Space in the fake cargo target: Exec is the wrapper path, double-quoted.
fresh_case settings-wrapper-space
odd_target="$CASE/space target"
mkdir -p -- "$odd_target/debug"
sed -i "s|$FAKE_TARGET|$odd_target|g" -- "$FAKE_BIN/cargo"
invoke --live
sed -i "s|$odd_target|$FAKE_TARGET|g" -- "$FAKE_BIN/cargo"
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live with space in wrapper path exited $CODE"; }
assert_file_line "$SETTINGS_DEST" "Exec=\"$odd_target/debug/omnitiler-settings-launch\""
ok 'a wrapper path with spaces is quoted without other escaping'

# Odd wrapper path: warn and skip the Settings entry, never block staging.
fresh_case settings-odd-skip
odd_target="$CASE/odd#target"
mkdir -p -- "$odd_target/debug"
sed -i "s|$FAKE_TARGET|$odd_target|g" -- "$FAKE_BIN/cargo"
invoke --live
sed -i "s|$odd_target|$FAKE_TARGET|g" -- "$FAKE_BIN/cargo"
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live with odd wrapper path exited $CODE"; }
assert_contains "$OUT" 'cannot be represented safely in a desktop entry; skipping the Settings entry'
[[ ! -e "$SETTINGS_DEST" ]] || fail 'odd-path skip still staged a Settings entry'
[[ -f "$INSTALL/metadata.json" ]] || fail 'odd-path skip blocked the extension staging'
ok 'an odd wrapper path warns and skips without blocking dev staging'

# Execute the wrapper against the fake Settings binary: argv passes
# through, staging LD_LIBRARY_PATH is prepended to the inherited one,
# and only the gsettings/xdg-open dirs are suffixed to inherited PATH.
fresh_case settings-ldpath
helper_dir="$CASE/helper dir"
mkdir -p -- "$helper_dir"
printf '%s\n' '#!/usr/bin/env bash' 'exit 0' > "$helper_dir/gsettings"
chmod +x -- "$helper_dir/gsettings"
mv -- "$FAKE_BIN/gsettings" "$CASE/gsettings.fake"
export LD_LIBRARY_PATH=/fake/display-libs
export PATH="$helper_dir:$PATH"
invoke --live
mv -- "$CASE/gsettings.fake" "$FAKE_BIN/gsettings"
unset LD_LIBRARY_PATH
export PATH="${PATH#"$helper_dir:"}"
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live with LD_LIBRARY_PATH exited $CODE"; }
wrapper="$FAKE_TARGET/debug/omnitiler-settings-launch"
assert_file_line "$SETTINGS_DEST" "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch"
if grep -Fq -- 'LD_LIBRARY_PATH=' "$SETTINGS_DEST"; then fail 'staged entry pins LD_LIBRARY_PATH instead of the wrapper'; fi
settings_log="$CASE/settings-exec.log"
xdg_dir=""
xdg_path="$(type -P xdg-open 2>/dev/null || true)"
[[ -z "$xdg_path" ]] || xdg_dir="$(dirname -- "$xdg_path")"
helper_suffix="$helper_dir${xdg_dir:+:$xdg_dir}"
inherited_path="$CASE/inherited-bin:$(dirname -- "$REAL_BASH"):/usr/bin:/bin"
env PATH="$inherited_path" LD_LIBRARY_PATH=/inherited/libs DEV_GNOME_TEST_SETTINGS_LOG="$settings_log" "$REAL_BASH" "$wrapper" one "two words"
exec_argv0="$(sed -n 's/^argv0=//p' "$settings_log")"
[[ "$exec_argv0" == "$FAKE_TARGET/debug/omnitiler-settings" ]] || fail "wrapper did not exec the sibling Settings binary: $exec_argv0"
grep -Fxq -- 'arg=[one]' "$settings_log" || fail 'wrapper did not pass argv[1]'
grep -Fxq -- 'arg=[two words]' "$settings_log" || fail 'wrapper did not pass argv[2] intact'
exec_path="$(sed -n 's/^PATH=//p' "$settings_log")"
[[ "$exec_path" == "$inherited_path:$helper_suffix" ]] \
  || fail "wrapper PATH is '$exec_path', expected inherited PATH suffixed with '$helper_suffix'"
exec_ld="$(sed -n 's/^LD_LIBRARY_PATH=//p' "$settings_log")"
[[ "$exec_ld" == '/fake/display-libs:/inherited/libs' ]] \
  || fail "wrapper LD_LIBRARY_PATH is '$exec_ld', expected staging libs prepended to inherited"
: > "$settings_log"
env -u PATH DEV_GNOME_TEST_SETTINGS_LOG="$settings_log" "$REAL_BASH" "$wrapper"
unset_path="$(sed -n 's/^PATH=//p' "$settings_log")"
case "$unset_path" in
  *::*|*:) fail "wrapper PATH with unset inherited PATH has an empty element: '$unset_path'" ;;
  *"$helper_suffix") ;;
  *) fail "wrapper PATH with unset inherited PATH is '$unset_path', expected to end with '$helper_suffix'" ;;
esac
ok 'wrapper exec passes argv, prepends libs and suffixes helper dirs to inherited PATH'

# The shadow warning fires only when staging will actually
# proceed: a foreign entry at the destination is left alone
# without a (false) shadow warning about the packaged entry.
fresh_case settings-shadow-foreign
mkdir -p -- "$CASE/pkgsys/applications" "$(dirname -- "$SETTINGS_DEST")"
printf 'packaged entry\n' > "$CASE/pkgsys/applications/$SETTINGS_NAME"
printf 'foreign entry\n' > "$SETTINGS_DEST"
export XDG_DATA_DIRS="$CASE/pkgsys"
invoke --live
unset XDG_DATA_DIRS
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live with foreign entry and packaged shadow exited $CODE"; }
if grep -Fq -- 'will shadow' "$OUT"; then fail 'shadow warning fired although staging was skipped for a foreign entry'; fi
[[ "$(cat "$SETTINGS_DEST")" == 'foreign entry' ]] || fail 'foreign Settings entry was modified'
ok 'no shadow warning when a foreign entry blocks staging'

# A data dir that is the destination's own root (self-alias), and
# relative data dir entries, produce no shadow warning.
fresh_case settings-shadow-self
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "shadow-self setup live exited $CODE"; }
export XDG_DATA_DIRS="$DATA"
invoke --live-restage
unset XDG_DATA_DIRS
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "shadow-self restage exited $CODE"; }
if grep -Fq -- 'will shadow' "$OUT"; then fail 'shadow warning fired for the destination itself'; fi
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
mkdir -p -- "$CASE/relative-pkgsys/applications"
printf 'packaged entry\n' > "$CASE/relative-pkgsys/applications/$SETTINGS_NAME"
rm -rf -- "$INSTALL"
saved_pwd="$PWD"
cd -- "$CASE"
export XDG_DATA_DIRS=relative-pkgsys
invoke --live
unset XDG_DATA_DIRS
cd -- "$saved_pwd"
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "relative-dirs live exited $CODE"; }
if grep -Fq -- 'will shadow' "$OUT"; then fail 'shadow warning fired for a relative XDG_DATA_DIRS entry'; fi
ok 'no shadow warning for a self-alias or a relative data dir'

# Opted-in --live stages the extension and the tagged autostart entry
# whose Exec is the owned worktree binary, not a bare
# (login-unreachable) name.
fresh_case live-happy
invoke --live --shortcut-recovery-autostart
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live staging exited $CODE"; }
assert_contains "$OUT" "Staged GNOME autostart shortcut recovery: $DEST"
assert_contains "$OUT" 'Remove the staged autostart entry with: just dev-gnome --live-remove-autostart'
assert_file_line "$DEST" "$OWNER_TAG"
assert_file_line "$DEST" 'OnlyShowIn=GNOME;'
assert_file_line "$DEST" "Exec=$FAKE_TARGET/debug/omnitiler gnome-shortcuts-recover"
assert_not_contains "$DEST" 'Exec=omnitiler gnome-shortcuts-recover'
[[ -f "$INSTALL/metadata.json" ]] || fail 'live staging did not install the extension'
[[ "$(stat -c '%a' -- "$DEST")" == 644 ]] || fail 'staged entry is not mode 644'
[[ "$(find "$(dirname -- "$DEST")" -maxdepth 1 -type f | wc -l)" -eq 1 ]] \
  || fail 'live staging left temporary files in the autostart directory'
ok 'live stages tagged entry with owned absolute planner Exec'

# A previously staged (owned) entry is still refused: teardown first.
staged_before="$(cat "$DEST")"
rm -rf -- "$INSTALL"
invoke --live --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "live rerun exited $CODE, expected 1"
assert_contains "$OUT" "a GNOME autostart entry already exists at $DEST; refusing to replace it"
[[ "$(cat "$DEST")" == "$staged_before" ]] || fail 'live rerun replaced the staged entry'
[[ ! -e "$INSTALL" ]] || fail 'live rerun recreated the extension install'
ok 'opted-in live refuses to replace an existing staged entry'

# Documented teardown removes only the tagged regular file, then is a no-op.
invoke --live-remove-autostart
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "teardown exited $CODE"; }
assert_contains "$OUT" "Removed staged GNOME autostart entry $DEST"
[[ ! -e "$DEST" && ! -L "$DEST" ]] || fail 'teardown did not remove the staged entry'
invoke --live-remove-autostart
[[ "$CODE" -eq 0 ]] || fail "second teardown exited $CODE"
assert_contains "$OUT" "nothing removed"
ok 'teardown removes the staged entry and then reports nothing to remove'

# Foreign regular file: live refuses before building or installing.
fresh_case live-foreign
mkdir -p -- "$(dirname -- "$DEST")"
printf 'foreign entry\n' > "$DEST"
invoke --live --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "live with foreign entry exited $CODE, expected 1"
assert_contains "$OUT" "a GNOME autostart entry already exists at $DEST; refusing to replace it"
[[ "$(cat "$DEST")" == 'foreign entry' ]] || fail 'live overwrote a foreign autostart entry'
[[ ! -e "$INSTALL" ]] || fail 'live installed the extension despite the collision'
ok 'live refuses a foreign autostart entry without installing anything'

# Dangling symlink at the destination: refused and left exactly alone.
fresh_case live-dangling
mkdir -p -- "$(dirname -- "$DEST")"
ln -s "$CASE/missing-target" "$DEST"
invoke --live --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "live with dangling symlink exited $CODE, expected 1"
[[ -L "$DEST" && "$(readlink -- "$DEST")" == "$CASE/missing-target" ]] \
  || fail 'live replaced a dangling autostart symlink'
[[ ! -e "$INSTALL" ]] || fail 'live installed the extension despite the dangling symlink'
ok 'live refuses a dangling autostart symlink without installing anything'

# Race: a directory appears at the destination between preflight and
# the staging link (created by the fake bundle build). `ln -T` must
# refuse instead of placing the entry inside that directory, and the
# extension copy must be rolled back.
fresh_case live-race-dir
DEV_GNOME_TEST_RACE=dir
invoke --live --shortcut-recovery-autostart
DEV_GNOME_TEST_RACE=
[[ "$CODE" -eq 1 ]] || fail "live with race-created directory exited $CODE, expected 1"
assert_contains "$OUT" "a GNOME autostart entry already exists at $DEST; refusing to replace it"
[[ -d "$DEST" && ! -L "$DEST" ]] || fail 'race-created destination directory was replaced'
[[ -z "$(find "$DEST" -type f -print -quit)" ]] \
  || fail 'staging link placed a file inside the race-created directory'
[[ -z "$(find "$(dirname -- "$DEST")" -maxdepth 1 -type f -print -quit)" ]] \
  || fail 'staging left a temporary file in the autostart directory after the race refusal'
[[ ! -e "$INSTALL" ]] || fail 'extension install was not rolled back after the race refusal'
[[ ! -e "$SETTINGS_DEST" ]] || fail 'Settings entry was left behind after the late autostart failure'
ok 'live refuses a race-created destination directory and rolls back the install'

# Same race, but the destination appears as a symlink to a directory:
# the link must fail, the target directory must stay empty, and the
# extension install must be rolled back.
fresh_case live-race-symlink-dir
DEV_GNOME_TEST_RACE=symlink-dir
invoke --live --shortcut-recovery-autostart
DEV_GNOME_TEST_RACE=
[[ "$CODE" -eq 1 ]] || fail "live with race-created symlink-to-directory exited $CODE, expected 1"
assert_contains "$OUT" "a GNOME autostart entry already exists at $DEST; refusing to replace it"
[[ -L "$DEST" && "$(readlink -- "$DEST")" == "$CONFIG/race-target" ]] \
  || fail 'race-created symlink-to-directory was replaced'
[[ -z "$(find "$CONFIG/race-target" -type f -print -quit)" ]] \
  || fail 'staging link placed a file inside the symlink target directory'
[[ ! -e "$INSTALL" ]] || fail 'extension install was not rolled back after the symlink race refusal'
ok 'live refuses a race-created symlink-to-directory and rolls back the install'

# Teardown must not remove foreign replacements of any shape.
fresh_case remove-packaged
mkdir -p -- "$(dirname -- "$DEST")"
cp -- "$TEMPLATE" "$DEST"
invoke --live-remove-autostart
[[ "$CODE" -eq 1 ]] || fail "teardown of a packaged entry exited $CODE, expected 1"
cmp -s -- "$TEMPLATE" "$DEST" || fail 'teardown modified or removed the packaged entry'
ok 'teardown leaves an untagged packaged entry alone'

fresh_case remove-dangling
mkdir -p -- "$(dirname -- "$DEST")"
ln -s "$CASE/missing-target" "$DEST"
invoke --live-remove-autostart
[[ "$CODE" -eq 1 ]] || fail "teardown of dangling symlink exited $CODE, expected 1"
[[ -L "$DEST" && "$(readlink -- "$DEST")" == "$CASE/missing-target" ]] \
  || fail 'teardown removed a dangling symlink'
ok 'teardown leaves a dangling symlink alone'

fresh_case remove-linked-tagged
mkdir -p -- "$(dirname -- "$DEST")"
printf '%s\n' "$OWNER_TAG" > "$CASE/elsewhere.desktop"
ln -s "$CASE/elsewhere.desktop" "$DEST"
invoke --live-remove-autostart
[[ "$CODE" -eq 1 ]] || fail "teardown of symlink to tagged file exited $CODE, expected 1"
[[ -L "$DEST" && -f "$CASE/elsewhere.desktop" ]] \
  || fail 'teardown removed a symlink to a tagged file or its target'
ok 'teardown leaves a symlink to a tagged file alone'

fresh_case remove-directory
mkdir -p -- "$DEST"
invoke --live-remove-autostart
[[ "$CODE" -eq 1 ]] || fail "teardown of directory exited $CODE, expected 1"
[[ -d "$DEST" ]] || fail 'teardown removed a directory at the autostart path'
ok 'teardown leaves a directory at the autostart path alone'

# --scope-class is meaningless for teardown and is refused before touching.
fresh_case remove-scope
mkdir -p -- "$(dirname -- "$DEST")"
printf '%s\n' "$OWNER_TAG" > "$DEST"
invoke --live-remove-autostart --scope-class OmniTilerTestWindow
[[ "$CODE" -eq 1 ]] || fail "scoped teardown exited $CODE, expected 1"
[[ -f "$DEST" ]] || fail 'scoped teardown removed the entry'
ok 'teardown refuses --scope-class without touching the entry'

# Conflicting modes are refused during argument parsing.
fresh_case mode-conflict
invoke --live --live-remove-autostart
[[ "$CODE" -eq 1 ]] || fail "conflicting modes exited $CODE, expected 1"
assert_contains "$OUT" 'choose only one of --live, --live-restage, --nested, --devkit, --live-remove-autostart and --live-remove-settings-desktop'
ok 'conflicting modes are refused'

# The recovery opt-in is refused with every mode except --live,
# before anything is touched; teardown itself needs no opt-in.
fresh_case opt-in-nested
invoke --nested --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "nested with opt-in exited $CODE, expected 1"
assert_contains "$OUT" '--shortcut-recovery-autostart can only be combined with --live'
[[ ! -e "$CONFIG/autostart" ]] || fail 'refused nested opt-in touched the autostart area'
ok 'opt-in is refused with --nested'

fresh_case opt-in-devkit
invoke --devkit --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "devkit with opt-in exited $CODE, expected 1"
assert_contains "$OUT" '--shortcut-recovery-autostart can only be combined with --live'
[[ ! -e "$CONFIG/autostart" ]] || fail 'refused devkit opt-in touched the autostart area'
ok 'opt-in is refused with --devkit'

fresh_case opt-in-remove
mkdir -p -- "$(dirname -- "$DEST")"
printf '%s\n' "$OWNER_TAG" > "$DEST"
invoke --live-remove-autostart --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "teardown with opt-in exited $CODE, expected 1"
assert_contains "$OUT" '--shortcut-recovery-autostart can only be combined with --live'
[[ "$(cat "$DEST")" == "$OWNER_TAG" ]] || fail 'refused teardown opt-in touched the staged entry'
ok 'opt-in is refused with --live-remove-autostart and leaves the entry alone'

fresh_case opt-in-duplicate
invoke --live --shortcut-recovery-autostart --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "duplicate opt-in exited $CODE, expected 1"
assert_contains "$OUT" 'duplicate --shortcut-recovery-autostart'
[[ ! -e "$INSTALL" && ! -e "$CONFIG/autostart" ]] || fail 'duplicate opt-in staged something'
ok 'duplicate opt-in is refused'

# --nested and --devkit must not create or modify the autostart entry.
fresh_case nested-absent
DISPLAY_VALUE=fake-display invoke --nested
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "nested exited $CODE"; }
[[ ! -e "$DEST" && ! -e "$CONFIG/autostart" ]] || fail 'nested touched the autostart area'
ok 'nested does not touch the autostart area'

fresh_case nested-foreign
mkdir -p -- "$(dirname -- "$DEST")"
printf 'foreign entry\n' > "$DEST"
DISPLAY_VALUE=fake-display invoke --nested
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "nested with foreign entry exited $CODE"; }
[[ "$(cat "$DEST")" == 'foreign entry' ]] || fail 'nested modified a foreign autostart entry'
ok 'nested leaves a foreign autostart entry byte-identical'

fresh_case devkit-absent
DISPLAY_VALUE=fake-display invoke --devkit
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "devkit exited $CODE"; }
[[ ! -e "$DEST" && ! -e "$CONFIG/autostart" ]] || fail 'devkit touched the autostart area'
ok 'devkit does not touch the autostart area'

# Nested: entry only in the private run data home, private env inherited not embedded.
fresh_case settings-nested
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
: > "$WORK/cargo.log"
DISPLAY_VALUE=fake-display invoke --nested
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "nested settings exited $CODE"; }
grep -Fq -- '-p tiler-settings-ui' "$WORK/cargo.log" || fail 'nested did not build tiler-settings-ui with the broker'
grep -Eq -- "^settings-desktop=$RUNTIME/omnitiler-gnome-[^/]+/data/applications/com\.omnitiler\.Settings\.desktop$" "$CASE/shell-env.log" || { cat "$CASE/shell-env.log" >&2; fail 'nested Settings entry is not in the private run data home'; }
grep -Fq -- 'settings-owned=1' "$CASE/shell-env.log" || fail 'nested Settings entry is not owned'
nested_exec="$(grep '^Exec=' -- "$CASE/shell-env.log")"
[[ "$nested_exec" == "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch" ]] || fail "nested Settings Exec is not only the wrapper path: $nested_exec"
case "$nested_exec" in
  *GSETTINGS_BACKEND*|*XDG_*|*DBUS_SESSION_BUS_ADDRESS*|*LD_LIBRARY_PATH*|*OMNITILER_GNOME_SCHEMADIR*) fail 'nested Settings entry embeds private environment instead of inheriting it' ;;
esac
grep -Fq -- 'backend=keyfile' "$CASE/shell-env.log" || fail 'nested Shell does not inherit the private keyfile backend'
grep -Fq -- "data=$RUNTIME/omnitiler-gnome-" "$CASE/shell-env.log" || fail 'nested Shell does not inherit the private XDG data home'
grep -Fq -- 'bus=unix:' "$CASE/shell-env.log" || fail 'nested Shell does not inherit the private bus'
[[ ! -e "$SETTINGS_DEST" ]] || fail 'nested staged a Settings entry in the real data home'
ok 'nested stages the Settings entry privately with keyfile, XDG and bus inherited'
unset DEV_GNOME_TEST_SHELL_ENV_LOG

# --owned-dev is a private-devkit-only developer switch: with
# --devkit it exports OMNITILER_DEV_OWNED_MODE=1 to the spawned
# Shell (through dbus-run-session inheritance); an inherited value
# is stripped in every other mode that spawns a Shell, and the
# flag itself is refused everywhere else before anything happens.
fresh_case owned-devkit
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
DISPLAY_VALUE=fake-display invoke --devkit --owned-dev
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "devkit with owned-dev exited $CODE"; }
assert_contains "$OUT" 'tiler-owned dev switch on for this private devkit only'
grep -Fxq -- 'owned=1' "$CASE/shell-env.log" || fail 'devkit Shell did not inherit OMNITILER_DEV_OWNED_MODE=1'
[[ ! -e "$DEST" && ! -e "$CONFIG/autostart" ]] || fail 'owned devkit touched the autostart area'
ok '--owned-dev with --devkit exports the switch to the private Shell'

fresh_case owned-devkit-flag-first
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
DISPLAY_VALUE=fake-display invoke --owned-dev --devkit
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "owned-dev before devkit exited $CODE"; }
grep -Fxq -- 'owned=1' "$CASE/shell-env.log" || fail 'flag-first devkit Shell did not inherit the switch'
ok '--owned-dev before --devkit is accepted'

fresh_case owned-inherited-devkit
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
export OMNITILER_DEV_OWNED_MODE=1
DISPLAY_VALUE=fake-display invoke --devkit
unset OMNITILER_DEV_OWNED_MODE
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "devkit with inherited switch exited $CODE"; }
grep -Fxq -- 'owned=unset' "$CASE/shell-env.log" || fail 'inherited switch reached the devkit Shell without the flag'
ok 'an inherited switch is stripped for --devkit without the flag'

fresh_case owned-inherited-nested
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
export OMNITILER_DEV_OWNED_MODE=1
DISPLAY_VALUE=fake-display invoke --nested
unset OMNITILER_DEV_OWNED_MODE
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "nested with inherited switch exited $CODE"; }
grep -Fxq -- 'owned=unset' "$CASE/shell-env.log" || fail 'inherited switch reached the nested Shell'
ok 'an inherited switch is stripped for --nested'

fresh_case owned-refused-live
invoke --live --owned-dev
[[ "$CODE" -eq 1 ]] || fail "live with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
[[ ! -e "$INSTALL" ]] || fail 'refused live with owned-dev staged an install'
ok '--owned-dev is refused with --live and stages nothing'

fresh_case owned-refused-restage
invoke --live-restage --owned-dev
[[ "$CODE" -eq 1 ]] || fail "restage with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
ok '--owned-dev is refused with --live-restage'

fresh_case owned-refused-nested
export DEV_GNOME_TEST_SHELL_ENV_LOG="$CASE/shell-env.log"
DISPLAY_VALUE=fake-display invoke --nested --owned-dev
[[ "$CODE" -eq 1 ]] || fail "nested with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
[[ ! -e "$CASE/shell-env.log" ]] || fail 'refused nested with owned-dev spawned a Shell'
ok '--owned-dev is refused with --nested and spawns nothing'

fresh_case owned-refused-bare
invoke --owned-dev
[[ "$CODE" -eq 1 ]] || fail "bare foreground with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
[[ ! -e "$INSTALL" ]] || fail 'refused bare owned-dev staged something'
ok '--owned-dev is refused in the bare foreground mode (plain just dev)'

fresh_case owned-refused-verbose
invoke verbose --owned-dev
[[ "$CODE" -eq 1 ]] || fail "verbose with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
ok '--owned-dev is refused with the foreground verbose word'

fresh_case owned-refused-remove
mkdir -p -- "$(dirname -- "$DEST")"
printf '%s\n' "$OWNER_TAG" > "$DEST"
invoke --live-remove-autostart --owned-dev
[[ "$CODE" -eq 1 ]] || fail "teardown with owned-dev exited $CODE, expected 1"
assert_contains "$OUT" '--owned-dev can only be combined with --devkit'
[[ "$(cat "$DEST")" == "$OWNER_TAG" ]] || fail 'refused teardown with owned-dev touched the staged entry'
ok '--owned-dev is refused with --live-remove-autostart and leaves the entry alone'

fresh_case owned-duplicate
DISPLAY_VALUE=fake-display invoke --devkit --owned-dev --owned-dev
[[ "$CODE" -eq 1 ]] || fail "duplicate owned-dev exited $CODE, expected 1"
assert_contains "$OUT" 'duplicate --owned-dev'
ok 'duplicate --owned-dev is refused'
unset DEV_GNOME_TEST_SHELL_ENV_LOG

# --live stamps its install with the ownership marker naming the
# expected UUID in non-symlink metadata, and stays non-overwriting:
# a rerun still refuses any existing install.
fresh_case live-marker
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live marker staging exited $CODE"; }
assert_file_line "$INSTALL/$INSTALL_OWNER_FILE" "$INSTALL_OWNER"
assert_file_line "$INSTALL/metadata.json" '  "uuid": "omnitiler@omnitiler.com",'
invoke --live
[[ "$CODE" -eq 1 ]] || fail "live rerun over marked install exited $CODE, expected 1"
assert_contains "$OUT" 'an extension install already exists; refusing to replace it'
verify_live() {
  [[ -f "$INSTALL/metadata.json" && ! -L "$INSTALL/metadata.json" ]] \
    || fail "$1: metadata.json missing or a symlink"
  grep -Eq -- '"uuid"[[:space:]]*:[[:space:]]*"omnitiler@omnitiler\.com"' "$INSTALL/metadata.json" \
    || fail "$1: metadata.json does not name the expected UUID"
  assert_file_line "$INSTALL/$INSTALL_OWNER_FILE" "$INSTALL_OWNER"
}
verify_live 'fresh live'
ok 'live stamps the install marker and still refuses to overwrite it'

# Fresh --live now builds the broker and Settings binaries, so it
# requires cargo and jq at preflight and refuses before staging
# anything when either is missing.
fresh_case live-no-jq
no_jq_bin="$WORK/live-no-jq-bin"
make_isolated_bin "$no_jq_bin" jq
DEV_GNOME_TEST_ISOLATED_BIN="$no_jq_bin" DEV_GNOME_TEST_EXPECT_MISSING=jq invoke --live
[[ "$CODE" -eq 1 ]] || fail "live without jq exited $CODE, expected 1"
assert_contains "$OUT" 'required tool is missing: jq'
[[ ! -e "$INSTALL" && ! -e "$SETTINGS_DEST" ]] || fail 'live without jq staged an install or a Settings entry'
ok 'fresh live without jq refuses at preflight and stages nothing'

# --live-restage replaces a marked staged install, keeps the marker,
# and never commands the running Shell (no gnome-extensions call).
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "restage setup live exited $CODE"; }
printf 'user edit\n' > "$INSTALL/extension.js"
rm -f -- "$WORK/extensions.log"
invoke --live-restage
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "restage exited $CODE"; }
assert_contains "$OUT" 'Restaged omnitiler@omnitiler.com.'
assert_contains "$OUT" 'did not reload the running Shell'
verify_live 'restaged install'
[[ "$(cat "$INSTALL/extension.js")" == 'fake extension bundle' ]] \
  || fail 'restage did not replace the previous bundle content'
[[ ! -e "$WORK/extensions.log" ]] \
  || fail 'restage commanded the running Shell via gnome-extensions'
[[ -z "$(find "$(dirname -- "$INSTALL")" -maxdepth 1 -name '.omnitiler-restage-*' -print -quit)" ]] \
  || fail 'restage left staging or backup directories behind'
ok 'live-restage replaces a marked install without commanding the Shell'

# A legacy unmarked install (staged before marking existed) is never
# blessed or replaced: restage refuses and changes nothing.
fresh_case restage-legacy
mkdir -p -- "$INSTALL"
cp -- "$REPO_ROOT/gnome/metadata.json" "$INSTALL/"
printf 'legacy bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "legacy restage exited $CODE, expected 1"
assert_contains "$OUT" 'refusing to restage'
assert_contains "$OUT" 'unmarked legacy install must be removed manually first'
[[ "$(cat "$INSTALL/extension.js")" == 'legacy bundle' ]] \
  || fail 'legacy restage modified the unmarked install'
[[ ! -e "$INSTALL/$INSTALL_OWNER_FILE" ]] || fail 'legacy restage blessed the unmarked install with a marker'
# And a fresh --live still refuses beside it.
invoke --live
[[ "$CODE" -eq 1 ]] || fail "live over legacy install exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'legacy bundle' ]] \
  || fail 'live over legacy install modified it'
ok 'restage and live refuse an unmarked legacy install without blessing it'

# Wrong-UUID metadata is not ours even with a marker present.
fresh_case restage-wrong-uuid
mkdir -p -- "$INSTALL"
printf '%s\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"
printf '{"uuid":"other@example.com"}\n' > "$INSTALL/metadata.json"
printf 'foreign bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "wrong-UUID restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'foreign bundle' ]] \
  || fail 'wrong-UUID restage replaced a foreign install'
ok 'restage refuses a marked install whose metadata names another UUID'

# Symlinked metadata is never trusted, even when it resolves to a
# tagged, correctly-UUIDed target.
fresh_case restage-meta-symlink
mkdir -p -- "$INSTALL"
printf '%s\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"
cp -- "$REPO_ROOT/gnome/metadata.json" "$CASE/real-metadata.json"
ln -s -- "$CASE/real-metadata.json" "$INSTALL/metadata.json"
printf 'sentinel bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "symlink-metadata restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'sentinel bundle' ]] \
  || fail 'symlink-metadata restage replaced the install'
ok 'restage refuses a symlinked metadata.json'

# A symlinked install directory is refused and its target untouched.
fresh_case restage-dir-symlink
mkdir -p -- "$CASE/elsewhere"
printf '%s\n' "$INSTALL_OWNER" > "$CASE/elsewhere/$INSTALL_OWNER_FILE"
cp -- "$REPO_ROOT/gnome/metadata.json" "$CASE/elsewhere/"
printf 'elsewhere bundle\n' > "$CASE/elsewhere/extension.js"
mkdir -p -- "$(dirname -- "$INSTALL")"
ln -s -- "$CASE/elsewhere" "$INSTALL"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "dir-symlink restage exited $CODE, expected 1"
[[ -L "$INSTALL" && "$(readlink -- "$INSTALL")" == "$CASE/elsewhere" ]] \
  || fail 'dir-symlink restage replaced the symlink'
[[ "$(cat "$CASE/elsewhere/extension.js")" == 'elsewhere bundle' ]] \
  || fail 'dir-symlink restage modified the symlink target'
ok 'restage refuses a symlinked install directory and leaves its target alone'

# A symlinked marker is not ownership.
fresh_case restage-marker-symlink
mkdir -p -- "$INSTALL"
cp -- "$REPO_ROOT/gnome/metadata.json" "$INSTALL/"
printf '%s\n' "$INSTALL_OWNER" > "$CASE/real-marker"
ln -s -- "$CASE/real-marker" "$INSTALL/$INSTALL_OWNER_FILE"
printf 'sentinel bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "marker-symlink restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'sentinel bundle' ]] \
  || fail 'marker-symlink restage replaced the install'
ok 'restage refuses a symlinked ownership marker'

# A build failure preserves the previous marked install byte for byte
# and leaves no staging directories behind.
fresh_case restage-broken-build
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for broken-build restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
DEV_GNOME_TEST_BUNDLE_FAIL=1
invoke --live-restage
[[ "$CODE" -ne 0 ]] || fail "broken-build restage exited $CODE, expected failure"
DEV_GNOME_TEST_BUNDLE_FAIL=
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'broken-build restage did not preserve the previous install'
verify_live 'install after broken-build restage'
[[ -z "$(find "$(dirname -- "$INSTALL")" -maxdepth 1 -name '.omnitiler-restage-*' -print -quit)" ]] \
  || fail 'broken-build restage left staging or backup directories behind'
ok 'restage preserves the previous install when the bundle build fails'

# --live-restage never combines with the shortcut-recovery opt-in:
# fresh --live keeps it, restage only replaces the extension.
fresh_case restage-shortcut
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for restage-shortcut exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
invoke --live-restage --shortcut-recovery-autostart
[[ "$CODE" -eq 1 ]] || fail "restage with opt-in exited $CODE, expected 1"
assert_contains "$OUT" '--shortcut-recovery-autostart can only be combined with --live'
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'refused restage with opt-in modified the install'
[[ ! -e "$DEST" ]] || fail 'refused restage with opt-in staged the autostart entry'
ok 'live-restage refuses --shortcut-recovery-autostart and changes nothing'

# A nested foreign UUID must not satisfy the top-level check: the
# expected UUID appears only inside another object.
fresh_case restage-nested-uuid
mkdir -p -- "$INSTALL"
printf '%s\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"
printf '{"uuid":"other@example.com","other":{"uuid":"omnitiler@omnitiler.com"}}\n' > "$INSTALL/metadata.json"
printf 'foreign bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "nested-UUID restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'foreign bundle' ]] \
  || fail 'nested-UUID restage replaced a foreign install'
ok 'restage refuses metadata whose expected UUID is only nested'

# Two JSON documents (streaming parse bait) are refused: exactly
# one top-level document may name our UUID.
fresh_case restage-two-docs
mkdir -p -- "$INSTALL"
printf '%s\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"
printf '{}\n{"uuid":"omnitiler@omnitiler.com"}\n' > "$INSTALL/metadata.json"
printf 'foreign bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "two-document restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'foreign bundle' ]] \
  || fail 'two-document restage replaced a foreign install'
ok 'restage refuses metadata with more than one JSON document'

# Marker content must be exact: an extra line is not ownership.
fresh_case restage-marker-extra
mkdir -p -- "$INSTALL"
printf '%s\nextra line\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"
cp -- "$REPO_ROOT/gnome/metadata.json" "$INSTALL/"
printf 'sentinel bundle\n' > "$INSTALL/extension.js"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "extra-line marker restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'sentinel bundle' ]] \
  || fail 'extra-line marker restage replaced the install'
ok 'restage refuses a marker with extra content'

# A symlink anywhere in the gnome-shell/extensions path under the
# XDG data root is refused before touching anything.
fresh_case restage-path-symlink
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for path-symlink restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
mv -- "$DATA/gnome-shell" "$CASE/real-gnome-shell"
ln -s -- "$CASE/real-gnome-shell" "$DATA/gnome-shell"
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "path-symlink restage exited $CODE, expected 1"
assert_contains "$OUT" 'refusing to restage through a symlinked path component'
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'path-symlink restage modified the install through the symlink'
ok 'restage refuses a symlinked component in the extensions path'

fresh_case restage-data-symlink
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for data-symlink restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
mv -- "$DATA" "$CASE/real-data"
ln -s -- "$CASE/real-data" "$DATA"
DATA="$DATA///" invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "data-symlink restage exited $CODE, expected 1"
assert_contains "$OUT" 'refusing to restage through a symlinked path component'
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'data-symlink restage modified the install through the symlink'
ok 'restage refuses a symlinked XDG data root with trailing slashes'

# Unparseable metadata (jq failure) is refused, never guessed.
fresh_case restage-jq-fail
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for jq-fail restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
DEV_GNOME_TEST_JQ_FAIL=1
invoke --live-restage
DEV_GNOME_TEST_JQ_FAIL=
[[ "$CODE" -eq 1 ]] || fail "jq-fail restage exited $CODE, expected 1"
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'jq-fail restage modified the install'
ok 'restage refuses when metadata cannot be parsed with jq'

# --live-restage without jq refuses at preflight on an isolated PATH
# and changes nothing.
fresh_case restage-no-jq
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for no-jq restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
no_jq_restage_bin="$WORK/no-jq-restage-bin"
make_isolated_bin "$no_jq_restage_bin" jq
DEV_GNOME_TEST_ISOLATED_BIN="$no_jq_restage_bin" DEV_GNOME_TEST_EXPECT_MISSING=jq invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "no-jq restage exited $CODE, expected 1"
assert_contains "$OUT" 'required tool is missing: jq'
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'no-jq restage modified the install'
ok 'live-restage without jq refuses at preflight and changes nothing'

# --live-restage without cmp (used to compare the ownership marker)
# likewise refuses at preflight before touching the install.
fresh_case restage-no-cmp
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for no-cmp restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
no_cmp_bin="$WORK/no-cmp-bin"
make_isolated_bin "$no_cmp_bin" cmp
DEV_GNOME_TEST_ISOLATED_BIN="$no_cmp_bin" DEV_GNOME_TEST_EXPECT_MISSING=cmp invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "no-cmp restage exited $CODE, expected 1"
assert_contains "$OUT" 'required tool is missing: cmp'
[[ "$(cat "$INSTALL/extension.js")" == 'previous bundle' ]] \
  || fail 'no-cmp restage modified the install'
[[ -z "$(find "$(dirname -- "$INSTALL")" -maxdepth 1 -name '.omnitiler-restage-*' -print -quit)" ]] \
  || fail 'no-cmp restage left staging or backup directories behind'
ok 'live-restage without cmp refuses at preflight and changes nothing'

# Race: a foreign directory appears at $install between moving the
# previous install aside and installing the new bundle. The
# no-clobber rename must not nest the staged bundle inside it, must
# not touch it, and must preserve the previous install in a backup
# whose location is reported.
fresh_case restage-foreign-race
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for foreign-race restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
DEV_GNOME_TEST_MV_RACE=foreign
invoke --live-restage
DEV_GNOME_TEST_MV_RACE=
[[ "$CODE" -eq 1 ]] || fail "foreign-race restage exited $CODE, expected 1"
[[ -e "$WORK/mv-race.marker" ]] || fail 'foreign-race injection never fired (test harness broken)'
[[ -d "$INSTALL" && ! -L "$INSTALL" ]] || fail 'foreign-race restage removed the foreign directory'
[[ "$(cat "$INSTALL/foreign.txt")" == 'foreign sentinel' ]] \
  || fail 'foreign-race restage modified the foreign directory'
[[ -z "$(find "$INSTALL" -name extension.js -print -quit)" ]] \
  || fail 'foreign-race restage nested the staged bundle inside the foreign directory'
assert_contains "$OUT" 'inspect the preserved backup directory'
backup_path="$(find "$(dirname -- "$INSTALL")" -maxdepth 2 -path '*/.omnitiler-restage-old.*/previous' -print -quit)"
assert_contains "$OUT" "$(dirname -- "$backup_path")"
[[ -n "$backup_path" && -f "$backup_path/extension.js" ]] \
  || fail 'foreign-race restage did not preserve the previous install in a reported backup'
[[ "$(cat "$backup_path/extension.js")" == 'previous bundle' ]] \
  || fail 'preserved backup does not hold the previous bundle'
[[ -f "$backup_path/metadata.json" && ! -L "$backup_path/metadata.json" ]] \
  || fail 'preserved backup metadata.json missing or a symlink'
assert_file_line "$backup_path/$INSTALL_OWNER_FILE" "$INSTALL_OWNER"
ok 'restage preserves the previous install aside when a foreign directory blocks the install path'

fresh_case restage-backup-race
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for backup-race restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
DEV_GNOME_TEST_MV_RACE=backup
invoke --live-restage
DEV_GNOME_TEST_MV_RACE=
[[ "$CODE" -eq 1 ]] || fail "backup-race restage exited $CODE, expected 1"
[[ -e "$WORK/mv-race.marker" ]] || fail 'backup-race injection never fired'
[[ ! -e "$INSTALL" && ! -L "$INSTALL" ]] || fail 'rollback installed a foreign backup'
backup_path="$(find "$(dirname -- "$INSTALL")" -maxdepth 2 -path '*/.omnitiler-restage-old.*/previous' -print -quit)"
[[ "$(cat "$backup_path/foreign.txt")" == 'foreign sentinel' ]] || fail 'rollback modified a foreign backup'
[[ "$(cat "$backup_path.saved/extension.js")" == 'previous bundle' ]] || fail 'rollback removed the displaced previous install'
ok 'restage does not restore a backup whose identity changed'

fresh_case restage-backup-remove-failure
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for backup-removal failure exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
DEV_GNOME_TEST_BACKUP_REMOVE_FAIL=1 invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "backup-removal failure exited $CODE, expected 1"
assert_contains "$OUT" 'could not remove the previous-install backup'
if grep -Fq -- 'could not restore' "$OUT"; then
  fail 'restage attempted rollback after successfully replacing the install'
fi
[[ "$(cat "$INSTALL/extension.js")" == 'fake extension bundle' ]] \
  || fail 'backup-removal failure undid the restage'
backup_path="$(find "$(dirname -- "$INSTALL")" -maxdepth 2 -path '*/.omnitiler-restage-old.*/previous' -print -quit)"
[[ "$(cat "$backup_path/extension.js")" == 'previous bundle' ]] \
  || fail 'backup-removal failure discarded the previous install'
ok 'backup removal failure leaves the successful restage in place without rollback'

# Ancestor swapped during the staging copy: identity recheck and
# cleanup must both refuse, leaving the foreign staging copy in place.
fresh_case restage-ancestor-race
invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "setup live for ancestor-race restage exited $CODE"; }
printf 'previous bundle\n' > "$INSTALL/extension.js"
rm -f -- "$WORK/cp-race.marker"
DEV_GNOME_TEST_CP_RACE=ancestor
invoke --live-restage
DEV_GNOME_TEST_CP_RACE=
[[ "$CODE" -eq 1 ]] || fail "ancestor-race restage exited $CODE, expected 1"
[[ -e "$WORK/cp-race.marker" ]] || fail 'ancestor-race injection never fired (test harness broken)'
assert_contains "$OUT" 'changed since staging'
assert_contains "$OUT" 'path identity changed'
if grep -Fq -- 'refusing to restage through a symlinked path component' "$OUT"; then
  fail 'ancestor swap fired before staging existed (pre-staging recheck), not after the staging directory was created'
fi
[[ -L "$DATA/gnome-shell" ]] || fail 'ancestor-race restage removed the foreign symlink'
[[ "$(cat "$DATA/foreign-tree/extensions/$UUID/foreign.txt")" == 'foreign tree sentinel' ]] \
  || fail 'ancestor-race restage deleted or modified the foreign tree'
foreign_partial="$(find "$DATA/foreign-tree" -maxdepth 2 -name '.omnitiler-restage-new.*' -type d -print -quit)"
[[ -n "$foreign_partial" && -f "$foreign_partial/extension.js" ]] \
  || fail 'cleanup deleted the staging copy through the stale ancestor path (or staging never landed in the foreign tree)'
[[ "$(cat "$DATA/real-gnome-shell/extensions/$UUID/extension.js")" == 'previous bundle' ]] \
  || fail 'ancestor-race restage modified the previous install'
ok 'restage refuses on the post-staging identity recheck and cleanup leaves the foreign staging copy in place'

# Conflicting modes and restage without any install are refused.
fresh_case restage-conflict
invoke --live --live-restage
[[ "$CODE" -eq 1 ]] || fail "conflicting live modes exited $CODE, expected 1"
assert_contains "$OUT" 'choose only one of --live, --live-restage, --nested, --devkit, --live-remove-autostart and --live-remove-settings-desktop'
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "restage with no install exited $CODE, expected 1"
assert_contains "$OUT" 'refusing to restage'
ok 'conflicting modes and restage without an install are refused'

# --- Foreground (bare/verbose/trace) cases ------------------------------
# Fake Shell, broker and journal follower are real private children in a
# per-case temp tree; every desktop tool is faked, so no user session is
# touched. The staging proof under test is bundle diff plus the Shell
# process identity recorded at staging time.
FG_STATE="$WORK/fg-state"; FG_SHELL_PID=; FG_SCRIPT_PID=
fg_setup_state() { rm -rf -- "$FG_STATE"; mkdir -p -- "$FG_STATE"; export DEV_GNOME_TEST_STATE="$FG_STATE"; }
start_fake_shell() {
  stop_fake_shell
  local bin="$WORK/gnome-shell"
  [[ -x "$bin" ]] || { cp -L -- "$(type -P python3)" "$bin" && chmod +x "$bin"; } || fail 'fake shell: cannot copy python3'
  "$bin" -c 'import time; time.sleep(300)' & FG_SHELL_PID=$!
  printf '%s\n' "$FG_SHELL_PID" > "$FG_STATE/shell.pid"
  for _ in $(seq 1 50); do [[ -e "/proc/$FG_SHELL_PID/stat" ]] && break; sleep 0.05; done
}
stop_fake_shell() {
  if [[ -n "${FG_SHELL_PID:-}" ]]; then kill "$FG_SHELL_PID" 2>/dev/null || true; wait "$FG_SHELL_PID" 2>/dev/null || true; FG_SHELL_PID=; fi
  rm -f -- "$FG_STATE/shell.pid"
}
fg_bg() { : >"$OUT"; env --default-signal=INT,TERM PATH="$FAKE_BIN:$PATH" HOME="$WORK/home" XDG_DATA_HOME="$DATA" XDG_CONFIG_HOME="$CONFIG" XDG_RUNTIME_DIR="$RUNTIME" XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY="${DISPLAY_VALUE:-}" "$REAL_BASH" "$REPO_ROOT/scripts/dev-gnome.sh" "$@" >"$OUT" 2>&1 & FG_SCRIPT_PID=$!; }
wait_fg() { set +e; wait "$FG_SCRIPT_PID"; CODE=$?; FG_SCRIPT_PID=; set -e; }
fg_wait_for() { local i; for ((i=0;i<${3:-100};i++)); do grep -Fq -- "$2" "$1" 2>/dev/null && return 0; sleep 0.1; done; return 1; }
enabled_uuid() { grep -Fq -- "$UUID" "$FG_STATE/gsettings/org.gnome.shell__enabled-extensions" 2>/dev/null; }
fg_up() { fg_bg "$@"; fg_wait_for "$OUT" 'up (broker pid' 150 || { cat "$OUT" >&2; fail 'foreground session did not come up'; }; }
fg_stop() { kill -INT "$FG_SCRIPT_PID"; wait_fg; [[ "$CODE" -eq 130 ]] || fail "Ctrl+C exited $CODE, expected 130"; }
combined_log_path() { sed -n 's/.*combined log: \([^ ]*\).*/\1/p' "$OUT" | head -n 1; }
assert_order() { local a b; a="$(grep -nF -- "$2" "$1" | head -n 1 | cut -d: -f1)"; b="$(grep -nF -- "$3" "$1" | head -n 1 | cut -d: -f1)"; [[ -n "$a" && -n "$b" && "$a" -lt "$b" ]] || fail "$4 (lines ${a:-none}/${b:-none} in $1)"; }
DEBUG_FILE="$FG_STATE/gsettings/org.gnome.shell.extensions.omnitiler__debug-logging"
debug_value() { if [[ -f "$DEBUG_FILE" ]]; then cat -- "$DEBUG_FILE"; else printf 'UNSET'; fi; }
debug_reset() { local v; v="$(debug_value)"; [[ "$v" == UNSET || "$v" == false ]]; }
fg_wait_debug() { local i; for ((i=0;i<30;i++)); do [[ "$(debug_value)" == "$1" ]] && return 0; sleep 0.1; done; return 1; }
fg_setup() { fresh_case "$1"; fg_setup_state; mkdir -p -- "$CASE/state"; export XDG_STATE_HOME="$CASE/state"; DISPLAY_VALUE=fake-display; }
fg_stage_new_shell() { start_fake_shell; invoke "$@"; stop_fake_shell; start_fake_shell; }

fg_setup fg-usage
for cmd in bogus 'verbose trace' 'verbose --live' '--shortcut-recovery-autostart' '--scope-class a,b' '--scope-class OmniTilerTestWindow --scope-class kwrite'; do invoke $cmd; [[ "$CODE" -eq 1 ]] || fail "usage '$cmd' exited $CODE, expected 1"; done
[[ ! -e "$INSTALL" && ! -e "$FG_STATE/broker.log" ]] || fail 'refused usage staged an install or started a broker'
ok 'foreground usage and exact-scope refusals fail before staging or a broker'

fg_setup fg-main
start_fake_shell; invoke verbose
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "first stage exited $CODE"; }
assert_contains "$OUT" 'Log out and back in, then run the same command again.'
[[ -f "$INSTALL/metadata.json" && -f "$INSTALL/$INSTALL_OWNER_FILE" && ! -e "$FG_STATE/broker.log" ]] || fail 'first run did not stage only the marked install'
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
# Migration: an unchanged-bundle pending rerun restages the Settings
# entry even though the extension bundle needs no restage.
rm -f -- "$SETTINGS_DEST"
invoke verbose; assert_contains "$OUT" 'Log out and back in, then run the same command again.'
[[ ! -e "$FG_STATE/broker.log" ]] || fail 'pending rerun started a broker in the staging Shell'
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
assert_file_line "$SETTINGS_DEST" "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch"
# Migration likewise on a proven-fresh unchanged-bundle session start.
rm -f -- "$SETTINGS_DEST"
stop_fake_shell; start_fake_shell; fg_up verbose
assert_file_line "$SETTINGS_DEST" "$SETTINGS_OWNER_TAG"
assert_file_line "$SETTINGS_DEST" "Exec=$FAKE_TARGET/debug/omnitiler-settings-launch"
COMBINED="$(combined_log_path)"; [[ -n "$COMBINED" && -f "$COMBINED" ]] || fail 'no combined log path was printed'
assert_contains "$FG_STATE/journalctl.log" '--show-cursor'; assert_contains "$FG_STATE/journalctl.log" '--after-cursor'
assert_contains "$FG_STATE/journalctl.log" 's=test;42'
fg_wait_debug true || fail 'verbose session did not set debug-logging'
fg_wait_for "$COMBINED" 'fake broker stdout line' 50 || fail 'broker line missing from combined log'
fg_wait_for "$COMBINED" '[omnitiler] fake extension marker line' 50 || fail 'shell marker line missing from combined log'
if grep -Fq -- 'unrelated shell line' "$COMBINED"; then fail 'combined log contains an unrelated journal line'; fi
: > "$FG_STATE/order.log"; fg_stop
assert_contains "$OUT" "stopped; combined log: $COMBINED"
assert_order "$FG_STATE/order.log" 'gnome-extensions disable' 'broker-term' 'Ctrl+C order'
assert_order "$FG_STATE/order.log" 'broker-term' 'shortcuts-recover' 'Ctrl+C shortcut restore order'
debug_reset || fail "debug-logging was not reset on Ctrl+C (got $(debug_value))"
if enabled_uuid; then fail 'extension still enabled after Ctrl+C'; fi
fg_up; : > "$FG_STATE/recover-fail"; fg_stop; rm -f -- "$FG_STATE/recover-fail"
assert_contains "$OUT" 'warning: could not restore GNOME shortcuts'; assert_contains "$OUT" 'teardown incomplete'
fg_up; fg_stop
export DEV_GNOME_TEST_RUST_VERSION=2; fg_up; unset DEV_GNOME_TEST_RUST_VERSION; fg_stop
if grep -Fq -- 'Log out and back in' "$OUT"; then fail 'Rust-only rerun asked for a relogin'; fi
export DEV_GNOME_TEST_BUNDLE_VERSION=2; invoke
assert_contains "$OUT" 'Log out and back in, then run the same command again.'
[[ "$(cat -- "$INSTALL/extension.js")" == 'fake extension bundle v2' ]] || fail 'changed bundle was not installed'
stop_fake_shell; start_fake_shell; fg_up; fg_stop; unset DEV_GNOME_TEST_BUNDLE_VERSION
stop_fake_shell
ok 'first stage/relogin and pending rerun, fresh-Shell start with history cursor and combined log, Ctrl+C disable-before-broker with debug reset, unchanged and Rust-only reruns, changed-bundle relogin'

fg_setup fg-modes; fg_stage_new_shell trace
mkdir -p -- "$(dirname -- "$DEBUG_FILE")"; printf 'true\n' > "$DEBUG_FILE"
fg_up trace
assert_contains "$FG_STATE/broker.log" 'trace=1'; assert_contains "$FG_STATE/broker.log" 'args=planner-service --host gnome trace=1'
fg_stop; [[ "$(debug_value)" == true ]] || fail "user-true debug-logging was reset (got $(debug_value))"
rm -f -- "$DEBUG_FILE" "$FG_STATE/broker.log"; fg_up verbose
if grep -Fq -- 'trace=1' "$FG_STATE/broker.log" || grep -Fq -- '--debug' "$FG_STATE/broker.log"; then fail 'verbose session passed OMNITILER_TRACE=1 or --debug to the broker'; fi
fg_wait_debug true || fail 'verbose session did not set debug-logging'
fg_stop; debug_reset || fail "verbose-set debug-logging was not reset (got $(debug_value))"
stop_fake_shell
ok 'trace sets OMNITILER_TRACE=1 with unchanged broker argv and leaves user-true debug-logging untouched; verbose sets debug-logging without OMNITILER_TRACE or --debug and resets it'

fg_setup fg-scope; export DEV_GNOME_TEST_BUNDLE_SCOPE=1; fg_stage_new_shell --scope-class OmniTilerTestWindow
[[ "$(cat -- "$INSTALL/extension.js")" == 'fake extension bundle scope=OmniTilerTestWindow' ]] || fail 'exact scope did not reach the staged bundle'
fg_up --scope-class OmniTilerTestWindow; fg_stop; unset DEV_GNOME_TEST_BUNDLE_SCOPE
stop_fake_shell
ok 'exact scope reaches the bundle build and a scoped fresh-Shell session starts'

fg_setup fg-broker-death; fg_stage_new_shell; touch -- "$FG_STATE/broker-die"; invoke verbose
[[ "$CODE" -eq 3 ]] || { cat "$OUT" >&2; fail "broker death exited $CODE, expected broker status 3"; }
assert_contains "$FG_STATE/order.log" 'gnome-extensions disable'
debug_reset || fail "broker death did not reset debug-logging (got $(debug_value))"
if enabled_uuid; then fail 'extension still enabled after broker death'; fi
stop_fake_shell
ok 'broker death exits with the broker status after disabling and resetting debug-logging'

fg_setup fg-foreign; start_fake_shell
mkdir -p -- "$INSTALL"; cp -- "$REPO_ROOT/gnome/metadata.json" "$INSTALL/"; printf 'legacy bundle\n' > "$INSTALL/extension.js"
invoke; [[ "$CODE" -eq 1 ]] || fail "legacy install foreground exited $CODE, expected 1"
assert_contains "$OUT" 'error: just dev-gnome:'
[[ "$(cat -- "$INSTALL/extension.js")" == 'legacy bundle' && ! -e "$INSTALL/$INSTALL_OWNER_FILE" && ! -e "$FG_STATE/broker.log" ]] || fail 'legacy install was modified or a broker started'
printf '%s\n' "$INSTALL_OWNER" > "$INSTALL/$INSTALL_OWNER_FILE"; printf '{"uuid":"other@example.com"}\n' > "$INSTALL/metadata.json"; printf 'foreign bundle\n' > "$INSTALL/extension.js"
invoke; [[ "$CODE" -eq 1 ]] || fail "wrong-UUID foreground exited $CODE, expected 1"
[[ "$(cat -- "$INSTALL/extension.js")" == 'foreign bundle' && ! -e "$FG_STATE/broker.log" ]] || fail 'wrong-UUID install was modified or a broker started'
stop_fake_shell
ok 'unmarked legacy and wrong-UUID installs are refused untouched in the foreground'

fg_setup fg-broker-owned; fg_stage_new_shell; touch -- "$FG_STATE/broker-other-owner"; invoke
[[ "$CODE" -eq 1 ]] || fail "foreign-broker foreground exited $CODE, expected 1"
assert_contains "$OUT" '999999'
[[ ! -e "$FG_STATE/broker.log" ]] || fail 'foreign-broker refusal started our broker'
stop_fake_shell
ok 'an existing foreign broker is refused with its bus-resolved pid'

# High-volume regression: the coproc tee must mirror well over a
# pipe buffer (64 KiB) to both the combined log and stdout, and one
# INT must still end the session promptly (bounded wait, never a
# second signal). On the old script the tee blocked on its unread
# coproc stdout pipe, so the last flood line never arrived.
fg_setup fg-flood; fg_stage_new_shell; touch -- "$FG_STATE/broker-flood"
: > "$FG_STATE/order.log"; fg_up
COMBINED="$(combined_log_path)"; [[ -n "$COMBINED" && -f "$COMBINED" ]] || fail 'flood case: no combined log path was printed'
flood_seen=0
for ((i=0;i<150;i++)); do
  if grep -Fxq -- 'flood-line-3000 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' "$COMBINED" 2>/dev/null && grep -Fxq -- 'flood-line-3000 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' "$OUT" 2>/dev/null; then flood_seen=1; break; fi
  sleep 0.1
done
if [[ "$flood_seen" -ne 1 ]]; then
  kill -KILL "$FG_SCRIPT_PID" 2>/dev/null || true
  [[ -f "$FG_STATE/broker.pid" ]] && kill -KILL "$(cat -- "$FG_STATE/broker.pid")" 2>/dev/null || true
  wait "$FG_SCRIPT_PID" 2>/dev/null || true; FG_SCRIPT_PID=
  fail 'flood last line did not reach both combined log and stdout (tee blocked?)'
fi
[[ "$(grep -c '^flood-line-' "$COMBINED")" -eq 3000 ]] || fail 'combined log does not hold every flood line'
[[ "$(grep -c '^flood-line-' "$OUT")" -eq 3000 ]] || fail 'stdout does not hold every flood line'
kill -INT "$FG_SCRIPT_PID"
flood_exited=0
for ((i=0;i<100;i++)); do kill -0 "$FG_SCRIPT_PID" 2>/dev/null || { flood_exited=1; break; }; sleep 0.1; done
if [[ "$flood_exited" -ne 1 ]]; then kill -KILL "$FG_SCRIPT_PID" 2>/dev/null || true; wait "$FG_SCRIPT_PID" 2>/dev/null || true; FG_SCRIPT_PID=; fail 'one INT did not end the flooded foreground session within 10s'; fi
wait_fg
[[ "$CODE" -eq 130 ]] || fail "flood Ctrl+C exited $CODE, expected 130"
assert_contains "$OUT" "stopped; combined log: $COMBINED"
assert_order "$FG_STATE/order.log" 'gnome-extensions disable' 'broker-term' 'flood Ctrl+C order'
assert_order "$FG_STATE/order.log" 'broker-term' 'shortcuts-recover' 'flood Ctrl+C shortcut restore order'
debug_reset || fail 'flood Ctrl+C did not leave debug-logging unset/false'
if enabled_uuid; then fail 'extension still enabled after flood Ctrl+C'; fi
stop_fake_shell
ok 'over 64 KiB through the coproc tee reaches both combined log and stdout complete, and one bounded INT tears down in order'

printf 'dev-gnome autostart self-test: %d passed\n' "$PASS"
