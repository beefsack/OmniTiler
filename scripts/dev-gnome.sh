#!/usr/bin/env bash
set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
uuid=omnitiler@omnitiler.com
mode=
scope=
shortcut_recovery=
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
    *) die "unknown argument '$1' (expected --live, --live-restage, --nested, --devkit, --live-remove-autostart, --live --shortcut-recovery-autostart or --scope-class APP_ID)" ;;
  esac
  shift
done
mode="${mode:---live}"
# Restage only replaces the extension install; the shortcut-recovery
# autostart entry stays a fresh --live-only opt-in, so there is no
# post-install autostart staging to roll back after the swap.
[[ -z "$shortcut_recovery" || "$mode" == --live ]] \
  || die '--shortcut-recovery-autostart can only be combined with --live'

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
cleanup() {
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

if [[ "$mode" == --live || "$mode" == --live-restage ]]; then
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
  if [[ "$mode" == --live-restage ]]; then
    is_staged_install "$bundle" || die 'the built extension bundle failed ownership verification; refusing to stage it'
  fi
  if [[ "$mode" == --live ]]; then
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
  "$broker" planner-service --host gnome --debug &
  broker_pid=$!
  trap '\''if jobs -pr | grep -Fxq "$broker_pid"; then kill "$broker_pid"; fi; wait "$broker_pid" || :'\'' EXIT
  printf "Nested fixture environment: DBUS_SESSION_BUS_ADDRESS=%q WAYLAND_DISPLAY=%q\n" "$DBUS_SESSION_BUS_ADDRESS" "$XDG_RUNTIME_DIR/$display"
  gnome-shell "$mode" --wayland --wayland-display "$display"
' bash "$target/debug/omnitiler" "$uuid" "$mode" "$display"
