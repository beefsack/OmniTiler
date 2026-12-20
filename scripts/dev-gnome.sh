#!/usr/bin/env bash
set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
uuid=omnitiler@omnitiler.com
mode=
scope=
die() { printf 'error: just dev-gnome: %s\n' "$*" >&2; exit 1; }
while (( $# )); do
  case "$1" in
    --live|--nested|--devkit)
      [[ -z "$mode" ]] || die 'choose only one of --live, --nested and --devkit'
      mode="$1"
      ;;
    --scope-class)
      [[ -z "$scope" && "${2:-}" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$ ]] || die '--scope-class needs one exact app ID'
      scope="$2"
      shift
      ;;
    *) die "unknown argument '$1' (expected --live, --nested, --devkit or --scope-class APP_ID)" ;;
  esac
  shift
done
mode="${mode:---live}"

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
  mkdir -p -- "$(dirname -- "$install")"
  mkdir -- "$install" || die 'could not reserve a new extension directory'
  partial="$install"
  cp -R -- "$bundle/." "$install/"
  partial=
  printf 'Installed %s (not enabled). Log out/in to load it, then follow docs/live-gnome-testing.md.\n' "$uuid"
  exit
fi

cd -- "$repo"
cargo build --locked -p omnitiler --bin omnitiler
target="$(cargo metadata --no-deps --locked --format-version 1 | jq -er .target_directory)"
display="${run##*/}"
export XDG_DATA_HOME="$run/data" XDG_CONFIG_HOME="$run/config" XDG_STATE_HOME="$run/state" XDG_CACHE_HOME="$run/cache"
export GSETTINGS_BACKEND=keyfile

dbus-run-session -- bash -euo pipefail -c '
  broker=$1 uuid=$2 mode=$3 display=$4
  gsettings set org.gnome.shell enabled-extensions "[\"$uuid\"]"
  "$broker" planner-service --host gnome --debug &
  broker_pid=$!
  trap '\''if jobs -pr | grep -Fxq "$broker_pid"; then kill "$broker_pid"; fi; wait "$broker_pid" || :'\'' EXIT
  printf "Nested fixture environment: DBUS_SESSION_BUS_ADDRESS=%q WAYLAND_DISPLAY=%q\n" "$DBUS_SESSION_BUS_ADDRESS" "$display"
  gnome-shell "$mode" --wayland --wayland-display "$display"
' bash "$target/debug/omnitiler" "$uuid" "$mode" "$display"
