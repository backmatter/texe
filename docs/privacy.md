# Privacy and network access

texe has no telemetry or accounts. Paper sources, bibliography data, logs, and
PDFs stay on your computer.

Shipout comes from `citet.eu`: the module once for each version, and after that
the parts with the packages and fonts that a paper uses. All packages of TeX Live
are there, from one day. Each of these files has its SHA-256 as its name, which
texe checks. Shipout itself has no access to the network or to your files, except
those that texe hands it for the paper.

With pdfLaTeX, XeLaTeX and LuaLaTeX, texe downloads tools and packages from
`texlive.info`, the public archive of dated TeX Live snapshots, and verifies
their sizes and cryptographic digests. A paper is locked to one snapshot date so
that it builds the same way later; CTAN mirrors carry only the current TeX Live,
so they cannot serve a locked paper. Each request is an HTTPS download of the
snapshot's package index or of a package archive; texe sends no project data
with it.

When a paper loads a file that TeX Live does not have, texe downloads the small
index of the [pqty registry](https://github.com/backmatter/pqty) from
`backmatter.github.io` and looks for the file in it on your computer. If a
package ships the file, texe downloads that package from the address in the
index, which is often the website of a conference. The index is signed, and every
download is checked against its digest.

A paper whose locked packages are already downloaded builds without a network
connection. `texe build --offline` forbids downloads altogether and fails when
something is not cached yet.

VS Code setup can download VS Code, downloads Citet from citet.eu and installs
its standalone tex-ls dependency from the VS Code Marketplace.
Language processing, builds, PDF viewing and SyncTeX run locally without an
account or server. Citet can download checksum-verified texe releases and
missing TeX dependencies unless `citet.allowDownloads` is false. Sources are
synchronized to a Citet server only after connecting a project. Connected projects
are then built on this computer on Linux x64 and on the server elsewhere, unless
`citet.compileOn` says where.

The terminal browser preview listens only on your computer. It serves the PDF
and bundled viewer assets, not project sources or a directory listing. The VS
Code viewer uses a webview directly and has no local build-bridge server.

The system provider, shell escape, and unmanaged command overrides allow host
software to affect builds. See [configuration](configuration.md) before enabling
them.
