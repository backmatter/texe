# Privacy and network access

texe has no telemetry or accounts. Paper sources, bibliography data, logs, and
PDFs stay on your computer.

Managed builds download tools and packages from `texlive.info`, the public
archive of dated TeX Live snapshots, and verify their sizes and cryptographic
digests. A paper is locked to one snapshot date so that it builds the same way
later; CTAN mirrors carry only the current TeX Live, so they cannot serve a
locked paper. Each request is an HTTPS download of the snapshot's package index
or of a package archive; texe sends no project data with it.

A paper whose locked packages are already downloaded builds without a network
connection. `texe build --offline` forbids downloads altogether and fails when
something is not cached yet.

VS Code setup can download VS Code, downloads Citet from citet.eu and installs
its standalone tex-ls dependency from the VS Code Marketplace.
Language processing, builds, PDF viewing and SyncTeX run locally without an
account or server. Citet can download checksum-verified texe releases and
missing TeX dependencies unless `citet.allowDownloads` is false. Sources are
synchronized to a Citet server only after connecting a project; remote builds are
selected explicitly with `citet.buildBackend`.

The terminal browser preview listens only on your computer. It serves the PDF
and bundled viewer assets, not project sources or a directory listing. The VS
Code viewer uses a webview directly and has no local build-bridge server.

The system provider, shell escape, and unmanaged command overrides allow host
software to affect builds. See [configuration](configuration.md) before enabling
them.
