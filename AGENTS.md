# Agent notes

See [CONTRIBUTING.md](CONTRIBUTING.md) for the full checks. While iterating,
keep builds and test runs short:

- Run only the tests you touch: `cargo test --test <name>` (`cli`,
  `compiler_sandbox`, `installer`, `json_schemas`), `cargo test --lib <filter>`,
  or `-p <crate>` for one workspace member. Save `cargo test --workspace` for
  the final check.
- Do not pass `--release` unless the release binary itself is under test. Dev
  and test builds share one profile and stay incremental; release builds
  recompile everything. Dev builds print `texe <version>+dev`; only release
  builds (or `TEXE_BUILD_REVISION=<sha>`) embed the Git revision.
- When a test or manual run needs a custom `HOME` or `TEXE_HOME`, copy a warmed
  managed TeX tree and package cache into it (`cp -a ~/.local/share/texe
  "$TEXE_HOME"`, which includes `pqty/store`) instead of downloading again,
  unless the cold install path is what you are testing.
- Run anything that takes over a minute in the background and wait for its
  completion notification; do not poll it with `sleep` or `until` loops.
- Stop every background job you started (builds, watchers, servers) before you
  finish.
