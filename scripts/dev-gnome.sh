#!/usr/bin/env bash
set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
uuid=omnitiler@omnitiler.com
mode=
scope=
shortcut_recovery=
owned_dev=
# Foreground session (no explicit mode): bare = broker normal level,
# verbose also enables extension debug-logging, trace adds OMNITILER_TRACE=1.
fg_word= foreground=0 fg_stage_op=none
planner_bus=com.omnitiler.Planner shell_bus=org.gnome.Shell
debug_schema=org.gnome.shell.extensions.omnitiler receipt_file=.omnitiler-shell-receipt
install= install_root=
shell_pid= shell_start= rcpt_pid= rcpt_start=
broker_pid= journal_pid= tail_pid= tee_pid= combined_log=
debug_marker= enable_attempted=0 debug_armed=0
die() { printf 'error: just dev-gnome: %s\n' "$*" >&2; exit 1; }
autostart_name=omnitiler-gnome-shortcuts-recover.desktop
autostart_template="$repo/packaging/autostart/$autostart_name"
autostart_owner_tag='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh --live'
staged_autostart_dest() {
  printf '%s\n' "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$autostart_name"
}
remove_staged_autostart() {
  local dest="$1" identity
  [[ -f "$dest" && ! -L "$dest" ]] || return 1
  identity="$(stat -c '%d:%i' -- "$dest")" || return 1
  grep -Fxq -- "$autostart_owner_tag" "$dest" || return 1
  [[ "$(stat -c '%d:%i' -- "$dest")" == "$identity" ]] || return 1
  find -P -- "$(dirname -- "$dest")" -xdev -maxdepth 1 -type f -name "$autostart_name" -inum "${identity#*:}" -delete
  [[ ! -e "$dest" && ! -L "$dest" ]]
}
# Staged extension installs carry this marker (exact content,
# regular non-symlink file beside a non-symlink metadata.json whose
# top-level UUID - parsed with jq, never regex-matched - is ours) so
# --live-restage can tell an install this script staged from a
# packaged, legacy or foreign one. Installs staged before marking
# existed have no marker and are never restaged or blessed: they
# must be removed manually first.
install_owner_marker='X-OmniTiler-Staged-Owner=scripts/dev-gnome.sh'
install_owner_file='.omnitiler-staged-owner'
is_staged_install() {
  local dir="$1" identity meta_identity marker_identity
  local meta="$dir/metadata.json" marker="$dir/$install_owner_file"
  [[ -d "$dir" && ! -L "$dir" && -f "$meta" && ! -L "$meta" && -f "$marker" && ! -L "$marker" ]] || return 1
  identity="$(stat -c '%d:%i' -- "$dir")" || return 1
  meta_identity="$(stat -c '%d:%i' -- "$meta")" || return 1
  marker_identity="$(stat -c '%d:%i' -- "$marker")" || return 1
  printf '%s\n' "$install_owner_marker" | cmp -s - "$marker" || return 1
  # Exactly one JSON document, an object whose top-level uuid is
  # ours: a streaming parse could accept '{}\n{"uuid":...}'.
  jq -es --arg uuid "$uuid" 'length == 1 and (.[0] | type == "object" and .uuid == $uuid)' -- "$meta" >/dev/null 2>&1 || return 1
  [[ "$(stat -c '%d:%i' -- "$dir")" == "$identity" \
    && "$(stat -c '%d:%i' -- "$meta")" == "$meta_identity" \
    && "$(stat -c '%d:%i' -- "$marker")" == "$marker_identity" ]]
}
# No symlink may appear in the gnome-shell/extensions path under the
# configured XDG data root (data_root itself included when it
# exists); a symlinked component would silently redirect the
# rename swap outside the user's extension directory.
restage_path_has_symlink() {
  local data_root="$1"
  while [[ "$data_root" != / && "$data_root" == */ ]]; do
    data_root="${data_root%/}"
  done
  [[ -L "$data_root" ]] && return 0
  [[ -d "$data_root" ]] || return 1
  [[ -L "$data_root/gnome-shell" ]] && return 0
  [[ -d "$data_root/gnome-shell" ]] || return 1
  [[ -L "$data_root/gnome-shell/extensions" ]] && return 0
  [[ -d "$data_root/gnome-shell/extensions" ]] || return 1
  [[ -L "$data_root/gnome-shell/extensions/$uuid" ]] && return 0
  return 1
}
has_identity() {
  [[ -n "$2" && "$(stat -c '%d:%i' -- "$1" 2>/dev/null)" == "$2" ]]
}
# No-clobber rename that never treats a destination directory as a
# container: mv -Tn can skip with exit 0 when the destination
# exists, so success also requires the source to be gone and the
# destination to hold the expected inode.
mv_no_clobber() {
  local src="$1" dest="$2" expected="$3"
  has_identity "$src" "$expected" || return 1
  mv -Tn -- "$src" "$dest" || return 1
  [[ ! -e "$src" && ! -L "$src" ]] || return 1
  has_identity "$dest" "$expected"
}
bus_owner_pid() {
  local name pid; name="$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetNameOwner s "$1" 2>/dev/null)" || return 1
  name="${name##* }"; name="${name//\"/}"; [[ "$name" == :* ]] || return 1
  pid="$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID s "$name" 2>/dev/null)" || return 1
  [[ "${pid##* }" =~ ^[0-9]+$ ]] && printf '%s\n' "${pid##* }"
}
proc_rest() { local s; s="$(</proc/$1/stat)" || return 1; printf '%s\n' "${s##*) }"; }
proc_start() { local -a f=(); read -r -a f <<<"$(proc_rest "$1")" || return 1; [[ "${f[19]:-}" =~ ^[0-9]+$ ]] && printf '%s\n' "${f[19]}"; }
pid_alive() { local r; r="$(proc_rest "$1")" || return 1; [[ "${r%% *}" != Z ]]; }
resolve_shell() {
  shell_pid="$(bus_owner_pid "$shell_bus")" || return 1; shell_start="$(proc_start "$shell_pid")" || return 1
  case "$(readlink -- "/proc/$shell_pid/exe" 2>/dev/null)" in */gnome-shell|*/.gnome-shell-wrapped) ;; *) return 1 ;; esac
}
stop_pid() {
  local pid="$1"; [[ -n "$pid" ]] || return 0
  kill -TERM "$pid" 2>/dev/null || return 0; wait "$pid" 2>/dev/null || true
}
shell_known_path() { LC_ALL=C gnome-extensions info "$uuid" 2>/dev/null | sed -n 's/^[[:space:]]*Path:[[:space:]]*//p' | head -n 1 || true; }
ext_state() { LC_ALL=C gnome-extensions info "$uuid" 2>/dev/null | sed -n 's/^[[:space:]]*State:[[:space:]]*//p' | head -n 1 || true; }
write_receipt() {
  local tmp; tmp="$(mktemp -- "$install/.omnitiler-receipt.XXXXXX")" || return 1
  printf '%s %s\n' "$shell_pid" "$shell_start" >"$tmp" || { rm -f -- "$tmp"; return 1; }; mv -T -- "$tmp" "$install/$receipt_file"
}
read_receipt() {
  [[ -f "$install/$receipt_file" && ! -L "$install/$receipt_file" ]] || return 1
  IFS=' ' read -r rcpt_pid rcpt_start _ < "$install/$receipt_file" && [[ "$rcpt_pid" =~ ^[0-9]+$ && "$rcpt_start" =~ ^[0-9]+$ ]]
}
debug_get() { gsettings --schemadir "$install/schemas" get "$debug_schema" debug-logging 2>/dev/null; }
reset_debug_if_owned() {
  [[ -n "$debug_marker" && -e "$debug_marker" && ! -L "$debug_marker" ]] || return 0
  if [[ -d "$install/schemas" ]]; then gsettings --schemadir "$install/schemas" reset "$debug_schema" debug-logging >/dev/null 2>&1 || return 1; fi
  rm -f -- "$debug_marker"
}
while (( $# )); do
  case "$1" in
    --live|--live-restage|--nested|--devkit|--live-remove-autostart)
      [[ -z "$mode" ]] || die 'choose only one of --live, --live-restage, --nested, --devkit and --live-remove-autostart'
      mode="$1"
      ;;
    --scope-class)
      [[ -z "$scope" && "${2:-}" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$ ]] || die '--scope-class needs one exact app ID'
      scope="$2"
      shift
      ;;
    --shortcut-recovery-autostart)
      [[ -z "$shortcut_recovery" ]] || die 'duplicate --shortcut-recovery-autostart'
      shortcut_recovery=1
      ;;
    --owned-dev)
      [[ -z "$owned_dev" ]] || die 'duplicate --owned-dev'
      owned_dev=1
      ;;
    verbose|trace)
      [[ -z "$mode" && -z "$fg_word" ]] || die "unknown argument '$1' (expected a single foreground 'verbose' or 'trace')"
      fg_word="$1"
      ;;
    *) die "unknown argument '$1' (expected --live, --live-restage, --nested, --devkit, --live-remove-autostart, --live --shortcut-recovery-autostart, --devkit --owned-dev or --scope-class APP_ID)" ;;
  esac
  shift
done
# No explicit mode selects the foreground session; --live stays an
# explicit staging-only request. A diagnostics word is foreground-only.
[[ -n "$mode" ]] || foreground=1
[[ -z "$fg_word" || -z "$mode" ]] || die "'verbose'/'trace' cannot be combined with an explicit mode (--live, --live-restage, --nested, --devkit or --live-remove-autostart)"
# Restage only replaces the extension install; the shortcut-recovery
# autostart entry stays a fresh --live-only opt-in, so there is no
# post-install autostart staging to roll back after the swap.
[[ -z "$shortcut_recovery" || ( "$mode" == --live && "$foreground" == 0 ) ]] \
  || die '--shortcut-recovery-autostart can only be combined with --live'

# Tiler-owned mode is a private-devkit-only developer switch: the
# extension reads OMNITILER_DEV_OWNED_MODE from the environment of
# the Shell process it runs in, and only the devkit launch spawns
# that Shell from this script (its dbus-run-session child inherits
# exported variables). Every other mode strips any inherited
# value, so it cannot reach a spawned Shell or broker from the
# launching environment; the already-running real Shell used by
# the foreground and --live modes never inherits this script's
# environment at all.
[[ -z "$owned_dev" || "$mode" == --devkit ]] \
  || die '--owned-dev can only be combined with --devkit (the private devkit; never the real session)'
if [[ "$mode" == --devkit && -n "$owned_dev" ]]; then
  export OMNITILER_DEV_OWNED_MODE=1
  printf 'just dev-gnome: tiler-owned dev switch on for this private devkit only\n'
else
  unset OMNITILER_DEV_OWNED_MODE
fi

if [[ "$mode" == --live-remove-autostart ]]; then
  [[ -z "$scope" ]] || die '--scope-class cannot be combined with --live-remove-autostart'
  autostart_dest="$(staged_autostart_dest)"
  [[ ! -L "$autostart_dest" ]] || die "refusing to remove the symlink at $autostart_dest; leaving it alone"
  if [[ ! -e "$autostart_dest" ]]; then
    printf 'No staged GNOME autostart entry exists at %s; nothing removed.\n' "$autostart_dest"
    exit 0
  fi
  remove_staged_autostart "$autostart_dest" \
    || die "refusing to remove $autostart_dest: it is not a regular file tagged as staged by this script; leaving it alone"
  printf 'Removed staged GNOME autostart entry %s\n' "$autostart_dest"
  exit 0
fi

for tool in gnome-shell npm glib-compile-schemas; do
  command -v "$tool" >/dev/null || die "required tool is missing: $tool"
done
version="$(gnome-shell --version)"
[[ "$version" =~ ^GNOME\ Shell\ ([0-9]+) ]] && (( BASH_REMATCH[1] >= 48 )) || die "GNOME Shell 48+ is required (found '$version')"

if [[ "$mode" == --live || "$mode" == --live-restage ]]; then
  desktop="${XDG_CURRENT_DESKTOP:-}"
  [[ "${XDG_SESSION_TYPE:-}" == wayland && ":${desktop,,}:" == *:gnome:* ]] \
    || die "$mode requires a GNOME Wayland session"
  install="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$uuid"
  install_root="$(dirname -- "$install")"
  if [[ "$mode" == --live ]]; then
    command -v gnome-extensions >/dev/null || die 'required tool is missing: gnome-extensions'
    [[ ! -e "$install" && ! -L "$install" ]] || die 'an extension install already exists; refusing to replace it'
  else
    command -v jq >/dev/null || die 'required tool is missing: jq (needed to verify the staged install metadata for --live-restage)'
    command -v cmp >/dev/null || die 'required tool is missing: cmp (needed to verify the staged install ownership marker for --live-restage)'
    data_root="${XDG_DATA_HOME:-$HOME/.local/share}"
    if restage_path_has_symlink "$data_root"; then
      die "refusing to restage through a symlinked path component under $data_root (gnome-shell/extensions/$uuid); leaving it alone"
    fi
    is_staged_install "$install" \
      || die "refusing to restage $install: it is not a non-symlink install staged and marked by this script (--live); leaving it alone (an unmarked legacy install must be removed manually first)"
    staged_install_identity="$(stat -c '%d:%i' -- "$install")" \
      || die "could not verify the staged install at $install"
  fi
  if [[ "$mode" == --live ]]; then
    known="$(gnome-extensions list)" || die 'could not read the running Shell extension list'
    if grep -Fxq -- "$uuid" <<< "$known"; then
      die 'the running Shell already knows this extension; refusing to shadow it'
    fi
  fi
  if [[ -n "$shortcut_recovery" ]]; then
    autostart_dest="$(staged_autostart_dest)"
    [[ ! -e "$autostart_dest" && ! -L "$autostart_dest" ]] \
      || die "a GNOME autostart entry already exists at $autostart_dest; refusing to replace it (remove a staged entry with 'just dev-gnome --live-remove-autostart')"
    [[ -f "$autostart_template" && ! -L "$autostart_template" ]] \
      || die "staged autostart template is missing: $autostart_template"
    grep -Fxq -- 'OnlyShowIn=GNOME;' "$autostart_template" \
      || die "staged autostart template lacks OnlyShowIn=GNOME;: $autostart_template"
    [[ "$(grep -c '^Exec=' "$autostart_template")" == 1 ]] \
      || die "staged autostart template must contain exactly one Exec line: $autostart_template"
    for tool in cargo jq; do
      command -v "$tool" >/dev/null || die "required tool is missing: $tool (needed to build the planner binary staged in the GNOME autostart entry)"
    done
  fi
elif [[ "$foreground" == 1 ]]; then
  desktop="${XDG_CURRENT_DESKTOP:-}"
  [[ "${XDG_SESSION_TYPE:-}" == wayland && ":${desktop,,}:" == *:gnome:* ]] || die 'the foreground session requires a GNOME Wayland session'
  for tool in gnome-extensions gsettings busctl journalctl setsid cargo jq cmp diff tail tee sed; do command -v "$tool" >/dev/null || die "required tool is missing: $tool"; done
  install="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$uuid"; install_root="$(dirname -- "$install")"
  fg_state_home="${XDG_STATE_HOME:-$HOME/.local/state}"
  [[ "$fg_state_home" == /* ]] || die "XDG_STATE_HOME must be absolute for the foreground debug marker (got '$fg_state_home')"
  debug_marker="$fg_state_home/omnitiler/gnome-dev/debug-logging-owned"
  if [[ -e "$install" || -L "$install" ]] && ! is_staged_install "$install"; then
    die "refusing foreground dev with $install: it is not a non-symlink install staged and marked by this script; leaving it alone (a foreign, packaged or unmarked legacy install must be removed manually first)"
  fi
  known_path="$(shell_known_path)"
  [[ -z "$known_path" || "$known_path" == "$install" ]] || die "the running Shell knows $uuid at $known_path, not the staged install $install; refusing a foreign/shadowing install"
  data_root="${XDG_DATA_HOME:-$HOME/.local/share}"
  restage_path_has_symlink "$data_root" && die "refusing foreground dev through a symlinked path component under $data_root (gnome-shell/extensions/$uuid); leaving it alone"
  owner_out="$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus NameHasOwner s "$planner_bus" 2>/dev/null)" || owner_out=
  case "${owner_out##* }" in
    true) die "planner name $planner_bus is already owned by pid $(bus_owner_pid "$planner_bus" 2>/dev/null || echo unknown); refusing to start a duplicate (stop that exact pid after verifying it, then re-run)" ;;
    false) ;;
    *) die "could not query whether $planner_bus has an owner; refusing" ;;
  esac
  if [[ -e "$install" ]] && gsettings get org.gnome.shell enabled-extensions 2>/dev/null | grep -Fq "'$uuid'"; then
    gnome-extensions disable "$uuid" >/dev/null 2>&1 || die "could not disable the already-enabled staged extension $uuid (leftover from an interrupted foreground session); refusing to continue"
  fi
  reset_debug_if_owned || die "could not reset debug-logging left by an interrupted foreground session; refusing to continue (reset it with: gsettings --schemadir $install/schemas reset $debug_schema debug-logging)"
else
  [[ -n "${WAYLAND_DISPLAY:-}" && -n "${XDG_RUNTIME_DIR:-}" ]] || die 'nested iteration needs a parent Wayland display'
  help="$(gnome-shell --help)"
  grep -Eq -- "^[[:space:]]*$mode[[:space:]]" <<< "$help" || die "the host GNOME Shell does not expose $mode (see gnome-shell --help)"
  for tool in dbus-run-session gsettings cargo jq; do
    command -v "$tool" >/dev/null || die "required tool is missing: $tool"
  done
fi

run="$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/omnitiler-gnome-XXXXXX")"
partial=
partial_identity=
backup=
backup_identity=
install_root_identity=
# Delete a staging directory only while its full path still resolves
# to the inode captured at creation: if an ancestor was swapped for
# a symlink meanwhile, the stale path would delete a foreign tree.
rm_owned_dir() {
  local path="$1" expected="$2"
  has_identity "$path" "$expected" \
    || { printf 'warning: leaving %s in place (path identity changed)\n' "$path" >&2; return 1; }
  rm -rf -- "$path"
}
# Foreground teardown (once, from cleanup): disable and reset our
# debug-logging before signalling anything; the broker is setsid'd.
fg_teardown() {
  local ok=0
  if [[ "$enable_attempted" == 1 ]] && ! gnome-extensions disable "$uuid" >/dev/null 2>&1; then
    printf 'warning: could not disable %s in the running Shell\n' "$uuid" >&2; ok=1
  fi
  if [[ "$debug_armed" == 1 ]] && ! reset_debug_if_owned; then printf 'warning: could not reset debug-logging for %s\n' "$debug_schema" >&2; ok=1; fi
  stop_pid "$broker_pid"
  # The extension's own restore request is fire-and-forget and can lose
  # to the broker stop above, so finish it synchronously.
  if [[ "$enable_attempted" == 1 ]] && ! "$broker_bin" gnome-shortcuts-recover; then
    printf 'warning: could not restore GNOME shortcuts; retry with: %s gnome-shortcuts-recover\n' "$broker_bin" >&2; ok=1
  fi
  stop_pid "$journal_pid"; stop_pid "$tail_pid"
  if [[ -n "$tee_pid" ]]; then exec 3>&-; wait "$tee_pid" 2>/dev/null || true; tee_pid=; fi
  if [[ "$ok" -eq 0 ]]; then
    printf 'just dev-gnome: stopped; combined log: %s\n' "$combined_log"
  else
    printf 'error: just dev-gnome: teardown incomplete; combined log: %s\n' "$combined_log" >&2
  fi
  return "$ok"
}
cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  if [[ -n "$combined_log" ]]; then
    if ! fg_teardown && [[ "$rc" -eq 0 ]]; then rc=1; fi
    broker_pid= journal_pid= tail_pid= tee_pid=
  fi
  if [[ -n "$partial" ]]; then
    rm_owned_dir "$partial" "${partial_identity:-}" \
      || printf 'error: could not remove the staging directory at %s\n' "$partial" >&2
  fi
  if [[ -n "$backup" ]] && ! has_identity "$backup" "$backup_identity"; then
    printf 'warning: leaving backup path %s alone (path identity changed)\n' "$backup" >&2
  elif [[ -n "$backup" && ( -e "$backup/previous" || -L "$backup/previous" ) ]]; then
    # The previous install was moved aside but not yet dealt with.
    # Restore it only into a vacant install path, by no-clobber
    # rename; if anything foreign now occupies that path, or the
    # restore fails, preserve the backup and say where it is -
    # never nest into, overwrite or delete the foreign entry, and
    # never delete the backup to hide the failure.
    if has_identity "$install_root" "$install_root_identity" \
      && mv_no_clobber "$backup/previous" "$install" "$staged_install_identity"; then
      printf 'Restored previous extension install at %s\n' "$install" >&2
      rmdir -- "$backup" 2>/dev/null || :
    else
      printf 'error: could not restore %s; inspect the preserved backup directory %s\n' "$install" "$backup" >&2
    fi
  elif [[ -n "$backup" ]]; then
    rmdir -- "$backup" 2>/dev/null || :
  fi
  rm -rf -- "$run"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
bundle="$run/data/gnome-shell/extensions/$uuid"
mkdir -p -- "$bundle/schemas"
OMNITILER_SCOPE_CLASS="$scope" OMNITILER_GNOME_BUNDLE="$bundle/extension.js" \
  npm --prefix "$repo/gnome" run build
cp -- "$repo/gnome/metadata.json" "$bundle/"
# Preferences ship as plain readable ESM (EGO), never built/minified;
# icons ride along for the prefs header and the pager button.
cp -- "$repo/gnome/prefs.js" "$repo/gnome/settings-launcher.js" "$bundle/"
mkdir -p -- "$bundle/icons"
cp -- "$repo/assets/icons/omnitiler.svg" "$repo/assets/icons/omnitiler-symbolic.svg" "$bundle/icons/"
cp -- "$repo/gnome/schemas/"*.gschema.xml "$bundle/schemas/"
glib-compile-schemas --strict "$bundle/schemas"

# Foreground staging decision: build Rust first. The bundle is diffed
# against the install excluding owner marker and shell receipt; equal
# content proceeds only on a changed Shell identity + exact path.
if [[ "$foreground" == 1 ]]; then
  (cd -- "$repo" && cargo build --locked -p omnitiler --bin omnitiler) || die 'could not build the planner binary'
  target="$(cargo metadata --manifest-path "$repo/Cargo.toml" --no-deps --locked --format-version 1 | jq -er .target_directory)" || die 'could not resolve the planner target directory'
  broker_bin="$target/debug/omnitiler"
  [[ -f "$broker_bin" && ! -L "$broker_bin" && -x "$broker_bin" ]] || die "built planner binary is not a regular executable: $broker_bin"
  if [[ ! -e "$install" && ! -L "$install" ]]; then
    restage_path_has_symlink "$data_root" && die "refusing foreground dev through a symlinked path component under $data_root (gnome-shell/extensions/$uuid); leaving it alone"; fg_stage_op=fresh
  else
    is_staged_install "$install" || die "refusing foreground dev: $install is no longer a marked staged install; leaving it alone"
    diff_rc=0; diff -r --exclude="$install_owner_file" --exclude="$receipt_file" "$bundle" "$install" >/dev/null 2>&1 || diff_rc=$?
    [[ "$diff_rc" -le 1 ]] || die "could not compare the built bundle with $install"
    if [[ "$diff_rc" -eq 1 ]]; then
      fg_stage_op=restage
      staged_install_identity="$(stat -c '%d:%i' -- "$install")" || die "could not verify the staged install at $install"
    else
      resolve_shell || die 'could not resolve the running GNOME Shell (bus owner pid and start time); refusing'
      if ! read_receipt || { [[ "$rcpt_pid" == "$shell_pid" && "$rcpt_start" == "$shell_start" ]] || [[ "$(shell_known_path)" != "$install" ]]; }; then
        write_receipt || die 'could not write the GNOME Shell receipt'
        printf 'just dev-gnome: Log out and back in, then run the same command again.\n'
        exit 0
      fi
    fi
  fi
fi

if [[ "$mode" == --live || "$mode" == --live-restage || ( "$foreground" == 1 && "$fg_stage_op" != none ) ]]; then
  planner_bin=
  if [[ -n "$shortcut_recovery" ]]; then
    # Opt-in only: an ordinary --live stages no login hook. The nested
    # path resolves its planner as this worktree's cargo-built binary
    # by absolute path, and a bare `omnitiler` is not reachable on the
    # login PATH of a dev staging, so the staged entry bakes in that
    # owned binary instead of the template's generic Exec. The binary
    # is never run here: staging must not perform the recovery it
    # schedules.
    (cd -- "$repo" && cargo build --locked -p omnitiler --bin omnitiler) \
      || die 'could not build the planner binary for the GNOME autostart entry'
    target_dir="$(cargo metadata --manifest-path "$repo/Cargo.toml" --no-deps --locked --format-version 1 | jq -er .target_directory)" \
      || die 'could not resolve the planner target directory for the GNOME autostart entry'
    planner_bin="$target_dir/debug/omnitiler"
    [[ -f "$planner_bin" && ! -L "$planner_bin" && -x "$planner_bin" ]] \
      || die "built planner binary is not a regular executable: $planner_bin"
    [[ "$planner_bin" =~ ^/[A-Za-z0-9._+/@-]+$ ]] \
      || die "planner binary path cannot be written safely into a desktop entry: $planner_bin"
  fi
  printf '%s\n' "$install_owner_marker" > "$bundle/$install_owner_file"
  # Fresh --live trusts the repo-built bundle and only stamps the
  # exact marker above; ownership verification with jq is a
  # restage-only check on the install being replaced.
  if [[ "$mode" == --live-restage || "$fg_stage_op" == restage ]]; then
    is_staged_install "$bundle" || die 'the built extension bundle failed ownership verification; refusing to stage it'
  fi
  if [[ "$mode" == --live || "$fg_stage_op" == fresh ]]; then
    mkdir -p -- "$install_root" || die 'could not create the extension directory'
    mkdir -- "$install" || die 'could not reserve a new extension directory'
    partial="$install"
    partial_identity="$(stat -c '%d:%i' -- "$install")" \
      || die 'could not verify the new extension directory'
    cp -R -- "$bundle/." "$install/"
  else
    data_root="${XDG_DATA_HOME:-$HOME/.local/share}"
    if restage_path_has_symlink "$data_root"; then
      die "refusing to restage through a symlinked path component under $data_root (gnome-shell/extensions/$uuid); leaving it alone"
    fi
    install_root_identity="$(stat -c '%d:%i' -- "$install_root")" \
      || die "could not verify the extensions directory at $install_root"
    partial="$(mktemp -d -- "$install_root/.omnitiler-restage-new.XXXXXX")" \
      || die 'could not create a staging directory for the restaged install'
    partial_identity="$(stat -c '%d:%i' -- "$partial")" \
      || die 'could not verify the staging directory for the restaged install'
    cp -R -- "$bundle/." "$partial/"
    has_identity "$install_root" "$install_root_identity" \
      || die "refusing to restage: the extensions directory at $install_root changed since staging"
    backup="$(mktemp -d -- "$install_root/.omnitiler-restage-old.XXXXXX")" \
      || die 'could not create a backup directory for the restaged install'
    backup_identity="$(stat -c '%d:%i' -- "$backup")" \
      || die 'could not verify the backup directory for the restaged install'
    # The current install is touched only now, by rename on the same
    # filesystem, after the new bundle is complete; a build or copy
    # failure above leaves it intact. The running Shell is never
    # enabled, disabled or reloaded here. Restage replaces only the
    # extension install - no autostart entry is staged or rolled
    # back here.
    if restage_path_has_symlink "$data_root"; then
      die "refusing to restage through a symlinked path component under $data_root (gnome-shell/extensions/$uuid)"
    fi
    has_identity "$install_root" "$install_root_identity" \
      || die "refusing to restage: the extensions directory at $install_root changed since staging"
    is_staged_install "$install" \
      || die "refusing to restage $install: it changed since preflight and is no longer a marked staged install; leaving it alone"
    mv_no_clobber "$install" "$backup/previous" "$staged_install_identity" \
      || die "could not move the current install aside for restaging: $install"
    if ! mv_no_clobber "$partial" "$install" "$partial_identity"; then
      die "could not install the restaged extension at $install"
    fi
    partial=
    is_staged_install "$install" \
      || die "the restaged install at $install failed ownership verification"
    # The new install is verified; backup disposal must not trigger rollback.
    old_backup="$backup" old_backup_identity="$backup_identity"
    backup= backup_identity=
    if ! has_identity "$install_root" "$install_root_identity" ||
      ! has_identity "$old_backup/previous" "$staged_install_identity"; then
      die "restaged $install but the backup path changed; leaving $old_backup alone"
    fi
    rm_owned_dir "$old_backup" "$old_backup_identity" \
      || die "restaged $install but could not remove the previous-install backup at $old_backup"
  fi
  if [[ -n "$shortcut_recovery" ]]; then
    autostart_dir="$(dirname -- "$autostart_dest")"
    mkdir -p -- "$autostart_dir" || die 'could not create the user autostart directory'
    staged_tmp="$(mktemp -- "$autostart_dir/.omnitiler-gnome-shortcuts-recover.XXXXXX")" \
      || die 'could not create a temporary autostart entry'
    chmod 644 -- "$staged_tmp" \
      || { rm -f -- "$staged_tmp"; die 'could not set permissions on the temporary autostart entry'; }
    { sed "s|^Exec=.*|Exec=$planner_bin gnome-shortcuts-recover|" -- "$autostart_template" \
      && printf '%s\n' "$autostart_owner_tag"; } > "$staged_tmp" \
      || { rm -f -- "$staged_tmp"; die 'could not render the GNOME autostart entry'; }
    if ! grep -Fxq -- "$autostart_owner_tag" "$staged_tmp" \
      || ! grep -Fxq -- 'OnlyShowIn=GNOME;' "$staged_tmp" \
      || ! grep -Fxq -- "Exec=$planner_bin gnome-shortcuts-recover" "$staged_tmp"; then
      rm -f -- "$staged_tmp"
      die 'rendered GNOME autostart entry failed verification; refusing to stage it'
    fi
    ln -T -- "$staged_tmp" "$autostart_dest" \
      || { rm -f -- "$staged_tmp"; die "a GNOME autostart entry already exists at $autostart_dest; refusing to replace it (remove a staged entry with 'just dev-gnome --live-remove-autostart')"; }
    rm -f -- "$staged_tmp"
  fi
  partial=
  if [[ "$foreground" == 1 ]]; then
    # Shell identity captured only now, after staging, so a Shell that
    # restarted during the build cannot pose as the staged code's loader.
    resolve_shell || die 'could not resolve the running GNOME Shell after staging'
    write_receipt || die 'could not write the GNOME Shell receipt inside the staged install'
    printf 'just dev-gnome: Log out and back in, then run the same command again.\n'
    exit 0
  fi
  if [[ "$mode" == --live-restage ]]; then
    printf 'Restaged %s. Log out/in to load the new code; this script did not reload the running Shell.\n' "$uuid"
  else
    printf 'Installed %s (not enabled). Log out/in to load it, then follow docs/live-gnome-testing.md.\n' "$uuid"
  fi
  if [[ -n "$shortcut_recovery" ]]; then
    printf 'Staged GNOME autostart shortcut recovery: %s\n' "$autostart_dest"
    printf 'Remove the staged autostart entry with: just dev-gnome --live-remove-autostart\n'
  fi
  exit
fi

# Foreground session (proven-fresh install only): one coproc tee mirrors
# broker+followers to terminal+combined log; journal cursor-filtered
# pre-enable, one tail -F on broker.log. Setsid'd; INT/TERM via EXIT trap.
if [[ "$foreground" == 1 ]]; then
  combined_log="$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/omnitiler-gnome-dev.XXXXXX.log")" || die 'could not create the combined log'
  printf 'just dev-gnome: starting foreground session (mode: %s, scope: %s)\njust dev-gnome: combined log: %s\n' "${fg_word:-default}" "${scope:-none}" "$combined_log"
  broker_state="$run/state"; broker_log="$broker_state/omnitiler/logs/broker.log"
  mkdir -p -- "$broker_state" || die 'could not create the private broker state directory'
  # The coproc replaces stdout with a pipe nobody reads, so save a
  # dup of the real stdout (terminal or file) for tee and send tee
  # there instead. Writing to the coproc pipe blocked tee once it
  # filled (64 KiB), and a blocked tee made teardown's wait hang
  # after INT. If the terminal vanishes, tee's writes to the saved
  # stdout fail and tee exits, which the wait -n below reports.
  exec 4>&1
  coproc { trap '' INT TERM; exec tee -a -- "$combined_log" >&4; }
  tee_pid=${COPROC_PID:-}
  exec 3>&${COPROC[1]}
  eval "exec ${COPROC[1]}>&-"
  eval "exec ${COPROC[0]}>&-"
  exec 4>&-
  if [[ "$fg_word" == trace ]]; then
    env XDG_STATE_HOME="$broker_state" OMNITILER_TRACE=1 setsid "$broker_bin" planner-service --host gnome >&3 2>&3 &
  else
    env XDG_STATE_HOME="$broker_state" setsid "$broker_bin" planner-service --host gnome >&3 2>&3 &
  fi
  broker_pid=$! proved=0
  for (( i = 0; i < 50; i++ )); do
    owner_pid="$(bus_owner_pid "$planner_bus" 2>/dev/null || true)"; [[ "$owner_pid" == "$broker_pid" ]] && { proved=1; break; }
    pid_alive "$broker_pid" || break; sleep 0.2
  done
  [[ "$proved" -eq 1 ]] || die "broker pid $broker_pid did not own $planner_bus within 10s${owner_pid:+ (owned instead by pid $owner_pid)}; see combined log $combined_log"
  cursor="$(journalctl --user --no-pager -n 1 --show-cursor -o cat "_PID=$shell_pid" 2>/dev/null | sed -n 's/^-- cursor: //p' | head -n 1)" || cursor=
  [[ -n "$cursor" ]] || die 'could not capture the Shell journal cursor'
  setsid journalctl --user -f --no-tail --after-cursor "$cursor" -o cat --no-pager --grep='\[omnitiler\]|omnitiler@omnitiler\.com.*([Ee]rror|[Ff]ail)' "_PID=$shell_pid" >&3 2>/dev/null &
  journal_pid=$!
  setsid tail -q -n +1 -F --pid="$shell_pid" -- "$broker_log" >&3 2>/dev/null &
  tail_pid=$!
  if [[ -n "$fg_word" ]]; then
    debug_value="$(debug_get)" || die "could not read debug-logging for $debug_schema"
    if [[ "$debug_value" == false ]]; then
      mkdir -p -- "$(dirname -- "$debug_marker")" || die 'could not create the foreground debug marker directory'
      ( set -C; : > "$debug_marker" ) || die 'could not write the foreground debug marker'
      debug_armed=1
      gsettings --schemadir "$install/schemas" set "$debug_schema" debug-logging true >/dev/null 2>&1 || die "could not set debug-logging to true for $debug_schema"
    elif [[ "$debug_value" != true ]]; then
      die "unexpected debug-logging value '$debug_value' for $debug_schema"
    fi
  fi
  enable_attempted=1
  gnome-extensions enable "$uuid" >/dev/null 2>&1 || die "could not enable $uuid"
  for (( i = 0; i < 50; i++ )); do
    state="$(ext_state)"; [[ "$state" == ACTIVE ]] && break
    [[ "$state" != ERROR ]] || die "extension $uuid reported State ERROR in the running Shell"
    sleep 0.1
  done
  [[ "$state" == ACTIVE ]] || die "extension $uuid did not reach State ACTIVE in the running Shell"
  printf 'just dev-gnome: up (broker pid %s, shell pid %s)\n' "$broker_pid" "$shell_pid"
  done_pid= wait_rc=0
  wait -n -p done_pid "$broker_pid" "$journal_pid" "$tail_pid" "$tee_pid" || wait_rc=$?
  case "${done_pid:-}" in
    "") printf 'error: just dev-gnome: no monitored child reported during the foreground session; tearing down\n' >&2; exit 1 ;;
    "$broker_pid") broker_pid=; printf 'just dev-gnome: broker exited (status %s)\n' "$wait_rc" >&2; exit "$wait_rc" ;;
    "$journal_pid") journal_pid= ;;
    "$tail_pid") tail_pid= ;;
    "$tee_pid") tee_pid= ;;
  esac
  printf 'error: just dev-gnome: a log follower (journal, tail or tee) exited during the foreground session; tearing down\n' >&2
  exit 1
fi

cd -- "$repo"
cargo build --locked -p omnitiler --bin omnitiler
target="$(cargo metadata --no-deps --locked --format-version 1 | jq -er .target_directory)"
# Mutter creates the Wayland socket at $XDG_RUNTIME_DIR/<display>, where
# <display> is the --wayland-display name (meta-wayland.c). Reusing the
# run directory itself as that name therefore collides: bind() meets the
# already-created directory. The child gets its own runtime dir and a
# short noncolliding display name; the socket is then
# $run/runtime/<name>. The parent display is captured as an absolute path
# before the runtime changes, because a nested viewer needs it absolute
# (meta-mdk.c) and a short name would resolve against the child runtime.
parent_wayland_display="$WAYLAND_DISPLAY"
case "$parent_wayland_display" in
  /*) ;;
  *) parent_wayland_display="$XDG_RUNTIME_DIR/$parent_wayland_display" ;;
esac
pipewire_runtime="${PIPEWIRE_RUNTIME_DIR:-$XDG_RUNTIME_DIR}"
child_runtime="$run/runtime"
mkdir -p -- "$child_runtime"
chmod 700 -- "$child_runtime"
display=wayland-omnitiler
export XDG_DATA_HOME="$run/data" XDG_CONFIG_HOME="$run/config" XDG_STATE_HOME="$run/state" XDG_CACHE_HOME="$run/cache"
export GSETTINGS_BACKEND=keyfile
# Isolation exports sit above dbus-run-session so D-Bus-activated
# services inherit them, like the XDG block. The devkit viewer needs
# the absolute parent display (meta-mdk.c) and the parent PipeWire
# runtime; both would otherwise resolve against the child runtime.
export WAYLAND_DISPLAY="$parent_wayland_display"
export XDG_RUNTIME_DIR="$child_runtime"
export PIPEWIRE_RUNTIME_DIR="$pipewire_runtime"

dbus-run-session -- bash -euo pipefail -c '
  broker="$1" uuid="$2" mode="$3" display="$4"
  gsettings set org.gnome.shell enabled-extensions "[\"$uuid\"]"
  gsettings set org.gnome.shell welcome-dialog-last-shown-version "999999"
  "$broker" planner-service --host gnome --debug &
  broker_pid=$!
  trap '\''if jobs -pr | grep -Fxq "$broker_pid"; then kill "$broker_pid"; fi; wait "$broker_pid" || :'\'' EXIT
  printf "Nested fixture environment: DBUS_SESSION_BUS_ADDRESS=%q WAYLAND_DISPLAY=%q\n" "$DBUS_SESSION_BUS_ADDRESS" "$XDG_RUNTIME_DIR/$display"
  gnome-shell "$mode" --wayland --wayland-display "$display"
' bash "$target/debug/omnitiler" "$uuid" "$mode" "$display"
