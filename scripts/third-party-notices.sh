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
# triples. Each root-target is rendered separately by cargo-about as JSON:
# cargo-about evaluates cfg/feature unification against the union of --target
# flags, which leaks target-gated deps (e.g. a Linux-only dep enabled by a
# shared feature) into other targets' inventories. The per-target JSON
# inventories are passed losslessly to scripts/third-party-notices-render.mjs,
# which aggregates them into a deterministic selected-license union
# deduplicated by license text and crate id. cargo tree independently
# computes each root/target normal-dependency closure; each per-target JSON
# must match its closure exactly, every expected crate must have harvested
# license text and no synthesized uses. Supplemental top-level upstream
# COPYRIGHT*/NOTICE* files are appended last.
#
# Eleven locked crates (the iced 0.14 graph and clipboard-win) ship no license
# file in their published packages, so their authoritative repo-root upstream
# texts are vendored verbatim under third-party-licenses/ (see
# third-party-licenses/PROVENANCE.md). about.toml references them through a
# placeholder token; prepare_about_config expands it to an absolute path in
# a scratch copy of the config, so cargo-about reads the vendored files
# directly, offline, under the config's checksum. The expansion fails closed
# before generation: each vendored text's SHA-256 must match its pinned
# checksum, and any vendored crate present in the shipping closure must be
# at its approved locked version - cargo-about clarify entries have no
# version field and would otherwise apply a vendored text silently to an
# unverified newer release. The crate sections referencing the placeholder
# are also cross-checked one-to-one against VENDORED_LICENSE_CRATES
# (scripts/vendored-about-parity.mjs) before generation. Nothing is written
# to the cargo cache. (The
# texts here are upstream files, not this project's own LICENSES/ texts.)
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
PARITY_HELPER="$SCRIPT_DIR/vendored-about-parity.mjs"

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/third-party-notices.XXXXXX")"
cleanup_scratch() {
  rm -rf -- "$SCRATCH"
}
trap cleanup_scratch EXIT
# Abort through EXIT after cleanup so no scratch state survives a signal;
# exit codes are the conventional 128+signal.
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
export CARGO_TARGET_DIR="$SCRATCH/cargo-target"

ROOTS_FILE="$SCRATCH/roots.tsv"
ROOTS_EXPANDED="$SCRATCH/roots-expanded.tsv"
TARGETS_WORK="$SCRATCH/targets-work.tsv"
METADATA="$SCRATCH/metadata.json"
PACKAGES="$SCRATCH/packages.tsv"
WORKSPACE_IDS="$SCRATCH/workspace-ids.json"
EXPECTED_ALL="$SCRATCH/expected-all.txt"
EXPECTED_IDS="$SCRATCH/expected-ids.json"
EXPECTED_IDS_TXT="$SCRATCH/expected-ids.txt"

VENDORED_LICENSES_DIR="$REPO_ROOT/third-party-licenses"
ABOUT_SCRATCH_CONFIG="$SCRATCH/about.toml"
ICED_LICENSE_PATH="$VENDORED_LICENSES_DIR/iced-LICENSE"
ICED_LICENSE_SHA256="fc9086ba4eba4b77e4c603906362742bc3715ffa2c7810c6074fe7780d3a0398"
CLIPBOARD_WIN_LICENSE_PATH="$VENDORED_LICENSES_DIR/clipboard-win-LICENSE"
CLIPBOARD_WIN_LICENSE_SHA256="c9bff75738922193e67fa726fa225535870d2aa1059f91452c411736284ad566"
VENDORED_LICENSE_PLACEHOLDER="__OMNITILER_THIRD_PARTY_LICENSES__"
# Approved (crate, locked version) pairs for the vendored texts, mirroring
# the clarify entries in about.toml. A vendored text is applied only to the
# exact locked version it was verified against; see
# third-party-licenses/PROVENANCE.md.
VENDORED_LICENSE_CRATES=(
  "clipboard-win 5.5.0"
  "iced_core 0.14.0"
  "iced_debug 0.14.0"
  "iced_futures 0.14.0"
  "iced_graphics 0.14.0"
  "iced_program 0.14.0"
  "iced_renderer 0.14.0"
  "iced_runtime 0.14.0"
  "iced_tiny_skia 0.14.1"
  "iced_widget 0.14.2"
  "iced_winit 0.14.1"
)

die() {
  echo "error: $*" >&2
  exit 1
}

require_tools() {
  local tool
  for tool in cargo cargo-about jq node sed; do
    command -v "$tool" >/dev/null 2>&1 || die "required tool '$tool' not found in PATH; refusing"
  done
  [[ -f "$ABOUT_CONFIG" ]] || die "cargo-about config missing: $ABOUT_CONFIG"
  [[ -f "$HELPER" ]] || die "workspace metadata helper missing: $HELPER"
  [[ -f "$RENDERER" ]] || die "notices renderer missing: $RENDERER"
  [[ -f "$PARITY_HELPER" ]] || die "vendored-about parity helper missing: $PARITY_HELPER"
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
  : > "$ROOTS_EXPANDED"
  : > "$TARGETS_WORK"
  local index=0 manifest targets target
  local -a target_list
  while IFS=$'\t' read -r manifest targets; do
    [[ -n "$manifest" && -n "$targets" ]] || die "malformed shipping-root line: $manifest	$targets"
    [[ -f "$manifest" ]] || die "shipping root manifest missing: $manifest"
    IFS=',' read -r -a target_list <<< "$targets"
    [[ "${#target_list[@]}" -gt 0 ]] || die "shipping root has no targets: $manifest"
    for target in "${target_list[@]}"; do
      [[ -n "$target" ]] || die "shipping root has an empty target: $manifest"
      printf '%s\t%s\n' "$manifest" "$target" >> "$ROOTS_EXPANDED"
      printf '%s\t%s\t%s\t%s\t%s\n' \
        "$index" "$manifest" "$target" "$SCRATCH/root-$index-$target.json" "$SCRATCH/expected-$index-$target.txt" \
        >> "$TARGETS_WORK"
    done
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
  local index manifest target json expected line pkg path name version tree_out
  while IFS=$'\t' read -r index manifest target json expected; do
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
      printf '%s %s\n' "$name" "$version"
    done < "$tree_out" | sort -u > "$expected"
    cat -- "$expected" >> "$EXPECTED_ALL"
  done < "$TARGETS_WORK"
  sort -u -o "$EXPECTED_ALL" "$EXPECTED_ALL"
  [[ -s "$EXPECTED_ALL" ]] || die "expected third-party union is empty; refusing"
  build_expected_ids
}

verify_vendored_license_file() {
  local file="$1" expected="$2" label="$3" actual
  [[ -f "$file" && ! -L "$file" ]] \
    || die "vendored license text missing for $label: $file; refusing"
  actual="$(node -e 'const c=require("crypto"),f=require("fs");process.stdout.write(c.createHash("sha256").update(f.readFileSync(process.argv[1])).digest("hex"))' "$file")" \
    || die "could not hash vendored license text for $label: $file; refusing"
  [[ "$actual" == "$expected" ]] \
    || die "vendored license text checksum mismatch for $label ($file): expected sha256 $expected, got $actual; refusing"
}

check_vendored_license_versions() {
  # A vendored text applies only to the exact locked version it was verified
  # against. cargo-about clarify entries carry no version field, so gate on
  # the shipping closure computed from the loaded metadata (EXPECTED_ALL):
  # any vendored crate present there at a different version fails closed.
  # A crate absent from the closure has nothing applied to it.
  local entry name approved version
  for entry in "${VENDORED_LICENSE_CRATES[@]}"; do
    name="${entry% *}"
    approved="${entry##* }"
    while IFS= read -r version; do
      [[ -n "$version" ]] || continue
      [[ "$version" == "$approved" ]] \
        || die "vendored license text for $name is approved only for locked version $approved, but the shipping closure locks $version; refusing to apply it to an unverified release (see $VENDORED_LICENSES_DIR/PROVENANCE.md)"
    done < <(awk -v n="$name" '$1 == n { print $2 }' "$EXPECTED_ALL")
  done
}

prepare_about_config() {
  # Parity gate: the [crate.clarify] sections referencing the placeholder
  # must match VENDORED_LICENSE_CRATES one-to-one (missing, extra and
  # duplicate sections all fail), so neither list can drift from the other.
  printf '%s\n' "${VENDORED_LICENSE_CRATES[@]}" > "$SCRATCH/vendored-crates.txt" \
    || die "could not stage vendored crate list for parity check; refusing"
  node "$PARITY_HELPER" "$ABOUT_CONFIG" "$SCRATCH/vendored-crates.txt" "$VENDORED_LICENSE_PLACEHOLDER" \
    || die "about.toml vendored-license sections do not match VENDORED_LICENSE_CRATES; refusing"
  # Explicit checksum gate: on a checksum mismatch cargo-about only warns
  # and falls back to synthesized text, so verify the vendored files here
  # and fail closed before any generation.
  verify_vendored_license_file "$ICED_LICENSE_PATH" "$ICED_LICENSE_SHA256" "iced 0.14"
  verify_vendored_license_file "$CLIPBOARD_WIN_LICENSE_PATH" "$CLIPBOARD_WIN_LICENSE_SHA256" "clipboard-win 5.5.0"
  check_vendored_license_versions
  # Expand the vendored-licenses placeholder to the absolute vendored
  # directory in a scratch copy of the config. The replacement is the
  # JSON-stringified path content, which is also a valid TOML basic-string
  # content, so paths with quotes or backslashes stay correctly quoted.
  node -e '
    const fs = require("fs");
    const [input, output, placeholder, replacement] = process.argv.slice(1);
    const text = fs.readFileSync(input, "utf8");
    const parts = text.split(placeholder);
    if (parts.length < 2) {
      console.error(`error: placeholder ${placeholder} not found in ${input}; refusing`);
      process.exit(1);
    }
    fs.writeFileSync(output, parts.join(JSON.stringify(replacement).slice(1, -1)));
  ' "$ABOUT_CONFIG" "$ABOUT_SCRATCH_CONFIG" "$VENDORED_LICENSE_PLACEHOLDER" "$VENDORED_LICENSES_DIR" \
    || die "could not expand vendored license placeholder in scratch cargo-about config; refusing"
}

render_root_jsons() {
  # One cargo-about JSON per root-target, passed losslessly to the renderer,
  # which owns the (license id, name, text) merge. Merging here by license id
  # alone would collapse distinct texts sharing an SPDX id and misattribute
  # their crates, so no inventory is combined in this script.
  local index manifest target json expected_target err
  while IFS=$'\t' read -r index manifest target json expected_target; do
    err="$SCRATCH/about-$index-$target.err"
    if ! cargo about generate \
      --manifest-path "$manifest" \
      --frozen \
      -c "$ABOUT_SCRATCH_CONFIG" \
      --format json \
      --target "$target" \
      > "$json" 2> "$err"; then
      cat -- "$err" >&2
      die "cargo about generate (json) failed for $manifest $target; refusing"
    fi
    [[ -s "$json" ]] || die "cargo about generate produced no JSON for $manifest $target; refusing"
  done < "$TARGETS_WORK"
}

package_dir() {
  local name="$1" version="$2"
  awk -F '\t' -v n="$name" -v v="$version" \
    '$2 == n && $3 == v && $5 == 0 { print $4; exit }' "$PACKAGES"
}

check_completeness() {
  local json="$1" expected="$2" manifest="$3" index="$4" target="$5"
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
    die "normal-dependency closure mismatch for $manifest $target; refusing"
  fi
  echo "closure: $manifest $target ($(wc -l < "$expected") third-party name@version entries)"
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
  local index manifest target json expected_target
  while IFS=$'\t' read -r index manifest target json expected_target; do
    check_completeness "$json" "$expected_target" "$manifest" "$index-$target" "$target"
    check_harvested "$json" "$expected_target" "$index-$target"
  done < "$TARGETS_WORK"
}

render_notices() {
  local out="$1"
  local -a json_files=()
  local index manifest target json expected_target
  while IFS=$'\t' read -r index manifest target json expected_target; do
    json_files+=("$json")
  done < "$TARGETS_WORK"

  node "$RENDERER" \
    --metadata "$METADATA" \
    --roots "$ROOTS_EXPANDED" \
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

# Canonicalise CRLF to LF in the fully assembled scratch file, in place.
# Upstream licence files may ship CRLF endings; the committed notices are
# stored LF-only, so generation must emit LF-only for the byte-exact
# freshness comparison to hold on a checkout. Only a CR at end of line is
# removed; a lone CR elsewhere passes through. The assembled file always
# ends with the LF-terminated footer, so sed output keeps the trailing LF.
canonicalize_line_endings() {
  local file="$1"
  local tmp="$SCRATCH/notices-canonical"
  sed $'s/\r$//' < "$file" > "$tmp" || die "could not canonicalise line endings; refusing"
  mv -- "$tmp" "$file"
}

cmd="${1:-}"
case "$cmd" in
  regenerate)
    require_tools
    fetch_sources
    load_metadata
    prepare_roots
    collect_expected
    prepare_about_config
    render_root_jsons
    validate_roots
    render_notices "$SCRATCH/notices"
    append_supplemental "$SCRATCH/notices"
    canonicalize_line_endings "$SCRATCH/notices"
    mv -- "$SCRATCH/notices" "$NOTICES_FILE"
    echo "regenerated: $NOTICES_FILE"
    # EXIT trap performs the single scratch cleanup on exit.
    ;;
  check)
    require_tools
    [[ -f "$NOTICES_FILE" ]] || die "committed notices file missing: $NOTICES_FILE"
    load_metadata
    prepare_roots
    collect_expected
    prepare_about_config
    render_root_jsons
    validate_roots
    render_notices "$SCRATCH/notices"
    append_supplemental "$SCRATCH/notices"
    canonicalize_line_endings "$SCRATCH/notices"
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
