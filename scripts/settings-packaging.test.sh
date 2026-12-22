#!/usr/bin/env bash
# Static guard for the Linux Settings install paths (offline, no builds).
# The core package ships omnitiler-settings, com.omnitiler.Settings.desktop,
# and the omnitiler icon. This checks the desktop entry contract and that
# every core recipe carries the same payload; Nix wrapper details are
# verified by the flake's own installCheckPhase, not echoed here.
set -uo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
DESKTOP="$REPO_ROOT/packaging/desktop/com.omnitiler.Settings.desktop"
FLAKE="$REPO_ROOT/flake.nix"
RULES="$REPO_ROOT/packaging/debian/rules"
PKGBUILD="$REPO_ROOT/packaging/arch/PKGBUILD"
SPEC="$REPO_ROOT/packaging/rpm/omnitiler.spec"
SRCINFO="$REPO_ROOT/packaging/arch/.SRCINFO"
GNOME_LAUNCHER="$REPO_ROOT/gnome/settings-launcher.js"
ICON="$REPO_ROOT/assets/icons/omnitiler.svg"
PASS=0
FAIL=0

pass() { PASS=$((PASS + 1)); }
fail() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

check_fixed() {
  local name="$1" file="$2" needle="$3"
  if grep -Fq -- "$needle" "$file"; then pass; else fail "$name: expected '$needle' in $file"; fi
}

check_line() {
  local name="$1" file="$2" line="$3"
  if grep -Fxq -- "$line" "$file"; then pass; else fail "$name: missing exact line '$line' in $file"; fi
}

# ---- Desktop entry contract ----
# Exact lines only: a partial key must not satisfy the contract.
[[ -f "$DESKTOP" ]] || fail "desktop-entry-missing: $DESKTOP"
if [[ -f "$DESKTOP" ]]; then
  check_line "desktop-type" "$DESKTOP" "Type=Application"
  check_line "desktop-name" "$DESKTOP" "Name=OmniTiler Settings"
  check_line "desktop-exec" "$DESKTOP" "Exec=omnitiler-settings"
  check_line "desktop-icon" "$DESKTOP" "Icon=omnitiler"
  check_line "desktop-terminal" "$DESKTOP" "Terminal=false"
  check_line "desktop-onlyshowin" "$DESKTOP" "OnlyShowIn=GNOME;"
  check_line "desktop-startup-wmclass" "$DESKTOP" "StartupWMClass=com.omnitiler.Settings"
fi

# File name is the launcher ID the GNOME shell resolves.
check_fixed "launcher-id" "$GNOME_LAUNCHER" 'export const SETTINGS_APP_ID = "com.omnitiler.Settings.desktop";'

# Icon name resolves to the shipped SVG asset.
if [[ -s "$ICON" ]]; then pass; else fail "icon-missing: $ICON"; fi

# KDE surfaces name the same theme icon. Every core recipe below installs
# the SVG to hicolor, and the user-local dogfood install mirrors that path
# under the XDG data root so script/effect/KCM metadata resolves there too.
check_fixed "kwin-script-icon" "$REPO_ROOT/kwin/metadata.json" '"Icon": "omnitiler"'
check_fixed "kwin-effect-icon" "$REPO_ROOT/kwin/native-effect/metadata.json" '"Icon": "omnitiler"'
check_fixed "kwin-effect-kcm-icon" "$REPO_ROOT/kwin/native-effect/activeborderconfig_module.json" '"Icon": "omnitiler"'
check_fixed "kwin-script-kcm-icon" "$REPO_ROOT/kwin/native-effect/scriptconfig_module.json" '"Icon": "omnitiler"'
check_fixed "dogfood-installs-icon" "$REPO_ROOT/scripts/dogfood-install.sh" 'icons/hicolor/scalable/apps/omnitiler.svg'

# ---- Every core recipe carries the same Settings payload ----
check_fixed "flake-builds-settings" "$FLAKE" '"tiler-settings-ui"'
for recipe in "$FLAKE" "$RULES" "$PKGBUILD" "$SPEC"; do
  check_fixed "recipe-installs-settings" "$recipe" 'omnitiler-settings'
  check_fixed "recipe-installs-desktop" "$recipe" 'com.omnitiler.Settings.desktop'
  check_fixed "recipe-installs-icon" "$recipe" 'omnitiler.svg'
done
check_fixed "spec-lists-settings-bin" "$SPEC" '%{_bindir}/omnitiler-settings'
check_fixed "spec-lists-desktop" "$SPEC" '%{_datadir}/applications/com.omnitiler.Settings.desktop'

# ---- Core runtime declarations for omnitiler-settings ----
# winit/softbuffer dlopen libwayland-client, libxkbcommon/-x11, libX11,
# libX11-xcb, libXcursor, libXi and libxcb at runtime instead of linking
# them, so every core recipe must declare them hard (Debian Depends,
# RPM Requires, Arch depends, mirrored in .SRCINFO). xdg-utils
# (xdg-open) and the gsettings provider are exec'd helpers: weak only.
check_re() {
  local name="$1" text="$2" re="$3"
  if grep -Eq -- "$re" <<< "$text"; then pass; else fail "$name: pattern '$re' not found"; fi
}
check_not_re() {
  local name="$1" text="$2" re="$3"
  if grep -Eq -- "$re" <<< "$text"; then fail "$name: pattern '$re' must not be present"; else pass; fi
}

DEB_CORE="$(awk '/^Package: omnitiler$/{f=1;next} /^Package:/{f=0} f' "$REPO_ROOT/packaging/debian/control")"
SPEC_CORE="$(awk '/^%package /{exit} {print}' "$SPEC")"
ARCH_CORE="$(awk '/^package_omnitiler\(\) \{/{f=1} /^package_omnitiler-native-effect\(\)/{f=0} f' "$PKGBUILD")"
SRCINFO_CORE="$(awk '/^pkgname = omnitiler$/{f=1;next} /^pkgname =/{f=0} f' "$SRCINFO")"

DEB_DEPENDS="$(grep -A2 '^Depends:' <<< "$DEB_CORE")"
DEB_RECOMMENDS="$(grep '^Recommends:' <<< "$DEB_CORE")"
SPEC_REQUIRES="$(grep '^Requires:' <<< "$SPEC_CORE")"
SPEC_RECOMMENDS="$(grep '^Recommends:' <<< "$SPEC_CORE")"
ARCH_DEPENDS="$(grep -E '^[[:space:]]*depends=\(' <<< "$ARCH_CORE")"
ARCH_OPT="$(grep 'optdepends=' <<< "$ARCH_CORE")"
SRCINFO_DEPENDS="$(grep -E '^[[:space:]]*depends =' <<< "$SRCINFO_CORE")"
SRCINFO_OPT="$(grep -E '^[[:space:]]*optdepends =' <<< "$SRCINFO_CORE")"
DEB_NEXT_LINE="$(grep -A1 '^Recommends:' <<< "$DEB_CORE" | tail -n 1)"

for dep in libwayland-client0 libxkbcommon0 libxkbcommon-x11-0 libx11-6 libx11-xcb1 libxcursor1 libxi6 libxcb1; do
  check_re "deb-hard-$dep" "$DEB_DEPENDS" "(^|[, ])${dep}(,|$)"
done
# One shared RPM set: portable SONAME Requires, 64bit suffix via macro.
for dep in libwayland-client.so.0 libxkbcommon.so.0 libxkbcommon-x11.so.0 libX11.so.6 libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 libxcb.so.1; do
  esc="${dep//./\\.}"
  check_re "spec-hard-$dep" "$SPEC_REQUIRES" "^Requires:[[:space:]]+${esc}%\\{omnitiler_soname_suffix\\}$"
done
check_re "spec-soname-lib64-condition" "$SPEC_CORE" '^%if "%\{_lib\}" == "lib64"$'
check_re "spec-soname-suffix-value" "$SPEC_CORE" '^%global omnitiler_soname_suffix \(\)\(64bit\)$'
check_not_re "spec-no-bare-distro-hard-names" "$SPEC_REQUIRES" '^Requires:[[:space:]]+(libwayland-client|libxkbcommon|libxkbcommon-x11|libX11|libX11-xcb|libXcursor|libXi|libxcb)$'
for dep in wayland libxkbcommon libxkbcommon-x11 libx11 libxcursor libxi libxcb; do
  check_re "arch-hard-$dep" "$ARCH_DEPENDS" "(^|[[:space:](])${dep}([[:space:] )]|$)"
  check_re "srcinfo-hard-$dep" "$SRCINFO_DEPENDS" "depends = ${dep}$"
done
check_re "deb-description-in-stanza" "$DEB_CORE" '^Description: COSMIC-style automatic tiling for KWin \(core with Settings\)$'
check_re "deb-description-follows-recommends" "$DEB_NEXT_LINE" '^Description:'
# A blank line ends a control stanza, so a continuation line after one is orphaned.
if awk 'prev == "" && /^[[:space:]]/ {bad=1} {prev=$0} END {exit bad}' "$REPO_ROOT/packaging/debian/control"; then pass; else fail "deb-control-orphaned-continuation"; fi
ARCH_DEPENDS_BODY="$(sed -E 's/^[[:space:]]*depends=\((.*)\)$/\1/' <<< "$ARCH_DEPENDS")"
# Word splitting of the depends body is intentional here.
# shellcheck disable=SC2086
ARCH_DEP_SET="$(printf '%s\n' $ARCH_DEPENDS_BODY | sort)"
SRCINFO_DEP_SET="$(sed -E 's/^[[:space:]]*depends = //' <<< "$SRCINFO_DEPENDS" | sort)"
if [[ "$ARCH_DEP_SET" == "$SRCINFO_DEP_SET" ]]; then pass; else fail "arch-srcinfo-depends-parity: PKGBUILD and .SRCINFO core depends differ"; fi
ARCH_OPT_SET="$(grep -o "'[^']*'" <<< "$ARCH_OPT" | tr -d "'" | cut -d: -f1 | sort)"
SRCINFO_OPT_SET="$(sed -E 's/^[[:space:]]*optdepends = //' <<< "$SRCINFO_OPT" | cut -d: -f1 | sort)"
if [[ "$ARCH_OPT_SET" == "$SRCINFO_OPT_SET" ]]; then pass; else fail "arch-srcinfo-optdepends-parity: PKGBUILD and .SRCINFO core optdepends differ"; fi

check_re "deb-weak-xdg-utils" "$DEB_RECOMMENDS" '(^|, )xdg-utils(,|$)'
check_re "deb-weak-gsettings" "$DEB_RECOMMENDS" '(^|, )libglib2\.0-bin(,|$)'
check_re "spec-weak-xdg-utils" "$SPEC_RECOMMENDS" '^Recommends:[[:space:]]+xdg-utils$'
check_re "spec-suse-weak-gsettings" "$SPEC_RECOMMENDS" '^Recommends:[[:space:]]+glib2-tools$'
check_re "spec-fedora-weak-gsettings" "$SPEC_RECOMMENDS" '^Recommends:[[:space:]]+glib2$'
check_re "arch-weak-xdg-utils" "$ARCH_OPT" "'xdg-utils:"
check_re "arch-weak-gsettings" "$ARCH_OPT" "'glib2:"
check_re "srcinfo-weak-xdg-utils" "$SRCINFO_OPT" 'optdepends = xdg-utils:'
check_re "srcinfo-weak-gsettings" "$SRCINFO_OPT" 'optdepends = glib2:'

check_not_re "deb-xdg-utils-not-hard" "$DEB_DEPENDS" 'xdg-utils|libglib2\.0-bin'
check_not_re "spec-xdg-utils-not-hard" "$SPEC_REQUIRES" 'xdg-utils|glib2'
check_not_re "arch-xdg-utils-not-hard" "$ARCH_DEPENDS" 'xdg-utils|glib2'
check_not_re "srcinfo-xdg-utils-not-hard" "$SRCINFO_DEPENDS" 'xdg-utils|glib2'

echo "settings-packaging: PASS=$PASS FAIL=$FAIL"
[[ "$FAIL" -eq 0 ]]
