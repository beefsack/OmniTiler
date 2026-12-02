# Repository and recipe baggage

## Scope and acceptance

Remove generated KPackage outputs from version control and discard only demonstrably generated or empty root build directories. Keep the KPackage build and output path. Limit native-effect inputs to compiled sources, test inputs and first-party licenses; stop passing the obsolete Cargo vendor setting and installing the Rust notice union into effect-only outputs. Preserve the union in release source archives and Rust-bearing packages. Replace the Debian placeholder identity without publishing a personal email.

## Implementation and verification

Land the build-source, distro recipe, documentation and artifact cleanup together. Verify the native effect and shared settings fileset with their Nix checks, the module-boundary and portable checks, and the Debian recipe and source-archive checks for notice delivery. Record the packaging identity separately as tentative.

## Evidence

- No build or release consumer read the committed KPackage pair; the generator still writes to the ignored `dist/` directory. The root CMake directory held only generated CMake/CTest files; root `tests/` was empty. The removals of the two local directories are not represented in Git.
- Native CMake has no Cargo linkage. The shared effect/settings fileset retains native sources, script metadata, Stage 5 test fixtures, and first-party licenses. The effect-only recipes no longer copy the Rust union; core installs and the release tarball requirement are unchanged.
- `just check-portable`, `scripts/debian-packaging.test.sh` (32 checks), and `scripts/build-source-archive.test.sh` passed in the development shell. The independent `just check-third-party-notices` freshness gate failed to harvest license text for `ryu 1.0.23`; the generator, inputs, and committed notice were unchanged. The backlog already tracks expanding and verifying notice generation.
- `nix build --no-link` passed the x86_64 Linux `native-effect-tests` (38 tests), `native-settings-tests` (27 tests), and `module-boundary` checks.
