# Project configuration

Most users do not need to edit configuration for their first paper. The guided
setup creates `texe.toml` in the project folder with safe defaults.

The smallest manifest is:

```toml
schema = "texe.project/v1"

[project]
entry = "main.tex"
```

Paths use forward slashes, are relative to the project, and cannot escape it.
Unknown fields are rejected, so a misspelled setting fails instead of silently
changing the build.

This guide covers the settings projects actually tend to change. The
[project schema](../schemas/texe.project.schema.json) is the complete
reference.

## Engines

Without another choice, a paper is built with Shipout. It is a part of texe: one
WebAssembly module, the same on every platform, without a TeX installation. It
reads what pdfLaTeX and XeLaTeX read, also `fontspec` and `unicode-math`, makes
bibliographies and indexes itself, and brings most packages and fonts of TeX
Live. texe downloads the module once, about 7 MB, and then the parts of the
packages that a paper uses.

| Engine | For |
| --- | --- |
| `shipout` | Almost every paper. |
| `pdflatex`, `xelatex` | Papers that run other programs with shell escape, for example for `minted` or EPS figures. |
| `lualatex` | Papers with Lua code. |

Shipout reads the document like XeLaTeX if it loads a package for Unicode fonts,
and like pdfLaTeX otherwise. `engine_mode` decides it instead:

```toml
[toolchain]
engine = "shipout"
engine_mode = "unicode" # or "pdftex"
```

Shipout has no access to the computer, only to the files that texe gives it: those
of the project, and in a build without `--protected` also others that the paper
names, such as `../library.bib`. It does not see installed fonts. Name a font of
TeX Live, or put the font file next to the main file.

For the other engines texe downloads and isolates a verified toolchain instead of
using a system TeX installation. Run `texe init --engine lualatex`, or change the
engine later; the next build without `--frozen` then replaces `texe.lock`:

```toml
[toolchain]
engine = "lualatex"
channel = "stable"
```

`channel` is the snapshot of TeX Live that the packages come from. Shipout has
the packages of the one that belongs to its version. For the other engines,
`stable` may point at a newer reviewed recipe in a later texe release. The
[latest release notes](https://github.com/backmatter/texe/releases/latest) name
the exact recipe ID behind the alias; use that ID as `channel` to keep one
snapshot across texe upgrades.

To use an existing TeX installation instead:

```toml
[toolchain]
provider = "system"
engine = "xelatex"
```

Protected builds expose locked fonts to native family lookup through a private
Fontconfig configuration. Type 1 faces are excluded from that lookup: duplicate
legacy faces can shadow OpenType fonts with the same name and lack their Unicode
glyphs. Type 1 metrics and outlines remain available to TeX through its usual
locked font maps. This does not pin ambient native font libraries or promise
identical shaping across different library versions.

The system provider is outside texe's reproducibility guarantee: host
executables, formats, packages, and fonts can all affect the output.

## Project inputs

Declare additional project folders that contain classes, styles, images, or
nested input files:

```toml
[inputs]
roots = ["styles", "figures/shared"]
```

texe searches these folders for source files and package dependencies.

A project can also declare a small generated input by its exact content:

```toml
[[project.generated]]
path = "BuildInfo.tex"
content = "\\newcommand{\\BuildLabel}{review-copy}\n"
```

Generated inputs are written only inside texe's private build directories. texe
never runs a generator or overwrites a file in your source tree.

## Package storage

Packages are copied into the project's package tree. This is the default and the
supported mode; `experimental-symlink` and `experimental-hardlink` trade
isolation for links into the shared store.

Registry data, downloads, and the shared store live below `TEXE_HOME/pqty`, and
Shipout with its packages and fonts below `TEXE_HOME/shipout`, so `texe storage`
and `texe clean --all` cover the same storage on every platform.
Set a project-local store when the package bytes must live with the project:

```toml
[packages]
store = ".texe/package-store"
```

That path holds generated, replaceable data; do not commit it.

An app that comes with its own texe can also bring files of Shipout, so that first
builds need no network. `TEXE_SHIPOUT_FILES` names a directory with one file for each,
compressed with Brotli and called `<SHA-256 of its contents>.br`. texe unpacks those
that a paper needs, and still downloads what is not there.

### Packages that TeX Live does not have

Conference and thesis styles are often not in TeX Live. If a paper loads such a
file and the project does not contain it, texe looks for it in the
[pqty registry](https://github.com/backmatter/pqty/tree/main/registry), a small
reviewed collection. `\usepackage{neurips_2025}`, for example, works without the
style file in the project. texe says which package it uses and records the exact
release in `texe.lock`, so later builds use the same one.

A file in the project always wins. To use another version of a style, put it in
the project. To move to a newer release of the registry, delete `texe.lock` and
build again. If the registry does not have a package, you can
[add it](https://github.com/backmatter/pqty/blob/main/docs/adding-a-package.md).

## Bibliography and indexes

BibTeX, biblatex, MakeIndex, and MakeIndex-backed glossaries are detected
automatically. Shipout makes the bibliography of a biblatex paper, also when
another engine typesets it, so no paper needs Biber. A broken entry is a warning
that names its line, and biblatex features that Shipout does not have are named
too: Biber's own configuration file, databases from the network, name patterns
for databases, and BibLaTeXML.

Extra bibliography search roots need no command override:

```toml
[bibliography]
roots = ["bibliography/styles"]
```

Projects that deliberately use their own tools can override the commands:

```toml
[toolchain]
engine = "pdflatex"
allow_unmanaged_commands = true

[bibliography]
bibtex = "tools/bibtex"

[index]
makeindex = "tools/makeindex"
```

Managed mode rejects overrides unless `allow_unmanaged_commands = true` is set.
Opted-out builds warn on every run, can execute project or host software, and
skip the no-op build cache. A protected build runs these commands in its sandbox,
and refuses other package tools (`packages.manager` and
`packages.trace_adapter`), which work outside of it.

## Shell escape

Shell escape is off by default. Enable it only for a document that intentionally
runs external commands, such as one using `minted`:

```toml
[toolchain]
engine = "pdflatex"
shell_escape = true
```

Shell escape exposes the host `PATH`, lets the document run arbitrary commands,
disables the no-op build cache, and ends the reproducibility guarantee.

## What to commit

Commit `texe.toml` and `texe.lock`. Everything below `.texe/` is generated.
Protected builds also publish the Paper lock at the project root; compilers
cannot modify it.

`texe.lock` keeps one exact pqty package selection and a `runtimes` map keyed by
portable target names (for example, `linux-x64` and `macos-arm64`, or `any` for
Shipout). An unlocked target is added by a non-frozen build using the existing
packages. A frozen build requires an identity for the current target and checks
its fingerprint and artifact hashes. Changing packages clears other targets'
identities until they have been verified against the new selection. A non-frozen
build also replaces an identity that texe itself has moved on from, such as an
earlier version of Shipout, and keeps the packages. With another engine or
snapshot in `texe.toml`, it selects the packages anew.

Run `texe fetch --project .` to restore and verify the locked archives and
materialize their package tree. For Shipout it builds the paper once, publishes
nothing, and so also gets the parts and tools that the paper needs. It requires an existing
Paper lock, keeps its package selection, and can add the current target's
verified runtime identity. Use `--frozen` to require that identity already,
and `--offline` to use populated caches only. A Paper without a lock needs an
initial `texe build` to discover and resolve its dependencies.

Hosted operators can set `TEXE_HOSTED=1` to require managed tools, reject shell
escape and external source roots, and set `TEXE_HOST_SECCOMP_PATH` to an operator-owned Linux BPF filter. The filter
is intersected with texe's compiler policy for every source interpreter. Shipout
needs no such policy, because it can only ask texe for files.
Fetch can use an explicit proxy; protected offline builds never need it.
`TEXE_COMPILER_TIMEOUT_SECONDS` sets how long one protected compiler run may
take: 120 seconds without it, and 1800 at most.

Hosted protected builds do not copy their packages into each Paper. Each
locked environment is materialized once into
`TEXE_HOME/package-trees/<fingerprint>/texmf`, named by the pqty environment
fingerprint (which covers every provider's integrity and file path), and every
engine, bibliography and index run of a Paper with that environment reads it
there. texe installs a tree from the trusted default package store, checks
that it holds only plain files and directories, and marks it complete before
renaming it into place; an incomplete or unmarked tree is never used.
Compilers may read the tree but not write it, and a Paper cannot name it.

Shipout brings its format and all hyphenation patterns. For the other engines,
locked formats retain Knuth's English patterns as language zero and enable
additional languages whose registry declarations and complete pattern files are
in the package closure. The declarations come from the exact pqty lock, so
frozen offline builds do not fetch language metadata. texe generates the TeX
and Lua language configuration from that metadata and preserves declared
synonyms, minima and Lua-specific restrictions.

A build adds the hyphenation patterns of the languages the document selects
to `texe.lock`, as it adds the packages the document loads. texe reads the
languages from Babel and Polyglossia: package and class options,
`\babelprovide`, `\setdefaultlanguage`, `\setmainlanguage`,
`\setotherlanguage(s)`, `\selectlanguage`, `\foreignlanguage` and the
`otherlanguage` and `hyphenrules` environments, plus the language definitions
an engine pass actually loads. Babel's own locale data maps each name to its
TeX Live pattern set (`ngerman` to `ngerman-x-latest`, `british` to
`ukenglish`). A language TeX Live ships no patterns for, such as Vietnamese,
builds as it does under TeX Live.

Earlier versions did not read languages from the document, and a German,
French or Spanish paper was silently hyphenated with English patterns.

List a language under `[languages]` when the document selects it in a way texe
cannot see, for example through a macro of your own:

```toml
[languages]
hyphenation = ["ngerman", "ukenglish"]
```

Each entry is a TeX Live hyphenation name or a Babel language name. A name
this TeX Live snapshot has no patterns for stops the build.

### Builds that cannot be what the document asks for

LaTeX does not stop when the patterns of a selected language or the definition
of a selected font family are missing: it substitutes English patterns or
Computer Modern and produces a PDF. A normal build prevents this by adding what
is missing to `texe.lock`, including the package behind a font family selected
without one (`\renewcommand{\rmdefault}{ptm}`, `\fontfamily{phv}`).

A build that may not change its lock (`--frozen`, `--offline`, a hosted build
of an existing lock) cannot. It reports the substitution instead, first among
its warnings and again on every build with nothing to do:

| Warning kind | Meaning |
| --- | --- |
| `missing-hyphenation-patterns` | A selected language is hyphenated with the wrong patterns. |
| `missing-font-definition` | A selected font family was replaced with another font. |

`texe build --strict` turns either into a failed build (exit code 6) after the
PDF is published, for CI and verification runs that must not accept such a
PDF. A frozen build cannot ask the registry whether a font definition exists
at all, so it reports every missing definition unless an earlier unfrozen
build in the same build directory found that TeX Live has none.

Each generated format records the files initex read (from `-recorder`) with
their SHA-256, relative to the format staging, the locked package tree or the
managed runtime. A format is reused instead of regenerated whenever every one
of those files is byte-identical in the current build, so adding a package
that the format never reads (a font provider found during discovery) keeps it.
Protected builds also offer their formats to other build directories through
`TEXE_HOME/formats/by-inputs`; a build takes one only after hashing its own copy
of every recorded input. A format that read anything else, such as a project
file through a `.` search path, is neither reused nor shared.
