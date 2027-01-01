# Changelog

All notable changes to this project are documented in this file. Each release
entry is written from the Conventional Commit subjects when the release is cut.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.22](https://github.com/backmatter/texe/compare/v0.1.21...v0.1.22) - 2027-01-01

### Added
- Run on Macs with an Intel processor, and install on Windows 11 on ARM, which runs the programs for Intel and AMD
- Sign the Mac app and have it checked by Apple, so macOS opens it without a warning

### Fixed
- Start on Macs without Homebrew. texe used its liblzma before
- Start on new Windows computers, which do not have the C runtime of Microsoft
- Let the Mac app run Shipout, which macOS refused to an app that is signed

## [0.1.21](https://github.com/backmatter/texe/compare/v0.1.20...v0.1.21) - 2026-12-31

### Changed
- Take every package, font and BibTeX style from one package set, which pqty makes of TeX Live 2026-12-18. Shipout had a selection of its own before, and texe looked for the rest on another server. A first build with a bibliography style no longer asks a package host
- Ship Shipout 0.1.8 and pqty 0.1.15. pdfLaTeX, XeLaTeX and LuaLaTeX use the same TeX Live date. A paper that is built with `--frozen` needs one normal `texe build` before
- Build again much faster: a small paper takes about 75 ms instead of 500 ms on a busy computer. A build after an edit no longer waits for the disk, and stored files are only checked until they are on it. `texe doctor --verify-toolchain` still checks all of them
- Load half as much for a first build, and load its files at the same time

### Fixed
- Say that a package could not be looked up, instead of remembering that nobody has it
- Say clearly that Shipout has no packages of another date when `channel` asks for one

## [0.1.20](https://github.com/backmatter/texe/compare/v0.1.19...v0.1.20) - 2026-12-30

### Added
- Make the bibliographies of biblatex with Shipout, for its own papers and for those of pdfLaTeX, XeLaTeX and LuaLaTeX. The first one needs no download of 26 MB any more, and a changed bibliography no longer costs a second of Biber
- Build Shipout papers with biblatex under `--protected` on macOS and Windows too

### Changed
- Ship Shipout 0.1.7, which makes the bibliographies of biblatex itself
- Show a mistake in a database of biblatex as a warning with its file and line, and still make the PDF
- Unpack the runtimes of TeX Live again once, because they no longer bring Biber. A paper that is built with `--frozen` needs one normal `texe build` before

### Removed
- Biber, with its download, its shared runtime and its rules in the sandbox. `texe clean` removes what older versions have left
- The setting `bibliography.biber`: another program there is an error that says to remove it. `biber.conf`, databases from the network, name patterns for databases and BibLaTeXML are not supported, and a warning says so

### Fixed
- Repair the record of a published PDF if `.texe/published.json` was lost, so jumps between the source and the PDF work again
- See on Windows that a file was replaced by one with the same size and time

## [0.1.19](https://github.com/backmatter/texe/compare/v0.1.18...v0.1.19) - 2026-12-30

This release also brings everything of 0.1.18, which was never published.

### Added
- Build many papers with one `texe serve`, for editors and apps. Each build is a line of JSON, and what two builds have in common stays in memory: an edit of a long paper takes about 25 ms
- Say which text each word of the PDF is from, if an editor asks for it. The map takes the place of SyncTeX, which only knows lines
- Name a folder with files of Shipout in `TEXE_SHIPOUT_FILES`, so an app can bring them along and its first builds need no network

### Changed
- Ship Shipout 0.1.6, which explains a mistake by what the engine itself has read
- Bring the compiled engine along and look in TeX Live's database only for what Shipout lacks. The first build on a new computer takes seconds instead of half a minute
- Publish the slides of `--presentation` in `.texe/published`, together with the PDF that they belong to
- Ship pqty 0.1.14

### Fixed
- Blame a sign or a command in the text of a footnote, a heading, a caption or a title only if it is surely wrong by itself, and never a key, a name in an option or a drawing, code, a definition or a formula beside it
- Show the line, and offer no fix, when neither the log nor the source proves which place is wrong
- Name the line of a mistake in text over several lines, in the title and in a macro of the paper
- Find errors behind a full line of the log, and read accents, times and options in it
- Build a paper offline after a file of its own was added
- Do not wait for a slow disk to write what the next build can make again
- Leave the files and diagnostics of the last build when a build is stopped
- Repeat the warnings of a paper when an editor builds it again without a change

## [0.1.18](https://github.com/backmatter/texe/compare/v0.1.17...v0.1.18) - 2026-12-29

### Added
- Name the mistakes that pdfLaTeX, XeLaTeX and LuaLaTeX report with the codes and words of Shipout, such as open formulas, braces and environments, and tables with too many columns. Without a proof in the source, the message stays general
- Write the state of a build and the folder of its paths into `.texe/build/output/<entry>.diagnostics.json`, so an editor can show what a build outside of it found

### Changed
- Ship Shipout 0.1.5, which looks for the mistake itself and reads on after it, so one build shows all the real mistakes

### Fixed
- Open the PDF beside the text again with Citet 0.1.11, which renamed its settings
- Do not blame verbatim parts, code, addresses or skipped text for a mistake

## [0.1.17](https://github.com/backmatter/texe/compare/v0.1.16...v0.1.17) - 2026-12-28

### Changed
- **Breaking:** build with Shipout inside of texe. It is the engine of every paper that names no other one, needs neither a TeX installation nor a program of its own, and builds protected on Linux, macOS and Windows. Papers that need shell escape or Lua name `pdflatex` or `lualatex` as their engine
- `texe watch` keeps what it built and only builds again what an edit changes
- Download the parts of the packages and fonts that a paper uses instead of whole ones
- Lock Shipout once for all platforms. The next build without `--frozen` writes a lock with the native Shipout anew
- Ship pqty 0.1.13

### Fixed
- Refuse a package manager or trace adapter of the paper's own in a protected build, which ran outside of the sandbox
- Tell Biber where the bibliography is, instead of leaving it to a `kpsewhich` that is only there with a TeX installation

### Removed
- The native Shipout with its download, its sandbox and its storage

## [0.1.16](https://github.com/backmatter/texe/compare/v0.1.15...v0.1.16) - 2026-12-27

### Fixed
- Lead from the PDF to the paper with SyncTeX, not to a generated copy
- Start a XeLaTeX paper with the packages of its own format, and offer fonts in `~/.fonts` to LuaLaTeX
- Find the package of a file that plain `\input` misses
- Use a new format even when it cannot be shared, and do not read every `.ldf` file as a Babel language
- Accept a bibliography file or folder that is a link
- Fail when the report of the native engine cannot be read
- Keep reading a log with bytes that are not UTF-8, and do not take a dash in a BibTeX excerpt for an error
- Suggest siunitx for an undefined `\qty`
- Keep watching a changed `texe.lock` or `texe.toml` with the native engine
- Download a damaged cached archive again, and let a slow download take longer than a minute
- Verify a runtime that another process installed first
- Ignore commented-out LaTeX when managed citations are added
- Reject a compiler time limit that is not a number
- `texe init` accepts a title or author that starts with a hyphen and, on Windows, a paper in a subfolder, and says that VS Code opens only when it does
- `texe adopt` looks for the tools that a build with an installed TeX uses
- Restore an explicit null in the VS Code settings when texe drops a setting
- Give advice that fits a file with invalid JSON
- Keep the download progress on screen
- The desktop apps find the engine of a paper that is opened and, on Windows, open a paper in a subfolder

### Changed
- Ship pqty 0.1.12, which finds more packages and names files with a dot, capitals or a bare `\input` correctly

## [0.1.15](https://github.com/backmatter/texe/compare/v0.1.14...v0.1.15) - 2026-12-26

### Fixed
- Say that a document has no pages with LuaLaTeX too, instead of that LuaLaTeX produced no PDF

## [0.1.14](https://github.com/backmatter/texe/compare/v0.1.13...v0.1.14) - 2026-12-26

### Added
- Say for each error and warning what is wrong, show the exact place in the source, and say what to do ([#70](https://github.com/backmatter/texe/pull/70))
- Leave `<name>.diagnostics.json` beside the log of every build, also of a failed one, for editors and other programs
- Warn about a missing file of `\include`

### Changed
- `--json` has a list `diagnostics` instead of `warnings`, also in the error of a failed build. `error.diagnostic` stays for now and goes away later
- A frozen build that needs files outside its lock fails with the reason `lock-incomplete`

## [0.1.13](https://github.com/backmatter/texe/compare/v0.1.12...v0.1.13) - 2026-12-26

### Fixed
- Keep builds alive when another program on the computer exits while the memory of a build is measured

## [0.1.12](https://github.com/backmatter/texe/compare/v0.1.11...v0.1.12) - 2026-12-26

### Fixed
- Build in folders whose names have a comma, semicolon, colon, tilde, percent sign, dollar sign or brace

## [0.1.11](https://github.com/backmatter/texe/compare/v0.1.9...v0.1.11) - 2026-12-25

Version 0.1.10 was tagged but never published. Its changes are listed here.

### Added
- Use packages from the pqty registry ([#61](https://github.com/backmatter/texe/pull/61))
- Do less work on rebuilds ([#60](https://github.com/backmatter/texe/pull/60))

### Fixed
- Keep XeLaTeX builds alive when xdvipdfmx exits under the output monitor ([#59](https://github.com/backmatter/texe/pull/59))
- Install Citet from citet.eu instead of the VS Code Marketplace ([#58](https://github.com/backmatter/texe/pull/58))
- Wait for slow package hosts, lock LuaLaTeX math fonts and report package errors precisely ([#56](https://github.com/backmatter/texe/pull/56))
- Lock the hyphenation patterns and font definitions a document selects ([#55](https://github.com/backmatter/texe/pull/55))
- Write a tree's ls-R relative to the tree, not the filesystem root ([#53](https://github.com/backmatter/texe/pull/53))
- Embed the base 14 fonts as TeX Live's updmap does ([#49](https://github.com/backmatter/texe/pull/49))

### Performance
- Install packages without syncing every file ([#63](https://github.com/backmatter/texe/pull/63))
- Share each hosted package environment instead of copying it per Paper ([#52](https://github.com/backmatter/texe/pull/52))
- Reuse the Biber runtime and formats, stop reruns caused by citation order ([#51](https://github.com/backmatter/texe/pull/51))

## [0.1.9](https://github.com/backmatter/texe/compare/v0.1.8...v0.1.9) - 2026-11-05

### Added
- Support hosted builds from authoritative Paper locks ([#43](https://github.com/backmatter/texe/pull/43))
- Add portable target locks and verified package fetching

### Fixed
- Prevent Type 1 faces shadowing Unicode native fonts ([#45](https://github.com/backmatter/texe/pull/45))
- Discover missing resources and generate locked language formats ([#46](https://github.com/backmatter/texe/pull/46))
- Keep verification writes outside runtime payloads ([#44](https://github.com/backmatter/texe/pull/44))

### Other
- [**breaking**] Remove the Tectonic engine ([#40](https://github.com/backmatter/texe/pull/40))

## [0.1.8](https://github.com/backmatter/texe/compare/v0.1.7...v0.1.8) - 2026-11-04

### Fixed
- Pin pqty v0.1.4 ([#39](https://github.com/backmatter/texe/pull/39))

## [0.1.7](https://github.com/backmatter/texe/compare/v0.1.6...v0.1.7) - 2026-10-28

### Added
- Ship portable native builds and independent editor updates ([#28](https://github.com/backmatter/texe/pull/28))

### Fixed
- Update pqty suite to v0.1.2 ([#30](https://github.com/backmatter/texe/pull/30))

## [0.1.6](https://github.com/backmatter/texe/compare/v0.1.5...v0.1.6) - 2026-09-15

### Added
- *(editor)* Integrate tex-ls alongside LaTeX Workshop ([#26](https://github.com/backmatter/texe/pull/26))

## [0.1.5](https://github.com/backmatter/texe/compare/v0.1.4...v0.1.5) - 2026-09-10

### Fixed
- Simplify installation across supported platforms ([#21](https://github.com/backmatter/texe/pull/21))

## [0.1.4](https://github.com/backmatter/texe/compare/v0.1.3...v0.1.4) - 2026-09-10

### Added

- Optional macOS and Windows apps for creating and opening papers, installing
  VS Code, and building PDFs. Each new paper gets its own project folder.

### Fixed

- Finish Windows setup when texe exits, even if VS Code remains open.
- Normalize accented titles and authors before writing LaTeX source.
- Keep background tool launches from opening console windows on Windows.

### Documentation

- Keep the CLI as the preferred installation and writing workflow.
- Document desktop installation and signing status. The Windows installer is
  unsigned; the Mac app is ad-hoc signed and is not notarized.

## [0.1.3](https://github.com/backmatter/texe/compare/v0.1.2...v0.1.3) - 2026-09-08

### Added

- Adopt existing papers with a read-only compatibility preflight and a guided
  VS Code setup path.
- Merge and preview JSONC editor settings, track ownership, and undo texe's
  changes while preserving later user edits.
- VS Code build-on-save, tasks, executable selection, setup checks, clickable
  diagnostics, error toasts, retained-PDF badges, and optional F5/F6 shortcuts.
- Real VS Code and LaTeX Workshop tests for rendered PDF refresh, source errors,
  recovery, SyncTeX and manifest changes.

- `cargo xtask verify contracts` checks real command-suite binaries against
  isolated local fixtures without downloading TeX or packages.

- `texe watch --debounce-ms` configures the quiet period before rebuilding
  (default: 250 ms). Continuous changes postpone the build until inputs settle.

### Fixed

- Publish absolute SyncTeX input paths with corrected byte anchors so Windows
  source/PDF navigation works independently of the editor's working directory.
- Recognize actual package declarations during adoption, follow literal local
  includes, choose LuaLaTeX for Unicode packages without an engine hint, and
  provide readable compatibility checks and direct editor-conflict review.
- Open the editor after a failed first build and hand its diagnostic to Problems.
- Route LaTeX Workshop builds through the companion queue, replace stale errors,
  link warnings to build logs, and rebuild externally changed figures/data.
- Preserve saves made during terminal builds and display browser build/failure
  and disconnected states.
- Add an optional reversible writing layout, first-use guide, representative
  adoption paper, and managed editor verification on all three platforms.

- Allow editor builds to download missing TeX tools and packages by default;
  offline texe builds remain available through `texe.allowDownloads = false`.
- Distinguish cancelled editor builds from failures, suppress stale queued-build
  success/error notices, and show live phase/elapsed status with click-to-cancel.
- Reuse inspected editor context with manifest, executable and workspace
  invalidation; report full build duration including preparation.
- Query system TeX directories in one Kpathsea invocation per build.
- Preserve dynamically discovered package files across lock refreshes so warm
  edits avoid repeated package convergence and TeX discovery passes.
- Preserve dotted job names in artifact lookup, glossary outputs, editor opening
  and the browser viewer.
- Keep wrapped fatal summaries from hiding the useful source error in long paths.
- Refresh editor paths after manifest edits and balance the paper's editor panes.

- Publish the project lock, SyncTeX, and PDF with rollback on write failures;
  stale SyncTeX is removed, and derived-cache failures no longer fail a
  completed build.
- Read release-suite revisions through the validated TOML parser instead of
  an over-escaped shell expression in CI and release workflows.

- Watch mode excludes the published PDF and SyncTeX files by exact name while
  continuing to track similarly named input archives.

## [0.1.2](https://github.com/backmatter/texe/compare/v0.1.1...v0.1.2) - 2026-07-30

### Fixed

- reuse stable auxiliary outputs ([#12](https://github.com/backmatter/texe/pull/12))
- preserve auxiliary pass budget ([#11](https://github.com/backmatter/texe/pull/11))
- restore VS Code paper layouts ([#13](https://github.com/backmatter/texe/pull/13))
- estimate whole build duration ([#10](https://github.com/backmatter/texe/pull/10))
- focus fatal engine errors ([#9](https://github.com/backmatter/texe/pull/9))
- preserve runtime lock requirements ([#8](https://github.com/backmatter/texe/pull/8))

## [0.1.1] - 2026-07-29

### Fixed

- Support the system Bash version when downloading and installing the command
  suite on macOS.

## [0.1.0] - 2026-07-28

### Added

- Create new papers through guided or non-interactive setup, with basic and
  empty starter documents.
- Build managed pdfLaTeX and LuaLaTeX projects on Linux x86-64, Windows
  x86-64, and macOS Apple Silicon.
- Resolve exact TeX Live packages through the pinned pqty 0.1.0 command suite.
- Run BibTeX, Biber, MakeIndex, glossaries, convergence passes, and SyncTeX
  publication when the document requires them.
- Reproduce committed `texe.lock` environments from empty caches with
  `--frozen`, and forbid network use with `--offline`.
- Watch source files, serve the loopback-only PDF.js viewer, and configure an
  optional project-local VS Code workflow.
- Inspect and clean derived project and shared storage without deleting paper
  sources, locks, or published PDFs.
- Provide closed v1 JSON Schemas for project, lock, command-result, error, and
  watch-event protocols.
- Publish compatible `texe`, `pqty`, and `pqty-fls` binaries as portable
  archives, a Debian package, and generated Homebrew and WinGet metadata.

[0.1.1]: https://github.com/backmatter/texe/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/backmatter/texe/releases/tag/v0.1.0
