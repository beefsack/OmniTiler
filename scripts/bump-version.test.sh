#!/usr/bin/env bash
# Contract tests for packaging/bump-version.sh (single-source versioning).
#
# Every case runs against a temporary copy of the version-bearing files;
# the working tree is never bumped. Covered: same-version no-op, stable
# bump, RC bump (per-format forms), RC to final (changelog order),
# repeated bump, --sha256 fill/reset, malformed input rejected with no
# file touched, and drift between files detected before any write.
set -uo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
BUMP_SRC="$REPO_ROOT/packaging/bump-version.sh"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bump-version-test.XXXXXX")"
FAIL=0

cleanup() {
  if [[ -n "${WORK:-}" && -d "${WORK:-}" && "${WORK:-}" != "/" && "${WORK:-}" != "$HOME" \
    && "${WORK:-}" != "$REPO_ROOT" ]]; then
    rm -rf -- "$WORK"
  else
    printf 'cleanup: refusing to remove work dir: %s\n' "${WORK:-<empty>}" >&2
  fi
}
trap cleanup EXIT

for tool in bash grep sed awk sha256sum find sort wc cp mkdir; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    printf 'FAIL: missing required tool: %s\n' "$tool" >&2
    FAIL=1
  fi
done
[[ "$FAIL" -eq 0 ]] || exit 1

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  FAIL=1
}

# make_tree <dest> - copy every file bump-version.sh reads or rewrites.
make_tree() {
  local dest="$1"
  mkdir -p -- "$dest/packaging/rpm" "$dest/packaging/debian" \
    "$dest/packaging/arch" "$dest/packaging/obs" \
    "$dest/kwin/native-effect" "$dest/gnome" \
    "$dest/crates/tiler-macos" "$dest/crates/tiler-live-fixture" \
    || { fail "could not create tree dirs: $dest"; return 1; }
  local manifest dir
  for manifest in "$REPO_ROOT"/crates/*/Cargo.toml; do
    dir="$(dirname -- "${manifest#"$REPO_ROOT"/}")"
    mkdir -p -- "$dest/$dir" || { fail "could not create $dest/$dir"; return 1; }
    cp -- "$manifest" "$dest/$dir/Cargo.toml" \
      || { fail "could not copy $manifest"; return 1; }
  done
  cp -- "$REPO_ROOT/Cargo.toml" "$REPO_ROOT/Cargo.lock" "$REPO_ROOT/flake.nix" \
    "$dest/" || { fail "could not copy root files"; return 1; }
  cp -- "$BUMP_SRC" "$dest/packaging/bump-version.sh" \
    || { fail "could not copy bump script"; return 1; }
  cp -- "$REPO_ROOT/packaging/rpm/omnitiler.spec" "$dest/packaging/rpm/" \
    || { fail "could not copy rpm spec"; return 1; }
  cp -- "$REPO_ROOT/packaging/debian/changelog" "$REPO_ROOT/packaging/debian/rules" \
    "$dest/packaging/debian/" || { fail "could not copy debian files"; return 1; }
  cp -- "$REPO_ROOT/packaging/arch/PKGBUILD" "$REPO_ROOT/packaging/arch/.SRCINFO" \
    "$dest/packaging/arch/" || { fail "could not copy arch files"; return 1; }
  cp -- "$REPO_ROOT/packaging/obs/_service" "$dest/packaging/obs/" \
    || { fail "could not copy OBS service"; return 1; }
  cp -- "$REPO_ROOT/kwin/package.json" "$REPO_ROOT/kwin/package-lock.json" \
    "$REPO_ROOT/kwin/metadata.json" "$dest/kwin/" \
    || { fail "could not copy kwin files"; return 1; }
  cp -- "$REPO_ROOT/kwin/native-effect/metadata.json" \
    "$dest/kwin/native-effect/" || { fail "could not copy effect metadata"; return 1; }
  cp -- "$REPO_ROOT/gnome/package.json" "$REPO_ROOT/gnome/package-lock.json" \
    "$REPO_ROOT/gnome/metadata.json" "$dest/gnome/" \
    || { fail "could not copy gnome files"; return 1; }
  cp -- "$REPO_ROOT/crates/tiler-macos/Info.plist" \
    "$REPO_ROOT/crates/tiler-macos/Info.helper.plist" \
    "$dest/crates/tiler-macos/" || { fail "could not copy macos plists"; return 1; }
  cp -- "$REPO_ROOT/crates/tiler-live-fixture/Info.plist" \
    "$dest/crates/tiler-live-fixture/" || { fail "could not copy fixture plist"; return 1; }
}

snapshot() {
  # snapshot <tree> <outfile>
  (cd -- "$1" && find . -type f | LC_ALL=C sort | xargs sha256sum) > "$2" \
    || fail "could not snapshot $1"
}

assert_unchanged() {
  # assert_unchanged <label> <tree> <snapshotfile>
  local now="$WORK/now.sha256"
  snapshot "$2" "$now"
  if ! cmp -s -- "$3" "$now"; then
    fail "$1: tree changed unexpectedly"
    diff -- "$3" "$now" >&2 || true
  fi
}

assert_contains() {
  # assert_contains <label> <file> <literal>
  grep -Fq -- "$3" "$2" || fail "$1: $2 does not contain '$3'"
}

assert_absent() {
  # assert_absent <label> <file> <literal>
  if grep -Fq -- "$3" "$2"; then
    fail "$1: $2 unexpectedly contains '$3'"
  fi
}

occurrences() {
  local n
  n="$(grep -o -F -- "$2" "$1" | wc -l | tr -d ' ')" || n=0
  printf '%s' "$n"
}

assert_count() {
  # assert_count <label> <file> <literal> <want>
  local got
  got="$(occurrences "$2" "$3")"
  [[ "$got" == "$4" ]] || fail "$1: $2 has $got occurrences of '$3', expected $4"
}

lock_version() {
  # lock_version <lockfile> <package> - first [[package]] block version.
  awk -v n="$2" '$0 == "name = \"" n "\"" {getline; sub(/^version = "/, ""); sub(/"$/, ""); print; exit}' "$1"
}

# assert_forms <tree> <canon> <rpm-form> <arch/gnome-form> <base>
assert_forms() {
  local tree="$1" canon="$2" rpm="$3" arch="$4" base="$5"
  assert_contains "root Cargo" "$tree/Cargo.toml" "version = \"$canon\""
  local member
  for member in omnitiler tiler-core tiler-settings-ui tiler-live-fixture; do
    [[ "$(lock_version "$tree/Cargo.lock" "$member")" == "$canon" ]] \
      || fail "lock member $member is not at $canon"
  done
  [[ "$(lock_version "$tree/Cargo.lock" windows-threading)" == "$WT_VERSION" ]] \
    || fail "third-party windows-threading in lock changed"
  assert_contains "kwin pkg" "$tree/kwin/package.json" "\"version\": \"$canon\""
  assert_count "kwin lock" "$tree/kwin/package-lock.json" "\"version\": \"$canon\"" 2
  assert_contains "gnome pkg" "$tree/gnome/package.json" "\"version\": \"$canon\""
  assert_count "gnome lock" "$tree/gnome/package-lock.json" "\"version\": \"$canon\"" 2
  assert_contains "gnome metadata" "$tree/gnome/metadata.json" "\"version-name\": \"$arch\""
  if [[ ! "$arch" =~ ^[A-Za-z0-9\ .]{1,16}$ ]]; then
    fail "gnome version-name form '$arch' is not a legal gjs.guide version-name"
  fi
  if grep -Eq '^[[:space:]]*"version"[[:space:]]*:' "$tree/gnome/metadata.json"; then
    fail "gnome metadata gained a developer-set integer \"version\" field"
  fi
  assert_contains "kwin metadata" "$tree/kwin/metadata.json" "\"Version\": \"$canon\""
  assert_contains "effect metadata" "$tree/kwin/native-effect/metadata.json" "\"Version\": \"$canon\""
  local plist
  for plist in "$tree/crates/tiler-macos/Info.plist" \
    "$tree/crates/tiler-macos/Info.helper.plist" \
    "$tree/crates/tiler-live-fixture/Info.plist"; do
    assert_count "plist $plist" "$plist" "<string>$base</string>" 2
  done
  assert_contains "spec macro" "$tree/packaging/rpm/omnitiler.spec" "%global omnitiler_src_version $canon"
  grep -Eq "^Version:[[:space:]]+${rpm}\$" "$tree/packaging/rpm/omnitiler.spec" \
    || fail "spec Version is not $rpm"
  assert_contains "spec Source0" "$tree/packaging/rpm/omnitiler.spec" \
    'releases/download/v%{omnitiler_src_version}/omnitiler-%{omnitiler_src_version}.tar.gz'
  [[ "$(head -n 1 "$tree/packaging/debian/changelog")" == "omnitiler ($rpm-1) unstable; urgency=medium" ]] \
    || fail "debian changelog head is not $rpm-1: $(head -n 1 "$tree/packaging/debian/changelog")"
  grep -Eq "^pkgver=${arch}\$" "$tree/packaging/arch/PKGBUILD" \
    || fail "PKGBUILD pkgver is not $arch"
  grep -Eq "^_srcver=${canon}\$" "$tree/packaging/arch/PKGBUILD" \
    || fail "PKGBUILD _srcver is not $canon"
  assert_contains "PKGBUILD source" "$tree/packaging/arch/PKGBUILD" \
    'releases/download/v$_srcver/omnitiler-$_srcver.tar.gz'
  local tab
  tab="$(printf '\t')"
  grep -Eq "^${tab}pkgver = ${arch}\$" "$tree/packaging/arch/.SRCINFO" \
    || fail ".SRCINFO pkgver is not $arch"
  assert_contains "SRCINFO source" "$tree/packaging/arch/.SRCINFO" \
    "releases/download/v$canon/omnitiler-$canon.tar.gz"
  grep -Eq "^${tab}depends = omnitiler=${arch}-[0-9][0-9]*\$" "$tree/packaging/arch/.SRCINFO" \
    || fail ".SRCINFO depends pin does not track $arch"
  assert_contains "OBS url" "$tree/packaging/obs/_service" \
    "releases/download/v$canon/omnitiler-$canon.tar.gz"
  assert_contains "OBS verify_file" "$tree/packaging/obs/_service" \
    "_service:download_url:omnitiler-$canon.tar.gz"
  assert_contains "flake reads Cargo" "$tree/flake.nix" 'builtins.readFile ./Cargo.toml'
  if grep -Eq '^[[:space:]]*version = "[0-9]' "$tree/flake.nix"; then
    fail "flake.nix carries a literal package version"
  fi
}

run_bump() {
  bash "$1/packaging/bump-version.sh" "${@:2}"
}

expect_bump_failure() {
  # expect_bump_failure <label> <tree> <args...>
  local label="$1" tree="$2"
  shift 2
  if run_bump "$tree" "$@" >/dev/null 2>&1; then
    fail "expected bump failure but succeeded: $label"
  fi
}

CURRENT="$(awk '/^\[workspace\.package\]/{in_ws=1; next} /^\[/{in_ws=0} in_ws && /^version[[:space:]]*=/{v=$3; gsub(/"/, "", v); print v; exit}' "$REPO_ROOT/Cargo.toml")"
[[ "$CURRENT" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc[1-9][0-9]*)?$ ]] \
  || { fail "could not read current version from repo Cargo.toml: '$CURRENT'"; exit 1; }
WT_VERSION="$(lock_version "$REPO_ROOT/Cargo.lock" windows-threading)"
[[ -n "$WT_VERSION" ]] || { fail "could not read windows-threading version from repo lock"; exit 1; }

BASE="${CURRENT%%-*}"
IFS='.' read -r MA MI PA <<< "$BASE"
NEXT="${MA}.$((MI + 1)).0"
NEXT2="${MA}.$((MI + 2)).0"
RC1="${NEXT}-rc1"

# ---- Same-version no-op -------------------------------------------------
T1="$WORK/noop"
make_tree "$T1" || exit 1
snapshot "$T1" "$WORK/noop.before"
run_bump "$T1" --version "$CURRENT" >/dev/null 2>&1 \
  || fail "same-version bump failed"
assert_unchanged "same-version no-op" "$T1" "$WORK/noop.before"

# ---- Stable bump, RC bump, RC to final, repeated bump -------------------
T2="$WORK/main"
make_tree "$T2" || exit 1
run_bump "$T2" --version "$NEXT" >/dev/null 2>&1 \
  || fail "stable bump to $NEXT failed"
assert_forms "$T2" "$NEXT" "$NEXT" "$NEXT" "$NEXT"

# --sha256 with the same version fills all three checksum carriers.
SHA="$(printf 'a%.0s' $(seq 64))"
run_bump "$T2" --version "$NEXT" --sha256 "$SHA" >/dev/null 2>&1 \
  || fail "sha256 fill failed"
assert_contains "PKGBUILD sha" "$T2/packaging/arch/PKGBUILD" "sha256sums=($SHA)"
assert_contains "SRCINFO sha" "$T2/packaging/arch/.SRCINFO" "sha256sums = $SHA"
assert_contains "OBS sha" "$T2/packaging/obs/_service" "<param name=\"checksum\">$SHA</param>"

run_bump "$T2" --version "$RC1" >/dev/null 2>&1 \
  || fail "RC bump to $RC1 failed"
assert_forms "$T2" "$RC1" "${NEXT}~rc1" "${NEXT}rc1" "$NEXT"
# A version change without --sha256 must reset checksums fail-closed.
assert_contains "PKGBUILD sha reset" "$T2/packaging/arch/PKGBUILD" "sha256sums=(SKIP)"
assert_absent "OBS sha reset" "$T2/packaging/obs/_service" "<param name=\"checksum\">$SHA</param>"
assert_contains "OBS sha placeholder" "$T2/packaging/obs/_service" \
  '<param name="checksum">REPLACE-WITH-RELEASE-SIDECAR-SHA256</param>'

run_bump "$T2" --version "$NEXT" >/dev/null 2>&1 \
  || fail "RC-to-final bump to $NEXT failed"
assert_forms "$T2" "$NEXT" "$NEXT" "$NEXT" "$NEXT"
# Changelog order: final entry above the RC entry, newest first.
DEB_ORDER="$(grep -E '^omnitiler \(' "$T2/packaging/debian/changelog" \
  | sed -E 's/^omnitiler \(([^)]+)-1\).*/\1/' | head -n 3 | paste -sd, -)"
# Top three: final (RC-to-final bump), then ~rc1, then the first stable
# bump to the same NEXT version.
[[ "$DEB_ORDER" == "$NEXT,${NEXT}~rc1,$NEXT" ]] \
  || fail "debian changelog order is '$DEB_ORDER', expected $NEXT,${NEXT}~rc1,$NEXT"
RPM_ORDER="$(sed -n '/^%changelog$/,$p' "$T2/packaging/rpm/omnitiler.spec" \
  | sed -nE 's/^\* .* - ([^ ]+)-1$/\1/p' | head -n 3 | paste -sd, -)"
RPM_FIRST="${RPM_ORDER%%,*}"
RPM_REST="${RPM_ORDER#*,}"
RPM_SECOND="${RPM_REST%%,*}"
[[ "$RPM_FIRST" == "$NEXT" && "$RPM_SECOND" == "${NEXT}~rc1" ]] \
  || fail "rpm changelog order starts '$RPM_ORDER', expected $NEXT then ${NEXT}~rc1"

# Repeated bump: same version again is a no-op with no duplicate stanza.
snapshot "$T2" "$WORK/main.before"
run_bump "$T2" --version "$NEXT" >/dev/null 2>&1 \
  || fail "repeated bump failed"
assert_unchanged "repeated bump" "$T2" "$WORK/main.before"
# Two NEXT stanzas exist from the two distinct transitions (stable bump
# and RC-to-final); the repeated run must not have added a third.
assert_count "debian stanza dedup" "$T2/packaging/debian/changelog" "omnitiler ($NEXT-1) unstable" 2

# ---- Malformed input rejected before writing ----------------------------
T3="$WORK/malformed"
make_tree "$T3" || exit 1
snapshot "$T3" "$WORK/malformed.before"
for bad in "" "1.2" "v1.2.3" "1.2.3-rc" "1.2.3-rc0" "1.2.3-rc01" \
  "1.2.3-alpha1" "01.2.3" "1.2.3.4" "1.2.3~rc1" "1.2.3-rc1.2" "../1.2.3"; do
  expect_bump_failure "malformed version '$bad'" "$T3" --version "$bad"
done
expect_bump_failure "malformed sha256" "$T3" --version "$CURRENT" --sha256 "xyz"
expect_bump_failure "short sha256" "$T3" --version "$CURRENT" --sha256 "abcd"
expect_bump_failure "missing version value" "$T3" --version
assert_unchanged "malformed inputs" "$T3" "$WORK/malformed.before"

# ---- Drift detected before any write ------------------------------------
T4="$WORK/drift"
make_tree "$T4" || exit 1
sed -i -E 's/"version": "[^"]*"/"version": "9.9.9"/' "$T4/kwin/package.json" \
  || { fail "could not drift kwin package.json"; exit 1; }
snapshot "$T4" "$WORK/drift.before"
expect_bump_failure "drifted kwin version" "$T4" --version "$NEXT"
expect_bump_failure "drifted kwin version (same-version run)" "$T4" --version "$CURRENT"
assert_unchanged "drifted kwin version" "$T4" "$WORK/drift.before"

T5="$WORK/drift-crate"
make_tree "$T5" || exit 1
sed -i -E 's/^version\.workspace = true$/version = "9.9.9"/' "$T5/crates/tiler-core/Cargo.toml" \
  || { fail "could not drift crate manifest"; exit 1; }
snapshot "$T5" "$WORK/drift-crate.before"
expect_bump_failure "crate no longer inherits workspace version" "$T5" --version "$NEXT"
assert_unchanged "crate inheritance drift" "$T5" "$WORK/drift-crate.before"

# Sanity: the repository tree itself was never bumped.
REPO_NOW="$(awk '/^\[workspace\.package\]/{in_ws=1; next} /^\[/{in_ws=0} in_ws && /^version[[:space:]]*=/{v=$3; gsub(/"/, "", v); print v; exit}' "$REPO_ROOT/Cargo.toml")"
[[ "$REPO_NOW" == "$CURRENT" ]] || fail "repository Cargo.toml version changed during tests: $REPO_NOW"

if [[ "$FAIL" -ne 0 ]]; then
  exit 1
fi
printf 'bump-version contract tests passed\n'
