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
REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
AUTOSTART_NAME=omnitiler-gnome-shortcuts-recover.desktop
OWNER_TAG='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh --live'
UUID=omnitiler@omnitiler.com
export UUID
INSTALL_OWNER='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh'
INSTALL_OWNER_FILE=.omnitiler-staged-owner
WORK="$(mktemp -d)"
PASS=0

cleanup() {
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
  *) : ;;
esac
EOF
cat > "$FAKE_BIN/gnome-extensions" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$DEV_GNOME_TEST_EXTENSIONS_LOG"
if [[ -n "${DEV_GNOME_TEST_EXTENSIONS_LIST:-}" ]]; then
  printf '%s\n' "$DEV_GNOME_TEST_EXTENSIONS_LIST"
fi
exit 0
EOF
cat > "$FAKE_BIN/npm" <<'EOF'
#!/usr/bin/env bash
if [[ -n "${DEV_GNOME_TEST_BUNDLE_FAIL:-}" ]]; then
  printf 'fake bundle build failure\n' >&2
  exit 7
fi
printf 'fake extension bundle\n' > "$OMNITILER_GNOME_BUNDLE"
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
if [[ -n "${DEV_GNOME_TEST_CARGO_FAIL:-}" ]]; then
  printf 'fake cargo must not run in this case\n' >&2
  exit 1
fi
case "${1:-}" in
  build)
    mkdir -p -- "__FAKE_TARGET__/debug"
    # Keep the fixture broker alive until the nested launcher tears it down.
    printf '%s\n' '#!/usr/bin/env bash' 'exec 9<>"$DEV_GNOME_TEST_BROKER_FIFO"' \
      'read -r -u 9' > "__FAKE_TARGET__/debug/omnitiler"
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
    DEV_GNOME_TEST_CARGO_FAIL="${DEV_GNOME_TEST_CARGO_FAIL:-}" \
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
  for tool in gnome-shell gnome-extensions npm glib-compile-schemas; do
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

# Ordinary --live stages no autostart entry and never builds the
# planner (the fake cargo fails the run if it is invoked at all).
fresh_case live-ordinary
DEV_GNOME_TEST_CARGO_FAIL=1
invoke --live
DEV_GNOME_TEST_CARGO_FAIL=
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "ordinary live exited $CODE"; }
assert_contains "$OUT" 'Installed omnitiler@omnitiler.com (not enabled)'
assert_not_contains "$OUT" 'Staged GNOME autostart shortcut recovery'
[[ -f "$INSTALL/metadata.json" ]] || fail 'ordinary live did not install the extension'
[[ ! -e "$CONFIG/autostart" ]] || fail 'ordinary live created the autostart area'
ok 'ordinary live stages no autostart entry and never builds the planner'

# Ordinary --live does not even look at the autostart area: a foreign
# entry there neither blocks the staging nor is modified.
fresh_case live-ordinary-foreign
mkdir -p -- "$(dirname -- "$DEST")"
printf 'foreign entry\n' > "$DEST"
DEV_GNOME_TEST_CARGO_FAIL=1
invoke --live
DEV_GNOME_TEST_CARGO_FAIL=
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "ordinary live with foreign entry exited $CODE"; }
[[ -f "$INSTALL/metadata.json" ]] || fail 'ordinary live did not install the extension beside a foreign entry'
[[ "$(cat "$DEST")" == 'foreign entry' ]] || fail 'ordinary live modified a foreign autostart entry'
ok 'ordinary live ignores a foreign autostart entry'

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
assert_contains "$OUT" 'choose only one of --live, --live-restage, --nested, --devkit and --live-remove-autostart'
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

# --live stamps its install with the ownership marker naming the
# expected UUID in non-symlink metadata, and stays non-overwriting:
# a rerun still refuses any existing install.
fresh_case live-marker
DEV_GNOME_TEST_CARGO_FAIL=1
invoke --live
DEV_GNOME_TEST_CARGO_FAIL=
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

# Fresh --live must not require jq: the bundle is trusted repo
# content and is only stamped with the exact marker line.
fresh_case live-no-jq
no_jq_bin="$WORK/live-no-jq-bin"
make_isolated_bin "$no_jq_bin" jq
DEV_GNOME_TEST_ISOLATED_BIN="$no_jq_bin" DEV_GNOME_TEST_EXPECT_MISSING=jq invoke --live
[[ "$CODE" -eq 0 ]] || { cat "$OUT" >&2; fail "live without jq exited $CODE"; }
assert_file_line "$INSTALL/$INSTALL_OWNER_FILE" "$INSTALL_OWNER"
ok 'fresh live stages the marked install without jq'

# --live-restage replaces a marked staged install, keeps the marker,
# and never commands the running Shell (no gnome-extensions call).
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
assert_contains "$OUT" 'choose only one of --live, --live-restage, --nested, --devkit and --live-remove-autostart'
invoke --live-restage
[[ "$CODE" -eq 1 ]] || fail "restage with no install exited $CODE, expected 1"
assert_contains "$OUT" 'refusing to restage'
ok 'conflicting modes and restage without an install are refused'

printf 'dev-gnome autostart self-test: %d passed\n' "$PASS"
