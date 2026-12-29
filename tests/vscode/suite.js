const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(condition, message, timeout = 60000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) { const value = await condition(); if (value) return value; await delay(100); }
  throw new Error(message);
}
exports.run = async () => {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const source = vscode.Uri.file(path.join(root, "paper.v2.tex"));
  const pdf = path.join(root, "paper.v2.pdf");
  const document = await vscode.workspace.openTextDocument(source);
  const editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  const extension = vscode.extensions.getExtension("backmatter.citet");
  assert.ok(extension, "unified extension is available");
  assert.equal(vscode.extensions.getExtension("James-Yu.latex-workshop"), undefined);
  const languageExtension = vscode.extensions.getExtension("backmatter.tex-ls");
  assert.ok(languageExtension);
  await languageExtension.activate();
  await extension.activate();
  // Citet ignores a setting it does not know, so each one texe writes must be in its manifest.
  const known = extension.packageJSON.contributes.configuration.properties;
  const written = JSON.parse(fs.readFileSync(path.join(root, ".vscode", "settings.json"), "utf8"));
  const names = Object.keys(written).filter((name) => name.startsWith("citet."));
  assert.ok(names.includes("citet.openPdf"));
  assert.deepEqual(names.filter((name) => !(name in known)), [], "Citet knows every setting that texe writes");
  // The standalone tex-ls extension supplies formatting.
  const probe = vscode.Uri.file(path.join(root, ".texe", "editor", "language-probe.tex"));
  fs.mkdirSync(path.dirname(probe.fsPath), { recursive: true });
  fs.writeFileSync(probe.fsPath, "\\begin{itemize}\n\\item hello world\n\\end{itemize}\n");
  const probeDocument = await vscode.workspace.openTextDocument(probe);
  const probeEditor = await vscode.window.showTextDocument(probeDocument, vscode.ViewColumn.One);
  probeEditor.options = { tabSize: 2, insertSpaces: true };
  await until(async () => { await vscode.commands.executeCommand("editor.action.formatDocument"); return probeDocument.getText().includes("  \\item hello world"); }, "native LSP did not format the document");
  await vscode.commands.executeCommand("workbench.action.revertAndCloseActiveEditor");
  fs.unlinkSync(probe.fsPath);
  await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  if (process.platform !== "linux") {
    const before = document.getText();
    await vscode.commands.executeCommand("citet.compile");
    assert.equal(document.getText(), before, "unsupported local builds preserve the source");
    assert.equal(fs.existsSync(pdf), false, "unsupported local builds do not publish a PDF");
    fs.writeFileSync(path.join(process.env.TEXE_TEST_ROOT, "results.json"), JSON.stringify({extension: extension.id, formatting: true, localBuild: false, unsupportedLocalBuildPreservedFiles: true, sourcePreserved: true}, null, 2));
    console.log("PASS editor language features and unsupported protected-build preservation");
    return;
  }
  await vscode.commands.executeCommand("citet.compile");
  assert.ok(fs.statSync(pdf).size > 1000);
  assert.ok(fs.existsSync(pdf.replace(/\.pdf$/, ".synctex.gz")));
  await until(() => vscode.window.tabGroups.all.some((group) => group.tabs.some((tab) => tab.input instanceof vscode.TabInputCustom && tab.input.viewType === "citet.pdf")), "native PDF tab did not open");
  assert.equal(vscode.workspace.getConfiguration("editor", { uri: source, languageId: "latex" }).get("defaultFormatter"), "backmatter.tex-ls");
  // The extension exports nothing, so the rest is what somebody sees: Problems, files and commands that end.
  const buildErrors = () => vscode.languages.getDiagnostics(source).filter((item) => item.source === "Citet" && item.severity === vscode.DiagnosticSeverity.Error);
  assert.deepEqual(buildErrors(), []);
  const liveEditor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  const line = (text) => liveEditor.edit((edit) => edit.insert(new vscode.Position(2, 0), `${text}\n`));
  const removeLine = () => liveEditor.edit((edit) => edit.delete(new vscode.Range(2, 0, 3, 0)));
  const before = fs.readFileSync(pdf);
  // Citet leaves out mistakes that tex-ls shows already, so only the build can know this one.
  await line("\\errmessage{cutover}");
  await document.save();
  await until(() => buildErrors().length > 0, "failed build did not publish a source diagnostic");
  assert.equal(buildErrors()[0].range.start.line, 2, "the error is at its line");
  assert.deepEqual(fs.readFileSync(pdf), before, "failed builds preserve the successful PDF");
  await removeLine();
  await line("Another sentence.");
  await vscode.commands.executeCommand("citet.compile");
  assert.deepEqual(buildErrors(), [], "successful rebuild did not clear the previous error");
  const rebuilt = fs.readFileSync(pdf);
  assert.notDeepEqual(rebuilt, before, "successful rebuild did not replace the PDF");
  // Cancel a real engine loop, then prove the same project can build again.
  const started = Date.now();
  await vscode.commands.executeCommand("citet.compile");
  const normal = Date.now() - started;
  await line("\\loop\\iftrue\\repeat");
  let ended = false;
  const looping = vscode.commands.executeCommand("citet.compile").then(() => { ended = true; });
  await delay(Math.max(5000, 3 * normal));
  assert.equal(ended, false, "the loop keeps the TeX engine running");
  await vscode.commands.executeCommand("citet.cancelCompile");
  await until(() => ended, "local process tree did not stop after cancellation");
  await looping;
  assert.deepEqual(fs.readFileSync(pdf), rebuilt, "cancelled builds preserve the successful PDF");
  await removeLine();
  await line("A third sentence.");
  await vscode.commands.executeCommand("citet.compile");
  assert.deepEqual(buildErrors(), []);
  assert.notDeepEqual(fs.readFileSync(pdf), rebuilt, "building after cancellation did not recover");
  fs.writeFileSync(path.join(process.env.TEXE_TEST_ROOT, "results.json"), JSON.stringify({ extension: extension.id, localBuild: true, pdfTab: true, synctex: true, formatting: true, previousPdfPreserved: true, errorRecovery: true, cancellation: true }, null, 2));
  console.log("PASS Citet and standalone tex-ls: local build, PDF tab, SyncTeX file, language features and failure recovery");
};
