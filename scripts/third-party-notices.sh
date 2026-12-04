#!/usr/bin/env bash
# Regenerate or freshness-check the committed THIRD-PARTY-NOTICES union file.
#
#   third-party-notices.sh regenerate  - fetch locked sources (network),
#                                        render + closure + harvested-text +
#                                        supplemental checks, then replace
#                                        THIRD-PARTY-NOTICES
#   third-party-notices.sh check       - the same checks into a scratch path
#                                        and compare against the committed
#                                        file; never updates it, never uses
#                                        the network (sources must already be
#                                        fetched, e.g. `cargo fetch --locked`)
#
# Scope is the shipping roots returned by scripts/workspace-crates.mjs
# shipping: product workspace crates with [package.metadata.omnitiler]
# targets, and exactly those targets. There are no hardcoded roots or target
# triples. Each root is rendered by cargo-about as JSON; the per-root JSON
# inventories are aggregated by scripts/third-party-notices-render.mjs into a
# deterministic selected-license union deduplicated by license text and crate
# id. cargo tree independently computes each root/target normal-dependency
# closure; the aggregate JSON must match it exactly and every expected crate
# must have harvested license text and no synthesized-only uses. Supplemental
# top-level upstream COPYRIGHT*/NOTICE* files are appended last.
#
# Scratch lives under $TMPDIR (plain mktemp); callers that want an isolated
# location export TMPDIR explicitly.
set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
# Tolerate harnesses that invoke this file with BASH_SOURCE resolving to the
# current checkout root instead of the script path.
if [[ ! -f "$REPO_ROOT/about.toml" && -f "$SCRIPT_DIR/about.toml" ]]; then
  REPO_ROOT="$SCRIPT_DIR"
  SCRIPT_DIR="$REPO_ROOT/scripts"
fi
NOTICES_FILE="$REPO_ROOT/THIRD-PARTY-NOTICES"
ABOUT_CONFIG="$REPO_ROOT/about.toml"
HELPER="$SCRIPT_DIR/workspace-crates.mjs"
RENDERER="$SCRIPT_DIR/third-party-notices-render.mjs"

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/third-party-notices.XXXXXX")"
trap 'rm -rf -- "$SCRATCH"' EXIT
export CARGO_TARGET_DIR="$SCRATCH/cargo-target"

ROOTS_FILE="$SCRATCH/roots.tsv"
ROOTS_WORK="$SCRATCH/roots-work.tsv"
METADATA="$SCRATCH/metadata.json"
PACKAGES="$SCRATCH/packages.tsv"
WORKSPACE_IDS="$SCRATCH/workspace-ids.json"
EXPECTED_ALL="$SCRATCH/expected-all.txt"
EXPECTED_IDS="$SCRATCH/expected-ids.json"
EXPECTED_IDS_TXT="$SCRATCH/expected-ids.txt"

die() {
  echo "error: $*" >&2
  exit 1
}

require_tools() {
  local tool
  for tool in cargo cargo-about jq node; do
    command -v "$tool" >/dev/null 2>&1 || die "required tool '$tool' not found in PATH; refusing"
  done
  [[ -f "$ABOUT_CONFIG" ]] || die "cargo-about config missing: $ABOUT_CONFIG"
  [[ -f "$HELPER" ]] || die "workspace metadata helper missing: $HELPER"
  [[ -f "$RENDERER" ]] || die "notices renderer missing: $RENDERER"
}

fetch_sources() {
  cargo fetch --locked --manifest-path "$REPO_ROOT/Cargo.toml" \
    || die "cargo fetch --locked failed; refusing"
}

load_metadata() {
  cargo metadata --frozen --format-version 1 --manifest-path "$REPO_ROOT/Cargo.toml" \
    > "$METADATA" || die "cargo metadata failed; refusing"
  # id, name, version, source dir, workspace-member flag
  jq -r '
    .workspace_members as $members
    | .packages[]
    | .id as $id
    | "\($id)\t\(.name)\t\(.version)\t\(.manifest_path | rtrimstr("/Cargo.toml"))\t\(if ($members | index($id)) != null then 1 else 0 end)"
  ' "$METADATA" > "$PACKAGES" || die "could not parse package metadata; refusing"
  jq '.workspace_members' "$METADATA" > "$WORKSPACE_IDS" \
    || die "could not parse workspace member ids; refusing"
  declare -gA WORKSPACE_MEMBER_DIRS=()
  local id name version dir member
  while IFS=$'\t' read -r id name version dir member; do
    if [[ "$member" == 1 ]]; then
      WORKSPACE_MEMBER_DIRS["$dir"]=1
    fi
  done < "$PACKAGES"
}

prepare_roots() {
  node "$HELPER" shipping "$REPO_ROOT" > "$ROOTS_FILE" \
    || die "workspace-crates.mjs shipping failed; refusing"
  [[ -s "$ROOTS_FILE" ]] || die "no shipping roots with metadata targets found; refusing"
  : > "$ROOTS_WORK"
  local index=0 manifest targets target
  local -a target_list
  while IFS=$'\t' read -r manifest targets; do
    [[ -n "$manifest" && -n "$targets" ]] || die "malformed shipping-root line: $manifest	$targets"
    [[ -f "$manifest" ]] || die "shipping root manifest missing: $manifest"
    IFS=',' read -r -a target_list <<< "$targets"
    [[ "${#target_list[@]}" -gt 0 ]] || die "shipping root has no targets: $manifest"
    for target in "${target_list[@]}"; do
      [[ -n "$target" ]] || die "shipping root has an empty target: $manifest"
    done
    printf '%s\t%s\t%s\t%s\t%s\n' \
      "$index" "$manifest" "$targets" "$SCRATCH/root-$index.json" "$SCRATCH/expected-$index.txt" \
      >> "$ROOTS_WORK"
    index=$((index + 1))
  done < "$ROOTS_FILE"
}

build_expected_ids() {
  awk -F '\t' '
    NR == FNR { wanted[$0] = 1; next }
    (($2 " " $3) in wanted) && $5 == 0 { print $1 }
  ' "$EXPECTED_ALL" "$PACKAGES" | sort -u > "$EXPECTED_IDS_TXT"
  [[ -s "$EXPECTED_IDS_TXT" ]] || die "no non-workspace package ids for expected crates; refusing"
  local expected name version
  while IFS= read -r expected; do
    name="${expected% *}"
    version="${expected##* }"
    awk -F '\t' -v n="$name" -v v="$version" \
      '$2 == n && $3 == v && $5 == 0 { found = 1 } END { exit !found }' "$PACKAGES" \
      || die "no non-workspace package id for expected crate: $expected"
  done < "$EXPECTED_ALL"
  jq -R -s 'split("\n") | map(select(length > 0))' < "$EXPECTED_IDS_TXT" > "$EXPECTED_IDS" \
    || die "could not encode expected package ids; refusing"
}

collect_expected() {
  : > "$EXPECTED_ALL"
  local index manifest targets json expected target line pkg path name version tree_out
  local -a target_list
  while IFS=$'\t' read -r index manifest targets json expected; do
    : > "$expected"
    IFS=',' read -r -a target_list <<< "$targets"
    for target in "${target_list[@]}"; do
      tree_out="$SCRATCH/tree-$index-$target.txt"
      cargo tree --manifest-path "$manifest" --edges normal --prefix none --format '{p}' \
        --no-dedupe --target "$target" --locked --offline > "$tree_out" \
        || die "cargo tree failed for $manifest $target; refusing"
      [[ -s "$tree_out" ]] || die "cargo tree produced no output for $manifest $target; refusing"
      while IFS= read -r line; do
        [[ -n "$line" ]] || continue
        pkg="${line%% (*}"
        path=""
        if [[ "$line" == *" ("*")" ]]; then
          path="${line#* (}"
          path="${path%)}"
          [[ "$path" == "*" ]] && path=""
        fi
        if [[ -n "$path" && -n "${WORKSPACE_MEMBER_DIRS["$path"]+x}" ]]; then
          continue
        fi
        name="${pkg%% v*}"
        version="${pkg#"$name v"}"
        [[ -n "$name" && -n "$version" && "$name" != "$pkg" ]] \
          || die "could not parse cargo tree line: $line"
        printf '%s %s\n' "$name" "$version" >> "$expected"
        printf '%s %s\n' "$name" "$version" >> "$EXPECTED_ALL"
      done < "$tree_out"
    done
    sort -u -o "$expected" "$expected"
  done < "$ROOTS_WORK"
  sort -u -o "$EXPECTED_ALL" "$EXPECTED_ALL"
  [[ -s "$EXPECTED_ALL" ]] || die "expected third-party union is empty; refusing"
  build_expected_ids
}

render_root_jsons() {
  local index manifest targets json target
  local -a target_list target_args
  while IFS=$'\t' read -r index manifest targets json expected; do
    IFS=',' read -r -a target_list <<< "$targets"
    target_args=()
    for target in "${target_list[@]}"; do
      target_args+=(--target "$target")
    done
    local err="$SCRATCH/about-$index.err"
    if ! cargo about generate \
      --manifest-path "$manifest" \
      --frozen \
      -c "$ABOUT_CONFIG" \
      --format json \
      "${target_args[@]}" \
      > "$json" 2> "$err"; then
      cat -- "$err" >&2
      die "cargo about generate (json) failed for $manifest; refusing"
    fi
    [[ -s "$json" ]] || die "cargo about generate produced no JSON for $manifest; refusing"
  done < "$ROOTS_WORK"
}

package_dir() {
  local name="$1" version="$2"
  awk -F '\t' -v n="$name" -v v="$version" \
    '$2 == n && $3 == v && $5 == 0 { print $4; exit }' "$PACKAGES"
}

check_completeness() {
  local json="$1" expected="$2" manifest="$3" index="$4"
  local actual="$SCRATCH/actual-$index.txt"
  local nv
  jq -r --slurpfile workspace_ids "$WORKSPACE_IDS" '
    [.licenses[] | (.used_by // [])[] | .crate
      | select(.id as $id | ($workspace_ids[0] | index($id)) == null)
      | "\(.name) \(.version)"]
    | unique | .[]
  ' "$json" | sort -u > "$actual" || die "could not parse cargo-about inventory: $json"
  if ! cmp -s "$expected" "$actual"; then
    while IFS= read -r nv; do
      [[ -n "$nv" ]] && echo "error: expected third-party crate missing from cargo-about JSON: $nv" >&2
    done < <(comm -23 "$expected" "$actual")
    while IFS= read -r nv; do
      [[ -n "$nv" ]] && echo "error: unexpected third-party crate in cargo-about JSON: $nv" >&2
    done < <(comm -13 "$expected" "$actual")
    die "normal-dependency closure mismatch for $manifest; refusing"
  fi
  echo "closure: $manifest ($(wc -l < "$expected") third-party name@version entries)"
}

check_harvested() {
  local json="$1" expected="$2" index="$3"
  local null_uses="$SCRATCH/null-$index.txt"
  local harvested="$SCRATCH/harvested-$index.txt"
  local synthesized="$SCRATCH/synthesized-$index.txt"
  local uncovered="$SCRATCH/uncovered-$index.txt"
  local nv name version dir
  jq -r '
    [.licenses[] | select(.source_path == null) | (.used_by // [])[] | .crate
      | "\(.name) \(.version)"] | unique | .[]
  ' "$json" | sort -u > "$null_uses" || die "could not parse synthesized license inventory: $json"
  comm -12 "$expected" "$null_uses" > "$synthesized"
  if [[ -s "$synthesized" ]]; then
    while IFS= read -r nv; do
      [[ -n "$nv" ]] || continue
      name="${nv% *}"
      version="${nv##* }"
      dir="$(package_dir "$name" "$version")"
      echo "error: third-party crate has synthesized license text: $nv${dir:+ ($dir)}" >&2
    done < "$synthesized"
    die "harvested-text check failed; refusing"
  fi
  jq -r '
    [.licenses[] | select(.source_path != null) | (.used_by // [])[] | .crate
      | "\(.name) \(.version)"] | unique | .[]
  ' "$json" | sort -u > "$harvested" || die "could not parse harvested license inventory: $json"
  comm -23 "$expected" "$harvested" > "$uncovered"
  if [[ -s "$uncovered" ]]; then
    while IFS= read -r nv; do
      [[ -n "$nv" ]] || continue
      name="${nv% *}"
      version="${nv##* }"
      dir="$(package_dir "$name" "$version")"
      echo "error: third-party crate has no harvested license-file text: $nv${dir:+ ($dir)}" >&2
    done < "$uncovered"
    die "harvested-text check failed; refusing"
  fi
}

validate_roots() {
  local index manifest targets json expected
  while IFS=$'\t' read -r index manifest targets json expected; do
    check_completeness "$json" "$expected" "$manifest" "$index"
    check_harvested "$json" "$expected" "$index"
  done < "$ROOTS_WORK"
}

render_notices() {
  local out="$1"
  local -a json_files=()
  local index manifest targets json expected
  while IFS=$'\t' read -r index manifest targets json expected; do
    json_files+=("$json")
  done < "$ROOTS_WORK"
  node "$RENDERER" \
    --metadata "$METADATA" \
    --roots "$ROOTS_FILE" \
    --expected-ids "$EXPECTED_IDS" \
    --out "$out" \
    "${json_files[@]}" || die "notices renderer failed; refusing"
  [[ -s "$out" ]] || die "rendered notices file is empty: $out"
}

append_supplemental() {
  local rendered="$1"
  local entries="$SCRATCH/supplemental-entries.txt"
  local key name version dir src base
  : > "$entries"
  while IFS= read -r key; do
    [[ -n "$key" ]] || continue
    name="${key% *}"
    version="${key##* }"
    dir="$(package_dir "$name" "$version")"
    [[ -n "$dir" ]] || die "no metadata source dir for third-party crate: $key"
    shopt -s nullglob
    for src in "$dir"/COPYRIGHT* "$dir"/NOTICE*; do
      [[ -f "$src" && ! -L "$src" ]] || continue
      base="$(basename -- "$src")"
      printf '%s\t%s\t%s\n' "$key" "$base" "$src" >> "$entries"
    done
    shopt -u nullglob
  done < "$EXPECTED_ALL"
  sort -o "$entries" "$entries"
  if [[ -s "$entries" ]]; then
    {
      printf '%s\n' "--------------------------------------------------------------------------------"
      printf 'SUPPLEMENTARY UPSTREAM NOTICES\n'
      printf 'The blocks below reproduce verbatim the top-level COPYRIGHT* and NOTICE*\n'
      printf 'files shipped inside the listed in-scope crates. Each block is labelled\n'
      printf 'with the crate name/version and the file name; local paths are stripped.\n'
    } >> "$rendered"
    local key2 base2 src2
    while IFS=$'\t' read -r key2 base2 src2; do
      [[ -n "${key2:-}" && -n "${base2:-}" && -n "${src2:-}" ]] || continue
      {
        printf '%s\n' "--------------------------------------------------------------------------------"
        printf 'SUPPLEMENTARY NOTICE: %s (%s)\n' "$key2" "$base2"
        printf 'FULL TEXT:\n'
      } >> "$rendered"
      cat -- "$src2" >> "$rendered"
      if [[ -n "$(tail -c 1 -- "$src2")" ]]; then
        printf '\n' >> "$rendered"
      fi
    done < "$entries"
  fi
  {
    printf '%s\n' "--------------------------------------------------------------------------------"
    printf 'END OF THIRD-PARTY NOTICES\n'
  } >> "$rendered"
  echo "supplemental: $(wc -l < "$entries") upstream COPYRIGHT/NOTICE files appended"
}

cmd="${1:-}"
case "$cmd" in
  regenerate)
    require_tools
    fetch_sources
    load_metadata
    prepare_roots
    collect_expected
    render_root_jsons
    validate_roots
    render_notices "$SCRATCH/notices"
    append_supplemental "$SCRATCH/notices"
    mv -- "$SCRATCH/notices" "$NOTICES_FILE"
    trap - EXIT
    rm -rf -- "$SCRATCH"
    echo "regenerated: $NOTICES_FILE"
    ;;
  check)
    require_tools
    [[ -f "$NOTICES_FILE" ]] || die "committed notices file missing: $NOTICES_FILE"
    load_metadata
    prepare_roots
    collect_expected
    render_root_jsons
    validate_roots
    render_notices "$SCRATCH/notices"
    append_supplemental "$SCRATCH/notices"
    if cmp -s -- "$SCRATCH/notices" "$NOTICES_FILE"; then
      echo "check-third-party-notices: committed THIRD-PARTY-NOTICES is fresh"
    else
      echo "error: THIRD-PARTY-NOTICES is stale; run 'just third-party-notices' and commit the result" >&2
      diff --unified=3 -- "$NOTICES_FILE" "$SCRATCH/notices" | head -n 60 || true
      exit 1
    fi
    ;;
  *)
    echo "usage: $(basename -- "$0") {regenerate|check}" >&2
    exit 2
    ;;
esac
