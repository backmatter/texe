# JSON output

Pass `--json` to any one-shot command. texe writes one closed JSON object to
standard output and progress to standard error. `texe watch --json` instead
writes one `texe.watch-event/v1` object per line.

Select behavior from the `schema` field, reject versions you do not support, and
ignore anything on standard error. A schema version changes only when consumers
must handle an incompatible shape; it is independent of the texe version and of
third-party tool versions. Golden v1 artifacts in `tests/golden/v1` are
validated against these schemas in CI.

| Result | Schema identifier | JSON Schema |
| --- | --- | --- |
| Project manifest | `texe.project/v1` | [`texe.project.schema.json`](../schemas/texe.project.schema.json) |
| Fetch report | `texe.fetch-report/v1` | [`texe.fetch-report.schema.json`](../schemas/texe.fetch-report.schema.json) |
| Project lock | `texe.lock/v1` | [`texe.lock.schema.json`](../schemas/texe.lock.schema.json) |
| Build | `texe.build-report/v1` | [`texe.build-report.schema.json`](../schemas/texe.build-report.schema.json) |
| Build progress (stderr) | `texe.build-progress/v1` | [`texe.build-progress.schema.json`](../schemas/texe.build-progress.schema.json) |
| Clean and clean dry run | `texe.clean-report/v1`, `texe.clean-dry-run/v1` | [`texe.clean.schema.json`](../schemas/texe.clean.schema.json) |
| Storage | `texe.storage-report/v1` | [`texe.storage-report.schema.json`](../schemas/texe.storage-report.schema.json) |
| Initialization | `texe.init-report/v1` | [`texe.init-report.schema.json`](../schemas/texe.init-report.schema.json) |
| Bare invocation | `texe.bare-report/v1` | [`texe.bare-report.schema.json`](../schemas/texe.bare-report.schema.json) |
| Doctor | `texe.doctor-report/v1` | [`texe.doctor-report.schema.json`](../schemas/texe.doctor-report.schema.json) |
| Editor integration | `texe.editor-report/v1` | [`texe.editor-report.schema.json`](../schemas/texe.editor-report.schema.json) |
| Editor paths (read-only) | `texe.editor-context/v1` | [`texe.editor-context.schema.json`](../schemas/texe.editor-context.schema.json) |
| Editor settings preview | `texe.editor-preview/v1` | [`texe.editor-preview.schema.json`](../schemas/texe.editor-preview.schema.json) |
| Existing paper preflight | `texe.adoption-report/v1` | [`texe.adoption-report.schema.json`](../schemas/texe.adoption-report.schema.json) |
| Diagnostics of the last build, in a file | `texe.diagnostics/v1` | [`texe.diagnostics.schema.json`](../schemas/texe.diagnostics.schema.json) |
| Error | `texe.error/v1` | [`texe.error.schema.json`](../schemas/texe.error.schema.json) |
| Watch event | `texe.watch-event/v1` | [`texe.watch-event.schema.json`](../schemas/texe.watch-event.schema.json) |
| Local viewer status | `texe.viewer-status/v1` | [`texe.viewer-status.schema.json`](../schemas/texe.viewer-status.schema.json) |

## Build progress

During a JSON build, standard error carries newline-delimited
`texe.build-progress/v1` objects with `phase` and `elapsed_millis`, which you
can drive a live UI from; ignore other stderr lines and unknown progress
schemas. `--quiet` suppresses them. Standard output stays a single final result
or error.

The build report's `duration_millis` covers the whole operation, including
project loading, toolchain and package preparation, and publication. A cached
build reports the time spent validating reuse rather than zero.

With `--presentation`, `presentation` is the path of the slides. They stay in the
build directory, and the next build replaces them.

## Diagnostics

What is wrong with a paper has one shape, whichever engine typeset it. The build
report, the error object and the events of `texe watch` all have a list
`diagnostics`: the errors, then the warnings, then the notes. The schema is
[`texe.diagnostic.schema.json`](../schemas/texe.diagnostic.schema.json). Every
field is always there; those without a value are `null` or empty.

| Field | Content |
| --- | --- |
| `severity` | `error`, `warning` (the PDF can be wrong) or `note` (such as a line that does not fit well) |
| `code` | What kind of mistake this is, such as `undefined-command`. A code never gets another meaning |
| `message` | One sentence that can stand alone, with names in backquotes |
| `file`, `line` | The place, with a path from the project's root |
| `column`, `end_column` | The wrong part of the line, in characters from 1. The end is behind the last one |
| `label` | A word about that part |
| `related` | Other places that belong to the mistake, each with `file`, `line`, `column`, `end_column` and `label` |
| `help` | What to do |
| `notes` | More facts |
| `fixes` | Changes that repair the mistake, or different ways to do so |
| `also_at` | Where else the same mistake is, each with `file` and `line` |
| `similar` | How many more warnings differ only in names and numbers |
| `consequences` | How many errors only followed from this one |
| `tex` | The words of TeX, for a search |

A fix has a `title`, a place, and the `replacement` for the text there. If both
columns are the same, it is an insertion:

```json
{"title": "load `amsmath`", "file": "main.tex", "line": 3, "column": 1,
 "end_column": 1, "replacement": "\\usepackage{amsmath}\n"}
```

pdfLaTeX, XeLaTeX and LuaLaTeX leave a log, from which texe makes the diagnostics.
It adds what only it can know, such as the lock. The codes are [those of
Shipout](https://github.com/backmatter/shipout/blob/main/docs/diagnostics.md#codes),
and `tex-capacity` for a limit that these engines have.

These engines stop at the first error, often behind the mistake and with other words
than an author expects. texe names the mistake if the words of TeX leave no doubt, or
if the source proves it: an empty line in an `align` is a `blank-line-in-formula`, not
the `Paragraph ended before \align was complete` of TeX. Without a proof, `message`
has the words of TeX with the code `latex-error` or `package-error`, and `column` is
`null` if the log does not say where on the line it is. The logs of all three engines
for the known mistakes, with what texe makes of them, are in
[`mistakes.txt`](../src/diagnostics/log/mistakes.txt).

A failed build also has the first error as `error.diagnostic`, in the older shape
that released versions of Citet's VS Code extension read. It goes away: use
`diagnostics`.

An editor that did not start the build has no need to read the log. Every build
leaves its diagnostics beside it, also if it fails: by default in
`.texe/build/output/main.diagnostics.json` for `main.tex`. `root` in this file is
the way from its directory to the project's root, where the paths begin:

```json
{"schema": "texe.diagnostics/v1", "root": "../../..", "status": "failure", "diagnostics": []}
```

`warning_count` counts only the warnings, not the notes. Two warnings mean that
the PDF is not what the document asks for:

| Code | Meaning |
| --- | --- |
| `missing-hyphenation-patterns` | A selected language has no hyphenation patterns in the locked environment; its text is hyphenated with the wrong patterns. |
| `missing-font-definition` | A selected font family has no font definition in the locked environment; LaTeX substituted another font. |

These two come first in `diagnostics`, are repeated by a cached build
(`"cached": true`) of the same PDF, and only occur when the build could not
change its lock (`--frozen`, `--offline`, or a hosted build of an existing
lock). Treat them as failures of the result: `texe build --strict` does so
itself and exits with a `texe.error/v1` build error after publishing the PDF.

## Errors

A `texe.error/v1` object carries `category`, the matching exit `code`, a
`message` and usually an `action`. If the paper is at fault, `diagnostics` has
all that is wrong with it, `message` is its first error in one line, and `action`
is the help for that error. `log` is then the path of the engine's own log, and
`previous_artifact` says whether the PDF of an earlier build is still there.

Two optional fields let a host react without
reading the message:

| Field | Value | Meaning |
| --- | --- | --- |
| `retry` | `source-changed` | The sources changed during the build; build the latest saved paper again. |
| `reason` | `insufficient-scratch-space` | The build's private output ran out of disk space, files or handles (category `system`). The document is not at fault; free scratch space and build again. |
| `reason` | `lock-incomplete` | The document loads files that `texe.lock` does not have, and `--frozen` forbids adding them. A build without `--frozen` can repair this. `diagnostics` has what the engine found without the files. |

## Viewer status

`texe.viewer-status/v1` reports `state` (`waiting`, `building`, `failed`, or
`ready`) alongside the generation counter of the last successful PDF. Failures
do not advance the generation. Treat a failed status request as disconnected and
mark the displayed PDF as possibly stale.
