#!/usr/bin/env bash
set -uo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
GUARD="$REPO_ROOT/scripts/kwin-66-api-guard.sh"
OUTPUT="$(mktemp)"
WORK="$(mktemp -d)"
PASS=0
FAIL=0

cleanup() {
  rm -f "$OUTPUT"
  rm -rf "$WORK"
}
trap cleanup EXIT

pass() {
  PASS=$((PASS + 1))
}

fail() {
  echo "FAIL [$1]: $2" >&2
  FAIL=$((FAIL + 1))
}

# ---- Part 1: the guard passes on the current tree ----
if bash "$GUARD" >"$OUTPUT" 2>&1; then
  pass
else
  fail "clean-tree" "guard failed on the current tree"
  cat "$OUTPUT" >&2
fi
if grep -Fq "kwin-66-api-guard: clean" "$OUTPUT"; then
  pass
else
  fail "clean-marker" "missing clean marker"
  cat "$OUTPUT" >&2
fi

# ---- Part 2: direct 6.7-only use outside the seam is caught ----
mkdir -p "$WORK/src"
cp "$REPO_ROOT/kwin/src/"*.ts "$WORK/src/"
printf '\nconst leak = readProp(surface, "currentDesktopForScreen");\n' >> "$WORK/src/world-entry.ts"
if bash "$GUARD" "$WORK/src" >"$OUTPUT" 2>&1; then
  fail "confinement-negative" "guard missed an unseamed 6.7-only read"
else
  pass
fi
if grep -Fq "6.7-only API outside workspace-native.ts" "$OUTPUT"; then
  pass
else
  fail "confinement-message" "missing confinement violation message"
  cat "$OUTPUT" >&2
fi

# ---- Part 3: a brand-new API symbol is caught until audited ----
mkdir -p "$WORK/src2"
cp "$REPO_ROOT/kwin/src/"*.ts "$WORK/src2/"
printf '\nconst grid = readProp(surface, "desktopGridSize");\n' >> "$WORK/src2/world-entry.ts"
if bash "$GUARD" "$WORK/src2" >"$OUTPUT" 2>&1; then
  fail "allowlist-negative" "guard missed a new unaudited API symbol"
else
  pass
fi
if grep -Fq "unaudited API symbol: desktopGridSize" "$OUTPUT"; then
  pass
else
  fail "allowlist-message" "missing allowlist violation message"
  cat "$OUTPUT" >&2
fi

# ---- Part 4: a cast receiver with a generic comma must not hide a symbol ----
mkdir -p "$WORK/src3"
cp "$REPO_ROOT/kwin/src/"*.ts "$WORK/src3/"
printf '\nconst hidden = Reflect.get(workspace as Record<string, unknown>, "brandNewApi");\nvoid hidden;\n' >> "$WORK/src3/world-entry.ts"
if bash "$GUARD" "$WORK/src3" >"$OUTPUT" 2>&1; then
  fail "cast-negative" "guard missed a cast-hidden unaudited API symbol"
else
  pass
fi
if grep -Fq "unaudited API symbol: brandNewApi" "$OUTPUT"; then
  pass
else
  fail "cast-message" "missing cast-hidden violation message"
  cat "$OUTPUT" >&2
fi

# ---- Part 5: a direct lowercase alias read outside the seam is caught ----
# The world path reads native overlay properties first and reaches the
# lowercase offline-fake aliases only through kwin/src/native-alias.ts (by
# variable, never a literal). A literal alias read anywhere else is an
# unaudited API symbol and must fail.
mkdir -p "$WORK/src4"
cp "$REPO_ROOT/kwin/src/"*.ts "$WORK/src4/"
printf '\nconst legacy = readProp(ref, "fullscreen");\nvoid legacy;\n' >> "$WORK/src4/world-entry.ts"
if bash "$GUARD" "$WORK/src4" >"$OUTPUT" 2>&1; then
  fail "alias-negative" "guard missed a direct lowercase alias read outside the seam"
else
  pass
fi
if grep -Fq "unaudited API symbol: fullscreen" "$OUTPUT"; then
  pass
else
  fail "alias-message" "missing alias violation message"
  cat "$OUTPUT" >&2
fi

# ---- Part 6: an unaudited workspace command in a string is caught ----
mkdir -p "$WORK/src5"
cp "$REPO_ROOT/kwin/src/"*.ts "$WORK/src5/"
printf '\nconst action = "slotBrandNewApi";\nvoid action;\n' >> "$WORK/src5/world-entry.ts"
if bash "$GUARD" "$WORK/src5" >"$OUTPUT" 2>&1; then
  fail "new-slot-exit" "guard did not reject an unaudited workspace command"
else
  pass
fi
if grep -Fq "unaudited API symbol: slotBrandNewApi" "$OUTPUT"; then
  pass
else
  fail "new-slot-marker" "missing unaudited workspace command diagnostic"
fi

echo "kwin-66-api-guard: PASS=$PASS FAIL=$FAIL"
[[ "$FAIL" -eq 0 ]]
