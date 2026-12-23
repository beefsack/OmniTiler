#!/usr/bin/env bash
# Contract tests for scripts/build-source-archive.sh and
# scripts/trigger-obs-webhook.sh.
#
# Default (CI routine): fully offline. A disposable clone of this repository
# under mktemp carries a scratch vX.Y.Z tag; npm and cargo vendor/build are
# PATH stubs, while cargo metadata (workspace discovery) is the real frozen
# tool, so there is no network and no full build. Nothing is created, tagged,
# or modified in the user's repository: the clone carries HEAD plus the
# worktree release scripts and settings crate inputs, with scratch commits
# and tags only in the clone, which the EXIT trap removes wholesale.
#
# Real-toolchain integration (network npm ci, cargo vendor, offline
# self-check build, prebuilt kpackage) is opt-in and runs separately:
#   OMNITILER_RELEASE_INTEGRATION=1 bash scripts/build-source-archive.test.sh
set -uo pipefail

if [[ "$(uname -s)" != "Linux" ]]; then
  printf 'SKIP: build-source-archive.test.sh requires Linux for GNU tar and release target checks.\n'
  exit 0
fi

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
ARCHIVE_SCRIPT_SRC="$REPO_ROOT/scripts/build-source-archive.sh"
KPACKAGE_SCRIPT_SRC="$REPO_ROOT/scripts/build-kpackage.sh"
WEBHOOK_SCRIPT="$REPO_ROOT/scripts/trigger-obs-webhook.sh"
INTEGRATION="${OMNITILER_RELEASE_INTEGRATION:-0}"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/release-archive-test.XXXXXX")"
CLONE="$WORK/clone"
STUBS="$WORK/stubs"
OUT="$WORK/out"
FAIL=0
SERVER_PID=""

cleanup() {
  if [[ -n "${SERVER_PID:-}" ]] && kill -0 -- "$SERVER_PID" 2>/dev/null; then
    kill -- "$SERVER_PID" 2>/dev/null || true
  fi
  if [[ -n "${WORK:-}" && -d "${WORK:-}" && "${WORK:-}" != "/" && "${WORK:-}" != "$HOME" \
    && "${WORK:-}" != "$REPO_ROOT" ]]; then
    rm -rf -- "$WORK"
  else
    printf 'cleanup: refusing to remove work dir: %s\n' "${WORK:-<empty>}" >&2
  fi
}
trap cleanup EXIT

for tool in bash git tar gzip sha256sum grep awk node python3 curl jq cargo; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    printf 'FAIL: missing required tool: %s\n' "$tool" >&2
    FAIL=1
  fi
done
if [[ "$INTEGRATION" == "1" ]]; then
  for tool in npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      printf 'FAIL: integration needs tool: %s\n' "$tool" >&2
      FAIL=1
    fi
  done
fi
if [[ "$FAIL" -ne 0 ]]; then
  exit 1
fi
REAL_CARGO="$(command -v cargo)"
export REAL_CARGO

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  FAIL=1
}

expect_failure() {
  local description="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    fail "expected failure but succeeded: $description"
  fi
}

# Disposable clone: scratch tags live and die here, never in the user repo.
git clone -q --no-tags "$REPO_ROOT" "$CLONE" >/dev/null 2>&1 || { fail "could not clone repo"; exit 1; }
# Negative fixture: the disposable tree must start notice-free even once the
# origin HEAD tracks the generated union notice, so the missing-notice run
# below always fails closed before any toolchain runs (no real npm/network).
git -C "$CLONE" rm -q --ignore-unmatch -- THIRD-PARTY-NOTICES >/dev/null 2>&1 \
  || { fail "could not drop union notice in clone"; exit 1; }
cp -- "$ARCHIVE_SCRIPT_SRC" "$KPACKAGE_SCRIPT_SRC" "$REPO_ROOT/scripts/workspace-crates.mjs" "$CLONE/scripts/" \
  || { fail "could not copy scripts under test into clone"; exit 1; }
# Keep the release crate/version fixture usable before the workspace addition
# is committed, while testing the same manifest and source as the worktree.
cp -- "$REPO_ROOT/Cargo.toml" "$REPO_ROOT/Cargo.lock" "$CLONE/" \
  && cp -R -- "$REPO_ROOT/crates/omnitiler/." "$CLONE/crates/omnitiler/" \
  && cp -R -- "$REPO_ROOT/crates/tiler-settings/." "$CLONE/crates/tiler-settings/" \
  && cp -- "$REPO_ROOT/crates/tiler-live-fixture/Cargo.toml" \
    "$CLONE/crates/tiler-live-fixture/Cargo.toml" \
  && cp -- "$REPO_ROOT/crates/tiler-kde-settings-exporter/Cargo.toml" \
    "$CLONE/crates/tiler-kde-settings-exporter/Cargo.toml" \
  && cp -- "$REPO_ROOT/crates/tiler-windows/Cargo.toml" \
    "$CLONE/crates/tiler-windows/Cargo.toml" \
  || { fail "could not copy settings crate inputs into clone"; exit 1; }
git -C "$CLONE" -c user.email=release-test@local -c user.name=release-test \
  add scripts/build-source-archive.sh scripts/build-kpackage.sh scripts/workspace-crates.mjs \
    Cargo.toml Cargo.lock crates/omnitiler crates/tiler-settings \
    crates/tiler-live-fixture/Cargo.toml crates/tiler-kde-settings-exporter/Cargo.toml \
    crates/tiler-windows/Cargo.toml \
    >/dev/null 2>&1 \
  || { fail "could not stage scripts in clone"; exit 1; }
if ! git -C "$CLONE" diff --cached --quiet; then
  git -C "$CLONE" -c user.email=release-test@local -c user.name=release-test \
    commit -qm "scripts under test" >/dev/null 2>&1 \
    || { fail "could not commit scripts in clone"; exit 1; }
fi
VERSION="$(node -e "process.stdout.write(require('$CLONE/kwin/package.json').version)")" \
  || { fail "could not read clone kwin version"; exit 1; }
[[ "$VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc[1-9][0-9]*)?$ ]] || { fail "clone version is not X.Y.Z[-rcN]: $VERSION"; exit 1; }
# Offline toolchain stubs for the default suite: emulate npm ci, the
# SOURCE_REV-baked bundle build, cargo vendor, and a successful offline
# cargo build. cargo metadata always forwards to the real frozen tool (no
# network); real network builds run only under INTEGRATION=1.
# Installed before any archive run below, so even a regression that reaches
# the toolchain in a negative fixture still hits stubs, never real npm.
mkdir -p -- "$STUBS" "$OUT"
cat > "$STUBS/npm" <<'STUBEOF'
#!/usr/bin/env bash
set -euo pipefail
prefix=""
prev=""
for a in "$@"; do
  if [[ "$prev" == "--prefix" ]]; then prefix="$a"; fi
  prev="$a"
done
[[ -n "$prefix" && -d "$prefix" ]] || exit 1
if [[ " $* " == *" run build:installed "* ]]; then
  rev="${OMNITILER_SOURCE_REV:-}"
  [[ "$rev" =~ ^[0-9a-f]{40}([0-9a-f]{24})?$ ]] || exit 1
  # Release hygiene: the installed bundle must never carry a dev scope,
  # so the archive script clears it before this invocation.
  [[ -z "${OMNITILER_SCOPE_CLASS:-}" ]] || exit 1
  mkdir -p "$prefix/contents/code"
  printf '// stub bundle for %s\n' "$rev" > "$prefix/contents/code/main.js"
  chmod 0644 "$prefix/contents/code/main.js"
  exit 0
fi
if [[ " $* " == *" ci "* ]]; then
  mkdir -p "$prefix/node_modules"
  exit 0
fi
exit 1
STUBEOF
cat > "$STUBS/cargo" <<'STUBEOF'
#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "metadata" ]]; then
  [[ -n "${REAL_CARGO:-}" && -x "$REAL_CARGO" ]] || exit 1
  exec "$REAL_CARGO" "$@"
fi
if [[ "${1:-}" == "vendor" ]]; then
  mkdir -p vendor
  printf '# stub vendor tree\n' > vendor/stub-crate-marker
  exit 0
fi
if [[ "${1:-}" == "build" ]]; then
  [[ " $* " == *" --offline "* && " $* " == *" --locked "* ]] || exit 1
  exit 0
fi
exit 1
STUBEOF
chmod +x -- "$STUBS/npm" "$STUBS/cargo"
if [[ "$INTEGRATION" != "1" ]]; then
  export PATH="$STUBS:$PATH"
fi

TAG="v$VERSION"
TOP_DIR="omnitiler-$VERSION"
ARCHIVE_SCRIPT="$CLONE/scripts/build-source-archive.sh"
KPACKAGE_SCRIPT="$CLONE/scripts/build-kpackage.sh"

# Classification contract: cargo metadata drives the archive version gate
# (non-fixtures only) and shipping notice roots (products with targets).
ARCHIVE_SELECTION="$WORK/archive-selection.tsv"
node "$CLONE/scripts/workspace-crates.mjs" archive "$CLONE" > "$ARCHIVE_SELECTION" \
  || fail "workspace crate archive selection failed"
grep -Fxq -- "omnitiler"$'\t'"$VERSION" "$ARCHIVE_SELECTION" \
  || fail "archive selection lacks product crate omnitiler"
grep -Fxq -- "tiler-kde-settings-exporter"$'\t'"$VERSION" "$ARCHIVE_SELECTION" \
  || fail "archive selection lacks source-release tool crate"
grep -Fxq -- "tiler-windows"$'\t'"$VERSION" "$ARCHIVE_SELECTION" \
  || fail "archive selection lacks product crate tiler-windows"
grep -Fxq -- "tiler-macos"$'\t'"$VERSION" "$ARCHIVE_SELECTION" \
  || fail "archive selection lacks product crate tiler-macos"
if grep -Fq -- "tiler-live-fixture"$'\t' "$ARCHIVE_SELECTION"; then
  fail "archive selection must exclude fixture-only crates"
fi
SHIPPING_SELECTION="$WORK/shipping-selection.tsv"
node "$CLONE/scripts/workspace-crates.mjs" shipping "$CLONE" > "$SHIPPING_SELECTION" \
  || fail "workspace crate shipping selection failed"
grep -Fxq -- "$CLONE/crates/omnitiler/Cargo.toml"$'\t'"x86_64-unknown-linux-gnu,aarch64-unknown-linux-gnu" \
  "$SHIPPING_SELECTION" || fail "shipping selection lacks omnitiler Linux targets"
if grep -Fq -- "$CLONE/crates/tiler-core/Cargo.toml" "$SHIPPING_SELECTION"; then
  fail "shipping selection must exclude target-less shared libraries"
fi
grep -Fxq -- "$CLONE/crates/tiler-windows/Cargo.toml"$'\t'"x86_64-pc-windows-msvc" \
  "$SHIPPING_SELECTION" || fail "shipping selection lacks tiler-windows Windows target"
for crate in tiler-live-fixture tiler-kde-settings-exporter; do
  if grep -Fq -- "$CLONE/crates/$crate/Cargo.toml" "$SHIPPING_SELECTION"; then
    fail "shipping selection must exclude non-product crate $crate"
  fi
done

git -C "$CLONE" tag "$TAG" >/dev/null 2>&1 || { fail "could not tag clone"; exit 1; }
# Fail closed: a tag without the committed union notice must not archive.
expect_failure "missing THIRD-PARTY-NOTICES" bash "$ARCHIVE_SCRIPT" --tag "$TAG" --output-dir "$OUT"
[[ ! -e "$OUT/$TOP_DIR.tar.gz" ]] || fail "failed run left an archive behind"
# The union notice travels as tracked source: stub it in the clone, commit,
# and move the scratch tag onto the notice-carrying tree.
printf 'stub union third-party notices for %s\n' "$TAG" > "$CLONE/THIRD-PARTY-NOTICES" \
  || { fail "could not stub union notice in clone"; exit 1; }
git -C "$CLONE" -c user.email=release-test@local -c user.name=release-test \
  add THIRD-PARTY-NOTICES >/dev/null 2>&1 \
  || { fail "could not stage union notice in clone"; exit 1; }
git -C "$CLONE" -c user.email=release-test@local -c user.name=release-test \
  commit -qm "stub union notice" >/dev/null 2>&1 \
  || { fail "could not commit union notice in clone"; exit 1; }
git -C "$CLONE" tag -f "$TAG" >/dev/null 2>&1 || { fail "could not retag clone"; exit 1; }
TAG_SHA="$(git -C "$CLONE" rev-parse "$TAG^{commit}")" || { fail "could not resolve clone tag"; exit 1; }

# Rejection contract: tag is required, stable-shaped, resolvable, and its
# source versions must match. None of these runs mutates the user repo.
expect_failure "missing --tag" bash "$ARCHIVE_SCRIPT" --output-dir "$OUT"
expect_failure "malformed tag" bash "$ARCHIVE_SCRIPT" --tag HEAD --output-dir "$OUT"
expect_failure "non-release tag shape" bash "$ARCHIVE_SCRIPT" --tag v0.1 --output-dir "$OUT"
expect_failure "rc0 tag" bash "$ARCHIVE_SCRIPT" --tag "v$VERSION-rc0" --output-dir "$OUT"
expect_failure "rc tag without number" bash "$ARCHIVE_SCRIPT" --tag "v$VERSION-rc" --output-dir "$OUT"
expect_failure "alpha tag" bash "$ARCHIVE_SCRIPT" --tag "v$VERSION-alpha1" --output-dir "$OUT"
expect_failure "rc tag with trailing junk" bash "$ARCHIVE_SCRIPT" --tag "v$VERSION-rc1.2" --output-dir "$OUT"
expect_failure "leading-zero major tag" bash "$ARCHIVE_SCRIPT" --tag v01.2.3 --output-dir "$OUT"
expect_failure "leading-zero minor tag" bash "$ARCHIVE_SCRIPT" --tag v1.02.3 --output-dir "$OUT"
expect_failure "uppercase RC tag" bash "$ARCHIVE_SCRIPT" --tag v1.2.3-RC1 --output-dir "$OUT"
expect_failure "unknown tag" bash "$ARCHIVE_SCRIPT" --tag v9.9.9 --output-dir "$OUT"
git -C "$CLONE" tag "v9.9.9" >/dev/null 2>&1 \
  || fail "could not tag clone for mismatch check"
expect_failure "version mismatch" bash "$ARCHIVE_SCRIPT" --tag v9.9.9 --output-dir "$OUT"
[[ ! -e "$OUT/omnitiler-9.9.9.tar.gz" ]] || fail "failed run left an archive behind"

# Success contract on the scratch clone tag.
bash "$ARCHIVE_SCRIPT" --tag "$TAG" --output-dir "$OUT" >/dev/null 2>&1 \
  || fail "archive build from $TAG failed"
ARCHIVE="$OUT/$TOP_DIR.tar.gz"
SIDECAR="$OUT/$TOP_DIR.tar.gz.sha256"
[[ -f "$ARCHIVE" && ! -L "$ARCHIVE" ]] || fail "archive missing: $ARCHIVE"
[[ -f "$SIDECAR" && ! -L "$SIDECAR" ]] || fail "sidecar missing: $SIDECAR"

if [[ -f "$SIDECAR" ]]; then
  SIDECAR_LINE="$(cat -- "$SIDECAR")"
  [[ "$SIDECAR_LINE" =~ ^[0-9a-f]{64}"  $TOP_DIR.tar.gz"$ ]] \
    || fail "sidecar has wrong shape: $SIDECAR_LINE"
  ACTUAL="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
  [[ "${SIDECAR_LINE%%  *}" == "$ACTUAL" ]] || fail "sidecar digest does not match archive"
fi

ENTRIES="$WORK/entries"
tar -tzf "$ARCHIVE" > "$ENTRIES" 2>/dev/null || fail "archive is not a readable tar.gz"
if [[ -f "$ENTRIES" ]]; then
  while IFS= read -r entry; do
    [[ "$entry" == "$TOP_DIR/"* ]] || fail "entry outside top-level dir: $entry"
  done < "$ENTRIES"
  for member in "$TOP_DIR/kwin/contents/code/main.js" "$TOP_DIR/VERSION" \
    "$TOP_DIR/SOURCE_REV" "$TOP_DIR/kwin/package.json" "$TOP_DIR/Cargo.lock" \
    "$TOP_DIR/Cargo.toml" "$TOP_DIR/kwin/native-effect/CMakeLists.txt" \
    "$TOP_DIR/crates/tiler-broker/Cargo.toml" \
    "$TOP_DIR/crates/tiler-broker/src/lib.rs" \
    "$TOP_DIR/crates/tiler-settings/Cargo.toml" \
    "$TOP_DIR/crates/tiler-settings/src/lib.rs" \
    "$TOP_DIR/crates/tiler-kde-settings-exporter/Cargo.toml" \
    "$TOP_DIR/crates/tiler-kde-settings-exporter/src/main.rs" \
    "$TOP_DIR/crates/tiler-live-fixture/Cargo.toml" \
    "$TOP_DIR/crates/tiler-live-fixture/src/main.rs" \
    "$TOP_DIR/scripts/workspace-crates.mjs" \
    "$TOP_DIR/kwin/native-effect/generated/kde_settings_descriptors.h" \
    "$TOP_DIR/kwin/native-effect/kdesettings_adapter.h" \
    "$TOP_DIR/kwin/native-effect/kdesettings_adapter.cpp" \
    "$TOP_DIR/kwin/native-effect/kdesettings_adapter_test.cpp" \
    "$TOP_DIR/THIRD-PARTY-NOTICES"; do
    grep -Fxq -- "$member" "$ENTRIES" || fail "archive lacks $member"
  done
  if grep -Fxq -- "$TOP_DIR/vendor/config.toml" "$ENTRIES"; then
    fail "archive must not carry a committed cargo config; vendor/ is referenced by path"
  fi
  grep -q -- "^$TOP_DIR/vendor/" "$ENTRIES" || fail "archive lacks vendored Rust crates"
  for banned in "$TOP_DIR/kwin/node_modules/" "$TOP_DIR/target/" "$TOP_DIR/dist/" "$TOP_DIR/kwin/dist/"; do
    grep -q -- "^$banned" "$ENTRIES" && fail "archive ships build-time dir: $banned"
  done
fi

EXTRACT="$WORK/extract"
mkdir -p -- "$EXTRACT"
tar -xzf "$ARCHIVE" -C "$EXTRACT" 2>/dev/null || fail "archive extraction failed"
if [[ -d "$EXTRACT/$TOP_DIR" ]]; then
  [[ "$(cat -- "$EXTRACT/$TOP_DIR/VERSION")" == "$VERSION" ]] || fail "VERSION file mismatch"
  [[ "$(cat -- "$EXTRACT/$TOP_DIR/SOURCE_REV")" == "$TAG_SHA" ]] || fail "SOURCE_REV file mismatch"
  [[ -f "$EXTRACT/$TOP_DIR/THIRD-PARTY-NOTICES" && ! -L "$EXTRACT/$TOP_DIR/THIRD-PARTY-NOTICES" ]] \
    || fail "extracted root union notice missing"
  cmp -s -- "$EXTRACT/$TOP_DIR/THIRD-PARTY-NOTICES" "$CLONE/THIRD-PARTY-NOTICES" \
    || fail "extracted root union notice differs from fixture file"
  grep -Fq -- "$TAG_SHA" "$EXTRACT/$TOP_DIR/kwin/contents/code/main.js" \
    || fail "extracted bundle lacks baked source rev"
fi

# Release hygiene: an exported dev scope must not contaminate the
# installed bundle (the stub refuses non-empty scope, so this run proves
# the archive script clears it before build:installed).
OUT_SCOPE="$WORK/out-scope"
mkdir -p -- "$OUT_SCOPE"
OMNITILER_SCOPE_CLASS=OmniTilerTestWindow bash "$ARCHIVE_SCRIPT" --tag "$TAG" --output-dir "$OUT_SCOPE" >/dev/null 2>&1 \
  || fail "archive build with exported dev scope failed"
[[ -f "$OUT_SCOPE/$TOP_DIR.tar.gz" ]] || fail "scoped-env archive missing"

# Determinism only in the fast default suite (integration build is slow).
if [[ "$INTEGRATION" != "1" ]]; then
  OUT2="$WORK/out2"
  mkdir -p -- "$OUT2"
  bash "$ARCHIVE_SCRIPT" --tag "$TAG" --output-dir "$OUT2" >/dev/null 2>&1 \
    || fail "second archive build failed"
  DIGEST_A="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
  DIGEST_B="$(sha256sum "$OUT2/$TOP_DIR.tar.gz" | awk '{print $1}')"
  [[ "$DIGEST_A" == "$DIGEST_B" ]] || fail "rebuild digest differs: $DIGEST_A vs $DIGEST_B"
fi

# Version-gate regression: a fixture-only crate may drift without blocking the
# release, while a newly added non-fixture crate must still match the tag.
# This would wrongly pass with the previous hard-coded crate list.
REGRESSION="$WORK/regression"
git clone -q --no-tags "$CLONE" "$REGRESSION" >/dev/null 2>&1 \
  || { fail "could not clone archive regression fixture"; exit 1; }
FIXTURE_MANIFEST="$REGRESSION/crates/tiler-live-fixture/Cargo.toml"
sed -i 's/^version\.workspace = true$/version = "9.9.9"/' "$FIXTURE_MANIFEST" \
  || fail "could not change fixture crate version"
grep -Fxq -- 'version = "9.9.9"' "$FIXTURE_MANIFEST" \
  || fail "fixture crate version was not changed"
python3 - "$REGRESSION/Cargo.lock" "$VERSION" <<'PYEOF' \
  || fail "could not change fixture lockfile version"
import sys

path, version = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as handle:
    text = handle.read()
old = f'name = "tiler-live-fixture"\nversion = "{version}"'
new = 'name = "tiler-live-fixture"\nversion = "9.9.9"'
if old not in text:
    sys.exit(1)
with open(path, "w", encoding="utf-8") as handle:
    handle.write(text.replace(old, new, 1))
PYEOF
git -C "$REGRESSION" -c user.email=release-test@local -c user.name=release-test \
  add crates/tiler-live-fixture/Cargo.toml Cargo.lock >/dev/null 2>&1 \
  || fail "could not stage fixture version drift"
git -C "$REGRESSION" -c user.email=release-test@local -c user.name=release-test \
  commit -qm "fixture version drift" >/dev/null 2>&1 \
  || fail "could not commit fixture version drift"
git -C "$REGRESSION" tag "$TAG" >/dev/null 2>&1 \
  || fail "could not tag fixture version drift"
REG_OUT="$WORK/reg-out"
mkdir -p -- "$REG_OUT"
if ! REG_LOG="$(bash "$REGRESSION/scripts/build-source-archive.sh" --tag "$TAG" --output-dir "$REG_OUT" 2>&1)"; then
  fail "fixture-only version mismatch must be ignored: $REG_LOG"
fi
[[ -f "$REG_OUT/$TOP_DIR.tar.gz" ]] || fail "fixture-drift archive missing"

PROBE_DIR="$REGRESSION/crates/tiler-archive-probe"
mkdir -p -- "$PROBE_DIR/src"
cat > "$PROBE_DIR/Cargo.toml" <<'EOF'
[package]
name = "tiler-archive-probe"
version = "9.9.8"
edition = "2024"
license = "MIT"

[package.metadata.omnitiler]
targets = ["x86_64-unknown-linux-gnu"]

[[bin]]
name = "omnitiler-settings"
path = "src/main.rs"
EOF
printf 'fn main() {}\n' > "$PROBE_DIR/src/main.rs"
sed -i 's|"crates/tiler-log"|"crates/tiler-log", "crates/tiler-archive-probe"|' \
  "$REGRESSION/Cargo.toml" || fail "could not add probe crate to workspace"
grep -Fq -- '"crates/tiler-archive-probe"' "$REGRESSION/Cargo.toml" \
  || fail "probe crate was not added to workspace"
PROBE_SELECTION="$(node "$REGRESSION/scripts/workspace-crates.mjs" shipping "$REGRESSION")" \
  || fail "shipping discovery failed with new settings binary"
grep -Fxq -- "$PROBE_DIR/Cargo.toml"$'\t'"x86_64-unknown-linux-gnu" <<< "$PROBE_SELECTION" \
  || fail "shipping discovery missed new settings binary"
git -C "$REGRESSION" -c user.email=release-test@local -c user.name=release-test \
  add Cargo.toml crates/tiler-archive-probe >/dev/null 2>&1 \
  || fail "could not stage new shipping crate"
git -C "$REGRESSION" -c user.email=release-test@local -c user.name=release-test \
  commit -qm "new shipping crate" >/dev/null 2>&1 \
  || fail "could not commit new shipping crate"
git -C "$REGRESSION" tag -f "$TAG" >/dev/null 2>&1 \
  || fail "could not retag new shipping crate"
REG_MISMATCH_OUT="$WORK/reg-mismatch-out"
mkdir -p -- "$REG_MISMATCH_OUT"
if PROBE_OUT="$(bash "$REGRESSION/scripts/build-source-archive.sh" --tag "$TAG" --output-dir "$REG_MISMATCH_OUT" 2>&1)"; then
  fail "new non-fixture workspace crate version mismatch was not rejected"
elif [[ "$PROBE_OUT" != *"tagged workspace crate 'tiler-archive-probe' version '9.9.8' does not match tag $TAG"* ]]; then
  fail "new non-fixture crate failed for the wrong reason: $PROBE_OUT"
fi
[[ ! -e "$REG_MISMATCH_OUT/$TOP_DIR.tar.gz" ]] || fail "failed new-crate run left an archive behind"

# Prerelease contract: an -rcN tag archives under the canonical rc version
# (archive name, top-level directory and VERSION file all carry it).
RC_CLONE="$WORK/rc-clone"
git clone -q --no-tags "$CLONE" "$RC_CLONE" >/dev/null 2>&1 \
  || { fail "could not clone rc fixture"; exit 1; }
# Derive the prerelease fixture from the tree version's base so this suite
# also passes on an RC tree (where $VERSION already carries -rcN).
BASE_VERSION="${VERSION%%-*}"
if [[ "$VERSION" == *-rc* ]]; then
  RC_VERSION="${BASE_VERSION}-rc$(( ${VERSION##*-rc} + 1 ))"
else
  RC_VERSION="${BASE_VERSION}-rc1"
fi
RC_TAG="v$RC_VERSION"
# All crate manifests must inherit the rc version through the root
# manifest, including crates the main fixture only carries at HEAD.
for manifest in "$REPO_ROOT"/crates/*/Cargo.toml; do
  cp -- "$manifest" "$RC_CLONE/${manifest#"$REPO_ROOT"/}" \
    || fail "could not copy manifest $manifest into rc fixture"
done
sed -i "s/^version = \"$VERSION\"\$/version = \"$RC_VERSION\"/" \
  "$RC_CLONE/Cargo.toml" \
  || fail "could not set rc version in rc fixture root manifest"
sed -i "s/\"version\": \"$VERSION\"/\"version\": \"$RC_VERSION\"/" \
  "$RC_CLONE/kwin/package.json" \
  || fail "could not set rc version in rc fixture kwin package"
grep -Fxq -- "version = \"$RC_VERSION\"" "$RC_CLONE/Cargo.toml" \
  || fail "rc fixture root version was not changed"
grep -Fq -- "\"version\": \"$RC_VERSION\"" "$RC_CLONE/kwin/package.json" \
  || fail "rc fixture kwin version was not changed"
python3 - "$RC_CLONE/Cargo.lock" "$VERSION" "$RC_VERSION" <<'PYEOF' \
  || fail "could not set rc lockfile versions"
import re, sys

path, old, new = sys.argv[1:4]
members = [
    "omnitiler", "tiler-broker", "tiler-core", "tiler-kde-settings-exporter",
    "tiler-live-fixture", "tiler-log", "tiler-macos", "tiler-protocol",
    "tiler-settings", "tiler-settings-ui", "tiler-windows",
]
with open(path, encoding="utf-8") as handle:
    text = handle.read()
for name in members:
    pattern = re.compile(
        r'(name = "' + re.escape(name) + r'"\nversion = ")' + re.escape(old) + r'(")'
    )
    text, count = pattern.subn(r"\g<1>" + new + r"\g<2>", text, count=1)
    if count != 1:
        sys.exit(f"workspace member {name} not found exactly once at {old}")
with open(path, "w", encoding="utf-8") as handle:
    handle.write(text)
PYEOF
git -C "$RC_CLONE" -c user.email=release-test@local -c user.name=release-test \
  add Cargo.toml Cargo.lock kwin/package.json crates >/dev/null 2>&1 \
  || fail "could not stage rc fixture"
git -C "$RC_CLONE" -c user.email=release-test@local -c user.name=release-test \
  commit -qm "rc version fixture" >/dev/null 2>&1 \
  || fail "could not commit rc fixture"
git -C "$RC_CLONE" tag "$RC_TAG" >/dev/null 2>&1 \
  || { fail "could not tag rc fixture"; exit 1; }
RC_OUT="$WORK/rc-out"
mkdir -p -- "$RC_OUT"
bash "$RC_CLONE/scripts/build-source-archive.sh" --tag "$RC_TAG" --output-dir "$RC_OUT" >/dev/null 2>&1 \
  || fail "archive build from $RC_TAG failed"
[[ -f "$RC_OUT/omnitiler-$RC_VERSION.tar.gz" ]] \
  || fail "rc archive missing: omnitiler-$RC_VERSION.tar.gz"
[[ "$(tar -xzOf "$RC_OUT/omnitiler-$RC_VERSION.tar.gz" "omnitiler-$RC_VERSION/VERSION" 2>/dev/null)" == "$RC_VERSION" ]] \
  || fail "rc archive VERSION file mismatch"

# Webhook trigger contract: inert without credentials, strict otherwise, and
# byte-exact delivery against a local capture server. No OBS contact.
SECRET="sekrit-ABCDEF-12345"
TOKEN="12345:$SECRET"
# The webhook trigger is final-tags-only by design, so its cases use a
# fixed stable tag instead of $TAG: this suite must also pass on an RC tree.
WEBHOOK_TAG="v9.9.9"
expect_failure "webhook missing args" bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG"
expect_failure "webhook bad tag" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag HEAD --sha "$TAG_SHA" --repo owner/repo
expect_failure "webhook leading-zero major tag" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag v01.2.3 --sha "$TAG_SHA" --repo owner/repo
expect_failure "webhook leading-zero minor tag" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag v1.02.3 --sha "$TAG_SHA" --repo owner/repo
expect_failure "webhook uppercase RC tag" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag v1.2.3-RC1 --sha "$TAG_SHA" --repo owner/repo
expect_failure "webhook bad sha" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha deadbeef --repo owner/repo
expect_failure "webhook bad repo" env OBS_TOKEN="$TOKEN" \
  bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" --repo "not a slug"
expect_failure "webhook token without colon" env OBS_TOKEN="nocolon" \
  bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" --repo owner/repo
expect_failure "webhook non-numeric token id" env OBS_TOKEN="abc:$SECRET" \
  bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" --repo owner/repo

# Inert paths must exit 0 without attempting any connection: point at a
# closed port so any delivery attempt would fail loudly.
INERT_OUT="$(env -u OBS_TOKEN bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" \
  --repo owner/repo --endpoint http://127.0.0.1:9/trigger/workflow 2>&1)" \
  || fail "inert run without OBS_TOKEN failed"
[[ "$INERT_OUT" == *"inert"* ]] || fail "inert run did not report inert status"
INERT_OUT="$(env OBS_TOKEN="" bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" \
  --repo owner/repo --endpoint http://127.0.0.1:9/trigger/workflow 2>&1)" \
  || fail "inert run with empty OBS_TOKEN failed"

SERVER_PY="$WORK/capture-server.py"
CAPTURE="$WORK/capture.json"
PORT_FILE="$WORK/port"
cat > "$SERVER_PY" <<'PYEOF'
import http.server, json, sys
capture_path, port_path = sys.argv[1], sys.argv[2]
class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length)
        record = {
            "path": self.path,
            "event": self.headers.get("X-GitHub-Event"),
            "sig": self.headers.get("X-Hub-Signature-256"),
            "ctype": self.headers.get("Content-Type"),
            "body_hex": body.hex(),
        }
        with open(capture_path, "w", encoding="utf-8") as f:
            json.dump(record, f)
        self.send_response(200)
        self.end_headers()
    def log_message(self, *args):
        pass
server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
with open(port_path, "w", encoding="utf-8") as f:
    f.write(str(server.server_port))
server.serve_forever()
PYEOF
python3 "$SERVER_PY" "$CAPTURE" "$PORT_FILE" >/dev/null 2>&1 &
SERVER_PID=$!
PORT=""
for _ in $(seq 1 50); do
  [[ -s "$PORT_FILE" ]] && { PORT="$(cat -- "$PORT_FILE")"; break; }
  sleep 0.1
done
[[ "$PORT" =~ ^[0-9]+$ ]] || { fail "capture server did not start"; }
if [[ -n "$PORT" ]]; then
  DELIVER_OUT="$(env OBS_TOKEN="$TOKEN" bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" \
    --sha "$TAG_SHA" --repo owner/repo \
    --endpoint "http://127.0.0.1:$PORT/trigger/workflow" 2>&1)" \
    || fail "webhook delivery to capture server failed: $DELIVER_OUT"
  [[ -f "$CAPTURE" ]] || fail "capture server recorded nothing"
fi
if [[ -f "$CAPTURE" ]]; then
  PATH_GOT="$(jq -r .path "$CAPTURE")"
  [[ "$PATH_GOT" == "/trigger/workflow?id=12345" ]] || fail "wrong request path: $PATH_GOT"
  [[ "$(jq -r .event "$CAPTURE")" == "push" ]] || fail "wrong event header"
  [[ "$(jq -r .ctype "$CAPTURE")" == "application/json" ]] || fail "wrong content type"
  BODY_HEX="$(jq -r .body_hex "$CAPTURE")"
  [[ "$BODY_HEX" =~ ^[0-9a-f]+$ ]] || fail "body hex malformed"
  BODY_JSON="$WORK/body.json"
  python3 -c "import binascii; open('$BODY_JSON','wb').write(binascii.unhexlify('$BODY_HEX'))"
  [[ "$(jq -r .ref "$BODY_JSON")" == "refs/tags/$WEBHOOK_TAG" ]] || fail "payload ref mismatch"
  [[ "$(jq -r .head_commit.id "$BODY_JSON")" == "$TAG_SHA" ]] || fail "payload sha mismatch"
  [[ "$(jq -r .repository.full_name "$BODY_JSON")" == "owner/repo" ]] || fail "payload repo mismatch"
  [[ "$(jq -r .created "$BODY_JSON")" == "true" ]] || fail "payload created flag mismatch"
  # Signature must be HMAC-SHA256 of the exact delivered bytes under the secret.
  EXPECTED_SIG="$(python3 -c "import binascii,hashlib,hmac; print('sha256=' + hmac.new(b'$SECRET', binascii.unhexlify('$BODY_HEX'), hashlib.sha256).hexdigest())")"
  [[ "$(jq -r .sig "$CAPTURE")" == "$EXPECTED_SIG" ]] || fail "webhook signature mismatch"
  # The token secret itself must never travel in path, headers, or body.
  if grep -Fq -- "$SECRET" "$CAPTURE"; then
    fail "token secret leaked into delivered request"
  fi
  # Existing-query endpoint shape (?id= appends with &).
  rm -f -- "$CAPTURE"
  env OBS_TOKEN="$TOKEN" bash "$WEBHOOK_SCRIPT" --tag "$WEBHOOK_TAG" --sha "$TAG_SHA" \
    --repo owner/repo --endpoint "http://127.0.0.1:$PORT/trigger/workflow?foo=bar" \
    >/dev/null 2>&1 || fail "delivery with query endpoint failed"
  [[ "$(jq -r .path "$CAPTURE")" == "/trigger/workflow?foo=bar&id=12345" ]] \
    || fail "query endpoint shape wrong: $(jq -r .path "$CAPTURE")"
fi

# Integration: real network toolchain on the scratch clone tag, plus the
# prebuilt kpackage path inside the clone (never the user worktree).
if [[ "$INTEGRATION" == "1" ]]; then
  INT_OUT="$WORK/int-out"
  mkdir -p -- "$INT_OUT"
  bash "$ARCHIVE_SCRIPT" --tag "$TAG" --output-dir "$INT_OUT" >/dev/null 2>&1 \
    || fail "integration archive build from $TAG failed"
  [[ -f "$INT_OUT/$TOP_DIR.tar.gz" ]] || fail "integration archive missing"
  if command -v kpackagetool6 >/dev/null 2>&1; then
    npm ci --prefix "$CLONE/kwin" --no-audit --no-fund >/dev/null 2>&1 \
      || fail "integration npm ci failed"
    npm --prefix "$CLONE/kwin" run build >/dev/null 2>&1 \
      || fail "integration kwin bundle build failed"
    KPACKAGE_OUT="$WORK/kpackage"
    mkdir -p -- "$KPACKAGE_OUT"
    if OMNITILER_PREBUILT_BUNDLE=1 NPM_BIN=/bin/false \
      bash "$KPACKAGE_SCRIPT" --output-dir "$KPACKAGE_OUT" >/dev/null 2>&1; then
      [[ -f "$KPACKAGE_OUT/omnitiler-kwin.kwinscript" ]] \
        || fail "integration prebuilt kpackage artifact missing"
    else
      fail "integration build-kpackage.sh failed with OMNITILER_PREBUILT_BUNDLE=1"
    fi
  else
    printf 'SKIP: integration prebuilt kpackage check (kpackagetool6 unavailable)\n'
  fi
fi

if [[ "$FAIL" -ne 0 ]]; then
  exit 1
fi
if [[ "$INTEGRATION" == "1" ]]; then
  printf 'build-source-archive integration tests passed\n'
else
  printf 'build-source-archive contract tests passed\n'
fi
