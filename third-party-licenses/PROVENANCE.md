# Vendored upstream licence texts: provenance

Exactly two upstream licence texts are vendored in this directory, verbatim,
and applied by `cargo-about` clarify entries in `about.toml` to exactly
eleven locked crates. These crates ship no licence file in their published
packages, so without this the notices check would either use the network
(cargo-about `git` clarifications re-fetch on every run) or fall back to
synthesized licence text, which `scripts/third-party-notices.sh` rejects.
The vendored files are read directly by cargo-about from a scratch config
(see "How the gate works" below); nothing is written to the cargo cache and
the notices check never uses the network for these texts.

This directory holds third-party upstream texts only. It is deliberately not
`LICENSES/`, which holds this project's own licence texts.

## Vendored files

| File | Licence | SHA-256 of file |
| --- | --- | --- |
| `iced-LICENSE` | MIT | `fc9086ba4eba4b77e4c603906362742bc3715ffa2c7810c6074fe7780d3a0398` |
| `clipboard-win-LICENSE` | BSL-1.0 | `c9bff75738922193e67fa726fa225535870d2aa1059f91452c411736284ad566` |

Both files end with a trailing newline, as fetched upstream.

## Crates covered

One row per crate. "Pinned revision" is the `git.sha1` in the published
package's `.cargo_vcs_info.json` (the commit the crate was published from);
"upstream URL" is the raw repo-root `LICENSE` file at that revision, where
the vendored text was taken from. "Lock checksum" is the crates.io package
checksum from `Cargo.lock` for the locked version.

| Crate | Locked version | Licence | Pinned revision (`.cargo_vcs_info.json`) | `path_in_vcs` | Upstream repo | Upstream `LICENSE` URL at pinned revision | Lock checksum |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `iced_core` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `core` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `91ab1937d699403e7e69252ae743a902bcee9f4ab2052cc4c9a46fcf34729d85` |
| `iced_debug` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `debug` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `25035ab0215a620e53f4103e36fc4e59a1fb2817e4bfc38a30ad27b4202ea0be` |
| `iced_futures` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `futures` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `8c0c85ccad42dfbec7293c36c018af0ea0dbcc52d137a4a9a0b0f6822a3fdf0a` |
| `iced_graphics` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `graphics` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `234ca1c2cec4155055f68fa5fad1b5242c496ac8238d80a259bca382fb44a102` |
| `iced_program` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `program` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `6dfafec2947cda688d8eb00dac337ba11aa60f9ef6335aed343e189d26e4a673` |
| `iced_renderer` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `renderer` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `250cc0802408e8c077986ec56c7d07c65f423ee658a4b9fd795a1f2aae5dac05` |
| `iced_runtime` | 0.14.0 | MIT | `3997291f318a8bc06fa522f5579836fb3feb94df` | `runtime` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/3997291f318a8bc06fa522f5579836fb3feb94df/LICENSE | `d1889b819ce4c06674183242e336c8d49465665441396914dc07cc86f44fa8d4` |
| `iced_widget` | 0.14.2 | MIT | `54abf81d13fec06d4d9ac754b03ce2c3313e8a1f` | `widget` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/54abf81d13fec06d4d9ac754b03ce2c3313e8a1f/LICENSE | `b1596afa0d3109c2618e8bc12bae6c11d3064df8f95c42dfce570397dbe957ab` |
| `iced_winit` | 0.14.1 | MIT | `38237dd294da3256c2ac4d3f8288fc73956c91e0` | `winit` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/38237dd294da3256c2ac4d3f8288fc73956c91e0/LICENSE | `7589888c8e951899cc688247a69933bb7a0511f0b4b2e122ac3fcd5dacb37f72` |
| `iced_tiny_skia` | 0.14.1 | MIT | `0ecf60664df7b8ac7d7aef5f7279d5323027f693` (see exception below) | `tiny_skia` | https://github.com/iced-rs/iced | https://raw.githubusercontent.com/iced-rs/iced/38237dd294da3256c2ac4d3f8288fc73956c91e0/LICENSE (override revision, see below) | `c267596d742714b1853cc10c3983a367762816fc4836bd3b79f76ce76787d6f8` |
| `clipboard-win` | 5.5.0 | BSL-1.0 | `a71229f8eab05000491982a0e6b4b3e66b3e0c6c` | (repo root) | https://github.com/DoumanAsh/clipboard-win | https://raw.githubusercontent.com/DoumanAsh/clipboard-win/a71229f8eab05000491982a0e6b4b3e66b3e0c6c/LICENSE | `9b76efc7832e7f5d7c01ab24ca5cd8041a47dd58e2f6054bfb53a815a2b4bf6f` |

The vendored `iced-LICENSE` text is byte-identical (`fc9086ba...a0398`) at
every reachable pinned revision above: the seven 0.14.0 crates share
`3997291f...` (also tag `0.14.0` upstream), `iced_widget` at `54abf81d...`,
and `iced_winit` at `38237dd2...`. One copy therefore serves all ten iced
crates. The `iced` 0.14.0 facade crate in the same lock graph does ship this
same file in its package, with the same checksum, corroborating the text.

### `iced_tiny_skia` exception

Its `.cargo_vcs_info.json` revision `0ecf60664df7b8ac7d7aef5f7279d5323027f693`
is not present in `iced-rs/iced` (the GitHub API returns 422 and the raw URL
404; no `0.14.1` tag exists upstream) - it is a dangling publish commit that
was never pushed. The vendored text was instead taken at the `iced_winit`
0.14.1 revision `38237dd294da3256c2ac4d3f8288fc73956c91e0`, where the
upstream workspace version is 0.14.1. That revision is verified
authoritative for the exact published crate: the packaged `src/` tree and
`Cargo.toml.orig` of `iced_tiny_skia 0.14.1` are byte-identical to upstream
`tiny_skia/` at `38237dd2...` (diffed against the codeload tarball of that
commit). The `LICENSE` file there hashes to the same `fc9086ba...a0398`.

### `clipboard-win` note

Upstream `LICENSE` at the pinned revision is byte-identical to the canonical
BSL-1.0 text and names no copyright holder; the package contains no
copyright string either. It is vendored as-is: `clipboard-win` already has a
scoped per-crate `BSL-1.0` acceptance in `about.toml` (mirroring the scoped
exceptions in `deny.toml`), and this change adds no new licence acceptance.

## How the gate works

`scripts/third-party-notices.sh` (`prepare_about_config`, run after the
shipping closure is computed from `cargo metadata`, before any cargo-about
generation):

1. Hashes each vendored file (SHA-256, via the already-required `node`) and
   fails closed on any mismatch with the pinned checksum. This explicit
   check matters because cargo-about itself only warns on a clarify
   checksum mismatch and falls back to synthesized text; the script must
   not depend on that fallback being caught later.
2. Fails closed if any crate above, when present in the shipping closure,
   is locked at a version other than the approved one in the table. Version
   0.9.0 cargo-about clarify entries have no version field (checked in
   `licenses/config.rs`: only `license`, `override-git-commit`, `files`,
   `git`), so without this gate a vendored text would silently apply to a
   newer, unverified release. A crate absent from the closure has nothing
   applied to it; crates elsewhere in the lockfile but outside the shipping
   closure are not gated, because no vendored text is applied to them.
3. Expands the `about.toml` placeholder to the absolute path of this
   directory in a scratch copy of the config under the script's existing
   `SCRATCH` (`$TMPDIR/third-party-notices.XXXXXX/about.toml`), using
   `JSON.stringify` quoting, which is valid TOML basic-string content, so
   checkout paths containing quotes or backslashes stay correctly quoted.
   The committed `about.toml` stays relocatable. cargo-about then reads the
   vendored files at those absolute paths (`Path::join` with an absolute
   path discards the crate root), still verifying each entry's `checksum`
   in `about.toml`.

No network access and no writes to the cargo cache happen at any point in
this mechanism; the only writes are the scratch config (and the script's
existing scratch outputs).

## Updating when the lock moves

If `Cargo.lock` moves any of these crates to a new version, step 2 refuses
to run. To approve a new version: fetch the repo-root `LICENSE` at the new
package's pinned `.cargo_vcs_info.json` revision, confirm it is the
authoritative text for that exact published version, update the vendored
file(s), and update the text SHA-256 in `about.toml`, the pinned checksums
and approved-version list in `scripts/third-party-notices.sh`, and this
record together. Never widen this to a version whose pinned upstream text
has not been checked.
