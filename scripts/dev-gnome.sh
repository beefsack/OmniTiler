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
while (( $# )); do
  case "$1" in
    --live|--nested|--devkit|--live-remove-autostart)
      [[ -z "$mode" ]] || die 'choose only one of --live, --nested, --devkit and --live-remove-autostart'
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
    *) die "unknown argument '$1' (expected --live, --nested, --devkit, --live-remove-autostart, --live --shortcut-recovery-autostart or --scope-class APP_ID)" ;;
  esac
  shift
done
mode="${mode:---live}"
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

if [[ "$mode" == --live ]]; then
  desktop="${XDG_CURRENT_DESKTOP:-}"
  [[ "${XDG_SESSION_TYPE:-}" == wayland && ":${desktop,,}:" == *:gnome:* ]] || die '--live requires a GNOME Wayland session'
  command -v gnome-extensions >/dev/null || die 'required tool is missing: gnome-extensions'
  install="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$uuid"
  [[ ! -e "$install" && ! -L "$install" ]] || die 'an extension install already exists; refusing to replace it'
  known="$(gnome-extensions list)" || die 'could not read the running Shell extension list'
  if grep -Fxq -- "$uuid" <<< "$known"; then
    die 'the running Shell already knows this extension; refusing to shadow it'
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
cleanup() {
  if [[ -n "$partial" ]]; then
    rm -rf -- "$partial"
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

if [[ "$mode" == --live ]]; then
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
  mkdir -p -- "$(dirname -- "$install")"
  mkdir -- "$install" || die 'could not reserve a new extension directory'
  partial="$install"
  cp -R -- "$bundle/." "$install/"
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
  printf 'Installed %s (not enabled). Log out/in to load it, then follow docs/live-gnome-testing.md.\n' "$uuid"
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
