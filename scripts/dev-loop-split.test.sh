#!/usr/bin/env bash
set -uo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
FAKE_BIN="$WORK/fake-tools"
OUTPUT="$WORK/output.log"
ISOLATED_JUSTFILE="$WORK/justfile.isolated"
PASS=0
FAIL=0
EXIT=0

# Real /proc pid of this shell (equals $$ except under pid-translating
# wrappers); the kill shim and cleanup match fixture parentage against it
# as well as $$, never against a bare numeric pid.
TEST_SHELL_PID=$$
TEST_SHELL_REAL_PID=""
if IFS= read -r _test_self_stat < "/proc/self/stat" 2>/dev/null; then
  TEST_SHELL_REAL_PID="${_test_self_stat%% *}"
fi
[[ "$TEST_SHELL_REAL_PID" =~ ^[0-9]+$ ]] || TEST_SHELL_REAL_PID="$TEST_SHELL_PID"
export OMNITILER_TEST_SHELL_PID="$TEST_SHELL_PID"
export OMNITILER_TEST_SHELL_REAL_PID="$TEST_SHELL_REAL_PID"
unset _test_self_stat
JUST_ASYNC_PID=""
JUST_ASYNC_PGID=""

proc_pgid() {
  local pid="$1" line rest state ppid pgrp
  [[ "$pid" =~ ^[0-9]+$ ]] || return 1
  IFS= read -r line < "/proc/$pid/stat" 2>/dev/null || return 1
  rest="${line##*) }"
  [[ "$rest" != "$line" ]] || return 1
  read -r state ppid pgrp _ <<<"$rest"
  [[ "$pgrp" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$pgrp"
}

# Kill only this shell's own background jobs (fixtures and the async just
# tree), plus the async tree's process group when its leader pgid was
# verified while it lived. Never scan global pid tables or signal a group
# derived from an unverified pid. TERM first, then KILL survivors (a
# TERM-ignoring fixture must not orphan), then wait/reap every job.
cleanup_children() {
  set +e
  local own_jobs="" pid="" alive=0 async_pgid="" now_pgid=""
  local -a own_pids=()
  own_jobs="$(jobs -p 2>/dev/null || true)"
  while IFS= read -r pid; do
    [[ "$pid" =~ ^[0-9]+$ ]] && own_pids+=("$pid")
  done <<<"$own_jobs"
  # Verify the async group at cleanup entry while the leader lives; a
  # PGID retained from a verified-alive check stays authoritative for
  # post-leader survivors in that owned group. Never signal a group
  # that was not verified either way.
  if [[ -n "${JUST_ASYNC_PID:-}" && -d "/proc/$JUST_ASYNC_PID" ]]; then
    now_pgid="$(proc_pgid "$JUST_ASYNC_PID" 2>/dev/null || true)"
    if [[ "$now_pgid" == "$JUST_ASYNC_PID" ]]; then
      JUST_ASYNC_PGID="$JUST_ASYNC_PID"
      async_pgid="$JUST_ASYNC_PGID"
    fi
  elif [[ -n "${JUST_ASYNC_PGID:-}" && "${JUST_ASYNC_PGID:-}" == "${JUST_ASYNC_PID:-}" ]]; then
    async_pgid="$JUST_ASYNC_PGID"
  fi
  if [[ -n "$async_pgid" ]]; then
    kill -TERM -- "-$async_pgid" 2>/dev/null || true
  fi
  for pid in ${own_pids[@]+"${own_pids[@]}"}; do
    kill -TERM "$pid" 2>/dev/null || true
  done
  for _ in $(seq 1 25); do
    alive=0
    for pid in ${own_pids[@]+"${own_pids[@]}"}; do
      if kill -0 "$pid" 2>/dev/null; then alive=1; break; fi
    done
    [[ "$alive" -eq 0 ]] && break
    sleep 0.2
  done
  for pid in ${own_pids[@]+"${own_pids[@]}"}; do
    if kill -0 "$pid" 2>/dev/null; then kill -KILL "$pid" 2>/dev/null || true; fi
  done
  if [[ -n "$async_pgid" ]]; then
    kill -KILL -- "-$async_pgid" 2>/dev/null || true
  fi
  for pid in ${own_pids[@]+"${own_pids[@]}"}; do
    wait "$pid" 2>/dev/null || true
  done
}

cleanup() {
  trap - EXIT INT TERM
  cleanup_children
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

make_fake_tools() {
  mkdir -p "$FAKE_BIN/bin"
  # Kill shim sourced via BASH_ENV by every bash in the isolated just tree
  # (recipes and fake tools). Synthetic planner/tray PIDs from fake /proc
  # and fake bus replies (4242, 434343, ...) must never receive real
  # signals: a foreign process may own that number, notably in a PID
  # namespace, and TERMing it cascades teardown timeouts. Only owned PIDs
  # are signalled for real: direct children of the calling shell (recipe
  # followers, launched tray) and direct children of the test shell
  # (planner/tray fixtures the test itself spawned). All other PIDs are
  # simulated: signal 0 reports no such process and other signals report
  # success without delivering anything, so production wait loops observe
  # a synthetic process exiting exactly as on a host where it never existed.
  cat > "$FAKE_BIN/kill-shim.sh" <<'EOF'
_omnitiler_kill_owned() {
  local target="$1" line rest state ppid self_real
  [[ "$target" =~ ^[0-9]+$ ]] || return 1
  [[ -r "/proc/$target/stat" ]] || return 1
  IFS= read -r line < "/proc/$target/stat" 2>/dev/null || return 1
  rest="${line##*) }"
  [[ "$rest" != "$line" ]] || return 1
  read -r state ppid _ <<<"$rest"
  if [[ -n "${OMNITILER_TEST_SHELL_PID:-}" && "$ppid" == "$OMNITILER_TEST_SHELL_PID" ]]; then return 0; fi
  if [[ -n "${OMNITILER_TEST_SHELL_REAL_PID:-}" && "$ppid" == "$OMNITILER_TEST_SHELL_REAL_PID" ]]; then return 0; fi
  if [[ "$ppid" == "$$" ]]; then return 0; fi
  IFS= read -r line < "/proc/self/stat" 2>/dev/null || return 1
  self_real="${line%% *}"
  [[ "$ppid" == "$self_real" ]] && return 0
  return 1
}
kill() {
  local sig="" pid="" rc=0
  while [[ $# -gt 0 ]]; do
    case "$1" in
      -0) sig=0; shift ;;
      -s) [[ $# -ge 2 ]] || return 1; sig="$2"; shift 2 ;;
      -s*) sig="${1#-s}"; shift ;;
      -[A-Za-z]*) sig="${1#-}"; shift ;;
      -[0-9]*) sig="${1#-}"; shift ;;
      --) shift; break ;;
      *) break ;;
    esac
  done
  [[ $# -gt 0 ]] || return 1
  for pid in "$@"; do
    if _omnitiler_kill_owned "$pid"; then
      if [[ "$sig" == "0" ]]; then
        builtin kill -0 -- "$pid" 2>/dev/null || rc=1
      elif [[ -n "$sig" ]]; then
        builtin kill "-$sig" -- "$pid" 2>/dev/null || rc=1
      else
        builtin kill -- "$pid" 2>/dev/null || rc=1
      fi
    elif [[ "$sig" == "0" ]]; then
      rc=1
    fi
  done
  return "$rc"
}
EOF
  export BASH_ENV="$FAKE_BIN/kill-shim.sh"
  cat > "$FAKE_BIN/bin/busctl" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
state="${FAKE_STATE_DIR:?}"
case "$*" in
  *"GetNameOwner s com.omnitiler.Planner"*)
    if [[ -f "$state/block-planner-owner" ]] && grep -Fq "setsid " "${FAKE_CALL_LOG:?}" 2>/dev/null; then
      # Blocked-probe mode (early-INT case only): announce this pid, emit
      # the owner reply the unblocked path below returns after its delay,
      # then replace this shell with one sleeper. Caught SIGINT resets to
      # default on exec and there are no loop iterations or child forks
      # left to absorb a group INT, so the sleeper dies at once and the
      # recipe's command substitution unblocks. The pid is the same
      # before and after exec, so readiness must check /proc cmdline,
      # not merely this pid file (written pre-exec).
      printf '%s\n' "$$" > "$state/blocked-planner-probe.pid"
      printf 's ":1.50"\n'
      exec sleep 20
    fi
    # On a real bus the name disappears once the old owner exits, whereas fake
    # proc state stays behind; during a real-PID handoff (next-owner-pid set),
    # do not advertise a dead owner before fake setsid promotes the replacement.
    if [[ -f "$state/next-owner-pid" ]]; then
      owner_pid="$(cat "$state/owner-pid" 2>/dev/null || true)"
      if [[ "$owner_pid" =~ ^[0-9]+$ ]] && ! kill -0 "$owner_pid" 2>/dev/null; then
        exit 1
      fi
    fi
    if [[ -f "$state/planner-owned" ]]; then
      printf 's ":1.50"\n'
      exit 0
    elif grep -Fq "setsid " "${FAKE_CALL_LOG:?}" 2>/dev/null; then
      printf 's ":1.50"\n'
      exit 0
    else
      exit 1
    fi ;;
  *"GetConnectionUnixProcessID s :1.50"*)
    pid="$(cat "$state/owner-pid" 2>/dev/null || printf '4242')"
    printf '{"type":"u","data":[%s]}\n' "$pid" ;;
  *"GetNameOwner s com.omnitiler.Tray"*)
    if [[ -f "$state/block-tray-owner" ]] && grep -Fq " tray" "${FAKE_CALL_LOG:?}" 2>/dev/null; then
      # Blocked-probe mode (early-INT case only), mirroring the planner
      # probe above: announce this pid, emit the owner reply the
      # unblocked path below returns after its delay, then replace this
      # shell with one sleeper. Caught SIGINT resets to default on exec
      # and there are no loop iterations or child forks left to absorb
      # a group INT, so the sleeper dies at once and the recipe's
      # command substitution unblocks. The pid is the same before and
      # after exec, so readiness must check /proc cmdline, not merely
      # this pid file (written pre-exec).
      printf '%s\n' "$$" > "$state/blocked-tray-probe.pid"
      printf 's ":1.60"\n'
      exec sleep 20
    elif [[ -f "$state/tray-never-owned" ]]; then
      exit 1
    elif [[ -f "$state/tray-owned" ]]; then
      printf 's ":1.60"\n'
      exit 0
    elif grep -Fq " tray" "${FAKE_CALL_LOG:?}" 2>/dev/null; then
      printf 's ":1.60"\n'
      exit 0
    else
      exit 1
    fi ;;
  *"GetConnectionUnixProcessID s :1.60"*)
    pid="$(cat "$state/tray-owner-pid" 2>/dev/null || printf '434343')"
    printf '{"type":"u","data":[%s]}\n' "$pid" ;;
  *"GetNameOwner s org.kde.KWin"*)
    if [[ -f "$state/kwin-unowned" ]]; then
      exit 1
    fi
    printf '{"type":"s","data":[":1.99"]}\n'
    exit 0 ;;
  *"GetConnectionUnixProcessID s :1.99"*)
    pid="$(cat "$state/kwin-pid" 2>/dev/null || printf '5151')"
    printf '{"type":"u","data":[%s]}\n' "$pid" ;;
  *"isEffectSupported"*)
    printf 'isEffectSupported %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
    if [[ -f "$state/effect-supported-fail" ]]; then
      exit 1
    elif [[ -f "$state/effect-supported-malformed" ]]; then
      printf '{"type":"b","data":[true,false]}\n'
      exit 0
    fi
    if [[ "$*" == *"omnitiler-active-border"* ]]; then
      printf '{"type":"b","data":[%s]}\n' "$(cat "$state/effect-border-supported" 2>/dev/null || printf 'true')"
    else
      exit 1
    fi ;;
  *"isEffectLoaded"*)
    printf 'isEffectLoaded %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
    if [[ -f "$state/effect-loaded-fail" ]]; then
      exit 1
    elif [[ -f "$state/effect-loaded-malformed" ]]; then
      printf '{"type":"b","data":[true,false]}\n'
      exit 0
    fi
    if [[ "$*" == *"omnitiler-active-border"* ]]; then
      printf '{"type":"b","data":[%s]}\n' "$(cat "$state/effect-border-loaded" 2>/dev/null || printf 'false')"
    else
      exit 1
    fi ;;
  *"unloadEffect"*)
    printf 'unloadEffect %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
    if [[ -f "$state/effect-unload-fail" ]]; then
      exit 1
    fi
    if [[ "$*" != *"omnitiler-active-border"* ]]; then
      exit 1
    fi
    printf 'false\n' > "$state/effect-border-loaded"
    printf '{"type":"b","data":[true]}\n'
    exit 0 ;;
  *"loadEffect"*)
    printf 'loadEffect %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
    if [[ -f "$state/effect-load-fail" ]]; then
      exit 1
    fi
    if [[ "$*" != *"omnitiler-active-border"* ]]; then
      exit 1
    fi
    printf 'true\n' > "$state/effect-border-loaded"
    printf '{"type":"b","data":[true]}\n'
    exit 0 ;;
  *"isScriptLoaded"*)
    if [[ -f "$state/loaded-call-fail" ]]; then
      exit 1
    elif [[ -f "$state/loaded-malformed" ]]; then
      printf '{"type":"b","data":[true,false]}\n'
    elif [[ -f "$state/loaded" ]]; then
      printf '{"type":"b","data":[%s]}\n' "$(cat "$state/loaded")"
    else
      printf '{"type":"b","data":[false]}\n'
    fi ;;
  *"status com.omnitiler.Planner"*)
    exit 0 ;;
  *)
    exit 1 ;;
esac
EOF
  cat > "$FAKE_BIN/bin/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'cargo %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
printf 'cargo-plasma-kcmshell6=%s\n' "${OMNITILER_KCMSHELL6:-empty}" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/cargo-fails" ]]; then
  echo "fake cargo: simulated build failure" >&2
  exit 1
fi
bin="${OMNITILER_BIN:?}"
mkdir -p "${bin%/*}"
[[ -x "$bin" ]] || { printf '#!/usr/bin/env bash\nexit 0\n' > "$bin"; chmod +x "$bin"; }
exit 0
EOF
  cat > "$FAKE_BIN/bin/npm" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'npm %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/npm-fails" ]]; then
  echo "fake npm: simulated build failure" >&2
  exit 1
fi
kwin_dir="${OMNITILER_KWIN_DIR:-}"
prev=""
for a in "$@"; do
  if [[ "$prev" == "--prefix" ]]; then
    kwin_dir="$a"
  fi
  prev="$a"
done
if [[ -n "$kwin_dir" ]]; then
  mkdir -p "$kwin_dir/contents/code"
  [[ -f "$kwin_dir/contents/code/main.js" ]] || printf '// fake kwin bundle\n' > "$kwin_dir/contents/code/main.js"
fi
exit 0
EOF
  cat > "$FAKE_BIN/bin/cmake" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'cmake %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/cmake-fails" ]]; then
  echo "fake cmake: simulated build failure" >&2
  exit 1
fi
build_dir="${OMNITILER_NATIVE_BUILD:-}"
if [[ -z "$build_dir" ]]; then
  prev=""
  for a in "$@"; do
    if [[ "$prev" == "-B" ]]; then
      build_dir="$a"
    fi
    case "$a" in -B*) build_dir="${a#-B}" ;; esac
    if [[ "$prev" == "--build" ]]; then
      build_dir="$a"
    fi
    prev="$a"
  done
fi
if [[ -n "$build_dir" ]]; then
  mkdir -p "$build_dir/bin/kwin/effects/plugins" "$build_dir/bin/kwin/effects/configs" "$build_dir/bin/kwin/scripts/configs"
  [[ -f "$build_dir/bin/kwin/effects/plugins/omnitiler-active-border.so" ]] || printf 'fake-effect' > "$build_dir/bin/kwin/effects/plugins/omnitiler-active-border.so"
  [[ -f "$build_dir/bin/kwin/effects/configs/omnitiler-active-border_config.so" ]] || printf 'fake-kcm' > "$build_dir/bin/kwin/effects/configs/omnitiler-active-border_config.so"
  [[ -f "$build_dir/bin/kwin/scripts/configs/omnitiler-kwin_config.so" ]] || printf 'fake-script-kcm' > "$build_dir/bin/kwin/scripts/configs/omnitiler-kwin_config.so"
fi
exit 0
EOF
  cat > "$FAKE_BIN/bin/devenv" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'devenv %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
cargo build
EOF
  cat > "$FAKE_BIN/bin/setsid" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'setsid %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
printf 'setsid-env TRACE=%s\n' "${OMNITILER_TRACE:-0}" >> "${FAKE_CALL_LOG:?}"
printf 'setsid-runtime XDG_RUNTIME_DIR=%s DBUS_SESSION_BUS_ADDRESS=%s\n' "${XDG_RUNTIME_DIR:-}" "${DBUS_SESSION_BUS_ADDRESS:-}" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/next-owner-pid" ]]; then
  mv -f -- "${FAKE_STATE_DIR:?}/next-owner-pid" "${FAKE_STATE_DIR:?}/owner-pid"
fi
# Blocked-child mode: this one process ignores INT (ignored dispositions
# survive exec), records its own pid as the readiness pid, then execs a
# real sleep that never proves D-Bus ownership. The recipe's $! pin is
# this same pid/process, so a TERM from recipe rollback proves the real
# launch pin directly, with no secondary child to track.
case " $* " in
  *" planner-service "*)
    if [[ -f "${FAKE_STATE_DIR:?}/block-planner-launch" ]]; then
      trap '' INT
      printf '%s\n' "$$" > "${FAKE_STATE_DIR:?}/blocked-planner.pid"
      exec sleep 300
    fi
    ;;
  *" tray "*)
    if [[ -f "${FAKE_STATE_DIR:?}/block-tray-launch-term2" ]]; then
      # Timeout-interrupt mode: ignore INT, count TERMs in the state
      # file and exit on the second. The production timeout branch
      # sends the first TERM and waits; cleanup after a group INT must
      # send the second, which only happens if the timeout branch has
      # not already marked the launch stopped. The counter and TERM
      # trap are installed before the pid is published, so the pid
      # file is an exact readiness signal (no TERM can be counted
      # before the trap exists or missed by an uninitialised counter).
      trap '' INT
      printf '0\n' > "${FAKE_STATE_DIR:?}/blocked-tray-term-count"
      trap 'n="$(cat "${FAKE_STATE_DIR:?}/blocked-tray-term-count" 2>/dev/null || printf 0)"; n=$((n + 1)); printf "%s\n" "$n" > "${FAKE_STATE_DIR:?}/blocked-tray-term-count"; if [[ "$n" -ge 2 ]]; then exit 0; fi' TERM
      printf '%s\n' "$$" > "${FAKE_STATE_DIR:?}/blocked-tray-term2.pid"
      while :; do sleep 0.2; done
    fi
    if [[ -f "${FAKE_STATE_DIR:?}/block-tray-launch" ]]; then
      trap '' INT
      printf '%s\n' "$$" > "${FAKE_STATE_DIR:?}/blocked-tray.pid"
      exec sleep 300
    fi
    ;;
esac
exit 0
EOF
  cat > "$FAKE_BIN/bin/systemctl" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'unknown\n'
exit 0
EOF
  cat > "$FAKE_BIN/bin/tail" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'tail %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
is_follower=0
for a in "$@"; do
  case "$a" in *dev-planner-stream*|*dev-kwin-stream*) is_follower=1 ;; esac
done
if [[ "$is_follower" -eq 1 ]]; then
  if [[ "${FAKE_TAIL_FOLLOW_BLOCK:-0}" == "1" ]]; then
    printf '%s\n' "$$" >> "${FAKE_STATE_DIR:?}/tail-follow-block.pids"
    exec sleep 1000
  fi
  sleep 0.2
  for a in "$@"; do
    if [[ -f "$a" ]]; then cat -- "$a" 2>/dev/null || true; fi
  done
  exit 0
fi
if [[ "${FAKE_UPSTREAM_FOLLOW_BLOCK:-0}" == "1" ]]; then
  printf '%s\n' "$$" >> "${FAKE_STATE_DIR:?}/tail-block.pids"
  exec sleep 1000
fi
for a in "$@"; do
  if [[ -f "$a" ]]; then
    echo "fake-planner-line"
    break
  fi
done
exit 0
EOF
  cat > "$FAKE_BIN/bin/journalctl" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'journalctl %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
echo "omnitiler:plan:cmd=plan-1-p1 kind=admit windows=1 outcome=planned-applied"
echo "omnitiler:route-diag:drag-pull action=dispatch"
if [[ "${FAKE_UPSTREAM_FOLLOW_BLOCK:-0}" == "1" ]]; then
  printf '%s\n' "$$" >> "${FAKE_STATE_DIR:?}/journal-block.pids"
  exec sleep 1000
fi
exit 0
EOF
  cat > "$FAKE_BIN/bin/kcmshell6" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
  chmod +x "$FAKE_BIN/bin/busctl" "$FAKE_BIN/bin/cargo" "$FAKE_BIN/bin/npm" "$FAKE_BIN/bin/cmake" "$FAKE_BIN/bin/devenv" "$FAKE_BIN/bin/setsid" "$FAKE_BIN/bin/systemctl" "$FAKE_BIN/bin/tail" "$FAKE_BIN/bin/journalctl" "$FAKE_BIN/bin/kcmshell6"
  cat > "$FAKE_BIN/bin/nix" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'nix %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
state="${FAKE_STATE_DIR:?}"
if [[ "${1:-}" == "path-info" ]]; then
  target="${@: -1}"
  if [[ -f "$state/nix-path-info-fail" ]]; then
    echo "fake nix: simulated path-info failure" >&2
    exit 1
  fi
  printf '%s\n' "${FAKE_DRV:?}"
  exit 0
fi
if [[ "${1:-}" == "derivation" ]]; then
  printf '{"%s":{"outputs":{"out":{"path":"%s"},"dev":{"path":"%s"}}}}\n' "${FAKE_DRV:?}" "${FAKE_STORE_PATH:?}" "${FAKE_DEV_OUT:?}"
  exit 0
fi
if [[ "${1:-}" == "build" ]]; then
  [[ "${2:-}" == "${FAKE_DRV:?}^dev" ]] || { echo "fake nix: expected exact dev output" >&2; exit 2; }
  mkdir -p "${FAKE_DEV_OUT:?}/lib/cmake/KWin"
  printf '# realized KWinConfig\n' > "${FAKE_DEV_OUT:?}/lib/cmake/KWin/KWinConfig.cmake"
  exit 0
fi
if [[ "${1:-}" == "develop" ]]; then
  if [[ -f "$state/nix-develop-fail" ]]; then
    echo "fake nix: simulated develop failure" >&2
    exit 1
  fi
  shift
  shift || true
  [[ "${1:-}" == "--command" ]] || { echo "fake nix: expected --command" >&2; exit 2; }
  shift
  exec "$@"
fi
echo "fake nix: unexpected args: $*" >&2
exit 2
EOF
  chmod +x "$FAKE_BIN/bin/nix"
  # Host-matched store + provenance (real files so builder resolution is real).
  mkdir -p "$WORK/fake-store/hash-rustc/bin" "$WORK/fake-store/hash-cargo/bin" "$WORK/fake-store/hash-cmake/bin"
  printf '#!/usr/bin/env bash\nexit 0\n' > "$WORK/fake-store/hash-rustc/bin/rustc"
  # Logging cargo fake under the store root: build-native-effect runs the host
  # builder with CARGO_BIN unset, so the builder resolves cargo via PATH and
  # requires it under the (fake) store root. PATH ordering in run_just puts
  # this dir first so the outer require_tool finds it (not $FAKE_BIN cargo).
  cat > "$WORK/fake-store/hash-cargo/bin/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'cargo %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
printf 'cargo-plasma-kcmshell6=%s\n' "${OMNITILER_KCMSHELL6:-empty}" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/cargo-fails" ]]; then
  echo "fake cargo: simulated build failure" >&2
  exit 1
fi
bin="${OMNITILER_BIN:?}"
mkdir -p "${bin%/*}"
[[ -x "$bin" ]] || { printf '#!/usr/bin/env bash\nexit 0\n' > "$bin"; chmod +x "$bin"; }
exit 0
EOF
  chmod +x "$WORK/fake-store/hash-rustc/bin/rustc" "$WORK/fake-store/hash-cargo/bin/cargo"
  cp "$FAKE_BIN/bin/cmake" "$WORK/fake-store/hash-cmake/bin/cmake"
  chmod +x "$WORK/fake-store/hash-cmake/bin/cmake"
  mkdir -p "$WORK/fake-store/hash-kwin-6.7.5/bin" "$WORK/fake-store/hash-kwin-dev-6.7.5/lib/cmake/KWin" "$WORK/fake-host"
  printf 'fake-kwin\n' > "$WORK/fake-store/hash-kwin-6.7.5/bin/kwin_wayland"
  printf '# fake KWinConfig\n' > "$WORK/fake-store/hash-kwin-dev-6.7.5/lib/cmake/KWin/KWinConfig.cmake"
  ln -sf "$WORK/fake-store/hash-kwin-6.7.5/bin/kwin_wayland" "$WORK/fake-host/kwin_wayland"
  export FAKE_DRV="$WORK/fake-store/abc123-kwin-6.7.5.drv"
  export FAKE_STORE_PATH="$WORK/fake-store/hash-kwin-6.7.5/bin/kwin_wayland"
  export FAKE_DEV_OUT="$WORK/fake-store/hash-kwin-dev-6.7.5"
  printf '#!/usr/bin/env bash\nREAL_START_TEST=%q\n' "$REPO_ROOT/scripts/start-test.sh" > "$WORK/fake-start-test.sh"
  cat >> "$WORK/fake-start-test.sh" <<'EOF'
set -euo pipefail
state="${FAKE_STATE_DIR:?}"
calllog="${FAKE_CALL_LOG:?}"
if [[ "${1:-}" == "validate-settings-root" ]]; then
  exec bash "$REAL_START_TEST" "$@"
fi
if [[ "${1:-}" == "start" ]]; then
  shift
  fake_scope="${OMNITILER_SCOPE_CLASS:-}"
  fake_settings_root=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --scope-class)
        if [[ -z "$fake_scope" ]]; then fake_scope="$2"; else fake_scope="$fake_scope,$2"; fi
        shift 2
        ;;
      --scope-class=*)
        if [[ -z "$fake_scope" ]]; then fake_scope="${1#--scope-class=}"; else fake_scope="$fake_scope,${1#--scope-class=}"; fi
        shift
        ;;
      --settings-root)
        fake_settings_root="$2"
        shift 2
        ;;
      --settings-root=*)
        fake_settings_root="${1#--settings-root=}"
        shift
        ;;
      *) shift ;;
    esac
  done
  printf 'start-test start TRACE=%s SCOPE=%s\n' "${OMNITILER_TRACE:-0}" "$fake_scope" >> "$calllog"
  printf 'start-test-settings SETTINGS_ROOT=%s DEV_SETTINGS_LITERAL=%s\n' "$fake_settings_root" "${OMNITILER_DEV_SETTINGS_LITERAL:-}" >> "$calllog"
  printf 'start-test-env XDG_RUNTIME_DIR=%s DBUS_SESSION_BUS_ADDRESS=%s\n' "${XDG_RUNTIME_DIR:-}" "${DBUS_SESSION_BUS_ADDRESS:-}" >> "$calllog"
  if [[ -f "$state/block-start" ]]; then
    for _ in $(seq 1 100); do sleep 0.2; done
  fi
  if [[ -f "$state/start-fails" ]]; then
    echo "fake start-test: simulated start failure" >&2
    exit 1
  fi
  if [[ "$(cat "$state/loaded" 2>/dev/null || printf 'false')" == "true" ]]; then
    echo "error: plugin 'omnitiler-kwin' is already loaded; refusing to load again" >&2
    exit 1
  fi
  receipt="${CONTROLLER_OWNERSHIP_FILE:?missing receipt}"
  [[ ! -e "$receipt" && ! -L "$receipt" ]] || { echo "fake start-test: receipt already exists" >&2; exit 1; }
  printf '{"script_id":7,"pid":4242,"start_identity":"101010"}\n' > "$receipt"
  printf 'true\n' > "$state/loaded"
  echo "fake started script 7"
  exit 0
fi
if [[ "${1:-}" == "stop" ]]; then
  printf 'start-test stop %s\n' "${2:-}" >> "$calllog"
  if [[ -f "$state/stop-fails" ]]; then
    echo "fake stop-test: simulated teardown failure" >&2
    exit 1
  fi
  receipt="${CONTROLLER_OWNERSHIP_FILE:?missing receipt}"
  [[ -f "$receipt" && ! -L "$receipt" ]] || { echo "fake start-test: receipt missing" >&2; exit 1; }
  sid="$(jq -r '.script_id // empty' "$receipt" 2>/dev/null || true)"
  [[ "$sid" == "${2:-}" ]] || { echo "fake start-test: receipt mismatch" >&2; exit 1; }
  if [[ "$(cat "$state/loaded" 2>/dev/null || printf 'false')" != "true" ]]; then
    echo "error: plugin 'omnitiler-kwin' is not loaded; refusing to use stale script id ${2:-}" >&2
    exit 1
  fi
  printf 'false\n' > "$state/loaded"
  rm -f -- "$receipt"
  echo "fake stopped script ${2:-}"
  exit 0
fi
echo "fake start-test: unknown command" >&2
exit 1
EOF
  cat > "$WORK/fake-dogfood.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'dogfood %s\n' "$*" >> "${FAKE_CALL_LOG:?}"
if [[ -f "${FAKE_STATE_DIR:?}/dogfood-fails" ]]; then
  echo "fake dogfood: simulated failure" >&2
  exit 1
fi
if [[ "${1:-}" == "disable" && -f "${FAKE_STATE_DIR:?}/block-dogfood-disable" ]]; then
  for _ in $(seq 1 100); do sleep 0.2; done
fi
exit 0
EOF
  chmod +x "$WORK/fake-start-test.sh" "$WORK/fake-dogfood.sh"
}

build_isolated_justfile() {
  REPO_ROOT_SRC="$REPO_ROOT" ISOLATED_DST="$ISOLATED_JUSTFILE" python3 - <<'PYEOF'
import pathlib, os, re
repo = os.environ.get("REPO_ROOT_SRC", "")
dst = os.environ.get("ISOLATED_DST", "")
helper_dst = pathlib.Path(dst).parent / "scripts" / "dev-planner-helpers.sh"
def isolate(text, helper=False):
  text = text.replace('REPO_ROOT="{{ justfile_directory() }}"', f'REPO_ROOT="{repo}"')
  text = text.replace('source "$REPO_ROOT/scripts/dev-planner-helpers.sh"', f'source "{helper_dst}"')
  text = text.replace('KWIN_DIR="$REPO_ROOT/kwin"', 'KWIN_DIR="${OMNITILER_KWIN_DIR:-$REPO_ROOT/kwin}"')
  text = text.replace('SOURCE_DIR="$REPO_ROOT/kwin/native-effect"', 'SOURCE_DIR="${OMNITILER_NATIVE_SOURCE:-$REPO_ROOT/kwin/native-effect}"')
  text = text.replace('BUILD_DIR="$REPO_ROOT/target/kwin-native-effect-build"', 'BUILD_DIR="${OMNITILER_NATIVE_BUILD:-$REPO_ROOT/target/kwin-native-effect-build}"')
  text = text.replace('STAGE="$REPO_ROOT/target/kwin-native-effect-stage"', 'STAGE="${OMNITILER_NATIVE_STAGE:-$REPO_ROOT/target/kwin-native-effect-stage}"')
  text = text.replace('TARGET_DIR="$REPO_ROOT/target"', 'TARGET_DIR="${OMNITILER_TARGET_DIR:-$REPO_ROOT/target}"')
  if helper:
    # Launch capture/reverify in the helper copy keeps the production
    # /proc default; only the D-Bus-owner verifier reads fake proc.
    m = re.search(r'planner_verify_worktree\(\) \{.*?\n\}', text, re.S)
    if m:
      span = m.group(0).replace('/proc/', '$PROC_ROOT/')
      span = span.replace('planner_start_identity "$pid"', 'planner_start_identity "$pid" "${PROC_ROOT:-/proc}"')
      text = text[:m.start()] + span + text[m.end():]
  else:
    text = text.replace('/proc/', '$PROC_ROOT/')
    text = text.replace('planner_start_identity "$OLD_PID"', 'planner_start_identity "$OLD_PID" "${PROC_ROOT:-/proc}"')
    text = text.replace('planner_start_identity "$RECORDED_PID"', 'planner_start_identity "$RECORDED_PID" "${PROC_ROOT:-/proc}"')
  text = text.replace(
    'BIN="$REPO_ROOT/target/debug/omnitiler"',
    'BIN="${OMNITILER_BIN:-$REPO_ROOT/target/debug/omnitiler}"\n    PROC_ROOT="${PROC_ROOT:-/proc}"\n    START_TEST_BIN="${DEV_LOOP_START_TEST:-$REPO_ROOT/scripts/start-test.sh}"\n    DOGFOOD_BIN="${DEV_LOOP_DOGFOOD:-$REPO_ROOT/scripts/dogfood-install.sh}"',
  )
  text = text.replace('bash "$REPO_ROOT/scripts/start-test.sh"', 'bash "$START_TEST_BIN"')
  text = text.replace('bash "$REPO_ROOT/scripts/dogfood-install.sh"', 'bash "$DOGFOOD_BIN"')
  text = text.replace(
    'for _ in $(seq 1 50); do [[ -d "$PROC_ROOT/$RECORDED_PID" ]] || break; sleep 0.2; done',
    'for _ in $(seq 1 50); do kill -0 "$RECORDED_PID" 2>/dev/null || break; sleep 0.2; done',
  )
  text = text.replace(
    'if [[ -d "$PROC_ROOT/$RECORDED_PID" ]]; then',
    'if kill -0 "$RECORDED_PID" 2>/dev/null; then',
  )
  text = text.replace(
    'for _ in $(seq 1 50); do [[ -d "$PROC_ROOT/$OLD_PID" ]] || break; sleep 0.2; done',
    'for _ in $(seq 1 50); do kill -0 "$OLD_PID" 2>/dev/null || break; sleep 0.2; done',
  )
  text = text.replace(
    'if [[ -d "$PROC_ROOT/$OLD_PID" ]]; then',
    'if kill -0 "$OLD_PID" 2>/dev/null; then',
  )
  return text
src = pathlib.Path(repo) / "justfile"
pathlib.Path(dst).write_text(isolate(src.read_text()))
# The root justfile only dispatches per OS; stage the Linux module next to the
# isolated justfile so `[linux] import "just/linux.just"` resolves, with the
# same test-path substitutions applied.
linux_dst = pathlib.Path(dst).parent / "just" / "linux.just"
linux_dst.parent.mkdir(parents=True, exist_ok=True)
linux_dst.write_text(isolate((pathlib.Path(repo) / "just" / "linux.just").read_text()))
helper_dst.parent.mkdir(parents=True, exist_ok=True)
helper_dst.write_text(isolate((pathlib.Path(repo) / "scripts" / "dev-planner-helpers.sh").read_text(), helper=True))
PYEOF
}

reset_state() {
  rm -rf "$WORK/state" "$WORK/proc" "$WORK/runtime" "$WORK/xdg-state" "$WORK/home" "$WORK/fakebin" "$WORK/fake-kwin" "$WORK/fake-native-source" "$WORK/fake-native-build" "$WORK/fake-native-stage" "$WORK/fake-target" "$WORK/fake-kwin-cmake"
  mkdir -p "$WORK/state" "$WORK/proc" "$WORK/runtime" "$WORK/xdg-state/omnitiler/logs" "$WORK/fake-kwin/contents/code" "$WORK/fake-native-source" "$WORK/fake-native-build" "$WORK/fake-target" "$WORK/fake-kwin-cmake"
  : > "$WORK/calls.log"
  : > "$OUTPUT"
  : > "$WORK/xdg-state/omnitiler/logs/broker.log"
  printf 'false\n' > "$WORK/state/loaded"
  printf 'true\n' > "$WORK/state/effect-border-supported"
  printf 'false\n' > "$WORK/state/effect-border-loaded"
  printf '5151\n' > "$WORK/state/kwin-pid"
  rm -f "$WORK/state/planner-owned" "$WORK/state/owner-pid" "$WORK/state/loaded-malformed" "$WORK/state/loaded-call-fail" "$WORK/state/start-fails" "$WORK/state/stop-fails" "$WORK/state/cargo-fails" "$WORK/state/npm-fails" "$WORK/state/cmake-fails"
  rm -f "$WORK/state/kwin-unowned" "$WORK/state/effect-supported-fail" "$WORK/state/effect-supported-malformed" "$WORK/state/effect-loaded-fail" "$WORK/state/effect-loaded-malformed" "$WORK/state/effect-load-fail" "$WORK/state/effect-unload-fail"
  rm -f "$WORK/state/tray-owned" "$WORK/state/tray-owner-pid" "$WORK/state/tray-never-owned" "$WORK/state/next-owner-pid"
  rm -f "$WORK/state/block-planner-launch" "$WORK/state/block-tray-launch" "$WORK/state/blocked-planner.pid" "$WORK/state/blocked-planner-probe.pid" "$WORK/state/blocked-tray.pid" "$WORK/state/blocked-tray-probe.pid" "$WORK/state/block-tray-launch-term2" "$WORK/state/blocked-tray-term2.pid" "$WORK/state/blocked-tray-term-count" "$WORK/state/block-planner-owner" "$WORK/state/block-tray-owner"
  printf '// fake kwin bundle\n' > "$WORK/fake-kwin/contents/code/main.js"
  printf 'cmake_minimum_required(VERSION 3.19)\nproject(fake)\n' > "$WORK/fake-native-source/CMakeLists.txt"
  export FAKE_STATE_DIR="$WORK/state"
  export FAKE_CALL_LOG="$WORK/calls.log"
  export PROC_ROOT="$WORK/proc"
  export OMNITILER_BIN="$WORK/fakebin/omnitiler"
  export OMNITILER_KWIN_DIR="$WORK/fake-kwin"
  export OMNITILER_NATIVE_SOURCE="$WORK/fake-native-source"
  export OMNITILER_NATIVE_BUILD="$WORK/fake-native-build"
  export OMNITILER_NATIVE_STAGE="$WORK/fake-native-stage"
  export OMNITILER_TARGET_DIR="$WORK/fake-target"
  export OMNITILER_KWIN_DEV_CMAKE_DIR="$WORK/fake-kwin-cmake"
  export OMNITILER_HOST_KWIN_BIN="$WORK/fake-host/kwin_wayland"
  export OMNITILER_STORE_ROOT="$WORK/fake-store"
  export NIX_BIN="$FAKE_BIN/bin/nix"
  export RUSTC_BIN="$WORK/fake-store/hash-rustc/bin/rustc"
  export CARGO_BIN="$WORK/fake-store/hash-cargo/bin/cargo"
  export CMAKE_BIN="$WORK/fake-store/hash-cmake/bin/cmake"
  export XDG_RUNTIME_DIR="$WORK/runtime"
  export XDG_STATE_HOME="$WORK/xdg-state"
  export XDG_CURRENT_DESKTOP=KDE
  export DEV_LOOP_START_TEST="$WORK/fake-start-test.sh"
  export DEV_LOOP_DOGFOOD="$WORK/fake-dogfood.sh"
  export PATH="$FAKE_BIN/bin:$PATH"
  mkdir -p "$WORK/fakebin"
  printf '#!/usr/bin/env bash\nexit 0\n' > "$OMNITILER_BIN"
  chmod +x "$OMNITILER_BIN"
  mkdir -p "$PROC_ROOT/4242"
  printf '4242 (fake-planner) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 101010\n' > "$PROC_ROOT/4242/stat"
  ln -sfn -- "$OMNITILER_BIN" "$PROC_ROOT/4242/exe"
  printf 'fake\0planner-service\0' > "$PROC_ROOT/4242/cmdline"
  printf '4242\n' > "$WORK/state/owner-pid"
  mkdir -p "$PROC_ROOT/5151"
  printf '5151 (kwin_wayland) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 777888\n' > "$PROC_ROOT/5151/stat"
  mkdir -p "$PROC_ROOT/434343"
  printf '434343 (fake-tray) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 404040\n' > "$PROC_ROOT/434343/stat"
  ln -sfn -- "$OMNITILER_BIN" "$PROC_ROOT/434343/exe"
  printf 'fake\0tray\0' > "$PROC_ROOT/434343/cmdline"
  printf '434343\n' > "$WORK/state/tray-owner-pid"
}

make_planner_proc() {
  local pid="$1" start="$2" exe_target="${3:-$OMNITILER_BIN}" cmdline="${4:-planner-service}"
  mkdir -p "$PROC_ROOT/$pid"
  printf '%s (fake-planner) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 %s\n' "$pid" "$start" > "$PROC_ROOT/$pid/stat"
  ln -sfn -- "$exe_target" "$PROC_ROOT/$pid/exe"
  printf 'fake\0%s\0' "$cmdline" > "$PROC_ROOT/$pid/cmdline"
}

make_tray_proc() {
  local pid="$1" start="$2" exe_target="${3:-$OMNITILER_BIN}"
  mkdir -p "$PROC_ROOT/$pid"
  printf '%s (fake-tray) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 %s\n' "$pid" "$start" > "$PROC_ROOT/$pid/stat"
  ln -sfn -- "$exe_target" "$PROC_ROOT/$pid/exe"
  printf 'fake\0tray\0' > "$PROC_ROOT/$pid/cmdline"
}

set_tray_owned() {
  local pid="$1"
  touch "$WORK/state/tray-owned"
  printf '%s\n' "$pid" > "$WORK/state/tray-owner-pid"
}

set_planner_owned() {
  local pid="$1"
  touch "$WORK/state/planner-owned"
  printf '%s\n' "$pid" > "$WORK/state/owner-pid"
}

set_controller() {
  printf '%s\n' "$1" > "$WORK/state/loaded"
}

run_just() {
  set +e
  FAKE_STATE_DIR="$WORK/state" FAKE_CALL_LOG="$WORK/calls.log" PROC_ROOT="$WORK/proc" OMNITILER_BIN="$OMNITILER_BIN" OMNITILER_KWIN_DIR="$WORK/fake-kwin" OMNITILER_NATIVE_SOURCE="$WORK/fake-native-source" OMNITILER_NATIVE_BUILD="$WORK/fake-native-build" OMNITILER_NATIVE_STAGE="$WORK/fake-native-stage" OMNITILER_TARGET_DIR="$WORK/fake-target" OMNITILER_KWIN_DEV_CMAKE_DIR="$WORK/fake-kwin-cmake" OMNITILER_HOST_KWIN_BIN="$WORK/fake-host/kwin_wayland" OMNITILER_STORE_ROOT="$WORK/fake-store" NIX_BIN="$FAKE_BIN/bin/nix" RUSTC_BIN="$WORK/fake-store/hash-rustc/bin/rustc" CARGO_BIN="$WORK/fake-store/hash-cargo/bin/cargo" CMAKE_BIN="$WORK/fake-store/hash-cmake/bin/cmake" FAKE_DRV="$FAKE_DRV" FAKE_STORE_PATH="$FAKE_STORE_PATH" FAKE_DEV_OUT="$FAKE_DEV_OUT" XDG_RUNTIME_DIR="$WORK/runtime" XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP-KDE}" DEV_LOOP_START_TEST="$WORK/fake-start-test.sh" DEV_LOOP_DOGFOOD="$WORK/fake-dogfood.sh" PATH="$WORK/fake-store/hash-cargo/bin:$FAKE_BIN/bin:$PATH" just --justfile "$ISOLATED_JUSTFILE" "$@" >"$OUTPUT" 2>&1
  EXIT=$?
  set -e
}

run_just_async() {
  set +e
  set -m
  FAKE_STATE_DIR="$WORK/state" FAKE_CALL_LOG="$WORK/calls.log" PROC_ROOT="$WORK/proc" OMNITILER_BIN="$OMNITILER_BIN" OMNITILER_KWIN_DIR="$WORK/fake-kwin" OMNITILER_NATIVE_SOURCE="$WORK/fake-native-source" OMNITILER_NATIVE_BUILD="$WORK/fake-native-build" OMNITILER_NATIVE_STAGE="$WORK/fake-native-stage" OMNITILER_TARGET_DIR="$WORK/fake-target" OMNITILER_KWIN_DEV_CMAKE_DIR="$WORK/fake-kwin-cmake" OMNITILER_HOST_KWIN_BIN="$WORK/fake-host/kwin_wayland" OMNITILER_STORE_ROOT="$WORK/fake-store" NIX_BIN="$FAKE_BIN/bin/nix" RUSTC_BIN="$WORK/fake-store/hash-rustc/bin/rustc" CARGO_BIN="$WORK/fake-store/hash-cargo/bin/cargo" CMAKE_BIN="$WORK/fake-store/hash-cmake/bin/cmake" FAKE_DRV="$FAKE_DRV" FAKE_STORE_PATH="$FAKE_STORE_PATH" FAKE_DEV_OUT="$FAKE_DEV_OUT" XDG_RUNTIME_DIR="$WORK/runtime" XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP-KDE}" DEV_LOOP_START_TEST="$WORK/fake-start-test.sh" DEV_LOOP_DOGFOOD="$WORK/fake-dogfood.sh" FAKE_TAIL_FOLLOW_BLOCK="${FAKE_TAIL_FOLLOW_BLOCK:-0}" FAKE_UPSTREAM_FOLLOW_BLOCK="${FAKE_UPSTREAM_FOLLOW_BLOCK:-0}" PATH="$WORK/fake-store/hash-cargo/bin:$FAKE_BIN/bin:$PATH" just --justfile "$ISOLATED_JUSTFILE" "$@" >"$OUTPUT" 2>&1 &
  JUST_ASYNC_PID=$!
  JUST_ASYNC_PGID=""
  set +m
  set -e
}

# True only when the async just leader really is its process-group leader
# (recorded for later group sweeps after the leader has been reaped).
just_async_group_verified() {
  local pgid=""
  [[ -n "${JUST_PID:-}" ]] || return 1
  pgid="$(proc_pgid "$JUST_PID" 2>/dev/null || true)"
  [[ "$pgid" == "$JUST_PID" ]] || return 1
  JUST_ASYNC_PGID="$JUST_PID"
}

# Signal the async tree exactly once, by its verified group when known
# (group signal reaches the leader too), otherwise by single pid.
signal_just_async() {
  local sig="$1"
  if just_async_group_verified; then
    kill -"$sig" -- "-$JUST_PID" 2>/dev/null || true
  elif [[ -n "${JUST_ASYNC_PGID:-}" && "${JUST_ASYNC_PGID:-}" == "${JUST_PID:-}" ]]; then
    kill -"$sig" -- "-$JUST_ASYNC_PGID" 2>/dev/null || true
  else
    kill -"$sig" "$JUST_PID" 2>/dev/null || true
  fi
}

run_just_real() {
  set +e
  just --justfile "$REPO_ROOT/justfile" "$@" >"$OUTPUT" 2>&1
  EXIT=$?
  set -e
}

# PATH with no kcmshell6 provider, preserving all other inherited entries
# (host PATH is filtered, never masked): a shadow fake bin links every fake
# except kcmshell6, and any PATH entry providing kcmshell6 is dropped.
path_without_kcmshell6() {
  local shadow="$WORK/fake-tools-no-kcm/bin"
  rm -rf "$shadow"
  mkdir -p "$shadow"
  local f
  for f in "$FAKE_BIN/bin/"*; do
    [[ "$(basename -- "$f")" == "kcmshell6" ]] && continue
    ln -sfn -- "$f" "$shadow/$(basename -- "$f")"
  done
  local filtered="" entry
  local IFS=':'
  local -a parts
  read -ra parts <<<"$PATH"
  for entry in ${parts[@]+"${parts[@]}"}; do
    case "$entry" in ""|"$FAKE_BIN/bin"|"$shadow") continue ;; esac
    [[ -x "$entry/kcmshell6" ]] && continue
    filtered="${filtered:+$filtered:}$entry"
  done
  printf '%s' "$WORK/fake-store/hash-cargo/bin:$shadow:$filtered"
}

run_just_without_kcmshell6() {
  set +e
  local no_kcm_path
  no_kcm_path="$(path_without_kcmshell6)"
  if PATH="$no_kcm_path" command -v kcmshell6 >/dev/null 2>&1; then
    echo "FAIL [missing-kcmshell6 setup still resolves kcmshell6: $(PATH="$no_kcm_path" command -v kcmshell6)]" >&2
    FAIL=$((FAIL + 1))
  else
    PASS=$((PASS + 1))
  fi
  if [[ "$no_kcm_path" != *":"* ]]; then
    echo "FAIL [missing-kcmshell6 PATH masked host entries: $no_kcm_path]" >&2
    FAIL=$((FAIL + 1))
  else
    PASS=$((PASS + 1))
  fi
  FAKE_STATE_DIR="$WORK/state" FAKE_CALL_LOG="$WORK/calls.log" PROC_ROOT="$WORK/proc" OMNITILER_BIN="$OMNITILER_BIN" OMNITILER_KWIN_DIR="$WORK/fake-kwin" OMNITILER_NATIVE_SOURCE="$WORK/fake-native-source" OMNITILER_NATIVE_BUILD="$WORK/fake-native-build" OMNITILER_NATIVE_STAGE="$WORK/fake-native-stage" OMNITILER_TARGET_DIR="$WORK/fake-target" OMNITILER_KWIN_DEV_CMAKE_DIR="$WORK/fake-kwin-cmake" OMNITILER_HOST_KWIN_BIN="$WORK/fake-host/kwin_wayland" OMNITILER_STORE_ROOT="$WORK/fake-store" NIX_BIN="$FAKE_BIN/bin/nix" RUSTC_BIN="$WORK/fake-store/hash-rustc/bin/rustc" CARGO_BIN="$WORK/fake-store/hash-cargo/bin/cargo" CMAKE_BIN="$WORK/fake-store/hash-cmake/bin/cmake" FAKE_DRV="$FAKE_DRV" FAKE_STORE_PATH="$FAKE_STORE_PATH" FAKE_DEV_OUT="$FAKE_DEV_OUT" XDG_RUNTIME_DIR="$WORK/runtime" XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP-KDE}" DEV_LOOP_START_TEST="$WORK/fake-start-test.sh" DEV_LOOP_DOGFOOD="$WORK/fake-dogfood.sh" PATH="$no_kcm_path" just --justfile "$ISOLATED_JUSTFILE" "$@" >"$OUTPUT" 2>&1
  EXIT=$?
  set -e
}

check_exit() {
  local expected="$1" label="$2"
  if [[ "$EXIT" -ne "$expected" ]]; then
    echo "FAIL [$label]: expected exit $expected, got $EXIT" >&2
    cat "$OUTPUT" >&2
    FAIL=$((FAIL + 1))
  else
    PASS=$((PASS + 1))
  fi
}

assert_contains() {
  local needle="$1" label="$2"
  if grep -Fq "$needle" "$OUTPUT"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL [$label]: missing '$needle'" >&2
    cat "$OUTPUT" >&2
    FAIL=$((FAIL + 1))
  fi
}

assert_not_contains() {
  local needle="$1" label="$2"
  if grep -Fq "$needle" "$OUTPUT"; then
    echo "FAIL [$label]: unexpected '$needle'" >&2
    cat "$OUTPUT" >&2
    FAIL=$((FAIL + 1))
  else
    PASS=$((PASS + 1))
  fi
}

assert_calls_contain() {
  local needle="$1" label="$2"
  if grep -Fq "$needle" "$WORK/calls.log"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL [$label]: calls missing '$needle'" >&2
    cat "$WORK/calls.log" >&2
    FAIL=$((FAIL + 1))
  fi
}

assert_calls_missing() {
  local needle="$1" label="$2"
  if grep -Fq "$needle" "$WORK/calls.log"; then
    echo "FAIL [$label]: calls unexpectedly contain '$needle'" >&2
    cat "$WORK/calls.log" >&2
    FAIL=$((FAIL + 1))
  else
    PASS=$((PASS + 1))
  fi
}

# Exact full-line match (grep -Fq substring assertions cannot distinguish
# SCOPE=A from a duplicated SCOPE=A,A).
assert_calls_line() {
  local needle="$1" label="$2"
  if grep -Fxq "$needle" "$WORK/calls.log"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL [$label]: calls missing exact line '$needle'" >&2
    cat "$WORK/calls.log" >&2
    FAIL=$((FAIL + 1))
  fi
}

make_fake_tools
build_isolated_justfile

# Real justfile: formatting/list/dry-run only, never functional with fakes.
run_just_real --fmt --check
check_exit 0 "real justfile fmt check"

run_just_real --list
check_exit 0 "real justfile list"
assert_contains "dev-on" "real justfile list dev-on"
assert_contains "dev-off" "real justfile list dev-off"
assert_contains "dev-status" "real justfile list dev-status"
assert_contains "reload" "real justfile list reload"
assert_contains "dev" "real justfile list dev"
assert_contains "build" "real justfile list build"
assert_contains "build-rust" "real justfile list build-rust"
assert_contains "build-kwin-script" "real justfile list build-kwin-script"
assert_contains "build-native-effect" "real justfile list build-native-effect"
assert_contains "dev-native-setup" "real justfile list dev-native-setup"
assert_contains "dev-native-remove" "real justfile list dev-native-remove"

run_just_real --dry-run dev-status
check_exit 0 "real justfile dry-run dev-status"

run_just_real --dry-run dev
check_exit 0 "real justfile dry-run dev"

run_just_real --dry-run dev verbose
check_exit 0 "real justfile dry-run dev verbose"

run_just_real --dry-run dev --scope-class OmniTilerTestWindow
check_exit 0 "real justfile dry-run dev scope"

run_just_real --dry-run dev-on --scope-class OmniTilerTestWindow
check_exit 0 "real justfile dry-run dev-on scope"

run_just_real --dry-run build
check_exit 0 "real justfile dry-run build"
assert_contains "cargo build" "real justfile dry-run build rust"
assert_contains "npm --prefix" "real justfile dry-run build kwin"
assert_contains "nix-host-kwin-build.sh" "real justfile dry-run build native builder"

run_just_real --dry-run build-rust
check_exit 0 "real justfile dry-run build-rust"
assert_contains "cargo build" "real justfile dry-run build-rust cargo"

run_just_real --dry-run build-kwin-script
check_exit 0 "real justfile dry-run build-kwin-script"
assert_contains "npm --prefix" "real justfile dry-run build-kwin-script npm"

run_just_real --dry-run build-native-effect
check_exit 0 "real justfile dry-run build-native-effect"
assert_contains "nix-host-kwin-build.sh" "real justfile dry-run build-native-effect builder"
assert_contains "resolve" "real justfile dry-run build-native-effect resolve"

# dev-on: both up reports already up and changes nothing.
reset_state
make_planner_proc 4242 111111
set_planner_owned 4242
set_controller true
run_just dev-on
check_exit 0 "dev-on both up exit"
assert_contains "already up" "dev-on both up msg"
assert_calls_missing "start-test start" "dev-on both up no start"
assert_calls_missing "setsid" "dev-on both up no launch"
assert_calls_missing "dogfood" "dev-on both up no dogfood"

# dev-on: both down follows normal bring-up and creates private log state.
reset_state
set_controller false
rm -rf "$WORK/xdg-state/omnitiler"
LOG_DIR="$WORK/xdg-state/omnitiler/logs"
BROKER_LOG="$LOG_DIR/broker.log"
STDERR_LOG="$LOG_DIR/planner-stderr.log"
run_just dev-on
check_exit 0 "dev-on both down exit"
assert_contains "planner pid" "dev-on both down msg"
assert_calls_contain "dogfood disable" "dev-on both down disable"
assert_calls_contain "setsid" "dev-on both down launch"
assert_calls_contain "start-test start" "dev-on both down start"
assert_calls_contain "cargo-plasma-kcmshell6=/" "dev-on both down absolute baked launcher"
[[ -f "$WORK/runtime/omnitiler-dev/planner-pid" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on both down state]" >&2; FAIL=$((FAIL + 1)); }
[[ -f "$WORK/runtime/omnitiler-dev/controller-receipt-path" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on both down receipt ptr]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(stat -c %a -- "$LOG_DIR")" == "700" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on log dir mode]" >&2; FAIL=$((FAIL + 1)); }
[[ -f "$STDERR_LOG" && ! -L "$STDERR_LOG" && "$(stat -c %a -- "$STDERR_LOG")" == "600" && ! -s "$STDERR_LOG" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on stderr log private and empty]" >&2; FAIL=$((FAIL + 1)); }
EXPECTED_LOG_PTR="$BROKER_LOG"$'\n'"$STDERR_LOG"
[[ "$(cat "$WORK/runtime/omnitiler-dev/planner-log")" == "$EXPECTED_LOG_PTR" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on planner log pointer]" >&2; FAIL=$((FAIL + 1)); }
assert_contains "planner broker log: $BROKER_LOG" "dev-on broker log path"
assert_contains "planner stderr log: $STDERR_LOG" "dev-on stderr log path"
assert_calls_missing "omnitiler-planner-dev" "dev-on no mktemp planner log"

# dev-on: existing broker.log is Planner-owned and is never truncated by dev.
reset_state
set_controller false
printf 'planner-owned\n' > "$WORK/xdg-state/omnitiler/logs/broker.log"
run_just dev-on
check_exit 0 "dev-on preserves broker exit"
[[ "$(cat "$WORK/xdg-state/omnitiler/logs/broker.log")" == "planner-owned" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on truncated broker log]" >&2; FAIL=$((FAIL + 1)); }

# dev-on: existing FIFO or symlink at the fixed stderr path fails closed.
reset_state
set_controller false
STDERR_NODE="$WORK/xdg-state/omnitiler/logs/planner-stderr.log"
rm -f "$STDERR_NODE"
mkfifo "$STDERR_NODE"
run_just dev-on
check_exit 1 "dev-on stderr fifo exit"
assert_contains "could not prepare planner log directory and owner-only stderr log" "dev-on stderr fifo msg"
assert_calls_missing "setsid" "dev-on stderr fifo no launch"
assert_calls_missing "dogfood" "dev-on stderr fifo no mutation"
[[ -p "$STDERR_NODE" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on preserved stderr fifo]" >&2; FAIL=$((FAIL + 1)); }

reset_state
set_controller false
STDERR_NODE="$WORK/xdg-state/omnitiler/logs/planner-stderr.log"
printf 'outside\n' > "$WORK/outside-stderr"
ln -sfn -- "$WORK/outside-stderr" "$STDERR_NODE"
run_just dev-on
check_exit 1 "dev-on stderr symlink exit"
[[ "$(cat "$WORK/outside-stderr")" == "outside" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on followed stderr symlink]" >&2; FAIL=$((FAIL + 1)); }

# dev-on: a relative XDG_STATE_HOME is ignored in favor of HOME.
reset_state
set_controller false
mkdir -p "$WORK/home"
HOME="$WORK/home" XDG_STATE_HOME="relative/state" run_just dev-on
check_exit 0 "dev-on relative xdg exit"
EXPECTED_LOG_DIR="$WORK/home/.local/state/omnitiler/logs"
[[ -f "$EXPECTED_LOG_DIR/planner-stderr.log" && "$(stat -c %a -- "$EXPECTED_LOG_DIR/planner-stderr.log")" == "600" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on relative xdg fallback]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(sed -n '1p' "$WORK/runtime/omnitiler-dev/planner-log")" == "$EXPECTED_LOG_DIR/broker.log" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev-on relative xdg pointer]" >&2; FAIL=$((FAIL + 1)); }

# reload: a partial swap keeps the previous Planner's stderr, and a successful
# replacement appends to it instead of truncating; only dev-on starts fresh.
reset_state
set_controller false
( trap '' TERM; while :; do sleep 0.2; done ) &
RELOAD_ABORT_PID=$!
make_planner_proc "$RELOAD_ABORT_PID" 778020
set_planner_owned "$RELOAD_ABORT_PID"
mkdir -p "$WORK/runtime/omnitiler-dev"
printf '%s\n' "$RELOAD_ABORT_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '778020\n' > "$WORK/runtime/omnitiler-dev/planner-start"
STDERR_LOG="$WORK/xdg-state/omnitiler/logs/planner-stderr.log"
printf 'previous-planner-stderr\n' > "$STDERR_LOG"
chmod 600 "$STDERR_LOG"
: > "$WORK/calls.log"
run_just reload
check_exit 1 "reload aborted exit"
assert_contains "did not exit" "reload aborted old planner message"
assert_calls_contain "cargo build" "reload aborted build"
assert_calls_missing "setsid " "reload aborted no replacement launch"
[[ "$(cat "$STDERR_LOG" 2>/dev/null)" == "previous-planner-stderr" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload aborted discarded previous stderr]" >&2; FAIL=$((FAIL + 1)); }
kill -0 "$RELOAD_ABORT_PID" 2>/dev/null && PASS=$((PASS + 1)) || { echo "FAIL [reload aborted lost running planner]" >&2; FAIL=$((FAIL + 1)); }
kill -KILL "$RELOAD_ABORT_PID" 2>/dev/null || true
wait "$RELOAD_ABORT_PID" 2>/dev/null || true

reset_state
set_controller false
sleep 300 &
RELOAD_OLD_PID=$!
make_planner_proc "$RELOAD_OLD_PID" 778021
set_planner_owned "$RELOAD_OLD_PID"
mkdir -p "$WORK/runtime/omnitiler-dev"
printf '%s\n' "$RELOAD_OLD_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '778021\n' > "$WORK/runtime/omnitiler-dev/planner-start"
STDERR_LOG="$WORK/xdg-state/omnitiler/logs/planner-stderr.log"
printf 'previous-planner-stderr\n' > "$STDERR_LOG"
chmod 600 "$STDERR_LOG"
sleep 300 &
RELOAD_NEW_PID=$!
make_planner_proc "$RELOAD_NEW_PID" 778022
printf '%s\n' "$RELOAD_NEW_PID" > "$WORK/state/next-owner-pid"
run_just reload
check_exit 0 "reload preserves stderr exit"
assert_calls_contain "setsid " "reload preserves stderr launch"
[[ "$(cat "$STDERR_LOG" 2>/dev/null)" == "previous-planner-stderr" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload truncated previous stderr on success]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(stat -c %a -- "$STDERR_LOG")" == "600" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload preserved stderr mode]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(sed -n '2p' "$WORK/runtime/omnitiler-dev/planner-log")" == "$STDERR_LOG" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload stderr pointer]" >&2; FAIL=$((FAIL + 1)); }
kill "$RELOAD_OLD_PID" 2>/dev/null || true
kill "$RELOAD_NEW_PID" 2>/dev/null || true
wait "$RELOAD_OLD_PID" 2>/dev/null || true
wait "$RELOAD_NEW_PID" 2>/dev/null || true

# dev-on: Planner up/controller down recovers without launching/killing.
reset_state
make_planner_proc 4243 222222
set_planner_owned 4243
set_controller false
mkdir -p "$WORK/runtime/omnitiler-dev"
STALE_DIR="$(mktemp -d "$WORK/runtime/omnitiler-controller.XXXXXX")"
printf '{"script_id":3}\n' > "$STALE_DIR/ownership"
STALE_CONTENT="$(cat "$STALE_DIR/ownership")"
printf '%s\n' "$STALE_DIR/ownership" > "$WORK/runtime/omnitiler-dev/controller-receipt-path"
run_just dev-on
check_exit 0 "dev-on recovery exit"
assert_contains "recover" "dev-on recovery msg"
assert_calls_contain "start-test start" "dev-on recovery start once"
assert_calls_missing "setsid" "dev-on recovery no launch"
assert_calls_missing "dogfood disable" "dev-on recovery no disable"
assert_calls_missing "dogfood enable" "dev-on recovery no re-enable"
[[ "$(cat "$STALE_DIR/ownership")" == "$STALE_CONTENT" ]] && PASS=$((PASS + 1)) || { echo "FAIL [recovery overwrote immutable receipt]" >&2; FAIL=$((FAIL + 1)); }
NEW_PTR="$(cat "$WORK/runtime/omnitiler-dev/controller-receipt-path")"
[[ "$NEW_PTR" != "$STALE_DIR/ownership" && -f "$NEW_PTR" ]] && PASS=$((PASS + 1)) || { echo "FAIL [recovery pointer not updated to new receipt]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(cat "$WORK/runtime/omnitiler-dev/planner-pid")" == "4243" ]] && PASS=$((PASS + 1)) || { echo "FAIL [recovery planner state]" >&2; FAIL=$((FAIL + 1)); }

# dev-on: recovery failure leaves pre-existing Planner alone.
reset_state
sleep 300 &
RECOVERY_PID=$!
make_planner_proc "$RECOVERY_PID" 333333
set_planner_owned "$RECOVERY_PID"
set_controller false
touch "$WORK/state/start-fails"
run_just dev-on
check_exit 1 "dev-on recovery fail exit"
assert_contains "left running" "dev-on recovery fail msg"
assert_calls_missing "dogfood enable" "dev-on recovery fail no re-enable"
if kill -0 "$RECOVERY_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [recovery killed pre-existing planner]" >&2; FAIL=$((FAIL + 1)); fi
kill "$RECOVERY_PID" 2>/dev/null || true
wait "$RECOVERY_PID" 2>/dev/null || true

# dev-on: Planner down/controller up fails closed without duplicate.
reset_state
set_controller true
run_just dev-on
check_exit 1 "dev-on split down/up exit"
assert_contains "refusing to start a duplicate" "dev-on split down/up msg"
assert_calls_missing "start-test start" "dev-on split down/up no start"
assert_calls_missing "setsid" "dev-on split down/up no launch"
assert_calls_missing "dogfood disable" "dev-on split down/up no disable"

# dev-on: malformed isScriptLoaded fails closed before mutation.
reset_state
touch "$WORK/state/loaded-malformed"
run_just dev-on
check_exit 1 "dev-on malformed exit"
assert_contains "unexpected isScriptLoaded reply" "dev-on malformed msg"
assert_calls_missing "start-test start" "dev-on malformed no start"
assert_calls_missing "setsid" "dev-on malformed no launch"
assert_calls_missing "dogfood disable" "dev-on malformed no disable"

# dev-on: malformed --scope-class entry fails closed before any mutation.
reset_state
set_controller false
run_just dev-on --scope-class 'bad!scope'
check_exit 1 "dev-on scope malformed exit"
assert_contains "invalid --scope-class entry" "dev-on scope malformed msg"
assert_calls_missing "start-test start" "dev-on scope malformed no start"
assert_calls_missing "setsid" "dev-on scope malformed no launch"
assert_calls_missing "dogfood" "dev-on scope malformed no dogfood"

# dev-on: malformed second entry fails closed; no partial scope is kept.
reset_state
set_controller false
run_just dev-on --scope-class OmniTilerTestWindow --scope-class 'bad!'
check_exit 1 "dev-on scope second malformed exit"
assert_contains "invalid --scope-class entry 'bad!'" "dev-on scope second malformed msg"
assert_calls_missing "start-test start" "dev-on scope second malformed no start"
assert_calls_missing "dogfood" "dev-on scope second malformed no dogfood"

# dev-on: a spaced scope value arrives intact as one argv word and fails
# charset validation (never splits, never executes).
reset_state
set_controller false
run_just dev-on --scope-class 'bad scope!'
check_exit 1 "dev-on scope spaced exit"
assert_contains "invalid --scope-class entry 'bad scope!'" "dev-on scope spaced msg"
assert_calls_missing "start-test start" "dev-on scope spaced no start"
assert_calls_missing "dogfood" "dev-on scope spaced no dogfood"

# dev-on: --scope-class without a value fails closed before any mutation.
reset_state
set_controller false
run_just dev-on --scope-class
check_exit 1 "dev-on scope missing exit"
assert_contains "requires a value" "dev-on scope missing msg"
assert_calls_missing "start-test start" "dev-on scope missing no start"
assert_calls_missing "setsid" "dev-on scope missing no launch"
assert_calls_missing "dogfood" "dev-on scope missing no dogfood"

# dev-on: unknown argument fails closed before any mutation.
reset_state
set_controller false
run_just dev-on --bogus
check_exit 1 "dev-on scope unknown exit"
assert_contains "unknown argument" "dev-on scope unknown msg"
assert_calls_missing "start-test start" "dev-on scope unknown no start"
assert_calls_missing "setsid" "dev-on scope unknown no launch"
assert_calls_missing "dogfood" "dev-on scope unknown no dogfood"

# dev-on: command substitution in arguments is data, never executed.
# The sentinel lives under the mock work dir; its creation would prove
# recipe-shell evaluation of raw input before validation.
reset_state
set_controller false
SENTINEL="$WORK/pwned-devon-subst"
rm -f "$SENTINEL"
run_just dev-on '$(touch '"$SENTINEL"')'
check_exit 1 "dev-on scope command-subst exit"
assert_contains "unknown argument" "dev-on scope command-subst msg"
if [[ -e "$SENTINEL" ]]; then echo "FAIL [dev-on scope command-subst no exec]: sentinel was created" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
assert_calls_missing "start-test start" "dev-on scope command-subst no start"
assert_calls_missing "setsid" "dev-on scope command-subst no launch"
assert_calls_missing "dogfood" "dev-on scope command-subst no dogfood"

# dev-on: backtick substitution in arguments is data, never executed.
reset_state
set_controller false
SENTINEL="$WORK/pwned-devon-backtick"
rm -f "$SENTINEL"
run_just dev-on '`touch '"$SENTINEL"'`'
check_exit 1 "dev-on scope backtick exit"
assert_contains "unknown argument" "dev-on scope backtick msg"
if [[ -e "$SENTINEL" ]]; then echo "FAIL [dev-on scope backtick no exec]: sentinel was created" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
assert_calls_missing "start-test start" "dev-on scope backtick no start"
assert_calls_missing "dogfood" "dev-on scope backtick no dogfood"

# dev-on: valid scope threads to the controller start on normal bring-up.
reset_state
set_controller false
run_just dev-on --scope-class OmniTilerTestWindow
check_exit 0 "dev-on scope exit"
assert_contains "planner pid" "dev-on scope msg"
assert_calls_contain "start-test start" "dev-on scope start"
# Exact line: a single flag must forward exactly once (the old env+argv
# double-carry logged SCOPE=OmniTilerTestWindow,OmniTilerTestWindow).
assert_calls_line "start-test start TRACE=0 SCOPE=OmniTilerTestWindow" "dev-on scope single exact"

# dev-on: repeated flags accumulate to one comma-joined allowlist.
reset_state
set_controller false
run_just dev-on --scope-class OmniTilerTestWindow --scope-class kwrite
check_exit 0 "dev-on scope repeated exit"
assert_calls_line "start-test start TRACE=0 SCOPE=OmniTilerTestWindow,kwrite" "dev-on scope repeated forwarded"

# dev-on: comma-joined single flag parses identically to repeated flags.
reset_state
set_controller false
run_just dev-on --scope-class=OmniTilerTestWindow,kwrite
check_exit 0 "dev-on scope joined exit"
assert_calls_line "start-test start TRACE=0 SCOPE=OmniTilerTestWindow,kwrite" "dev-on scope joined forwarded"

# dev-on: explicit flags are authoritative over an inherited scope env.
# A contaminated OMNITILER_SCOPE_CLASS must not add a foreign identity.
reset_state
set_controller false
OMNITILER_SCOPE_CLASS=firefox run_just dev-on --scope-class OmniTilerTestWindow
check_exit 0 "dev-on scope env-isolated exit"
assert_calls_line "start-test start TRACE=0 SCOPE=OmniTilerTestWindow" "dev-on scope env-isolated exact"

# dev-on: an inherited scope env must not scope the unscoped default.
reset_state
set_controller false
OMNITILER_SCOPE_CLASS=firefox run_just dev-on
check_exit 0 "dev-on scope env-default exit"
assert_calls_line "start-test start TRACE=0 SCOPE=" "dev-on scope env-default empty"

# dev-on: explicit scope on an already-up session is rejected, never
# misreported as a scoped run.
reset_state
make_planner_proc 4242 111111
set_planner_owned 4242
set_controller true
run_just dev-on --scope-class OmniTilerTestWindow
check_exit 1 "dev-on scope already-up exit"
assert_contains "already up" "dev-on scope already-up msg"
assert_contains "dev-off" "dev-on scope already-up guidance"
assert_calls_missing "start-test start" "dev-on scope already-up no start"
assert_calls_missing "setsid" "dev-on scope already-up no launch"
assert_calls_missing "dogfood" "dev-on scope already-up no dogfood"

# dev-off: Planner up/controller down skips stop, stops planner.
reset_state
sleep 300 &
OFF_PID=$!
make_planner_proc "$OFF_PID" 444444
mkdir -p "$WORK/runtime/omnitiler-dev"
printf '%s\n' "$OFF_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '444444\n' > "$WORK/runtime/omnitiler-dev/planner-start"
set_controller false
run_just dev-off
check_exit 0 "dev-off split up/down exit"
assert_contains "already unloaded" "dev-off split up/down skip stop"
assert_contains "stopped" "dev-off split up/down stopped"
assert_calls_missing "start-test stop" "dev-off split up/down no stop"
assert_calls_contain "dogfood enable" "dev-off split up/down enable"
if kill -0 "$OFF_PID" 2>/dev/null; then echo "FAIL [dev-off did not stop planner]" >&2; FAIL=$((FAIL + 1)); kill "$OFF_PID" 2>/dev/null || true; wait "$OFF_PID" 2>/dev/null || true; else PASS=$((PASS + 1)); fi

# dev-off: Planner down/controller up unloads controller without killing.
reset_state
set_controller true
mkdir -p "$WORK/runtime/omnitiler-dev"
RDIR="$(mktemp -d "$WORK/runtime/omnitiler-controller.XXXXXX")"
printf '{"script_id":7}\n' > "$RDIR/ownership"
printf '%s\n' "$RDIR/ownership" > "$WORK/runtime/omnitiler-dev/controller-receipt-path"
run_just dev-off
check_exit 0 "dev-off split down/up exit"
assert_contains "no verified planner" "dev-off split down/up skip kill"
assert_calls_contain "start-test stop 7" "dev-off split down/up stop"
assert_calls_contain "dogfood enable" "dev-off split down/up enable"

# dev-off: never kills an unverified process.
reset_state
sleep 300 &
BAD_PID=$!
mkdir -p "$PROC_ROOT/$BAD_PID"
printf '%s (fake) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 555555\n' "$BAD_PID" > "$PROC_ROOT/$BAD_PID/stat"
ln -sfn -- "/nix/store/fake/omnitiler" "$PROC_ROOT/$BAD_PID/exe"
printf 'x\0planner-service\0' > "$PROC_ROOT/$BAD_PID/cmdline"
mkdir -p "$WORK/runtime/omnitiler-dev"
printf '%s\n' "$BAD_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '555555\n' > "$WORK/runtime/omnitiler-dev/planner-start"
set_controller false
run_just dev-off
assert_calls_missing "start-test stop" "dev-off unverified no stop"
if kill -0 "$BAD_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev-off killed unverified process]" >&2; FAIL=$((FAIL + 1)); fi
kill "$BAD_PID" 2>/dev/null || true
wait "$BAD_PID" 2>/dev/null || true

# dev-off: malformed isScriptLoaded fails closed without mutation.
reset_state
sleep 300 &
MAL_PID=$!
make_planner_proc "$MAL_PID" 666666
mkdir -p "$WORK/runtime/omnitiler-dev"
printf '%s\n' "$MAL_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '666666\n' > "$WORK/runtime/omnitiler-dev/planner-start"
touch "$WORK/state/loaded-malformed"
run_just dev-off
check_exit 1 "dev-off malformed exit"
assert_contains "unexpected isScriptLoaded reply" "dev-off malformed msg"
assert_calls_missing "start-test stop" "dev-off malformed no stop"
if kill -0 "$MAL_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev-off malformed killed planner]" >&2; FAIL=$((FAIL + 1)); fi
kill "$MAL_PID" 2>/dev/null || true
wait "$MAL_PID" 2>/dev/null || true

# dev-status: SPLIT when verified planner but controller unloaded.
reset_state
make_planner_proc 4244 777777
set_planner_owned 4244
set_controller false
run_just dev-status
check_exit 0 "dev-status split exit"
assert_contains "dev mode: SPLIT" "dev-status split line"
assert_contains "controller unloaded" "dev-status split controller"
assert_not_contains "dev mode: UP" "dev-status split not up"

# dev-status: SPLIT when controller loaded but planner unowned.
reset_state
set_controller true
run_just dev-status
check_exit 0 "dev-status down/up exit"
assert_contains "dev mode: SPLIT" "dev-status down/up split"
assert_contains "controller loaded" "dev-status down/up loaded"

# dev-status: UP only when both verified and loaded; DOWN when both absent.
reset_state
make_planner_proc 4245 888888
set_planner_owned 4245
set_controller true
run_just dev-status
check_exit 0 "dev-status up exit"
assert_contains "dev mode: UP" "dev-status up line"

reset_state
set_controller false
run_just dev-status
check_exit 0 "dev-status down exit"
assert_contains "dev mode: DOWN" "dev-status down line"

# dev-status: UNKNOWN on malformed controller reply, never claims healthy owner.
reset_state
make_planner_proc 4246 999999
set_planner_owned 4246
touch "$WORK/state/loaded-malformed"
run_just dev-status
check_exit 0 "dev-status unknown exit"
assert_contains "dev mode: UNKNOWN" "dev-status unknown line"
assert_not_contains "dev mode: UP" "dev-status unknown not up"

# D5: stale (deleted) owner exe is refused by dev-on and never reported UP.
reset_state
make_planner_proc 4247 101010 "$OMNITILER_BIN (deleted)"
set_planner_owned 4247
set_controller true
run_just dev-on
check_exit 1 "dev-on stale deleted exit"
assert_contains "stale" "dev-on stale deleted msg"
assert_calls_missing "start-test start" "dev-on stale no start"
assert_calls_missing "setsid" "dev-on stale no launch"
assert_calls_missing "dogfood" "dev-on stale no dogfood"

reset_state
make_planner_proc 4248 202020 "$OMNITILER_BIN (deleted)"
set_planner_owned 4248
set_controller false
run_just dev-on
check_exit 1 "dev-on stale recovery exit"
assert_contains "stale" "dev-on stale recovery msg"
assert_calls_missing "start-test start" "dev-on stale recovery no start"
assert_calls_missing "setsid" "dev-on stale recovery no launch"

reset_state
make_planner_proc 4249 303030 "$OMNITILER_BIN (deleted)"
set_planner_owned 4249
set_controller true
run_just dev-status
check_exit 0 "dev-status stale exit"
assert_contains "dev mode: SPLIT" "dev-status stale split"
assert_not_contains "dev mode: UP" "dev-status stale not up"

# dev (foreground): refuses when UP without mutating.
reset_state
make_planner_proc 4242 111111
set_planner_owned 4242
set_controller true
run_just dev
check_exit 1 "dev up refuse exit"
assert_contains "refusing" "dev up refuse msg"
assert_contains "never adopts UP/SPLIT" "dev up refuse adoption"
assert_calls_missing "start-test start" "dev up no start"
assert_calls_missing "setsid" "dev up no launch"
assert_calls_missing "dogfood" "dev up no dogfood"
assert_calls_missing "tail " "dev up no tail"
assert_calls_missing "journalctl " "dev up no journal"
assert_calls_missing "cargo " "dev up no cargo"
assert_calls_missing "npm " "dev up no npm"
assert_calls_missing "cmake " "dev up no cmake"

# dev: a Planner from another build is named, never stopped.
reset_state
make_planner_proc 4250 404040 "$WORK/other-build/omnitiler"
set_planner_owned 4250
set_controller false
run_just dev
check_exit 1 "dev foreign refuse exit"
assert_contains "did not verify as worktree" "dev foreign status"
assert_contains "owned by pid 4250" "dev foreign hint pid"
assert_contains "will not stop it" "dev foreign hint dev-off"
assert_calls_missing "kill" "dev foreign no kill"
assert_calls_missing "start-test start" "dev foreign no start"
assert_calls_missing "cargo " "dev foreign no cargo"

# dev: refuses SPLIT planner-up/controller-down without launching.
reset_state
make_planner_proc 4243 222222
set_planner_owned 4243
set_controller false
run_just dev
check_exit 1 "dev split up/down refuse exit"
assert_contains "refusing" "dev split up/down refuse msg"
assert_calls_missing "start-test start" "dev split up/down no start"
assert_calls_missing "setsid" "dev split up/down no launch"
assert_calls_missing "dogfood" "dev split up/down no dogfood"
assert_calls_missing "tail " "dev split up/down no tail"
assert_calls_missing "cargo " "dev split up/down no cargo"
assert_calls_missing "npm " "dev split up/down no npm"
assert_calls_missing "cmake " "dev split up/down no cmake"

# dev: refuses SPLIT planner-down/controller-up without duplicate.
reset_state
set_controller true
run_just dev
check_exit 1 "dev split down/up refuse exit"
assert_contains "refusing" "dev split down/up refuse msg"
assert_calls_missing "start-test start" "dev split down/up no start"
assert_calls_missing "setsid" "dev split down/up no launch"
assert_calls_missing "dogfood" "dev split down/up no dogfood"
assert_calls_missing "cargo " "dev split down/up no cargo"
assert_calls_missing "npm " "dev split down/up no npm"
assert_calls_missing "cmake " "dev split down/up no cmake"

# dev: refuses stale (deleted) owner without mutating.
reset_state
make_planner_proc 4247 101010 "$OMNITILER_BIN (deleted)"
set_planner_owned 4247
set_controller false
run_just dev
check_exit 1 "dev stale refuse exit"
assert_contains "stale" "dev stale refuse msg"
assert_calls_missing "start-test start" "dev stale no start"
assert_calls_missing "setsid" "dev stale no launch"
assert_calls_missing "dogfood" "dev stale no dogfood"
assert_calls_missing "cargo " "dev stale no cargo"
assert_calls_missing "npm " "dev stale no npm"
assert_calls_missing "cmake " "dev stale no cmake"

# dev: malformed isScriptLoaded fails closed before mutation.
reset_state
touch "$WORK/state/loaded-malformed"
run_just dev
check_exit 1 "dev malformed exit"
assert_contains "dev mode: UNKNOWN" "dev malformed status"
assert_calls_missing "start-test start" "dev malformed no start"
assert_calls_missing "setsid" "dev malformed no launch"
assert_calls_missing "dogfood" "dev malformed no dogfood"
assert_calls_missing "cargo " "dev malformed no cargo"
assert_calls_missing "npm " "dev malformed no npm"
assert_calls_missing "cmake " "dev malformed no cmake"

# dev: malformed --scope-class entry fails closed before any probe or mutation.
reset_state
set_controller false
run_just dev --scope-class 'bad!scope'
check_exit 1 "dev scope malformed exit"
assert_contains "invalid --scope-class entry" "dev scope malformed msg"
assert_calls_missing "start-test start" "dev scope malformed no start"
assert_calls_missing "setsid" "dev scope malformed no launch"
assert_calls_missing "dogfood" "dev scope malformed no dogfood"
assert_calls_missing "cargo " "dev scope malformed no cargo"
assert_calls_missing "npm " "dev scope malformed no npm"
assert_calls_missing "cmake " "dev scope malformed no cmake"

# dev: malformed second scope entry fails closed; nothing is adopted.
reset_state
set_controller false
run_just dev --scope-class OmniTilerTestWindow --scope-class 'bad!'
check_exit 1 "dev scope second malformed exit"
assert_contains "invalid --scope-class entry 'bad!'" "dev scope second malformed msg"
assert_calls_missing "cargo " "dev scope second malformed no cargo"
assert_calls_missing "start-test start" "dev scope second malformed no start"
assert_calls_missing "dogfood" "dev scope second malformed no dogfood"

# dev: unknown argument fails closed before any probe or mutation.
reset_state
set_controller false
run_just dev --bogus
check_exit 1 "dev scope unknown exit"
assert_contains "unknown argument" "dev scope unknown msg"
assert_calls_missing "start-test start" "dev scope unknown no start"
assert_calls_missing "cargo " "dev scope unknown no cargo"
assert_calls_missing "dogfood" "dev scope unknown no dogfood"

# dev: backtick substitution in arguments is data, never executed.
reset_state
set_controller false
SENTINEL="$WORK/pwned-dev-backtick"
rm -f "$SENTINEL"
run_just dev '`touch '"$SENTINEL"'`'
check_exit 1 "dev scope backtick exit"
assert_contains "unknown mode" "dev scope backtick msg"
if [[ -e "$SENTINEL" ]]; then echo "FAIL [dev scope backtick no exec]: sentinel was created" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
assert_calls_missing "start-test start" "dev scope backtick no start"
assert_calls_missing "cargo " "dev scope backtick no cargo"
assert_calls_missing "dogfood" "dev scope backtick no dogfood"

# dev dispatcher: colon-separated XDG_CURRENT_DESKTOP is matched
# case-insensitively with KDE winning over GNOME; GNOME forwards arguments
# to dev-gnome; anything else fails closed before any mutation.
reset_state
touch "$WORK/state/loaded-malformed"
export XDG_CURRENT_DESKTOP="gnome:KDE"
run_just dev
check_exit 1 "dev dispatch kde-wins exit"
assert_contains "dispatching to dev-kde" "dev dispatch kde-wins route"
assert_contains "dev mode: UNKNOWN" "dev dispatch kde-wins dev-kde probe"
assert_calls_missing "cargo " "dev dispatch kde-wins no cargo"
assert_calls_missing "start-test start" "dev dispatch kde-wins no start"
export XDG_CURRENT_DESKTOP=KDE

reset_state
export XDG_CURRENT_DESKTOP="ubuntu:GNOME"
# GNOME foreground forwarding, without live effects: intentionally
# failing gnome-shell/npm/gnome-extensions stubs on a private XDG
# tree and a nonexistent private bus make dev-gnome fail closed at
# preflight, so `verbose`, `trace` and `--scope-class` must reach
# dev-gnome (never "unknown argument") while nothing builds an
# install, enables anything or launches a broker against the user
# session. Successful foreground acceptance lives in
# scripts/dev-gnome.test.sh.
mv -- "$FAKE_BIN/bin/npm" "$FAKE_BIN/bin/npm.split-bak"
cat > "$FAKE_BIN/bin/gnome-shell" <<'EOF'
#!/usr/bin/env bash
printf 'fake gnome-shell: intentionally unusable in dispatcher forwarding test\n' >&2
exit 1
EOF
cat > "$FAKE_BIN/bin/gnome-extensions" <<'EOF'
#!/usr/bin/env bash
printf 'fake gnome-extensions: intentionally unusable in dispatcher forwarding test\n' >&2
exit 1
EOF
cat > "$FAKE_BIN/bin/npm" <<'EOF'
#!/usr/bin/env bash
printf 'fake npm: intentionally unusable in dispatcher forwarding test\n' >&2
exit 1
EOF
chmod +x "$FAKE_BIN/bin/gnome-shell" "$FAKE_BIN/bin/gnome-extensions" "$FAKE_BIN/bin/npm"
HOME="$WORK/gnome-fwd-home" XDG_DATA_HOME="$WORK/gnome-fwd-data" XDG_CONFIG_HOME="$WORK/gnome-fwd-config" XDG_STATE_HOME="$WORK/gnome-fwd-state" DBUS_SESSION_BUS_ADDRESS="unix:path=$WORK/no-such-bus.sock" run_just dev verbose
check_exit 1 "dev dispatch gnome verbose fails closed exit"
assert_contains "dispatching to dev-gnome" "dev dispatch gnome route"
assert_not_contains "unknown argument 'verbose'" "dev dispatch gnome forwards verbose"
assert_calls_missing "start-test start" "dev dispatch gnome verbose no start"
assert_calls_missing "setsid" "dev dispatch gnome verbose no launch"
assert_calls_missing "dogfood" "dev dispatch gnome verbose no dogfood"
[[ ! -e "$WORK/gnome-fwd-data/gnome-shell/extensions/omnitiler@omnitiler.com" ]] \
  && PASS=$((PASS + 1)) || { echo "FAIL [dev dispatch gnome verbose staged an install]" >&2; FAIL=$((FAIL + 1)); }

HOME="$WORK/gnome-fwd-home" XDG_DATA_HOME="$WORK/gnome-fwd-data" XDG_CONFIG_HOME="$WORK/gnome-fwd-config" XDG_STATE_HOME="$WORK/gnome-fwd-state" DBUS_SESSION_BUS_ADDRESS="unix:path=$WORK/no-such-bus.sock" run_just dev trace --scope-class OmniTilerTestWindow
check_exit 1 "dev dispatch gnome trace scope fails closed exit"
assert_contains "dispatching to dev-gnome" "dev dispatch gnome trace route"
assert_not_contains "unknown argument 'trace'" "dev dispatch gnome forwards trace"
assert_not_contains "unknown argument '--scope-class'" "dev dispatch gnome forwards scope"
assert_calls_missing "start-test start" "dev dispatch gnome trace no start"
assert_calls_missing "setsid" "dev dispatch gnome trace no launch"
assert_calls_missing "dogfood" "dev dispatch gnome trace no dogfood"
[[ ! -e "$WORK/gnome-fwd-data/gnome-shell/extensions/omnitiler@omnitiler.com" ]] \
  && PASS=$((PASS + 1)) || { echo "FAIL [dev dispatch gnome trace staged an install]" >&2; FAIL=$((FAIL + 1)); }
rm -f -- "$FAKE_BIN/bin/gnome-shell" "$FAKE_BIN/bin/gnome-extensions"
mv -- "$FAKE_BIN/bin/npm.split-bak" "$FAKE_BIN/bin/npm"
export XDG_CURRENT_DESKTOP=KDE

# The GNOME installer must not even invoke the build if the UUID directory
# already exists, including a dangling symlink.
mkdir -p "$WORK/gnome-data/gnome-shell/extensions"
ln -s "$WORK/missing-extension" "$WORK/gnome-data/gnome-shell/extensions/omnitiler@omnitiler.com"
cat > "$FAKE_BIN/bin/gnome-shell" <<'EOF'
#!/usr/bin/env bash
[[ "$*" == "--version" ]] && printf 'GNOME Shell 51.1\n'
EOF
cat > "$FAKE_BIN/bin/gnome-extensions" <<'EOF'
#!/usr/bin/env bash
exit 1
EOF
chmod +x "$FAKE_BIN/bin/gnome-shell" "$FAKE_BIN/bin/gnome-extensions"
XDG_DATA_HOME="$WORK/gnome-data" XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_TYPE=wayland \
  run_just dev-gnome --live --scope-class OmniTilerTestWindow
check_exit 1 "dev-gnome refuses an existing UUID symlink"
assert_contains "an extension install already exists" "dev-gnome checks before Shell or npm"
[[ -L "$WORK/gnome-data/gnome-shell/extensions/omnitiler@omnitiler.com" ]] || {
  echo "FAIL [dev-gnome replaced an existing UUID symlink]" >&2
  FAIL=$((FAIL + 1))
}
rm -- "$FAKE_BIN/bin/gnome-shell" "$FAKE_BIN/bin/gnome-extensions"

reset_state
export XDG_CURRENT_DESKTOP=""
run_just dev
check_exit 1 "dev dispatch unknown exit"
assert_contains "unsupported XDG_CURRENT_DESKTOP" "dev dispatch unknown msg"
assert_calls_missing "cargo " "dev dispatch unknown no cargo"
assert_calls_missing "start-test start" "dev dispatch unknown no start"
export XDG_CURRENT_DESKTOP=KDE

# dev: bring-up failure propagates without silent success and without tailing.
reset_state
set_controller false
touch "$WORK/state/start-fails"
run_just dev
check_exit 1 "dev bring-up fail exit"
assert_contains "bring-up via dev-on failed" "dev bring-up fail msg"
assert_not_contains "[planner]" "dev bring-up fail no planner tail"
assert_not_contains "[kwin]" "dev bring-up fail no kwin tail"
assert_calls_missing "tail " "dev bring-up fail no tail call"
assert_calls_missing "journalctl " "dev bring-up fail no journal call"

# Signal tests invoke dev-kde directly: dev adds a separate just dispatcher
# whose SIGINT exit status is independent of the KDE teardown result.
# dev-kde: early INT after the owned survivor load but before dev-on success
# unloads the owned effect via the minimal early trap and never calls dev-off.
# Nothing is preloaded, so the single border load is owned. dev-on is
# blocked inside dogfood disable (before ROLLBACK_ARMED) so the window is
# deterministic and inner rollback cannot emit dev-off markers.
reset_state
set_controller false
printf 'false\n' > "$WORK/state/effect-border-loaded"
touch "$WORK/state/block-dogfood-disable"
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"
READY=0
for _ in $(seq 1 50); do
  if grep -Fq "loadEffect" "$WORK/calls.log" 2>/dev/null && grep -Fq "dogfood disable" "$WORK/calls.log" 2>/dev/null && just_async_group_verified; then READY=1; break; fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -ne 1 ]]; then
  echo "FAIL [dev early INT setup missing owned load + blocked dev-on]" >&2
  cat "$OUTPUT" >&2
  cat "$WORK/calls.log" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
  EXIT=1
else
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 130 "dev early INT exit"
  assert_calls_contain "loadEffect" "dev early INT owned load happened"
  if grep -Eq "unloadEffect.*active-border" "$WORK/calls.log"; then PASS=$((PASS + 1)); else echo "FAIL [dev early INT owned border unloaded]" >&2; cat "$WORK/calls.log" >&2; FAIL=$((FAIL + 1)); fi
  if grep -Eq "unloadEffect.*drag-oracle" "$WORK/calls.log"; then echo "FAIL [dev early INT no oracle traffic]" >&2; cat "$WORK/calls.log" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
  assert_calls_missing "start-test stop" "dev early INT never dev-off stop"
  assert_calls_missing "dogfood enable" "dev early INT never dev-off enable"
  assert_not_contains "bring-up via dev-on failed" "dev early INT trap path not failure branch"
  assert_calls_missing "tail " "dev early INT no tail"
  assert_calls_missing "journalctl " "dev early INT no journal"
fi
signal_just_async KILL
rm -f "$WORK/state/block-dogfood-disable" "$WORK/state/block-start"

# dev: DOWN bring-up tails labeled logs then tears down via dev-off.
reset_state
set_controller false
BROKER_LOG="$WORK/xdg-state/omnitiler/logs/broker.log"
STDERR_LOG="$WORK/xdg-state/omnitiler/logs/planner-stderr.log"
rm -f "$BROKER_LOG"
sleep 300 &
DEV_CYCLE_PID=$!
make_planner_proc "$DEV_CYCLE_PID" 777000
printf '%s\n' "$DEV_CYCLE_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_CYCLE_EXIT="$EXIT"
kill "$DEV_CYCLE_PID" 2>/dev/null || true
wait "$DEV_CYCLE_PID" 2>/dev/null || true
EXIT="$DEV_CYCLE_EXIT"
check_exit 0 "dev down cycle exit"
assert_contains "planner broker log: $BROKER_LOG" "dev down absent broker path reported"
assert_calls_contain "tail -q -n +1 -F $BROKER_LOG $STDERR_LOG" "dev down tails absent broker by name"
[[ ! -e "$BROKER_LOG" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev down invented broker log]" >&2; FAIL=$((FAIL + 1)); }
[[ -f "$STDERR_LOG" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev down missing stderr log]" >&2; FAIL=$((FAIL + 1)); }
assert_contains "[planner]" "dev down planner label"
assert_contains "[kwin]" "dev down kwin label"
assert_contains "[tray]" "dev down tray label"
assert_contains "tray pid 434343 acquired com.omnitiler.Tray" "dev down tray acquired"
assert_contains "owned tray pid 434343 already exited; nothing to stop" "dev down tray teardown branch"
assert_not_contains "tray running" "dev down no tray-running claim"
assert_contains "omnitiler:plan" "dev down kwin plugin line"
assert_contains "[kwin] omnitiler:route-diag:drag-pull action=dispatch" "dev down kwin route diagnostic line"
assert_contains "warning: native effects staged under target/kwin-native-effect-stage are not live in this already-running KWin until logout/login delivers them; transient loadEffect below never hot-reloads a rebuilt binary. omnitiler-active-border.so remains stale until logout/login." "dev down native warning"
assert_calls_contain "cargo " "dev down cargo build"
assert_calls_contain "cargo-plasma-kcmshell6=/" "dev down absolute baked launcher"
assert_calls_contain "npm " "dev down npm build"
assert_calls_contain "cmake " "dev down cmake build"
assert_calls_contain "dogfood disable" "dev down disable"
assert_calls_contain "setsid" "dev down launch"
assert_calls_contain "start-test start" "dev down start"
assert_calls_contain "tail " "dev down tail"
assert_calls_contain "journalctl " "dev down journal"
assert_calls_contain " tray" "dev down tray launch"
assert_calls_contain "start-test stop 7" "dev down teardown stop"
assert_calls_contain "dogfood enable" "dev down teardown enable"
assert_calls_contain "loadEffect" "dev down native load"
assert_calls_contain "unloadEffect" "dev down native unload"
assert_contains "transient" "dev down native transient"
assert_contains "never hot-reloads a rebuilt binary" "dev down no hot reload promise"
assert_contains "does not prove the library is unmapped" "dev down no unmapped claim"
assert_contains "combined log:" "dev down combined log printed"
# Build steps must precede any dev-on lifecycle mutation.
CARGO_LINE="$(grep -n -F "cargo " "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
NPM_LINE="$(grep -n -F "npm " "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
CMAKE_LINE="$(grep -n -F "cmake " "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
DOGFOOD_LINE="$(grep -n -F "dogfood disable" "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
SETSID_LINE="$(grep -n -F "setsid " "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
START_LINE="$(grep -n -F "start-test start" "$WORK/calls.log" | head -n 1 | cut -d: -f1)"
if [[ -n "$CARGO_LINE" && -n "$NPM_LINE" && -n "$CMAKE_LINE" && -n "$DOGFOOD_LINE" && -n "$SETSID_LINE" && -n "$START_LINE" && "$CARGO_LINE" -lt "$DOGFOOD_LINE" && "$NPM_LINE" -lt "$DOGFOOD_LINE" && "$CMAKE_LINE" -lt "$DOGFOOD_LINE" && "$CARGO_LINE" -lt "$SETSID_LINE" && "$NPM_LINE" -lt "$SETSID_LINE" && "$CMAKE_LINE" -lt "$SETSID_LINE" && "$CARGO_LINE" -lt "$START_LINE" && "$NPM_LINE" -lt "$START_LINE" && "$CMAKE_LINE" -lt "$START_LINE" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev down build before lifecycle]" >&2; cat "$WORK/calls.log" >&2; FAIL=$((FAIL + 1)); fi
DEV_LOG_PATH="$(grep -F "combined log:" "$OUTPUT" | head -n 1 | sed 's/.*combined log: //;s/[[:space:]]*$//')"
if [[ -n "${DEV_LOG_PATH:-}" && -f "$DEV_LOG_PATH" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev down durable log retained]" >&2; FAIL=$((FAIL + 1)); fi
if [[ -n "${DEV_LOG_PATH:-}" ]] && grep -Fq "[planner]" "$DEV_LOG_PATH" && grep -Fq "[kwin]" "$DEV_LOG_PATH" && grep -Fq "[tray]" "$DEV_LOG_PATH"; then PASS=$((PASS + 1)); else echo "FAIL [dev down durable log labeled content]" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$(grep -c -F "combined log:" "$OUTPUT" || true)" -ge 2 ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev down combined log teardown reprint]" >&2; FAIL=$((FAIL + 1)); fi
if [[ ! -e "$WORK/runtime/omnitiler-dev/dev-log" && ! -e "$WORK/runtime/omnitiler-dev/dev-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-planner-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-kwin-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-tray-stream" && ! -e "$WORK/runtime/omnitiler-dev/tray-pid" && ! -e "$WORK/runtime/omnitiler-dev/tray-log" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev down stream state removed]" >&2; FAIL=$((FAIL + 1)); fi

# dev: a symlinked broker.log is rejected before any tail starts.
reset_state
set_controller false
BROKER_LOG="$WORK/xdg-state/omnitiler/logs/broker.log"
printf 'outside\n' > "$WORK/outside-broker"
rm -f "$BROKER_LOG"
ln -sfn -- "$WORK/outside-broker" "$BROKER_LOG"
sleep 300 &
BROKER_SYMLINK_PID=$!
make_planner_proc "$BROKER_SYMLINK_PID" 777050
printf '%s\n' "$BROKER_SYMLINK_PID" > "$WORK/state/owner-pid"
run_just dev
BROKER_SYMLINK_EXIT="$EXIT"
kill "$BROKER_SYMLINK_PID" 2>/dev/null || true
wait "$BROKER_SYMLINK_PID" 2>/dev/null || true
EXIT="$BROKER_SYMLINK_EXIT"
check_exit 1 "dev broker symlink exit"
assert_contains "planner broker log is not a regular non-symlink file" "dev broker symlink msg"
assert_calls_missing "tail " "dev broker symlink no tail"
[[ "$(cat "$WORK/outside-broker")" == "outside" ]] && PASS=$((PASS + 1)) || { echo "FAIL [dev followed broker symlink]" >&2; FAIL=$((FAIL + 1)); }

# dev: scoped DOWN bring-up threads repeated scope flags as one allowlist
# to the controller start, then tears down via dev-off.
reset_state
set_controller false
sleep 300 &
DEV_SCOPE_PID=$!
make_planner_proc "$DEV_SCOPE_PID" 777030
printf '%s\n' "$DEV_SCOPE_PID" > "$WORK/state/owner-pid"
run_just dev --scope-class OmniTilerTestWindow --scope-class kwrite
DEV_SCOPE_EXIT="$EXIT"
kill "$DEV_SCOPE_PID" 2>/dev/null || true
wait "$DEV_SCOPE_PID" 2>/dev/null || true
EXIT="$DEV_SCOPE_EXIT"
check_exit 0 "dev scoped cycle exit"
assert_calls_line "start-test start TRACE=0 SCOPE=OmniTilerTestWindow,kwrite" "dev scoped scope forwarded"
assert_calls_contain "start-test stop 7" "dev scoped teardown stop"
assert_calls_contain "dogfood enable" "dev scoped teardown enable"

# dev: pre-owned tray name is preserved, never launched or killed.
reset_state
set_controller false
sleep 300 &
FOREIGN_TRAY_PID=$!
mkdir -p "$PROC_ROOT/$FOREIGN_TRAY_PID"
printf '%s (fake-tray) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 606060\n' "$FOREIGN_TRAY_PID" > "$PROC_ROOT/$FOREIGN_TRAY_PID/stat"
ln -sfn -- "/nix/store/fake/omnitiler" "$PROC_ROOT/$FOREIGN_TRAY_PID/exe"
printf 'fake\0tray\0' > "$PROC_ROOT/$FOREIGN_TRAY_PID/cmdline"
set_tray_owned "$FOREIGN_TRAY_PID"
sleep 300 &
DEV_TAKEN_PLANNER_PID=$!
make_planner_proc "$DEV_TAKEN_PLANNER_PID" 777010
printf '%s\n' "$DEV_TAKEN_PLANNER_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_TAKEN_EXIT="$EXIT"
kill "$DEV_TAKEN_PLANNER_PID" 2>/dev/null || true
wait "$DEV_TAKEN_PLANNER_PID" 2>/dev/null || true
EXIT="$DEV_TAKEN_EXIT"
check_exit 0 "dev tray taken exit"
assert_contains "already owned" "dev tray taken preserved"
assert_contains "installed tray preserved, worktree tray not started" "dev tray taken plain log"
assert_not_contains "tray running" "dev tray taken no running claim"
assert_not_contains "[tray]" "dev tray taken no tray stream"
assert_calls_missing " tray" "dev tray taken no worktree launch"
assert_calls_contain "start-test stop 7" "dev tray taken teardown stop"
assert_calls_contain "dogfood enable" "dev tray taken teardown enable"
if kill -0 "$FOREIGN_TRAY_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev tray taken killed installed tray]" >&2; FAIL=$((FAIL + 1)); fi
kill "$FOREIGN_TRAY_PID" 2>/dev/null || true
wait "$FOREIGN_TRAY_PID" 2>/dev/null || true

# dev: a pre-owned worktree-exe tray this session did not start is preserved too.
reset_state
set_controller false
sleep 300 &
DEV_PRIOR_TRAY_PID=$!
make_tray_proc "$DEV_PRIOR_TRAY_PID" 777011
printf '%s\n' "$DEV_PRIOR_TRAY_PID" > "$WORK/state/tray-owner-pid"
touch "$WORK/state/tray-owned"
sleep 300 &
DEV_PRIOR_PLANNER_PID=$!
make_planner_proc "$DEV_PRIOR_PLANNER_PID" 777012
printf '%s\n' "$DEV_PRIOR_PLANNER_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_PRIOR_EXIT="$EXIT"
kill "$DEV_PRIOR_PLANNER_PID" 2>/dev/null || true
wait "$DEV_PRIOR_PLANNER_PID" 2>/dev/null || true
EXIT="$DEV_PRIOR_EXIT"
check_exit 0 "dev tray prior exit"
assert_contains "already owned" "dev tray prior preserved"
assert_not_contains "tray running" "dev tray prior no running claim"
assert_calls_missing " tray" "dev tray prior no worktree launch"
if kill -0 "$DEV_PRIOR_TRAY_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev tray prior killed tray it did not start]" >&2; FAIL=$((FAIL + 1)); fi
kill "$DEV_PRIOR_TRAY_PID" 2>/dev/null || true
wait "$DEV_PRIOR_TRAY_PID" 2>/dev/null || true

# dev: tray bounded-window timeout logs unresolved launch identity and never
# signals a foreign PID. The fake setsid exits at once, so the launch hint
# has no provable start identity (setsid-fork case): teardown must refuse.
reset_state
set_controller false
touch "$WORK/state/tray-never-owned"
sleep 300 &
FOREIGN_TIMEOUT_PID=$!
sleep 300 &
DEV_TIMEOUT_PLANNER_PID=$!
make_planner_proc "$DEV_TIMEOUT_PLANNER_PID" 777020
printf '%s\n' "$DEV_TIMEOUT_PLANNER_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_TIMEOUT_EXIT="$EXIT"
kill "$DEV_TIMEOUT_PLANNER_PID" 2>/dev/null || true
wait "$DEV_TIMEOUT_PLANNER_PID" 2>/dev/null || true
EXIT="$DEV_TIMEOUT_EXIT"
check_exit 1 "dev tray timeout exit"
assert_contains "was not owned by a verified worktree tray within the bounded window" "dev tray timeout bounded msg"
assert_contains "launch identity unresolved" "dev tray timeout unresolved"
assert_contains "not touching any" "dev tray timeout no foreign signal"
assert_not_contains "tray pid " "dev tray timeout no acquire claim"
assert_not_contains "tray running" "dev tray timeout no running claim"
if kill -0 "$FOREIGN_TIMEOUT_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev tray timeout killed foreign pid]" >&2; FAIL=$((FAIL + 1)); fi
kill "$FOREIGN_TIMEOUT_PID" 2>/dev/null || true
wait "$FOREIGN_TIMEOUT_PID" 2>/dev/null || true

# dev: a live owned tray this session started is stopped on teardown.
# Pre-launch the tray name is unowned (no tray-owned flag, no " tray" in the
# call log yet), so foreground dev launches and acquires it; the owner pid is
# a live fixture sleep with a matching fake-proc tray identity, so teardown
# takes the kill branch rather than the already-exited branch.
reset_state
set_controller false
sleep 300 &
DEV_LIVE_PLANNER_PID=$!
make_planner_proc "$DEV_LIVE_PLANNER_PID" 777030
printf '%s\n' "$DEV_LIVE_PLANNER_PID" > "$WORK/state/owner-pid"
sleep 300 &
DEV_LIVE_TRAY_PID=$!
make_tray_proc "$DEV_LIVE_TRAY_PID" 777031
printf '%s\n' "$DEV_LIVE_TRAY_PID" > "$WORK/state/tray-owner-pid"
run_just dev
DEV_LIVE_EXIT="$EXIT"
EXIT="$DEV_LIVE_EXIT"
check_exit 0 "dev live tray exit"
assert_contains "tray pid $DEV_LIVE_TRAY_PID acquired" "dev live tray acquired"
assert_not_contains "already exited; nothing to stop" "dev live tray live kill branch"
assert_not_contains "identity changed" "dev live tray no identity refusal"
assert_calls_contain "start-test stop 7" "dev live tray teardown stop"
assert_calls_contain "dogfood enable" "dev live tray teardown enable"
TRAY_DEAD=0
for _ in $(seq 1 50); do kill -0 "$DEV_LIVE_TRAY_PID" 2>/dev/null || { TRAY_DEAD=1; break; }; sleep 0.2; done
if [[ "$TRAY_DEAD" -eq 1 ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev live tray still running]" >&2; FAIL=$((FAIL + 1)); fi
kill "$DEV_LIVE_TRAY_PID" 2>/dev/null || true
wait "$DEV_LIVE_TRAY_PID" 2>/dev/null || true
kill "$DEV_LIVE_PLANNER_PID" 2>/dev/null || true
wait "$DEV_LIVE_PLANNER_PID" 2>/dev/null || true

# dev: an owned tray whose start identity changed before teardown is never
# signaled. Acquisition records start 777041; after the acquire is observed
# the fixture stat is rewritten to 999999, so the teardown reverify
# mismatches and must refuse. INT drives teardown while the tray stays live.
reset_state
set_controller false
sleep 300 &
DEV_ID_PLANNER_PID=$!
make_planner_proc "$DEV_ID_PLANNER_PID" 777040
printf '%s\n' "$DEV_ID_PLANNER_PID" > "$WORK/state/owner-pid"
sleep 300 &
DEV_ID_TRAY_PID=$!
make_tray_proc "$DEV_ID_TRAY_PID" 777041
printf '%s\n' "$DEV_ID_TRAY_PID" > "$WORK/state/tray-owner-pid"
export FAKE_TAIL_FOLLOW_BLOCK=1
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"
READY=0
for _ in $(seq 1 50); do
  if grep -Fq "tray pid $DEV_ID_TRAY_PID acquired" "$OUTPUT" 2>/dev/null && grep -Fq "combined log:" "$OUTPUT" 2>/dev/null && just_async_group_verified; then READY=1; break; fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -ne 1 ]]; then
  echo "FAIL [dev tray identity setup missing acquired tray]" >&2
  cat "$OUTPUT" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
  EXIT=1
else
  printf '%s (fake-tray) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 999999\n' "$DEV_ID_TRAY_PID" > "$PROC_ROOT/$DEV_ID_TRAY_PID/stat"
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 1 "dev tray identity exit"
  assert_contains "identity changed" "dev tray identity refusal msg"
  assert_contains "refusing to kill ambiguously" "dev tray identity no ambiguous kill"
  assert_contains "teardown is unverified" "dev tray identity unverified"
  assert_not_contains "already exited; nothing to stop" "dev tray identity not exited branch"
  assert_calls_contain "start-test stop 7" "dev tray identity dev-off still attempted"
  if kill -0 "$DEV_ID_TRAY_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev tray identity signaled changed tray]" >&2; FAIL=$((FAIL + 1)); fi
fi
signal_just_async KILL
unset FAKE_TAIL_FOLLOW_BLOCK
kill "$DEV_ID_TRAY_PID" 2>/dev/null || true
wait "$DEV_ID_TRAY_PID" 2>/dev/null || true
kill "$DEV_ID_PLANNER_PID" 2>/dev/null || true
wait "$DEV_ID_PLANNER_PID" 2>/dev/null || true

# Isolated justfile: list and dry-run include all four builds.
reset_state
run_just --list
check_exit 0 "isolated list exit"
assert_contains "build" "isolated list build"
assert_contains "build-rust" "isolated list build-rust"
assert_contains "build-kwin-script" "isolated list build-kwin-script"
assert_contains "build-native-effect" "isolated list build-native-effect"
assert_contains "dev-kde" "isolated list dev-kde"

run_just --dry-run build
check_exit 0 "isolated dry-run build exit"
assert_contains "cargo build" "isolated dry-run build rust"
assert_contains "npm --prefix" "isolated dry-run build kwin"
assert_contains "nix-host-kwin-build.sh" "isolated dry-run build native builder"

run_just --dry-run build-rust
check_exit 0 "isolated dry-run build-rust"
run_just --dry-run build-kwin-script
check_exit 0 "isolated dry-run build-kwin-script"
run_just --dry-run build-native-effect
check_exit 0 "isolated dry-run build-native-effect"

# Isolated build aggregate stages all three native artifacts without live calls.
reset_state
run_just build
check_exit 0 "isolated build exit"
assert_calls_contain "cargo " "isolated build cargo"
assert_calls_contain "cargo-plasma-kcmshell6=/" "isolated build absolute baked launcher"
assert_calls_contain "npm " "isolated build npm"
assert_calls_contain "cmake " "isolated build cmake"
if [[ -f "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-active-border.so" && -f "$WORK/fake-native-stage/kwin/effects/configs/omnitiler-active-border_config.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [isolated build 2 staged artifacts]" >&2; FAIL=$((FAIL + 1)); fi
if [[ ! -e "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-drag-oracle.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [isolated build no oracle artifact]" >&2; FAIL=$((FAIL + 1)); fi
assert_calls_missing "dogfood" "isolated build no dogfood"
assert_calls_missing "start-test" "isolated build no start-test"
assert_calls_missing "setsid" "isolated build no setsid"
assert_calls_missing "busctl " "isolated build no busctl"

# build-rust: present kcmshell6 bakes its absolute path for cargo.
reset_state
run_just build-rust
check_exit 0 "build-rust present exit"
assert_calls_contain "cargo " "build-rust present cargo"
assert_calls_contain "cargo-plasma-kcmshell6=/" "build-rust present absolute baked launcher"

# build-rust: missing kcmshell6 bakes empty without failing; the tray gates
# empty via its absolute-path check (PATH filtered, never masked).
reset_state
run_just_without_kcmshell6 build-rust
check_exit 0 "build-rust missing exit"
assert_calls_contain "cargo " "build-rust missing cargo attempted"
assert_calls_contain "cargo-plasma-kcmshell6=empty" "build-rust missing empty baked launcher"
set +e
MISSING_EVAL="$(PATH="$(path_without_kcmshell6)" just --justfile "$ISOLATED_JUSTFILE" --evaluate OMNITILER_KCMSHELL6 2>/dev/null)"
MISSING_EVAL_RC=$?
set -e
if [[ "$MISSING_EVAL_RC" -ne 0 ]]; then
  echo "FAIL [missing evaluate exit $MISSING_EVAL_RC]" >&2
  FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi
if [[ -z "$MISSING_EVAL" ]]; then
  PASS=$((PASS + 1))
else
  echo "FAIL [missing evaluate expected empty, got '$MISSING_EVAL']" >&2
  FAIL=$((FAIL + 1))
fi

# Native build alone stages all three artifacts, static only.
reset_state
run_just build-native-effect
check_exit 0 "native build exit"
assert_contains "omnitiler-active-border.so" "native build effect msg"
assert_not_contains "omnitiler-drag-oracle.so" "native build no drag msg"
assert_contains "omnitiler-active-border_config.so" "native build kcm msg"
if [[ -f "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-active-border.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [native staged effect]" >&2; FAIL=$((FAIL + 1)); fi
if [[ ! -e "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-drag-oracle.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [native no staged drag]" >&2; FAIL=$((FAIL + 1)); fi
if [[ -f "$WORK/fake-native-stage/kwin/effects/configs/omnitiler-active-border_config.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [native staged kcm]" >&2; FAIL=$((FAIL + 1)); fi
assert_calls_contain "cmake " "native build cmake"
assert_calls_missing "dogfood" "native build no dogfood"
assert_calls_missing "start-test" "native build no start-test"
assert_calls_missing "setsid" "native build no setsid"
assert_calls_missing "busctl " "native build no busctl"
assert_calls_missing "journalctl " "native build no journal"
assert_calls_missing "tail " "native build no tail"

# Native staging replacement publishes a new inode via payload rm/mv and never
# truncates the previously staged file: an already-open descriptor keeps the
# old bytes (Linux unlink semantics) while the path exposes the new build.
reset_state
run_just build-native-effect
check_exit 0 "native restage first exit"
STAGE_BORDER="$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-active-border.so"
if [[ -f "$STAGE_BORDER" ]]; then PASS=$((PASS + 1)); else echo "FAIL [restage first staged]" >&2; FAIL=$((FAIL + 1)); fi
OLD_INODE="$(stat -c %i "$STAGE_BORDER")"
OLD_CONTENT="$(cat "$STAGE_BORDER")"
exec 9< "$STAGE_BORDER" || { echo "FAIL [restage open old fd]" >&2; FAIL=$((FAIL + 1)); }
printf 'fake-effect-v2' > "$WORK/fake-native-build/bin/kwin/effects/plugins/omnitiler-active-border.so"
run_just build-native-effect
RESTAGE_EXIT="$EXIT"
check_exit 0 "native restage second exit"
EXIT="$RESTAGE_EXIT"
NEW_INODE="$(stat -c %i "$STAGE_BORDER")"
NEW_CONTENT="$(cat "$STAGE_BORDER")"
FD_CONTENT="$(cat <&9)"
exec 9<&- || true
if [[ "$OLD_INODE" != "$NEW_INODE" ]]; then PASS=$((PASS + 1)); else echo "FAIL [restage new inode old=$OLD_INODE new=$NEW_INODE]" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$NEW_CONTENT" == "fake-effect-v2" ]]; then PASS=$((PASS + 1)); else echo "FAIL [restage new content got '$NEW_CONTENT']" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$FD_CONTENT" == "$OLD_CONTENT" ]]; then PASS=$((PASS + 1)); else echo "FAIL [restage open fd preserved old='$OLD_CONTENT' fd='$FD_CONTENT' new='$NEW_CONTENT']" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$FD_CONTENT" != "$NEW_CONTENT" ]]; then PASS=$((PASS + 1)); else echo "FAIL [restage open fd isolated from replacement]" >&2; FAIL=$((FAIL + 1)); fi

# dev-native-setup reuses the same build-native-effect staging root: with an
# isolated config it stages all three artifacts and writes the env script.
reset_state
export XDG_CONFIG_HOME="$WORK/fake-config"
mkdir -p "$XDG_CONFIG_HOME"
run_just dev-native-setup
SETUP_EXIT="$EXIT"
EXIT="$SETUP_EXIT"
check_exit 0 "dev-native-setup exit"
assert_calls_contain "cmake " "dev-native-setup runs native build"
if [[ -f "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-active-border.so" && -f "$WORK/fake-native-stage/kwin/effects/configs/omnitiler-active-border_config.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev-native-setup 2 staged artifacts]" >&2; FAIL=$((FAIL + 1)); fi
if [[ ! -e "$WORK/fake-native-stage/kwin/effects/plugins/omnitiler-drag-oracle.so" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev-native-setup no oracle artifact]" >&2; FAIL=$((FAIL + 1)); fi
SETUP_ENV="$XDG_CONFIG_HOME/plasma-workspace/env/60-omnitiler-native-effect.sh"
if [[ -f "$SETUP_ENV" ]] && grep -Fq "$WORK/fake-native-stage" "$SETUP_ENV"; then PASS=$((PASS + 1)); else echo "FAIL [dev-native-setup env script]" >&2; cat "$OUTPUT" >&2; FAIL=$((FAIL + 1)); fi
assert_calls_missing "dogfood" "dev-native-setup no dogfood"
assert_calls_missing "start-test" "dev-native-setup no start-test"
assert_calls_missing "setsid" "dev-native-setup no setsid"
unset XDG_CONFIG_HOME

# dev DOWN with Rust build failure exits before dev-on lifecycle.
reset_state
set_controller false
touch "$WORK/state/cargo-fails"
run_just dev
check_exit 1 "dev rust fail exit"
assert_contains "build failed" "dev rust fail msg"
assert_not_contains "warning: native effects staged under target/kwin-native-effect-stage are not live in this already-running KWin until logout/login delivers them; transient loadEffect below never hot-reloads a rebuilt binary. omnitiler-active-border.so remains stale until logout/login." "dev rust fail no warning"
assert_calls_contain "cargo " "dev rust fail cargo attempted"
assert_calls_missing "dogfood disable" "dev rust fail no disable"
assert_calls_missing "setsid" "dev rust fail no launch"
assert_calls_missing "start-test start" "dev rust fail no start"
assert_calls_missing "loadEffect" "dev rust fail no native load"
assert_calls_missing "unloadEffect" "dev rust fail no native unload"
assert_calls_missing "tail " "dev rust fail no tail"
assert_calls_missing "journalctl " "dev rust fail no journal"

# dev DOWN with TS build failure exits before dev-on lifecycle.
reset_state
set_controller false
touch "$WORK/state/npm-fails"
run_just dev
check_exit 1 "dev ts fail exit"
assert_contains "build failed" "dev ts fail msg"
assert_not_contains "warning: native effects staged under target/kwin-native-effect-stage are not live in this already-running KWin until logout/login delivers them; transient loadEffect below never hot-reloads a rebuilt binary. omnitiler-active-border.so remains stale until logout/login." "dev ts fail no warning"
assert_calls_contain "npm " "dev ts fail npm attempted"
assert_calls_missing "dogfood disable" "dev ts fail no disable"
assert_calls_missing "setsid" "dev ts fail no launch"
assert_calls_missing "start-test start" "dev ts fail no start"
assert_calls_missing "loadEffect" "dev ts fail no native load"
assert_calls_missing "unloadEffect" "dev ts fail no native unload"
assert_calls_missing "tail " "dev ts fail no tail"
assert_calls_missing "journalctl " "dev ts fail no journal"

# dev DOWN with native build failure exits before dev-on lifecycle.
reset_state
set_controller false
touch "$WORK/state/cmake-fails"
run_just dev
check_exit 1 "dev native fail exit"
assert_contains "build failed" "dev native fail msg"
assert_not_contains "warning: native effects staged under target/kwin-native-effect-stage are not live in this already-running KWin until logout/login delivers them; transient loadEffect below never hot-reloads a rebuilt binary. omnitiler-active-border.so remains stale until logout/login." "dev native fail no warning"
assert_calls_contain "cmake " "dev native fail cmake attempted"
assert_calls_missing "dogfood disable" "dev native fail no disable"
assert_calls_missing "setsid" "dev native fail no launch"
assert_calls_missing "start-test start" "dev native fail no start"
assert_calls_missing "loadEffect" "dev native fail no native load"
assert_calls_missing "unloadEffect" "dev native fail no native unload"
assert_calls_missing "tail " "dev native fail no tail"
assert_calls_missing "journalctl " "dev native fail no journal"

# dev-kde: Ctrl-C during streaming tears down via dev-off with exit 0.
reset_state
set_controller false
sleep 300 &
DEV_INT_PID=$!
make_planner_proc "$DEV_INT_PID" 777002
printf '%s\n' "$DEV_INT_PID" > "$WORK/state/owner-pid"
export FAKE_TAIL_FOLLOW_BLOCK=1
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"
READY=0
for _ in $(seq 1 50); do
  if grep -Fq "combined log:" "$OUTPUT" 2>/dev/null && [[ -s "$WORK/state/tail-follow-block.pids" ]] && just_async_group_verified; then READY=1; break; fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -ne 1 ]]; then
  echo "FAIL [dev SIGINT setup missing combined log]" >&2
  cat "$OUTPUT" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
  EXIT=1
else
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 0 "dev SIGINT exit"
  assert_calls_contain "start-test stop 7" "dev SIGINT teardown stop"
  assert_calls_contain "dogfood enable" "dev SIGINT teardown enable"
  assert_calls_contain "unloadEffect" "dev SIGINT teardown native unload"
  if [[ ! -e "$WORK/runtime/omnitiler-dev/dev-log" && ! -e "$WORK/runtime/omnitiler-dev/dev-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-planner-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-kwin-stream" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev SIGINT stream state removed]" >&2; FAIL=$((FAIL + 1)); fi
fi
unset FAKE_TAIL_FOLLOW_BLOCK
kill "$DEV_INT_PID" 2>/dev/null || true
wait "$DEV_INT_PID" 2>/dev/null || true

# dev-kde: Ctrl-C plus dev-off failure stays nonzero and skips re-enable.
reset_state
set_controller false
touch "$WORK/state/stop-fails"
sleep 300 &
DEV_INT_FAIL_PID=$!
make_planner_proc "$DEV_INT_FAIL_PID" 777003
printf '%s\n' "$DEV_INT_FAIL_PID" > "$WORK/state/owner-pid"
export FAKE_TAIL_FOLLOW_BLOCK=1
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"
READY=0
for _ in $(seq 1 50); do
  if grep -Fq "combined log:" "$OUTPUT" 2>/dev/null && [[ -s "$WORK/state/tail-follow-block.pids" ]] && just_async_group_verified; then READY=1; break; fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -ne 1 ]]; then
  echo "FAIL [dev SIGINT fail setup missing combined log]" >&2
  cat "$OUTPUT" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
  EXIT=1
else
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 1 "dev SIGINT teardown-fail exit"
  assert_calls_contain "start-test stop 7" "dev SIGINT teardown-fail stop"
  assert_calls_missing "dogfood enable" "dev SIGINT teardown-fail no enable"
  assert_calls_contain "unloadEffect" "dev SIGINT teardown-fail native unload attempted"
fi
unset FAKE_TAIL_FOLLOW_BLOCK
kill "$DEV_INT_FAIL_PID" 2>/dev/null || true
wait "$DEV_INT_FAIL_PID" 2>/dev/null || true

# dev: an unverifiable teardown stops after the exact receipt-bound attempt.
reset_state
set_controller false
touch "$WORK/state/stop-fails"
sleep 300 &
DEV_TEARDOWN_PID=$!
make_planner_proc "$DEV_TEARDOWN_PID" 888000
printf '%s\n' "$DEV_TEARDOWN_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_TEARDOWN_EXIT="$EXIT"
kill "$DEV_TEARDOWN_PID" 2>/dev/null || true
wait "$DEV_TEARDOWN_PID" 2>/dev/null || true
EXIT="$DEV_TEARDOWN_EXIT"
check_exit 1 "dev teardown failure exit"
assert_contains "teardown is unverified" "dev teardown failure explicit"
assert_contains "logout/login" "dev teardown failure recovery"
assert_calls_contain "start-test stop 7" "dev teardown exact stop once"
assert_calls_missing "dogfood enable" "dev teardown failure no further teardown"

# dev modes: unknown mode refuses before mutation.
reset_state
set_controller false
run_just dev bogus
check_exit 1 "dev bogus mode exit"
assert_contains "unknown mode" "dev bogus mode msg"
assert_calls_missing "start-test start" "dev bogus no start"
assert_calls_missing "setsid " "dev bogus no launch"
assert_calls_missing "dogfood" "dev bogus no dogfood"
assert_calls_missing "cargo " "dev bogus no cargo"
assert_calls_missing "npm " "dev bogus no npm"
assert_calls_missing "cmake " "dev bogus no cmake"

# dev trace: DOWN bring-up exports exactly 1 to the Planner and KWin builds.
reset_state
set_controller false
unset OMNITILER_TRACE 2>/dev/null || true
sleep 300 &
DEV_VERBOSE_PID=$!
make_planner_proc "$DEV_VERBOSE_PID" 999001
printf '%s\n' "$DEV_VERBOSE_PID" > "$WORK/state/owner-pid"
run_just dev trace
DEV_VERBOSE_EXIT="$EXIT"
kill "$DEV_VERBOSE_PID" 2>/dev/null || true
wait "$DEV_VERBOSE_PID" 2>/dev/null || true
EXIT="$DEV_VERBOSE_EXIT"
check_exit 0 "dev trace cycle exit"
assert_calls_contain "setsid-env TRACE=1" "dev trace exports planner opt-in"
assert_calls_contain "start-test start TRACE=1" "dev trace exports KWin opt-in"
assert_calls_contain "start-test stop 7" "dev trace teardown stop"
unset OMNITILER_TRACE 2>/dev/null || true

# dev verbose: explicit troubleshooting mode stays bounded and non-trace.
reset_state
set_controller false
unset OMNITILER_TRACE 2>/dev/null || true
sleep 300 &
DEV_VERBOSE_PID=$!
make_planner_proc "$DEV_VERBOSE_PID" 999003
printf '%s\n' "$DEV_VERBOSE_PID" > "$WORK/state/owner-pid"
run_just dev verbose
DEV_VERBOSE_EXIT="$EXIT"
kill "$DEV_VERBOSE_PID" 2>/dev/null || true
wait "$DEV_VERBOSE_PID" 2>/dev/null || true
EXIT="$DEV_VERBOSE_EXIT"
check_exit 0 "dev verbose cycle exit"
assert_calls_contain "setsid-env TRACE=0" "dev verbose stays non-trace"
assert_calls_contain "start-test start TRACE=0" "dev verbose keeps ordinary KWin build"
assert_calls_contain "start-test stop 7" "dev verbose teardown stop"

# dev default: no mode arg leaves trace disabled.
reset_state
set_controller false
unset OMNITILER_TRACE 2>/dev/null || true
sleep 300 &
DEV_QUIET_PID=$!
make_planner_proc "$DEV_QUIET_PID" 999004
printf '%s\n' "$DEV_QUIET_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_QUIET_EXIT="$EXIT"
kill "$DEV_QUIET_PID" 2>/dev/null || true
wait "$DEV_QUIET_PID" 2>/dev/null || true
EXIT="$DEV_QUIET_EXIT"
check_exit 0 "dev default cycle exit"
assert_calls_contain "setsid-env TRACE=0" "dev default stays non-trace"
assert_calls_contain "start-test stop 7" "dev default teardown stop"
unset OMNITILER_TRACE 2>/dev/null || true

# dev env passthrough: exported 1 without the arg still reaches both builds.
reset_state
set_controller false
export OMNITILER_TRACE=1
sleep 300 &
DEV_PASS_PID=$!
make_planner_proc "$DEV_PASS_PID" 999005
printf '%s\n' "$DEV_PASS_PID" > "$WORK/state/owner-pid"
run_just dev
DEV_PASS_EXIT="$EXIT"
kill "$DEV_PASS_PID" 2>/dev/null || true
wait "$DEV_PASS_PID" 2>/dev/null || true
EXIT="$DEV_PASS_EXIT"
check_exit 0 "dev passthrough cycle exit"
assert_calls_contain "setsid-env TRACE=1" "dev passthrough exports opt-in"
assert_calls_contain "start-test start TRACE=1" "dev passthrough exports KWin opt-in"
assert_calls_contain "start-test stop 7" "dev passthrough teardown stop"
unset OMNITILER_TRACE 2>/dev/null || true

# start-test.sh: unloadScript=false verifies only with strict post false + receipt identity.
START_STATE="$WORK/start-false-state"
START_PROC="$WORK/start-false-proc"
START_FAKE="$WORK/start-false-fake"
START_CALLS="$WORK/start-false-calls.log"
rm -rf "$START_STATE" "$START_PROC" "$START_FAKE"
mkdir -p "$START_STATE" "$START_PROC" "$START_FAKE/bin"
: > "$START_CALLS"
START_KWIN_PID=5151
START_KWIN_START=777888
printf '%s\n' "$START_KWIN_PID" > "$START_STATE/kwin-pid"
mkdir -p "$START_PROC/$START_KWIN_PID"
printf '%s (kwin_wayland) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 %s\n' "$START_KWIN_PID" "$START_KWIN_START" > "$START_PROC/$START_KWIN_PID/stat"
cat > "$START_FAKE/bin/busctl" <<'FAKEEOF'
#!/usr/bin/env bash
set -euo pipefail
state="${FAKE_START_STATE:?}"
calls="${FAKE_START_CALLS:?}"
case "$*" in
  *"GetNameOwner s org.kde.KWin"*)
    printf '{"type":"s","data":[":1.99"]}\n' ;;
  *"GetConnectionUnixProcessID s :1.99"*)
    pid="$(cat "$state/kwin-pid")"
    printf '{"type":"u","data":[%s]}\n' "$pid" ;;
  *"isScriptLoaded"*)
    printf 'isScriptLoaded\n' >> "$calls"
    if [[ ! -f "$state/post-unload" ]]; then
      printf '{"type":"b","data":[true]}\n'
    elif [[ -f "$state/post-malformed" ]]; then
      printf '{"type":"b","data":[true,false]}\n'
    elif [[ -f "$state/post-fail" ]]; then
      exit 1
    else
      printf '{"type":"b","data":[false]}\n'
    fi ;;
  *"introspect org.kde.KWin /Scripting/Script"*)
    printf 'introspect\n' >> "$calls"
    printf '[{"type":"interface","name":"org.kde.kwin.Script"}]\n' ;;
  *"org.kde.kwin.Script stop"*)
    printf 'stop\n' >> "$calls"
    touch "$state/post-unload"
    exit 0 ;;
  *"unloadScript s omnitiler-kwin"*)
    printf 'unloadScript\n' >> "$calls"
    printf '{"type":"b","data":[false]}\n' ;;
  *"allComponents"*)
    printf '{"type":"ao","data":[[]]}\n' ;;
  *)
    echo "fake busctl: unhandled: $*" >&2
    exit 1 ;;
esac
FAKEEOF
chmod +x "$START_FAKE/bin/busctl"
START_RDIR="$WORK/start-false-receipt"
rm -rf "$START_RDIR"
mkdir -p "$START_RDIR"
START_BUILD="controller-v1-$(printf 'a%.0s' $(seq 1 64))"
START_RECEIPT="$START_RDIR/ownership"
jq -cn --arg nonce "testnonce-12345678" --arg build "$START_BUILD" --arg plugin "omnitiler-kwin" --argjson sid 9 --argjson pid "$START_KWIN_PID" --arg start "$START_KWIN_START" '{kind:"controller",nonce:$nonce,build:$build,plugin:$plugin,script_id:$sid,pid:$pid,start_identity:$start}' > "$START_RECEIPT"
set +e
FAKE_START_STATE="$START_STATE" FAKE_START_CALLS="$START_CALLS" PROC_ROOT="$START_PROC" CONTROLLER_OWNERSHIP_FILE="$START_RECEIPT" PATH="$START_FAKE/bin:$PATH" bash "$REPO_ROOT/scripts/start-test.sh" stop 9 >"$OUTPUT" 2>&1
EXIT=$?
set -e
check_exit 0 "start-test false-verified exit"
assert_contains "unloaded" "start-test false-verified msg"
if [[ ! -e "$START_RECEIPT" ]]; then PASS=$((PASS + 1)); else echo "FAIL [start-test false-verified receipt not removed]" >&2; cat "$OUTPUT" >&2; FAIL=$((FAIL + 1)); fi
START_UNLOAD_COUNT="$(grep -c '^unloadScript$' "$START_CALLS" || true)"
if [[ "$START_UNLOAD_COUNT" -eq 1 ]]; then PASS=$((PASS + 1)); else echo "FAIL [start-test false-verified single unload, got $START_UNLOAD_COUNT]" >&2; cat "$START_CALLS" >&2; FAIL=$((FAIL + 1)); fi
if grep -Fq "isScriptLoaded" "$START_CALLS"; then PASS=$((PASS + 1)); else echo "FAIL [start-test false-verified postcondition checked]" >&2; FAIL=$((FAIL + 1)); fi
# Failed/malformed postcondition must remain unverified: same setup but malformed post.
rm -f "$START_STATE/post-unload"
touch "$START_STATE/post-malformed"
jq -cn --arg nonce "testnonce-12345678" --arg build "$START_BUILD" --arg plugin "omnitiler-kwin" --argjson sid 9 --argjson pid "$START_KWIN_PID" --arg start "$START_KWIN_START" '{kind:"controller",nonce:$nonce,build:$build,plugin:$plugin,script_id:$sid,pid:$pid,start_identity:$start}' > "$START_RECEIPT"
: > "$START_CALLS"
set +e
FAKE_START_STATE="$START_STATE" FAKE_START_CALLS="$START_CALLS" PROC_ROOT="$START_PROC" CONTROLLER_OWNERSHIP_FILE="$START_RECEIPT" PATH="$START_FAKE/bin:$PATH" bash "$REPO_ROOT/scripts/start-test.sh" stop 9 >"$OUTPUT" 2>&1
EXIT=$?
set -e
check_exit 1 "start-test false-malformed-post exit"
assert_contains "remains unverified" "start-test false-malformed-post unverified"
if [[ -f "$START_RECEIPT" ]]; then PASS=$((PASS + 1)); else echo "FAIL [start-test false-malformed-post receipt must be retained]" >&2; FAIL=$((FAIL + 1)); fi
rm -f "$START_STATE/post-malformed" "$START_STATE/post-fail" "$START_STATE/post-unload"

# dev-off: controller failure still terminates a verified Planner, then fails without re-enable.
reset_state
set_controller true
mkdir -p "$WORK/runtime/omnitiler-dev"
CTRL_FAIL_RDIR="$(mktemp -d "$WORK/runtime/omnitiler-controller.XXXXXX")"
printf '{"script_id":7}\n' > "$CTRL_FAIL_RDIR/ownership"
printf '%s\n' "$CTRL_FAIL_RDIR/ownership" > "$WORK/runtime/omnitiler-dev/controller-receipt-path"
sleep 300 &
CTRL_FAIL_PID=$!
make_planner_proc "$CTRL_FAIL_PID" 999888
printf '%s\n' "$CTRL_FAIL_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '999888\n' > "$WORK/runtime/omnitiler-dev/planner-start"
touch "$WORK/state/stop-fails"
run_just dev-off
check_exit 1 "dev-off controller-fail exit"
assert_contains "teardown remains unverified" "dev-off controller-fail unverified"
assert_contains "planner $CTRL_FAIL_PID stopped" "dev-off controller-fail planner stopped"
assert_calls_contain "start-test stop 7" "dev-off controller-fail stop attempted"
assert_calls_missing "dogfood enable" "dev-off controller-fail no enable"
assert_not_contains "re-enabled" "dev-off controller-fail no re-enable claim"
if kill -0 "$CTRL_FAIL_PID" 2>/dev/null; then echo "FAIL [dev-off controller-fail planner still running]" >&2; FAIL=$((FAIL + 1)); kill "$CTRL_FAIL_PID" 2>/dev/null || true; wait "$CTRL_FAIL_PID" 2>/dev/null || true; else PASS=$((PASS + 1)); fi
if [[ -f "$WORK/runtime/omnitiler-dev/planner-pid" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev-off controller-fail state retained]" >&2; FAIL=$((FAIL + 1)); fi
kill "$CTRL_FAIL_PID" 2>/dev/null || true
wait "$CTRL_FAIL_PID" 2>/dev/null || true
rm -f "$WORK/state/stop-fails"

# dev-kde: single-PID SIGTERM (no process-group signal) stops blocking upstream
# tail and journalctl followers without hanging or leaving orphans.
reset_state
set_controller false
rm -f "$WORK/state/tail-block.pids" "$WORK/state/journal-block.pids"
sleep 300 &
DEV_TERM_PID=$!
make_planner_proc "$DEV_TERM_PID" 777004
printf '%s\n' "$DEV_TERM_PID" > "$WORK/state/owner-pid"
export FAKE_TAIL_FOLLOW_BLOCK=1
export FAKE_UPSTREAM_FOLLOW_BLOCK=1
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"
READY=0
for _ in $(seq 1 50); do
  if grep -Fq "combined log:" "$OUTPUT" 2>/dev/null && [[ -s "$WORK/state/tail-block.pids" && -s "$WORK/state/journal-block.pids" ]]; then
    READY=1
    break
  fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -ne 1 ]]; then
  echo "FAIL [dev SIGTERM setup missing combined log or blocking followers]" >&2
  cat "$OUTPUT" >&2
  FAIL=$((FAIL + 1))
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
else
  kill -TERM "$JUST_PID" 2>/dev/null || true
  set +e
  N=0
  TIMED_OUT=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 25 ]]; then
      TIMED_OUT=1
      signal_just_async KILL
      break
    fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  if [[ "$TIMED_OUT" -eq 0 ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev SIGTERM teardown hung waiting on upstream followers]" >&2; FAIL=$((FAIL + 1)); fi
  assert_calls_contain "start-test stop 7" "dev SIGTERM teardown stop"
  assert_calls_contain "dogfood enable" "dev SIGTERM teardown enable"
  assert_calls_contain "unloadEffect" "dev SIGTERM teardown native unload"
  if [[ ! -e "$WORK/runtime/omnitiler-dev/dev-log" && ! -e "$WORK/runtime/omnitiler-dev/dev-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-planner-raw" && ! -e "$WORK/runtime/omnitiler-dev/dev-kwin-raw" && ! -e "$WORK/runtime/omnitiler-dev/dev-tray-raw" && ! -e "$WORK/runtime/omnitiler-dev/dev-planner-stream" && ! -e "$WORK/runtime/omnitiler-dev/dev-kwin-stream" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev SIGTERM stream/raw state removed]" >&2; FAIL=$((FAIL + 1)); fi
  for p in $(cat "$WORK/state/tail-block.pids" "$WORK/state/journal-block.pids" 2>/dev/null); do
    if kill -0 "$p" 2>/dev/null; then
      echo "FAIL [dev SIGTERM left surviving upstream follower pid $p]" >&2
      FAIL=$((FAIL + 1))
      kill -KILL "$p" 2>/dev/null || true
    else
      PASS=$((PASS + 1))
    fi
  done
fi
unset FAKE_TAIL_FOLLOW_BLOCK FAKE_UPSTREAM_FOLLOW_BLOCK
kill "$DEV_TERM_PID" 2>/dev/null || true
wait "$DEV_TERM_PID" 2>/dev/null || true

# --intent-root: isolated Planner intent/preimage store root (trace + exact OmniTilerTestWindow only).
ISO_ROOT_BASE="$WORK/intent-roots"
mkdir -p "$ISO_ROOT_BASE"
ISO_GOOD="$ISO_ROOT_BASE/private-good"
mkdir -p "$ISO_GOOD"
chmod 700 "$ISO_GOOD"
ISO_FILE="$ISO_ROOT_BASE/regular-file"
printf 'x\n' > "$ISO_FILE"
ISO_SYM="$ISO_ROOT_BASE/sym-good"
ln -sfn -- "$ISO_GOOD" "$ISO_SYM"
ISO_SYM_PARENT="$ISO_ROOT_BASE/sym-parent"
ln -sfn -- "$ISO_ROOT_BASE" "$ISO_SYM_PARENT"
ISO_BAD_PERM="$ISO_ROOT_BASE/bad-perm"
mkdir -p "$ISO_BAD_PERM"
chmod 755 "$ISO_BAD_PERM"
ISO_MISSING="$ISO_ROOT_BASE/does-not-exist"
ORIG_DBUS_ADDR="unix:path=$WORK/orig-dbus.sock"

# 1. Gating refusals: must refuse without trace or without exact OmniTilerTestWindow scope, before any mutation.
reset_state
unset OMNITILER_TRACE 2>/dev/null || true
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev-on requires trace"
assert_calls_missing "dogfood disable" "intent-root no-trace no dogfood"
assert_calls_missing "setsid" "intent-root no-trace no setsid"

reset_state
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev-on requires scope-class"
assert_calls_missing "dogfood disable" "intent-root no-scope no dogfood"

reset_state
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class kwrite --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev-on rejects non-fixture scope"
assert_calls_missing "dogfood disable" "intent-root wrong-scope no dogfood"

reset_state
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow,kwrite --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev-on rejects broader scope"
assert_calls_missing "dogfood disable" "intent-root broad-scope no dogfood"

reset_state
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev default mode rejected"
assert_calls_missing "dogfood disable" "intent-root dev default no dogfood"

reset_state
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev verbose --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root dev verbose mode rejected"
assert_calls_missing "dogfood disable" "intent-root dev verbose no dogfood"

# 2. Invalid path refusals: empty, relative, dot/dotdot, missing, file, symlink, symlink-ancestor, bad perms, duplicate, missing dbus.
for bad_case in \
  "empty:" \
  "relative:relative/path" \
  "dot:$ISO_GOOD/." \
  "dotdot:$ISO_GOOD/../private-good" \
  "missing:$ISO_MISSING" \
  "file:$ISO_FILE" \
  "symlink:$ISO_SYM" \
  "sym-parent:$ISO_SYM_PARENT/private-good" \
  "bad-perm:$ISO_BAD_PERM"
do
  label="${bad_case%%:*}"
  bad_path="${bad_case#*:}"
  reset_state
  OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$bad_path"
  check_exit 1 "intent-root invalid-$label exit"
  assert_calls_missing "dogfood disable" "intent-root invalid-$label no dogfood"
  assert_calls_missing "setsid" "intent-root invalid-$label no setsid"
done
if [[ ! -e "$ISO_MISSING" ]]; then PASS=$((PASS + 1)); else echo "FAIL [intent-root missing path was created]" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$(stat -c '%a' "$ISO_BAD_PERM")" == "755" ]]; then PASS=$((PASS + 1)); else echo "FAIL [intent-root bad-perm was chmodded]" >&2; FAIL=$((FAIL + 1)); fi

reset_state
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD" --intent-root "$ISO_GOOD"
check_exit 1 "intent-root duplicate rejected"
assert_calls_missing "dogfood disable" "intent-root duplicate no dogfood"

reset_state
unset DBUS_SESSION_BUS_ADDRESS 2>/dev/null || true
OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root missing dbus rejected"
assert_calls_missing "dogfood disable" "intent-root missing-dbus no dogfood"

# Reject canonical original XDG_RUNTIME_DIR in dev-on, dev, and persisted reload state.
reset_state
chmod 700 "$WORK/runtime"
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$WORK/runtime"
check_exit 1 "intent-root dev-on rejects original XDG_RUNTIME_DIR"
assert_calls_missing "dogfood disable" "intent-root orig-runtime no dogfood"
assert_calls_missing "setsid" "intent-root orig-runtime no setsid"

reset_state
chmod 700 "$WORK/runtime"
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev trace --scope-class OmniTilerTestWindow --intent-root "$WORK/runtime"
check_exit 1 "intent-root dev rejects original XDG_RUNTIME_DIR"
assert_calls_missing "dogfood disable" "intent-root dev orig-runtime no dogfood"

reset_state
chmod 700 "$WORK/runtime"
mkdir -p "$WORK/runtime/omnitiler-dev"
sleep 300 &
ORIG_RT_PID=$!
make_planner_proc "$ORIG_RT_PID" 778099
set_planner_owned "$ORIG_RT_PID"
printf '%s\n' "$ORIG_RT_PID" > "$WORK/runtime/omnitiler-dev/planner-pid"
printf '%s\n' "$OMNITILER_BIN" > "$WORK/runtime/omnitiler-dev/planner-exe"
printf '778099\n' > "$WORK/runtime/omnitiler-dev/planner-start"
printf '%s\n' "$WORK/runtime" > "$WORK/runtime/omnitiler-dev/planner-intent-root"
printf '%s\n' "$ORIG_DBUS_ADDR" > "$WORK/runtime/omnitiler-dev/planner-dbus-address"
run_just reload
check_exit 1 "intent-root reload rejects persisted original XDG_RUNTIME_DIR"
if kill -0 "$ORIG_RT_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [reload killed planner despite orig XDG_RUNTIME_DIR]" >&2; FAIL=$((FAIL + 1)); fi
kill "$ORIG_RT_PID" 2>/dev/null || true
wait "$ORIG_RT_PID" 2>/dev/null || true

# 3. Conflicting UP and SPLIT reuse refuses safely.
reset_state
set_planner_owned 4242
set_controller true
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root UP refuses"
assert_calls_missing "start-test start" "intent-root UP no start"
assert_calls_missing "setsid" "intent-root UP no setsid"

reset_state
set_planner_owned 4242
set_controller false
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 1 "intent-root SPLIT refuses"
assert_calls_missing "start-test start" "intent-root SPLIT no start"
assert_calls_missing "setsid" "intent-root SPLIT no setsid"

# 4. Successful isolated dev-on, reload preservation, reload fail-closed on degraded dir, and dev-off cleanup.
reset_state
sleep 300 &
ISO_OLD_PID=$!
make_planner_proc "$ISO_OLD_PID" 778001
printf '%s\n' "$ISO_OLD_PID" > "$WORK/state/owner-pid"
OMNITILER_TRACE=1 DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on --scope-class OmniTilerTestWindow --intent-root "$ISO_GOOD"
check_exit 0 "intent-root dev-on exit"
assert_calls_contain "setsid-runtime XDG_RUNTIME_DIR=$ISO_GOOD DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "intent-root planner child isolated env"
assert_calls_contain "start-test-env XDG_RUNTIME_DIR=$WORK/runtime DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "intent-root controller keeps original runtime and bus"
if [[ "$(cat "$WORK/runtime/omnitiler-dev/planner-intent-root" 2>/dev/null)" == "$ISO_GOOD" ]]; then PASS=$((PASS + 1)); else echo "FAIL [planner-intent-root not persisted]" >&2; FAIL=$((FAIL + 1)); fi
if [[ "$(cat "$WORK/runtime/omnitiler-dev/planner-dbus-address" 2>/dev/null)" == "$ORIG_DBUS_ADDR" ]]; then PASS=$((PASS + 1)); else echo "FAIL [planner-dbus-address not persisted]" >&2; FAIL=$((FAIL + 1)); fi
if [[ ! -e "$ISO_GOOD/omnitiler-dev" ]] && compgen -G "$WORK/runtime/omnitiler-controller.*/ownership" >/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [receipt/state leaked into ISO_GOOD]" >&2; FAIL=$((FAIL + 1)); fi

# Reload preserves isolated root & bus even when caller DBUS_SESSION_BUS_ADDRESS is unset/different.
: > "$WORK/calls.log"
set_planner_owned "$ISO_OLD_PID"
sleep 300 &
ISO_NEW_PID=$!
make_planner_proc "$ISO_NEW_PID" 778002
printf '%s\n' "$ISO_NEW_PID" > "$WORK/state/next-owner-pid"
unset DBUS_SESSION_BUS_ADDRESS 2>/dev/null || true
run_just reload
check_exit 0 "intent-root reload exit"
assert_calls_contain "setsid-runtime XDG_RUNTIME_DIR=$ISO_GOOD DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "intent-root reload preserves isolated env"
RELOADED_LOG_DIR="$WORK/xdg-state/omnitiler/logs"
[[ "$(sed -n '1p' "$WORK/runtime/omnitiler-dev/planner-log")" == "$RELOADED_LOG_DIR/broker.log" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload broker pointer]" >&2; FAIL=$((FAIL + 1)); }
[[ "$(sed -n '2p' "$WORK/runtime/omnitiler-dev/planner-log")" == "$RELOADED_LOG_DIR/planner-stderr.log" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload stderr pointer]" >&2; FAIL=$((FAIL + 1)); }
[[ -f "$RELOADED_LOG_DIR/planner-stderr.log" && "$(stat -c %a -- "$RELOADED_LOG_DIR/planner-stderr.log")" == "600" ]] && PASS=$((PASS + 1)) || { echo "FAIL [reload stderr private]" >&2; FAIL=$((FAIL + 1)); }
if [[ "$(cat "$WORK/runtime/omnitiler-dev/planner-pid" 2>/dev/null)" == "$ISO_NEW_PID" ]]; then PASS=$((PASS + 1)); else echo "FAIL [intent-root reload did not record ISO_NEW_PID]" >&2; FAIL=$((FAIL + 1)); fi
kill "$ISO_OLD_PID" 2>/dev/null || true
wait "$ISO_OLD_PID" 2>/dev/null || true

# Reload refuses before killing if isolated dir degraded to 0755.
: > "$WORK/calls.log"
chmod 755 "$ISO_GOOD"
run_just reload
check_exit 1 "intent-root reload refuses degraded dir"
if kill -0 "$ISO_NEW_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [reload killed planner despite degraded intent-root]" >&2; FAIL=$((FAIL + 1)); fi
chmod 700 "$ISO_GOOD"

# dev-off cleans up persisted isolated state files.
run_just dev-off
check_exit 0 "intent-root dev-off exit"
if [[ ! -e "$WORK/runtime/omnitiler-dev/planner-intent-root" && ! -e "$WORK/runtime/omnitiler-dev/planner-dbus-address" ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev-off left isolated state files]" >&2; FAIL=$((FAIL + 1)); fi
if ! kill -0 "$ISO_NEW_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [intent-root dev-off did not stop ISO_NEW_PID]" >&2; FAIL=$((FAIL + 1)); fi
kill "$ISO_NEW_PID" 2>/dev/null || true
wait "$ISO_NEW_PID" 2>/dev/null || true

# 5. Ordinary dev-on + reload route unchanged (uses original XDG_RUNTIME_DIR, no isolated state files).
reset_state
sleep 300 &
ORD_PID=$!
make_planner_proc "$ORD_PID" 778003
printf '%s\n' "$ORD_PID" > "$WORK/state/owner-pid"
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev-on
check_exit 0 "ordinary dev-on exit"
assert_calls_contain "setsid-runtime XDG_RUNTIME_DIR=$WORK/runtime DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "ordinary dev-on keeps original runtime"
if [[ ! -e "$WORK/runtime/omnitiler-dev/planner-intent-root" && ! -e "$WORK/runtime/omnitiler-dev/planner-dbus-address" ]]; then PASS=$((PASS + 1)); else echo "FAIL [ordinary dev-on created isolated state]" >&2; FAIL=$((FAIL + 1)); fi
kill "$ORD_PID" 2>/dev/null || true
wait "$ORD_PID" 2>/dev/null || true

# 6. just dev trace --scope-class OmniTilerTestWindow --intent-root forwards to dev-on and keeps tray unisolated.
reset_state
sleep 300 &
DEV_ISO_PID=$!
make_planner_proc "$DEV_ISO_PID" 778004
printf '%s\n' "$DEV_ISO_PID" > "$WORK/state/owner-pid"
set_tray_owned 434343
DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS_ADDR" run_just dev trace --scope-class OmniTilerTestWindow --intent-root="$ISO_GOOD"
check_exit 0 "intent-root dev trace exit"
assert_calls_contain "setsid-runtime XDG_RUNTIME_DIR=$ISO_GOOD DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "intent-root dev trace isolates planner"
assert_calls_contain "start-test-env XDG_RUNTIME_DIR=$WORK/runtime DBUS_SESSION_BUS_ADDRESS=$ORIG_DBUS_ADDR" "intent-root dev trace keeps controller runtime"
kill "$DEV_ISO_PID" 2>/dev/null || true
wait "$DEV_ISO_PID" 2>/dev/null || true

# --settings-root: isolated dev settings source (trace + exact OmniTilerTestWindow only).
SET_BASE="$WORK/settings-roots"
mkdir -p "$SET_BASE" && chmod 700 "$SET_BASE"
SET_GOOD="$SET_BASE/good"
mkdir -p "$SET_GOOD" && chmod 700 "$SET_GOOD"
printf '{"focusFollowsCursor":true}\n' > "$SET_GOOD/settings.json" && chmod 600 "$SET_GOOD/settings.json"
SET_LINK="$SET_BASE/link"
ln -s "$SET_GOOD" "$SET_LINK"
SET_MISSING="$SET_BASE/missing"
SET_BAD_DIR_PERM="$SET_BASE/bad-dir-perm"
mkdir -p "$SET_BAD_DIR_PERM" && chmod 755 "$SET_BAD_DIR_PERM"
printf '{"focusFollowsCursor":true}\n' > "$SET_BAD_DIR_PERM/settings.json" && chmod 600 "$SET_BAD_DIR_PERM/settings.json"
SET_BAD_FILE_PERM="$SET_BASE/bad-file-perm"
mkdir -p "$SET_BAD_FILE_PERM" && chmod 700 "$SET_BAD_FILE_PERM"
printf '{"focusFollowsCursor":true}\n' > "$SET_BAD_FILE_PERM/settings.json" && chmod 644 "$SET_BAD_FILE_PERM/settings.json"
SET_SYMLINK_FILE="$SET_BASE/symlink-file"
mkdir -p "$SET_SYMLINK_FILE" && chmod 700 "$SET_SYMLINK_FILE"
ln -s "$SET_GOOD/settings.json" "$SET_SYMLINK_FILE/settings.json"
SET_NO_FILE="$SET_BASE/no-file"
mkdir -p "$SET_NO_FILE" && chmod 700 "$SET_NO_FILE"
SET_BAD_JSON="$SET_BASE/bad-json"
mkdir -p "$SET_BAD_JSON" && chmod 700 "$SET_BAD_JSON"
printf '{not-json\n' > "$SET_BAD_JSON/settings.json" && chmod 600 "$SET_BAD_JSON/settings.json"
SET_UNKNOWN_KEY="$SET_BASE/unknown-key"
mkdir -p "$SET_UNKNOWN_KEY" && chmod 700 "$SET_UNKNOWN_KEY"
printf '{"unknownKey":true}\n' > "$SET_UNKNOWN_KEY/settings.json" && chmod 600 "$SET_UNKNOWN_KEY/settings.json"
SET_BAD_TYPE="$SET_BASE/bad-type"
mkdir -p "$SET_BAD_TYPE" && chmod 700 "$SET_BAD_TYPE"
printf '{"focusFollowsCursor":"yes"}\n' > "$SET_BAD_TYPE/settings.json" && chmod 600 "$SET_BAD_TYPE/settings.json"
SET_BAD_RANGE="$SET_BASE/bad-range"
mkdir -p "$SET_BAD_RANGE" && chmod 700 "$SET_BAD_RANGE"
printf '{"gap":65}\n' > "$SET_BAD_RANGE/settings.json" && chmod 600 "$SET_BAD_RANGE/settings.json"
SET_CFG="$WORK/config-home"
mkdir -p "$SET_CFG" && chmod 700 "$SET_CFG"
printf '{"focusFollowsCursor":true}\n' > "$SET_CFG/settings.json" && chmod 600 "$SET_CFG/settings.json"
SET_MULTI_DOC="$SET_BASE/multi-doc"
mkdir -p "$SET_MULTI_DOC" && chmod 700 "$SET_MULTI_DOC"
printf '{}\n{"focusFollowsCursor":true}\n' > "$SET_MULTI_DOC/settings.json" && chmod 600 "$SET_MULTI_DOC/settings.json"

# 1. Trace + exact OmniTilerTestWindow scope gating.
reset_state
run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev-on requires trace"
assert_calls_missing "dogfood disable" "settings-root no-trace no dogfood"

reset_state
OMNITILER_TRACE=1 run_just dev-on --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev-on requires scope-class"
assert_calls_missing "dogfood disable" "settings-root no-scope no dogfood"

reset_state
OMNITILER_TRACE=1 run_just dev-on --scope-class kwrite --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev-on rejects foreign scope"
assert_calls_missing "dogfood disable" "settings-root foreign-scope no dogfood"

reset_state
OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow,kwrite --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev-on rejects mixed scope"
assert_calls_missing "dogfood disable" "settings-root mixed-scope no dogfood"

reset_state
run_just dev --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev default mode rejected"
assert_calls_missing "dogfood disable" "settings-root dev default no dogfood"

reset_state
run_just dev verbose --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 1 "settings-root dev verbose mode rejected"
assert_calls_missing "dogfood disable" "settings-root dev verbose no dogfood"

# 2. Root, symlink, perms, config/runtime, and JSON validation fail closed before any mutation.
for bad_entry in \
  "missing:$SET_MISSING" \
  "relative:settings-roots/good" \
  "dot:$SET_BASE/./good" \
  "dotdot:$SET_BASE/../settings-roots/good" \
  "symlink-dir:$SET_LINK" \
  "bad-dir-perm:$SET_BAD_DIR_PERM" \
  "bad-file-perm:$SET_BAD_FILE_PERM" \
  "symlink-file:$SET_SYMLINK_FILE" \
  "no-file:$SET_NO_FILE" \
  "bad-json:$SET_BAD_JSON" \
  "unknown-key:$SET_UNKNOWN_KEY" \
  "bad-type:$SET_BAD_TYPE" \
  "bad-range:$SET_BAD_RANGE" \
  "multi-doc:$SET_MULTI_DOC" \
  "orig-runtime:$WORK/runtime" \
  "orig-config:$SET_CFG"; do
  label="${bad_entry%%:*}"
  bad_path="${bad_entry#*:}"
  reset_state
  XDG_CONFIG_HOME="$SET_CFG" OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$bad_path"
  check_exit 1 "settings-root invalid-$label exit"
  assert_calls_missing "dogfood disable" "settings-root invalid-$label no dogfood"
  assert_calls_missing "setsid" "settings-root invalid-$label no setsid"
  reset_state
  XDG_CONFIG_HOME="$SET_CFG" run_just dev trace --scope-class OmniTilerTestWindow --settings-root "$bad_path"
  check_exit 1 "settings-root dev trace invalid-$label exit"
  assert_calls_missing "loadEffect" "settings-root dev trace invalid-$label no native effect load"
  assert_calls_missing "dogfood disable" "settings-root dev trace invalid-$label no dogfood"
  assert_calls_missing "setsid" "settings-root dev trace invalid-$label no setsid"
done

# Duplicate --settings-root rejected.
reset_state
OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD" --settings-root "$SET_GOOD"
check_exit 1 "settings-root duplicate rejected"
assert_calls_missing "dogfood disable" "settings-root duplicate no dogfood"

# 3. UP and SPLIT refuse --settings-root.
reset_state
set_planner_owned 4242
set_controller true
OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 1 "settings-root UP refuses"
assert_calls_missing "start-test start" "settings-root UP no start"

reset_state
set_planner_owned 4242
set_controller false
OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 1 "settings-root SPLIT refuses"
assert_calls_missing "start-test start" "settings-root SPLIT no start"

# 4. Positive dev-on + reload + dev-off lifecycle, clearing inherited OMNITILER_DEV_SETTINGS_LITERAL.
reset_state
sleep 300 &
SET_PID=$!
make_planner_proc "$SET_PID" 778010
printf '%s\n' "$SET_PID" > "$WORK/state/owner-pid"
XDG_CONFIG_HOME="$SET_CFG" OMNITILER_DEV_SETTINGS_LITERAL='"stale"' OMNITILER_TRACE=1 run_just dev-on --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD"
check_exit 0 "settings-root dev-on exit"
assert_calls_contain "start-test start TRACE=1 SCOPE=OmniTilerTestWindow" "settings-root forwarded scope"
assert_calls_contain "start-test-settings SETTINGS_ROOT=$SET_GOOD DEV_SETTINGS_LITERAL=" "settings-root forwarded and stale env cleared"
kill "$SET_PID" 2>/dev/null || true
wait "$SET_PID" 2>/dev/null || true

# 5. Positive just dev trace --scope-class OmniTilerTestWindow --settings-root=...
reset_state
sleep 300 &
DEV_SET_PID=$!
make_planner_proc "$DEV_SET_PID" 778011
printf '%s\n' "$DEV_SET_PID" > "$WORK/state/owner-pid"
set_tray_owned 434344
XDG_CONFIG_HOME="$SET_CFG" run_just dev trace --scope-class OmniTilerTestWindow --settings-root="$SET_GOOD"
check_exit 0 "settings-root dev trace exit"
assert_calls_contain "start-test start TRACE=1 SCOPE=OmniTilerTestWindow" "settings-root dev trace scope"
assert_calls_contain "start-test-settings SETTINGS_ROOT=$SET_GOOD DEV_SETTINGS_LITERAL=" "settings-root dev trace forwarded"
kill "$DEV_SET_PID" 2>/dev/null || true
wait "$DEV_SET_PID" 2>/dev/null || true

# 6. Direct scripts/start-test.sh validation checks (fail closed before busctl/npm).
if OMNITILER_TRACE=0 OMNITILER_SCOPE_CLASS=OmniTilerTestWindow bash "$REPO_ROOT/scripts/start-test.sh" start --scope-class OmniTilerTestWindow --settings-root "$SET_GOOD" >/dev/null 2>&1; then
  echo "FAIL [start-test.sh allowed --settings-root without trace]" >&2; FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi
if OMNITILER_TRACE=1 bash "$REPO_ROOT/scripts/start-test.sh" start --scope-class kwrite --settings-root "$SET_GOOD" >/dev/null 2>&1; then
  echo "FAIL [start-test.sh allowed --settings-root with foreign scope]" >&2; FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi
if OMNITILER_TRACE=1 bash "$REPO_ROOT/scripts/start-test.sh" start --scope-class OmniTilerTestWindow --settings-root "$SET_UNKNOWN_KEY" >/dev/null 2>&1; then
  echo "FAIL [start-test.sh allowed --settings-root with unknown key]" >&2; FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi
if OMNITILER_TRACE=1 bash "$REPO_ROOT/scripts/start-test.sh" start --scope-class OmniTilerTestWindow --settings-root "$SET_MULTI_DOC" >/dev/null 2>&1; then
  echo "FAIL [start-test.sh allowed --settings-root with multi-doc JSON stream]" >&2; FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi

# Early Ctrl-C before D-Bus proof: a blocked, still-unproven detached Planner
# child must be stopped by dev-on rollback, while an unexpected D-Bus owner
# is preserved. The async just leader is proven a process-group leader
# before the group INT - the proven single foreground group equivalent.
# Readiness also requires the blocking probe's /proc cmdline to be the
# single `sleep 20` it execs: the pid file is written by the fake busctl
# shell before exec, so pid presence alone would let the INT land while
# it is still a shell that can absorb the signal between loop
# iterations. Once exec'd, the sleeper has default SIGINT disposition
# and no child forks, so the group INT kills it at once, the
# command-substitution pipe closes and rollback runs promptly instead
# of waiting out the block.
reset_state
set_controller false
touch "$WORK/state/block-planner-launch"
touch "$WORK/state/block-planner-owner"

run_just_async dev-on
JUST_PID="$JUST_ASYNC_PID"

READY=0
for _ in $(seq 1 50); do
  if [[ -s "$WORK/state/blocked-planner.pid" && -s "$WORK/state/blocked-planner-probe.pid" ]] && just_async_group_verified; then
    probe_pid="$(cat "$WORK/state/blocked-planner-probe.pid" 2>/dev/null || true)"
    probe_cmd=""
    if [[ "$probe_pid" =~ ^[0-9]+$ ]]; then
      probe_cmd="$(tr '\0' ' ' 2>/dev/null < "/proc/$probe_pid/cmdline" || true)"
    fi
    # Pid file is written pre-exec; cmdline equal to the sleeper is the
    # exec-completed proof, so the INT below cannot land in the shell.
    if [[ "${probe_cmd% }" == "sleep 20" ]]; then READY=1; break; fi
  fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
BLOCKED_PLANNER_PID=""
[[ -f "$WORK/state/blocked-planner.pid" ]] && BLOCKED_PLANNER_PID="$(cat "$WORK/state/blocked-planner.pid")"
BLOCKED_PROBE_PID=""
[[ -f "$WORK/state/blocked-planner-probe.pid" ]] && BLOCKED_PROBE_PID="$(cat "$WORK/state/blocked-planner-probe.pid")"
if [[ "$READY" -ne 1 || ! "$BLOCKED_PLANNER_PID" =~ ^[0-9]+$ || ! "$BLOCKED_PROBE_PID" =~ ^[0-9]+$ ]]; then
  echo "FAIL [dev-on early INT setup missing blocked planner child]" >&2
  cat "$OUTPUT" >&2
  cat "$WORK/calls.log" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e

else
  if kill -0 "$BLOCKED_PLANNER_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev-on early INT blocked planner setup not alive]" >&2; FAIL=$((FAIL + 1)); fi
  if kill -0 "$BLOCKED_PROBE_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev-on early INT blocked probe setup not alive]" >&2; FAIL=$((FAIL + 1)); fi
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 130 "dev-on early INT exit"
  assert_calls_contain "dogfood enable" "dev-on early INT rollback re-enable"

  if kill -0 "$BLOCKED_PLANNER_PID" 2>/dev/null; then echo "FAIL [dev-on early INT blocked planner survived]" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
fi
signal_just_async KILL
rm -f "$WORK/state/block-planner-launch" "$WORK/state/block-planner-owner" "$WORK/state/blocked-planner.pid" "$WORK/state/blocked-planner-probe.pid"

# Early Ctrl-C before D-Bus proof: a blocked, still-unproven detached tray
# child must be stopped by dev-kde cleanup, while the installed/changed
# owner path keeps its proven no-touch behaviour above. Readiness also
# requires the blocking probe's /proc cmdline to be the single
# `sleep 20` it execs, mirroring the planner probe above: the pid file
# is written by the fake busctl shell before exec, so pid presence
# alone would let the INT land while it is still a shell.
reset_state
set_controller false
sleep 300 &
EARLY_TRAY_PLANNER_PID=$!
make_planner_proc "$EARLY_TRAY_PLANNER_PID" 777041
printf '%s\n' "$EARLY_TRAY_PLANNER_PID" > "$WORK/state/owner-pid"
touch "$WORK/state/block-tray-launch"
touch "$WORK/state/block-tray-owner"

run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"

READY=0
for _ in $(seq 1 50); do
  if [[ -s "$WORK/state/blocked-tray.pid" && -s "$WORK/state/blocked-tray-probe.pid" ]] && just_async_group_verified; then
    probe_pid="$(cat "$WORK/state/blocked-tray-probe.pid" 2>/dev/null || true)"
    probe_cmd=""
    if [[ "$probe_pid" =~ ^[0-9]+$ ]]; then
      probe_cmd="$(tr '\0' ' ' 2>/dev/null < "/proc/$probe_pid/cmdline" || true)"
    fi
    # Pid file is written pre-exec; cmdline equal to the sleeper is the
    # exec-completed proof, so the INT below cannot land in the shell.
    if [[ "${probe_cmd% }" == "sleep 20" ]]; then READY=1; break; fi
  fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
BLOCKED_TRAY_PID=""
[[ -f "$WORK/state/blocked-tray.pid" ]] && BLOCKED_TRAY_PID="$(cat "$WORK/state/blocked-tray.pid")"
BLOCKED_TRAY_PROBE_PID=""
[[ -f "$WORK/state/blocked-tray-probe.pid" ]] && BLOCKED_TRAY_PROBE_PID="$(cat "$WORK/state/blocked-tray-probe.pid")"
if [[ "$READY" -ne 1 || ! "$BLOCKED_TRAY_PID" =~ ^[0-9]+$ || ! "$BLOCKED_TRAY_PROBE_PID" =~ ^[0-9]+$ ]]; then
  echo "FAIL [dev early tray INT setup missing blocked tray child]" >&2
  cat "$OUTPUT" >&2
  cat "$WORK/calls.log" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e

else
  if kill -0 "$BLOCKED_TRAY_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev early tray INT blocked tray setup not alive]" >&2; FAIL=$((FAIL + 1)); fi
  if kill -0 "$BLOCKED_TRAY_PROBE_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev early tray INT blocked probe setup not alive]" >&2; FAIL=$((FAIL + 1)); fi
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 50 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 0 "dev early tray INT exit"
  assert_calls_contain "dogfood enable" "dev early tray INT dev-off rollback"

  if kill -0 "$BLOCKED_TRAY_PID" 2>/dev/null; then echo "FAIL [dev early tray INT blocked tray survived]" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
fi
signal_just_async KILL
kill "$EARLY_TRAY_PLANNER_PID" 2>/dev/null || true
wait "$EARLY_TRAY_PLANNER_PID" 2>/dev/null || true
rm -f "$WORK/state/block-tray-launch" "$WORK/state/block-tray-owner" "$WORK/state/blocked-tray.pid" "$WORK/state/blocked-tray-probe.pid"

# Timeout-window Ctrl-C: INT lands while the tray readiness-timeout
# branch is waiting for its first TERM to take effect (the fake tray
# ignores INT, counts TERMs and exits on the second). The launch must
# not be marked stopped before that wait completes, or dev_cleanup
# would skip the pinned launch child and leave it running; cleanup
# after the INT sends the second TERM that stops it.
reset_state
set_controller false
touch "$WORK/state/tray-never-owned"
touch "$WORK/state/block-tray-launch-term2"
sleep 300 &
TIMEOUT_INT_PLANNER_PID=$!
make_planner_proc "$TIMEOUT_INT_PLANNER_PID" 777042
printf '%s\n' "$TIMEOUT_INT_PLANNER_PID" > "$WORK/state/owner-pid"
: > "$OUTPUT"
run_just_async dev-kde
JUST_PID="$JUST_ASYNC_PID"

READY=0
BLOCKED_TRAY_TERM2_PID=""
BLOCKED_TRAY_TERM2_START=""
for _ in $(seq 1 50); do
  if [[ -s "$WORK/state/blocked-tray-term2.pid" ]] && just_async_group_verified; then
    BLOCKED_TRAY_TERM2_PID="$(cat "$WORK/state/blocked-tray-term2.pid" 2>/dev/null || true)"
    if [[ "$BLOCKED_TRAY_TERM2_PID" =~ ^[0-9]+$ ]]; then
      BLOCKED_TRAY_TERM2_START="$(awk '{print $22}' "/proc/$BLOCKED_TRAY_TERM2_PID/stat" 2>/dev/null || true)"
      if [[ "$BLOCKED_TRAY_TERM2_START" =~ ^[0-9]+$ ]]; then
        # Fake-proc identity for the launch pid with its real start, so
        # the timeout branch's reverify passes and sends TERM #1.
        make_tray_proc "$BLOCKED_TRAY_TERM2_PID" "$BLOCKED_TRAY_TERM2_START"
        READY=1; break
      fi
    fi
  fi
  if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
  sleep 0.2
done
if [[ "$READY" -eq 1 ]]; then
  READY=0
  for _ in $(seq 1 150); do
    if [[ "$(cat "$WORK/state/blocked-tray-term-count" 2>/dev/null || true)" == "1" ]] && just_async_group_verified; then READY=1; break; fi
    if ! kill -0 "$JUST_PID" 2>/dev/null; then break; fi
    sleep 0.2
  done
fi
if [[ "$READY" -ne 1 || ! "$BLOCKED_TRAY_TERM2_PID" =~ ^[0-9]+$ ]]; then
  echo "FAIL [dev tray timeout INT setup missing first timeout TERM]" >&2
  cat "$OUTPUT" >&2
  cat "$WORK/calls.log" >&2
  FAIL=$((FAIL + 1))
  signal_just_async TERM
  signal_just_async KILL
  set +e; wait "$JUST_PID" 2>/dev/null; set -e
else
  if kill -0 "$BLOCKED_TRAY_TERM2_PID" 2>/dev/null; then PASS=$((PASS + 1)); else echo "FAIL [dev tray timeout INT fake tray setup not alive]" >&2; FAIL=$((FAIL + 1)); fi
  signal_just_async INT
  set +e
  N=0
  while kill -0 "$JUST_PID" 2>/dev/null; do
    N=$((N + 1))
    if [[ "$N" -gt 75 ]]; then signal_just_async KILL; break; fi
    sleep 0.2
  done
  wait "$JUST_PID" 2>/dev/null
  EXIT=$?
  set -e
  check_exit 0 "dev tray timeout INT exit"
  assert_calls_contain "dogfood enable" "dev tray timeout INT dev-off rollback"
  assert_not_contains "stopped hung tray launch" "dev tray timeout INT interrupted before timeout stop claim"
  TERM_COUNT="$(cat "$WORK/state/blocked-tray-term-count" 2>/dev/null || true)"
  if [[ "$TERM_COUNT" =~ ^[0-9]+$ && "$TERM_COUNT" -ge 2 ]]; then PASS=$((PASS + 1)); else echo "FAIL [dev tray timeout INT cleanup TERM missing: count=$TERM_COUNT]" >&2; FAIL=$((FAIL + 1)); fi
  if kill -0 "$BLOCKED_TRAY_TERM2_PID" 2>/dev/null; then echo "FAIL [dev tray timeout INT fake tray survived]" >&2; FAIL=$((FAIL + 1)); else PASS=$((PASS + 1)); fi
fi
signal_just_async KILL
# Fallback leak cleanup only: this test shell has no BASH_ENV kill
# shim, so never signal a bare pid from the file. Re-match the real
# start identity captured at readiness immediately before killing;
# a dead or reused pid (empty/mismatched start) is left untouched.
if [[ "${BLOCKED_TRAY_TERM2_PID:-}" =~ ^[0-9]+$ && -n "${BLOCKED_TRAY_TERM2_START:-}" ]]; then
  term2_now_start="$(awk '{print $22}' "/proc/$BLOCKED_TRAY_TERM2_PID/stat" 2>/dev/null || true)"
  if [[ "$term2_now_start" == "$BLOCKED_TRAY_TERM2_START" ]]; then
    kill -KILL "$BLOCKED_TRAY_TERM2_PID" 2>/dev/null || true
  fi
fi
kill "$TIMEOUT_INT_PLANNER_PID" 2>/dev/null || true
wait "$TIMEOUT_INT_PLANNER_PID" 2>/dev/null || true
rm -f "$WORK/state/tray-never-owned" "$WORK/state/block-tray-launch-term2" "$WORK/state/blocked-tray-term2.pid" "$WORK/state/blocked-tray-term-count"

echo "PASS=$PASS FAIL=$FAIL"
[[ "$FAIL" -eq 0 ]]
