# Contributing

Discuss changes to public formats, supported platforms, or build security in an
issue first; small fixes can go straight to a pull request. Report
vulnerabilities through [SECURITY.md](SECURITY.md).

## Set up a checkout

Install Git and [rustup](https://rustup.rs/). `rust-toolchain.toml` selects the
Rust version.

```sh
git clone https://github.com/backmatter/texe.git
cd texe
```

Integration tests also need the pinned pqty checkout:

```sh
git clone https://github.com/backmatter/pqty.git ../pqty
pqty_revision="$(cargo xtask pqty revision)"
git -C ../pqty switch --detach "$pqty_revision"
cargo xtask pqty check ../pqty
```

Set `PQTY_REPO` if pqty lives elsewhere.

See [native suite releases](docs/releasing.md) to pin a new pqty release.

## Run the checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings -D missing-docs" cargo doc --workspace --no-deps --locked
node --test tests/*.test.js
```

While you work, run only what you touch: `cargo test --test cli`,
`cargo test --lib <filter>`, or `-p <crate>`. Leave out `--release`: development
and test builds share one incremental profile, and only `--release` builds
everything again. A build for development prints `texe <version>+dev`.

With an empty `TEXE_HOME`, texe downloads its tools and packages again. To skip
that, start from a copy: `cp -a ~/.local/share/texe "$TEXE_HOME"`.

Dependency policy needs `cargo-deny`. Install it with
`cargo install cargo-deny --locked`, then run `cargo deny check`.

CI restores compiled Cargo dependencies and the pinned pqty binaries. Only runs
on `main` save the dependency caches; they start when a lock file, manifest or
the workflow changes, and can be started by hand.
Managed TeX runtimes, package stores, and test projects remain uncached, so
the managed journeys still exercise clean installations.

## Verify builds end to end

```sh
cargo xtask verify contracts   # the three commands against a local registry
cargo xtask verify local       # build papers with a system TeX Live
cargo xtask verify platform    # managed install and build checks per platform
cargo xtask verify hosted      # hosted builds under the Citet worker's sandbox (Linux)
cargo xtask verify             # Rust checks, contracts, and managed build cases
```

Several cases in one command run at the same time, as in CI:
`cargo xtask verify contracts platform hosted`.

- `verify contracts` builds the pinned pqty checkout and tests texe, pqty, and
  pqty-fls against an isolated local package registry. It needs no TeX
  installation and no downloads.
- `verify local` needs system `pdflatex`, `kpsewhich`, and a local
  `texlive.tlpdb`. It covers PDF production, package discovery, frozen
  rebuilds, repeatable output, and recovery from publication failures.
- `verify hosted` runs `TEXE_HOSTED=1` protected fetches and builds (shared
  package trees, the shared format store and Biber runtime) under the same
  Landlock policy as Citet's latex-worker, which grants nothing on `/`. It
  downloads the pinned tools and packages, needs Linux with Landlock V3, and
  is skipped where the kernel cannot enforce it, except in CI, where that fails.
- Plain `cargo xtask verify` reruns the Rust checks, then downloads the pinned
  tools and packages to check pdfLaTeX, LuaLaTeX, bibliographies, indexes, and
  glossaries with empty caches. Install Poppler's `pdffonts` for the font
  checks, plus the `hosted` case on Linux. It does not include the `local` or
  `platform` cases.

Add `--suite-bin /path/to/suite/bin` to named cases to reuse existing
binaries; the directory must hold all three executables. On Linux you can also
run a case with networking disabled, which needs permission to create user and
network namespaces:

```sh
unshare --user --map-root-user --net \
  target/debug/xtask verify contracts --suite-bin /path/to/suite/bin
```

## Test the VS Code integration

```sh
npm ci --prefix tests/vscode --ignore-scripts
TEXE_TEST_MANAGED=1 TEXE_TEST_SUITE=/absolute/path/to/suite npm test --prefix tests/vscode
```

Omit `TEXE_TEST_MANAGED=1` to use system `pdflatex` and `kpsewhich`. The tests
run against a temporary VS Code profile, extension directory, and paper,
covering PDF refresh, diagnostics, failure recovery, SyncTeX, build commands,
and native language formatting. Linux needs a display server or Xvfb. `results.json` lands in the temporary directory the run prints.

The harness downloads the VS Code version pinned in
[`tests/vscode/run.js`](tests/vscode/run.js), installs the latest Citet from
citet.eu and tex-ls from the Marketplace into its isolated extension directory,
and records their actual versions in its results directory. No extension VSIX or
version is pinned in this repository. Use `VSCODE_EXECUTABLE` for a local Electron
executable and `TEX_LS_BINARY` for a local language server when debugging.

## Pull requests

Explain the behavior change and how you tested it. Include regression tests for
bugs and new behavior, and update affected schemas and user documentation. Use a
Conventional Commit title, such as `fix(cli): explain a missing lock`.

The title becomes the changelog entry, so write it for a reader of the release
notes. `feat`, `fix`, and `docs` titles are published; `chore`, `ci`, `build`,
`refactor`, `style`, and `test` are omitted.

The CLI and versioned data formats are public contracts. The Rust library is an
internal API and may change between releases.

## Releases

Releases are cut by hand and stay on 0.1.x while texe has no users:

1. Open a `chore: release vX.Y.Z` pull request that bumps the version in
   `Cargo.toml` and `Cargo.lock` and adds a `CHANGELOG.md` entry from the commit
   titles since the last release.
2. After it is merged, tag the merge commit `vX.Y.Z` and push the tag.
3. The release workflow builds and tests the suite, publishes the crate, and
   creates the GitHub release from the changelog entry.
   Publishing is the same in every project and lives in
   [backmatter/.github](https://github.com/backmatter/.github#releasing).

Contributions are licensed under the [MIT License](LICENSE).
