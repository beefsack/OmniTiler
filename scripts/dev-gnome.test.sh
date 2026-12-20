#!/usr/bin/env bash
set -euo pipefail

# Focused hermetic checks for the GNOME autostart staging in
# scripts/dev-gnome.sh: ordinary --live stages no autostart entry and
# never builds the planner; only --live --shortcut-recovery-autostart
# stages a collision-safe, ownership-tagged entry pointing at the
# worktree-built planner binary, the flag is refused with every other
# mode, --live-remove-autostart (unconditional) removes only that
# tagged regular file, and --nested/--devkit never touch the autostart
# area. All tools that would launch a Shell, build the real bundle or
# run the planner are faked; the planner binary created by the fake
# cargo build is never executed by the live path and exits immediately
# when the nested path spawns it.
REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
AUTOSTART_NAME=omnitiler-gnome-shortcuts-recover.desktop
OWNER_TAG='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh --live'
UUID=omnitiler@omnitiler.com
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
exit 0
EOF
cat > "$FAKE_BIN/npm" <<'EOF'
#!/usr/bin/env bash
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
cat > "$FAKE_BIN/jq" <<'EOF'
#!/usr/bin/env bash
sed -n 's/.*"target_directory"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p'
EOF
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

run_script() {
  local data="$1" config="$2" runtime="$3" display="$4"
  shift 4
  env PATH="$FAKE_BIN:$PATH" \
    HOME="$WORK/home" \
    XDG_DATA_HOME="$data" \
    XDG_CONFIG_HOME="$config" \
    XDG_RUNTIME_DIR="$runtime" \
    XDG_CURRENT_DESKTOP=GNOME \
    XDG_SESSION_TYPE=wayland \
    WAYLAND_DISPLAY="$display" \
    DEV_GNOME_TEST_RACE="${DEV_GNOME_TEST_RACE:-}" \
    DEV_GNOME_TEST_CARGO_FAIL="${DEV_GNOME_TEST_CARGO_FAIL:-}" \
    bash "$REPO_ROOT/scripts/dev-gnome.sh" "$@"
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
assert_contains "$OUT" 'choose only one of --live, --nested, --devkit and --live-remove-autostart'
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

printf 'dev-gnome autostart self-test: %d passed\n' "$PASS"
