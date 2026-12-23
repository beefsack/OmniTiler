#!/usr/bin/env bash
# Single-source version bump. The canonical version is X.Y.Z or
# X.Y.Z-rcN (written into the root Cargo.toml [workspace.package] version,
# which every workspace crate inherits). This script rewrites every
# version-bearing file that exists today to the new canonical version,
# deriving each format's own form:
#   canonical (Cargo, npm, KPlugin Version, VERSION file, git tag v<canon>):
#             X.Y.Z[-rcN]
#   RPM / Debian upstream version: X.Y.Z[~rcN]   (sorts before final)
#   Arch pkgver:                   X.Y.Z[rcN]    (no hyphen allowed)
#   GNOME version-name:            X.Y.Z[rcN]    (letters/digits/./space
#                                                only, 1-16 chars; the
#                                                integer "version" field is
#                                                owned by extensions.gnome.org
#                                                and must not be set here)
#   Info.plist bundle versions:    X.Y.Z         (numeric base form)
# RC package recipes must not derive archive coordinates from the mapped
# package version (1.2.3~rc1 / 1.2.3rc1 is not the published archive
# 1.2.3-rc1), so the RPM spec uses %global omnitiler_src_version and the
# PKGBUILD uses $_srcver for Source0/source, the extracted directory and
# the tarball VERSION check; the Debian rules map ~rc back to -rc for its
# VERSION check. The OBS _service pins the canonical URL literally.
# flake.nix carries no literal: it reads the root Cargo.toml.
#
# A version change without --sha256 resets the Arch/OBS checksums to
# their fail-closed placeholders (SKIP / REPLACE-...). Recipes fail
# closed at build time when the tarball VERSION file disagrees.
#
# Every run first verifies that all version-bearing files agree with the
# current canonical version in root Cargo.toml (drift check) and aborts
# before writing anything when they do not, exactly as it aborts on a
# malformed --version or --sha256. With --version equal to the current
# version this is a no-op (except it still fills the checksum when
# --sha256 is given and differs).
#
# Run this in the repository checkout: the full tree (crates, manifests,
# recipes) must be present. Bump the packaging recipes there, then commit
# the files the OBS package needs from packaging/.
#
# Usage:
#   packaging/bump-version.sh --version <X.Y.Z[-rcN]> [--sha256 <64-hex>]
set -euo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
  printf 'usage: bump-version.sh --version <X.Y.Z[-rcN]> [--sha256 <64-hex>]\n' >&2
}

die() {
  printf 'error: %s\n' "$1" >&2
  exit 1
}

VERSION=""
SHA256=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      [[ $# -ge 2 ]] || { usage; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    --sha256)
      [[ $# -ge 2 ]] || { usage; exit 1; }
      SHA256="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      usage
      exit 1
      ;;
  esac
done

NUM='(0|[1-9][0-9]*)'
CANONICAL_RE="^${NUM}\.${NUM}\.${NUM}(-rc[1-9][0-9]*)?$"
[[ "$VERSION" =~ $CANONICAL_RE ]] \
  || die "version must look like X.Y.Z or X.Y.Z-rcN (got '$VERSION')"
if [[ -n "$SHA256" ]]; then
  [[ "$SHA256" =~ ^[0-9a-fA-F]{64}$ ]] || die "sha256 must be 64 hex characters"
  SHA256="$(printf '%s' "$SHA256" | tr 'A-F' 'a-f')"
fi

# set_forms <canonical> fills F_BASE, F_RPM, F_ARCH, F_GNOME.
set_forms() {
  F_BASE="${1%%-*}"
  if [[ "$1" == *"-rc"* ]]; then
    local rc="${1##*-rc}"
    F_RPM="${F_BASE}~rc${rc}"
    F_ARCH="${F_BASE}rc${rc}"
    F_GNOME="${F_ARCH}"
  else
    F_RPM="$F_BASE"
    F_ARCH="$F_BASE"
    F_GNOME="$F_BASE"
  fi
}
set_forms "$VERSION"
N_BASE="$F_BASE"; N_RPM="$F_RPM"; N_ARCH="$F_ARCH"; N_GNOME="$F_GNOME"
# gjs.guide: version-name is 1-16 chars of letters, digits, space, period.
[[ ${#N_GNOME} -le 16 ]] \
  || die "GNOME version-name form '$N_GNOME' exceeds the 16 character limit"

ROOT_CARGO="$REPO_ROOT/Cargo.toml"
LOCKFILE="$REPO_ROOT/Cargo.lock"
KWIN_PKG="$REPO_ROOT/kwin/package.json"
KWIN_LOCK="$REPO_ROOT/kwin/package-lock.json"
KWIN_META="$REPO_ROOT/kwin/metadata.json"
EFFECT_META="$REPO_ROOT/kwin/native-effect/metadata.json"
GNOME_PKG="$REPO_ROOT/gnome/package.json"
GNOME_LOCK="$REPO_ROOT/gnome/package-lock.json"
GNOME_META="$REPO_ROOT/gnome/metadata.json"
FLAKE="$REPO_ROOT/flake.nix"
SPEC="$REPO_ROOT/packaging/rpm/omnitiler.spec"
DEB_CHANGELOG="$REPO_ROOT/packaging/debian/changelog"
DEB_RULES="$REPO_ROOT/packaging/debian/rules"
PKGBUILD="$REPO_ROOT/packaging/arch/PKGBUILD"
SRCINFO="$REPO_ROOT/packaging/arch/.SRCINFO"
SERVICE="$REPO_ROOT/packaging/obs/_service"
PLIST_MACOS="$REPO_ROOT/crates/tiler-macos/Info.plist"
PLIST_HELPER="$REPO_ROOT/crates/tiler-macos/Info.helper.plist"
PLIST_FIXTURE="$REPO_ROOT/crates/tiler-live-fixture/Info.plist"
for f in "$ROOT_CARGO" "$LOCKFILE" "$KWIN_PKG" "$KWIN_LOCK" "$KWIN_META" \
  "$EFFECT_META" "$GNOME_PKG" "$GNOME_LOCK" "$GNOME_META" "$FLAKE" "$SPEC" \
  "$DEB_CHANGELOG" "$DEB_RULES" "$PKGBUILD" "$SRCINFO" "$SERVICE" \
  "$PLIST_MACOS" "$PLIST_HELPER" "$PLIST_FIXTURE"; do
  [[ -f "$f" && ! -L "$f" ]] || die "expected version-bearing file missing: $f"
done

CURRENT="$(awk '/^\[workspace\.package\][[:space:]]*$/{in_ws=1; next} /^\[/{in_ws=0} in_ws && /^version[[:space:]]*=/{v=$3; gsub(/"/, "", v); print v; exit}' "$ROOT_CARGO")"
[[ -n "$CURRENT" ]] || die "could not read [workspace.package] version from $ROOT_CARGO"
[[ "$CURRENT" =~ $CANONICAL_RE ]] || die "current workspace version is malformed: $CURRENT"
set_forms "$CURRENT"
C_BASE="$F_BASE"; C_RPM="$F_RPM"; C_ARCH="$F_ARCH"; C_GNOME="$F_GNOME"
TAB="$(printf '\t')" || die "could not format tab separator"

expect_fixed() {
  # expect_fixed <file> <literal> - fail closed on version drift.
  grep -Fq -- "$2" "$1" \
    || die "version drift in $1: expected '$2' for current version $CURRENT (nothing was written)"
}
occurrences() {
  # occurrences <file> <literal> - fixed-string occurrence count.
  local n
  n="$(grep -o -F -- "$2" "$1" | wc -l | tr -d ' ')" || n=0
  printf '%s' "$n"
}
expect_count() {
  # expect_count <file> <literal> <want>
  local got
  got="$(occurrences "$1" "$2")"
  [[ "$got" == "$3" ]] \
    || die "version drift in $1: expected $3 occurrences of '$2' for current version $CURRENT, found $got (nothing was written)"
}

# Workspace members: discover from the root manifest, require the
# workspace inheritance that makes Cargo.toml the single source, and
# collect member names for the Cargo.lock rewrite.
MEMBERS_LINE="$(grep -E '^members[[:space:]]*=' "$ROOT_CARGO" | head -n 1)" \
  || die "could not read workspace members from $ROOT_CARGO"
MEMBERS_RAW="${MEMBERS_LINE#*\[}"
MEMBERS_RAW="${MEMBERS_RAW%\]*}"
[[ -n "${MEMBERS_RAW// /}" ]] || die "workspace members list is empty in $ROOT_CARGO"
MEMBER_NAMES=""
_raw_dirs=()
IFS=',' read -ra _raw_dirs <<< "$MEMBERS_RAW"
for dir in "${_raw_dirs[@]}"; do
  dir="${dir//\"/}"
  dir="${dir// /}"
  [[ -n "$dir" ]] || continue
  manifest="$REPO_ROOT/$dir/Cargo.toml"
  [[ -f "$manifest" && ! -L "$manifest" ]] \
    || die "workspace member manifest missing: $manifest"
  grep -Eq '^version\.workspace = true$' "$manifest" \
    || die "version drift in $manifest: crate does not inherit the workspace version (nothing was written)"
  name="$(sed -n 's/^name = "\([^"]*\)"[[:space:]]*$/\1/p' "$manifest" | head -n 1)"
  [[ -n "$name" ]] || die "could not read package name from $manifest"
  MEMBER_NAMES="${MEMBER_NAMES:+$MEMBER_NAMES }$name"
done
[[ -n "$MEMBER_NAMES" ]] || die "no workspace members discovered"

# ---- Drift check: every carrier must already agree with $CURRENT. ----
expect_count "$ROOT_CARGO" 'version = "' 1
expect_fixed "$ROOT_CARGO" "version = \"$CURRENT\""
for name in $MEMBER_NAMES; do
  block_version="$(awk -v n="$name" '$0 == "name = \"" n "\"" {getline; sub(/^version = "/, ""); sub(/"$/, ""); print; exit}' "$LOCKFILE")"
  [[ "$block_version" == "$CURRENT" ]] \
    || die "version drift in $LOCKFILE: workspace member $name is at '${block_version:-missing}', expected $CURRENT (nothing was written)"
done
expect_fixed "$KWIN_PKG" "\"version\": \"$CURRENT\""
expect_count "$KWIN_LOCK" "\"version\": \"$CURRENT\"" 2
expect_fixed "$GNOME_PKG" "\"version\": \"$CURRENT\""
expect_count "$GNOME_LOCK" "\"version\": \"$CURRENT\"" 2
# extensions.gnome.org owns the integer "version" field; developers must
# not set it (it may auto-upgrade/downgrade the extension). Only the
# display "version-name" is ours to bump.
if grep -Eq '^[[:space:]]*"version"[[:space:]]*:' "$GNOME_META"; then
  die "version drift in $GNOME_META: the integer \"version\" field must not be set by developers (nothing was written)"
fi
expect_fixed "$GNOME_META" "\"version-name\": \"$C_GNOME\""
expect_fixed "$KWIN_META" "\"Version\": \"$CURRENT\""
expect_fixed "$EFFECT_META" "\"Version\": \"$CURRENT\""
for plist in "$PLIST_MACOS" "$PLIST_HELPER" "$PLIST_FIXTURE"; do
  expect_fixed "$plist" '<key>CFBundleVersion</key>'
  expect_fixed "$plist" '<key>CFBundleShortVersionString</key>'
  expect_count "$plist" "<string>$C_BASE</string>" 2
done
expect_fixed "$FLAKE" 'builtins.readFile ./Cargo.toml'
if grep -Eq '^[[:space:]]*version = "[0-9]' "$FLAKE"; then
  die "version drift in $FLAKE: literal package version found; flake.nix must read Cargo.toml (nothing was written)"
fi
expect_fixed "$SPEC" "%global omnitiler_src_version $CURRENT"
grep -Eq "^Version:[[:space:]]+${C_RPM}\$" "$SPEC" \
  || die "version drift in $SPEC: RPM Version is not $C_RPM for current version $CURRENT (nothing was written)"
expect_fixed "$SPEC" 'releases/download/v%{omnitiler_src_version}/omnitiler-%{omnitiler_src_version}.tar.gz'
expect_fixed "$SPEC" '%setup -q -n %{name}-%{omnitiler_src_version}'
expect_fixed "$SPEC" '[ "$(cat VERSION)" = "%{omnitiler_src_version}" ]'
deb_current="$(head -n 1 "$DEB_CHANGELOG" | sed -E 's/^omnitiler \(([^)]+)-1\) .*/\1/')"
[[ "$deb_current" == "$C_RPM" ]] \
  || die "version drift in $DEB_CHANGELOG: top upstream version is '$deb_current', expected $C_RPM for current version $CURRENT (nothing was written)"
expect_fixed "$DEB_RULES" "sed 's/~rc/-rc/'"
grep -Eq "^pkgver=${C_ARCH}\$" "$PKGBUILD" \
  || die "version drift in $PKGBUILD: pkgver is not $C_ARCH for current version $CURRENT (nothing was written)"
grep -Eq "^_srcver=${CURRENT}\$" "$PKGBUILD" \
  || die "version drift in $PKGBUILD: _srcver is not $CURRENT (nothing was written)"
expect_fixed "$PKGBUILD" 'releases/download/v$_srcver/omnitiler-$_srcver.tar.gz'
expect_fixed "$PKGBUILD" 'depends=("omnitiler=$pkgver-$pkgrel" kwin)'
expect_fixed "$PKGBUILD" '[[ "$(cat VERSION)" == "$_srcver" ]]'
if grep -Fq -- 'cd "$pkgbase-$pkgver"' "$PKGBUILD"; then
  die "version drift in $PKGBUILD: extracted-dir paths must use \$_srcver, not \$pkgver (nothing was written)"
fi
grep -Eq "^${TAB}pkgver = ${C_ARCH}\$" "$SRCINFO" \
  || die "version drift in $SRCINFO: pkgver is not $C_ARCH for current version $CURRENT (nothing was written)"
expect_fixed "$SRCINFO" "releases/download/v$CURRENT/omnitiler-$CURRENT.tar.gz"
expect_fixed "$SERVICE" "releases/download/v$CURRENT/omnitiler-$CURRENT.tar.gz"
expect_fixed "$SERVICE" "_service:download_url:omnitiler-$CURRENT.tar.gz"
expect_fixed "$SERVICE" "dist/omnitiler-$CURRENT.tar.gz.sha256"

replace_version() {
  local file="$1" pattern="$2"
  local count
  count="$(grep -Ec "$pattern" "$file")" || die "pattern missing in $file: $pattern"
  [[ "$count" -ge 1 ]] || die "pattern missing in $file: $pattern"
}

if [[ "$CURRENT" != "$VERSION" ]]; then
  # Root manifest: the single source every crate inherits.
  replace_version "$ROOT_CARGO" "^version = \"$CURRENT\"\$"
  sed -i -E "s/^version = \"$CURRENT\"\$/version = \"$VERSION\"/" "$ROOT_CARGO"

  # Cargo.lock: workspace member versions only (third-party pins such as
  # windows-threading are never named here and stay untouched).
  python3 - "$LOCKFILE" "$CURRENT" "$VERSION" "$MEMBER_NAMES" <<'PYEOF'
import re, sys

path, old, new, names = sys.argv[1:5]
with open(path, encoding="utf-8") as f:
    text = f.read()
for name in names.split():
    pattern = re.compile(
        r'(name = "' + re.escape(name) + r'"\nversion = ")' + re.escape(old) + r'(")'
    )
    text, count = pattern.subn(r"\g<1>" + new + r"\g<2>", text, count=1)
    if count != 1:
        sys.exit(f"Cargo.lock workspace member {name} not found exactly once at version {old}")
with open(path, "w", encoding="utf-8") as f:
    f.write(text)
PYEOF

  # npm manifests and their lockfiles (root entries only: the lockfiles
  # carry exactly the top-level and packages[""] version fields).
  for pkg in "$KWIN_PKG" "$GNOME_PKG"; do
    replace_version "$pkg" "\"version\": \"$CURRENT\""
    sed -i -E "s/\"version\": \"$CURRENT\"/\"version\": \"$VERSION\"/" "$pkg"
  done
  for lock in "$KWIN_LOCK" "$GNOME_LOCK"; do
    sed -i -E "s/\"version\": \"$CURRENT\"/\"version\": \"$VERSION\"/g" "$lock"
    expect_count "$lock" "\"version\": \"$VERSION\"" 2
  done

  # Host metadata: GNOME display name (no hyphen/tilde allowed) and the
  # KWin KPlugin Version strings (free-form, canonical form).
  replace_version "$GNOME_META" "\"version-name\": \"$C_GNOME\""
  sed -i -E "s/\"version-name\": \"$C_GNOME\"/\"version-name\": \"$N_GNOME\"/" "$GNOME_META"
  for meta in "$KWIN_META" "$EFFECT_META"; do
    replace_version "$meta" "\"Version\": \"$CURRENT\""
    sed -i -E "s/\"Version\": \"$CURRENT\"/\"Version\": \"$VERSION\"/" "$meta"
  done

  # Existing probe/fixture Info.plists carry the numeric base form in
  # both bundle version keys. (The production macOS Info.plist does not
  # exist yet; its backlog item carries the hookup.)
  if [[ "$C_BASE" != "$N_BASE" ]]; then
    for plist in "$PLIST_MACOS" "$PLIST_HELPER" "$PLIST_FIXTURE"; do
      sed -i -E "s|<string>$C_BASE</string>|<string>$N_BASE</string>|g" "$plist"
      expect_count "$plist" "<string>$N_BASE</string>" 2
    done
  fi

  # RPM spec: mapped Version tag plus the canonical macro that Source0,
  # %setup and the VERSION check resolve through, and a new top
  # %changelog entry (newest first; ~rc sorts before the final entry).
  replace_version "$SPEC" "^%global omnitiler_src_version $CURRENT\$"
  sed -i -E "s/^%global omnitiler_src_version $CURRENT\$/%global omnitiler_src_version $VERSION/" "$SPEC"
  replace_version "$SPEC" "^Version:[[:space:]]+$C_RPM\$"
  sed -i -E "s/^Version:[[:space:]]+$C_RPM\$/Version:        $N_RPM/" "$SPEC"
  SPEC_HEAD="$SPEC.head.new"
  SPEC_TAIL="$SPEC.tail.new"
  awk '/^%changelog$/{exit} {print}' "$SPEC" > "$SPEC_HEAD" \
    || die "could not split $SPEC at %changelog"
  sed -n '/^%changelog$/,$p' "$SPEC" | tail -n +2 > "$SPEC_TAIL" \
    || die "could not read $SPEC %changelog entries"
  {
    cat -- "$SPEC_HEAD"
    printf '%%changelog\n'
    printf '* %s OmniTiler Contributors - %s-1\n' "$(date '+%a %b %d %Y')" "$N_RPM"
    printf -- '- Release %s.\n' "$VERSION"
    cat -- "$SPEC_TAIL"
  } > "$SPEC.new" || die "could not rewrite $SPEC"
  rm -f -- "$SPEC_HEAD" "$SPEC_TAIL"
  mv -- "$SPEC.new" "$SPEC"

  # OBS service: pinned download URL, verify_file name and the sidecar
  # comment. Without a fresh checksum the service must fail closed.
  replace_version "$SERVICE" "releases/download/v$CURRENT/omnitiler-$CURRENT\\.tar\\.gz"
  sed -i -E "s|releases/download/v$CURRENT/omnitiler-$CURRENT\\.tar\\.gz|releases/download/v$VERSION/omnitiler-$VERSION.tar.gz|" "$SERVICE"
  replace_version "$SERVICE" "_service:download_url:omnitiler-$CURRENT\\.tar\\.gz"
  sed -i -E "s|_service:download_url:omnitiler-$CURRENT\\.tar\\.gz|_service:download_url:omnitiler-$VERSION.tar.gz|" "$SERVICE"
  replace_version "$SERVICE" "dist/omnitiler-$CURRENT\\.tar\\.gz\\.sha256"
  sed -i -E "s|dist/omnitiler-$CURRENT\\.tar\\.gz\\.sha256|dist/omnitiler-$VERSION.tar.gz.sha256|" "$SERVICE"
  sed -i -E 's|<param name="checksum">[0-9a-f]{64}</param>|<param name="checksum">REPLACE-WITH-RELEASE-SIDECAR-SHA256</param>|' "$SERVICE"

  # Arch: pkgver carries the mapped form; _srcver keeps the canonical
  # archive coordinates. Stale checksums reset to SKIP (canonical
  # .SRCINFO regeneration is `makepkg --printsrcinfo`; the sed below
  # keeps the two files consistent).
  replace_version "$PKGBUILD" "^pkgver=$C_ARCH\$"
  sed -i -E "s/^pkgver=$C_ARCH\$/pkgver=$N_ARCH/" "$PKGBUILD"
  replace_version "$PKGBUILD" "^_srcver=$CURRENT\$"
  sed -i -E "s/^_srcver=$CURRENT\$/_srcver=$VERSION/" "$PKGBUILD"
  sed -i -E 's/^sha256sums=\([0-9a-f]{64}\)$/sha256sums=(SKIP)/' "$PKGBUILD"
  grep -Eq '^sha256sums=\(SKIP\)$' "$PKGBUILD" || die "PKGBUILD sha256sums reset failed"
  sed -i -E "s/^${TAB}sha256sums = ([0-9a-f]{64}|SKIP)\$/${TAB}sha256sums = SKIP/" "$SRCINFO"
  grep -Eq "^${TAB}sha256sums = SKIP\$" "$SRCINFO" || die ".SRCINFO sha256sums reset failed"
  replace_version "$SRCINFO" "^${TAB}pkgver = $C_ARCH\$"
  sed -i -E "s/^${TAB}pkgver = $C_ARCH\$/${TAB}pkgver = $N_ARCH/" "$SRCINFO"
  replace_version "$SRCINFO" "releases/download/v$CURRENT/omnitiler-$CURRENT\\.tar\\.gz"
  sed -i -E "s|releases/download/v$CURRENT/omnitiler-$CURRENT\\.tar\\.gz|releases/download/v$VERSION/omnitiler-$VERSION.tar.gz|" "$SRCINFO"
  # Generated .SRCINFO pins the exact core version for the native-effect
  # split package (pkgrel suffix preserved; bump-version does not manage it).
  replace_version "$SRCINFO" "^${TAB}depends = omnitiler=$C_ARCH-[0-9][0-9]*\$"
  sed -i -E "s/^(${TAB}depends = omnitiler=)$C_ARCH-([0-9][0-9]*)\$/\1$N_ARCH-\2/" "$SRCINFO"

  # Debian: new top stanza (date stamped now), old stanza kept below.
  # The header carries the Debian form; the body names the canonical one.
  {
    printf 'omnitiler (%s-1) unstable; urgency=medium\n\n' "$N_RPM"
    printf '  * Release %s.\n\n' "$VERSION"
    printf ' -- OmniTiler Contributors <232322+beefsack@users.noreply.github.com>  %s\n\n' "$(date -R)"
    cat "$DEB_CHANGELOG"
  } > "$DEB_CHANGELOG.new"
  mv -- "$DEB_CHANGELOG.new" "$DEB_CHANGELOG"
fi

if [[ -n "$SHA256" ]]; then
  python3 - "$SERVICE" "$SHA256" "$PKGBUILD" "$SRCINFO" <<'PYEOF'
import re, sys
service_path, digest, pkgbuild_path, srcinfo_path = sys.argv[1:5]
with open(service_path, encoding="utf-8") as f:
    text = f.read()
pattern = r'(<param name="checksum">)(?:[0-9a-f]{64}|REPLACE-WITH-RELEASE-SIDECAR-SHA256)(</param>)'
updated, count = re.subn(pattern, r"\g<1>" + digest + r"\g<2>", text, count=1)
if count != 1:
    sys.exit("checksum placeholder not found exactly once")
with open(service_path, "w", encoding="utf-8") as f:
    f.write(updated)
# Same tarball feeds the AUR recipe: pin both the PKGBUILD and the
# generated .SRCINFO sums lines (each must occur exactly once).
for path, pat, repl in (
    (pkgbuild_path, r"^sha256sums=\((?:[0-9a-f]{64}|SKIP)\)$",
     "sha256sums=(" + digest + ")"),
    (srcinfo_path, r"^\tsha256sums = (?:[0-9a-f]{64}|SKIP)$",
     "\tsha256sums = " + digest),
):
    with open(path, encoding="utf-8") as f:
        content = f.read()
    new_content, n = re.subn(pat, repl, content, count=1, flags=re.M)
    if n != 1:
        sys.exit("sha256sums line not found exactly once in " + path)
    with open(path, "w", encoding="utf-8") as f:
        f.write(new_content)
PYEOF
fi

printf 'packaging version: %s -> %s\n' "$CURRENT" "$VERSION"

# Every run doubles as a consistency check: the generated native depends
# pin must track the (possibly just bumped) version. File-wise a
# same-version run stays a no-op when consistent.
grep -Eq "^${TAB}depends = omnitiler=$N_ARCH-[0-9][0-9]*\$" "$SRCINFO" \
  || die ".SRCINFO native depends pin does not track $N_ARCH"
