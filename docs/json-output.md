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

With `--presentation`, `presentation` is the path of the slides that Shipout
has written, in its format `shipout.presentation/v1`. They stay in the build
directory, and the next build replaces them.

## Build warnings

Each entry of the build report's `warnings` has a `kind` and a `message`. The
kinds are `unresolved-citation`, `unresolved-reference`, `missing-character`,
`layout` and `latex`, and two that mean the PDF is not what the document asks
for:

| Kind | Meaning |
| --- | --- |
| `missing-hyphenation-patterns` | A selected language has no hyphenation patterns in the locked environment; its text is hyphenated with the wrong patterns. |
| `missing-font-definition` | A selected font family has no font definition in the locked environment; LaTeX substituted another font. |

These two come first in `warnings`, are repeated by a cached build
(`"cached": true`) of the same PDF, and only occur when the build could not
change its lock (`--frozen`, `--offline`, or a hosted build of an existing
lock). Treat them as failures of the result: `texe build --strict` does so
itself and exits with a `texe.error/v1` build error after publishing the PDF.
A message is one complete warning, not one line of the engine log.

## Errors

A `texe.error/v1` object carries `category`, the matching exit `code`, a
`message` and usually an `action`. Two optional fields let a host react without
reading the message:

| Field | Value | Meaning |
| --- | --- | --- |
| `retry` | `source-changed` | The sources changed during the build; build the latest saved paper again. |
| `reason` | `insufficient-scratch-space` | The build's private output ran out of disk space, files or handles (category `system`). The document is not at fault; free scratch space and build again. |

## Viewer status

`texe.viewer-status/v1` reports `state` (`waiting`, `building`, `failed`, or
`ready`) alongside the generation counter of the last successful PDF. Failures
do not advance the generation. Treat a failed status request as disconnected and
mark the displayed PDF as possibly stale.
