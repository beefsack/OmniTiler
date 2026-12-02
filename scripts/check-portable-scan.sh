#!/usr/bin/env bash
# Portable-leak scanner for crates/tiler-core/src.
# Excludes comment-only lines (optional whitespace then `//`, covering
# `//`, `///`, `//!`) so doc prose mentioning `cfg(windows)` does not
# false-positive, while real code leaks (e.g. `#[cfg(windows)]`) still fail.
# Usage: check-portable-scan.sh <dir>
set -euo pipefail
DIR="${1:?usage: check-portable-scan.sh <dir>}"
if MATCHED="$(grep -rEn --include='*.rs' 'std::os::|std::process::|/proc|libc|rustix|zbus|extern "C"|cfg[[:space:]]*\([[:space:]]*(unix|windows|target_os)|target_os' "$DIR")"; then
  :
else
  status=$?
  [[ "$status" -eq 1 ]] || exit "$status"
fi
if [[ -z "$MATCHED" ]]; then
  exit 0
fi
# Drop comment-only lines: `file:line:` prefix then optional space then `//`.
FILTERED="$(printf '%s\n' "$MATCHED" | grep -vE ':[0-9]+:[[:space:]]*//' || true)"
if [[ -z "$FILTERED" ]]; then
  exit 0
fi
# Re-test each remaining match with double-quoted string literals blanked, so
# banned names used only as test data (for example a test asserting that
# `session.rs` contains no `"zbus"`) do not fail while real code leaks still
# do. `extern "C"` is code, so mark it before stripping quotes. `/proc` stays
# matched on the raw line because a path literal is itself the leak signal.
CODE_PATTERN='std::os::|std::process::|libc|rustix|zbus|target_os|cfg[[:space:]]*\([[:space:]]*(unix|windows|target_os)|__OMNITILER_EXTERN_C__'
LEAKS=""
while IFS= read -r line; do
  code="$(printf '%s\n' "$line" | sed -E 's/extern[[:space:]]+"C"/__OMNITILER_EXTERN_C__/g; s/"([^"\\]|\\.)*"//g')"
  if printf '%s\n' "$code" | grep -Eq "$CODE_PATTERN" \
    || printf '%s\n' "$line" | grep -Eq '/proc'; then
    LEAKS+="$line"$'\n'
  fi
done <<< "$FILTERED"
if [[ -z "$LEAKS" ]]; then
  exit 0
fi
printf '%s' "$LEAKS"
exit 1
