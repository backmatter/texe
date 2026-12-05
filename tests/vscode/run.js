const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync, spawn } = require("node:child_process");
const {
  runTests,
  downloadAndUnzipVSCode,
  runVSCodeCommand,
} = require("@vscode/test-electron");

(async () => {
  delete process.env.ELECTRON_RUN_AS_NODE;
  const repo = path.resolve(__dirname, "../..");
  const scratch =
    process.env.TEXE_TEST_REUSE ||
    fs.mkdtempSync(path.join(os.tmpdir(), "texe-vscode-"));
  // Windows TEMP can use DOS 8.3 names, and macOS /var can be an alias.
  // Give the editor the same canonical directory that the TeX engine records.
  fs.mkdirSync(scratch, { recursive: true });
  const root = fs.realpathSync.native(scratch);
  if (process.env.GITHUB_ENV)
    fs.appendFileSync(process.env.GITHUB_ENV, `TEXE_EDITOR_EVIDENCE=${root}\n`);
  const paper = path.join(root, "paper with spaces");
  const extensions = path.join(root, "extensions");
  const profile = path.join(root, "profile");
  for (const dir of [
    paper,
    extensions,
    path.join(profile, "User"),
    path.join(root, "bin"),
  ])
    fs.mkdirSync(dir, { recursive: true });
  const suite = process.env.TEXE_TEST_SUITE || path.join(repo, "target/debug");
  for (const name of ["texe", "pqty", "pqty-fls"]) {
    const binary = name + (process.platform === "win32" ? ".exe" : "");
    fs.copyFileSync(path.join(suite, binary), path.join(root, "bin", binary));
  }
  fs.writeFileSync(
    path.join(paper, "texe.toml"),
    process.env.TEXE_TEST_MANAGED === "1"
      ? 'schema = "texe.project/v1"\n[project]\nentry = "paper.v2.tex"\n[toolchain]\nengine = "pdflatex"\n'
      : 'schema = "texe.project/v1"\n[project]\nentry = "paper.v2.tex"\n[toolchain]\nprovider = "system"\nengine = "pdflatex"\n[packages]\nremote = false\n',
  );
  fs.writeFileSync(
    path.join(paper, "paper.v2.tex"),
    "\\documentclass{article}\n\\begin{document}\nA real paper for editor verification.\n\\end{document}\n",
  );
  const texe = path.join(
    root,
    "bin",
    process.platform === "win32" ? "texe.exe" : "texe",
  );
  const environment = {
    ...process.env,
    TEXE_HOME: path.join(root, "texe-home"),
    XDG_CACHE_HOME: path.join(root, "cache"),
    PATH: process.env.TEXE_TEST_DOWNLOAD_TOOLS === "1" ? process.env.PATH : path.join(root, "bin") + path.delimiter + process.env.PATH,
  };
  execFileSync(texe, ["editor", "--project", paper, "--configure-only", "--replace-conflicts"], {
    env: environment,
  });
  fs.writeFileSync(
    path.join(profile, "User/settings.json"),
    JSON.stringify({
      "workbench.startupEditor": "none",
      "telemetry.telemetryLevel": "off",
      "update.mode": "none",
      "extensions.autoUpdate": false,
      "security.workspace.trust.enabled": false,
    }),
  );
  const executable =
    process.env.VSCODE_EXECUTABLE || (await downloadAndUnzipVSCode("1.126.0"));
  if (process.env.TEXE_TEST_DOWNLOAD_TOOLS === "1" || process.env.TEX_LS_BINARY) {
    const settings = JSON.parse(fs.readFileSync(path.join(paper, ".vscode/settings.json")));
    if (process.env.TEXE_TEST_DOWNLOAD_TOOLS === "1") settings["citet.texePath"] = "";
    if (process.env.TEX_LS_BINARY) settings["tex-ls.server.path"] = process.env.TEX_LS_BINARY;
    fs.writeFileSync(path.join(paper, ".vscode/settings.json"), JSON.stringify(settings, null, 2));
  }
  console.log(`Real VS Code test workspace: ${root}`);
  fs.writeFileSync(path.join(os.tmpdir(), "texe-vscode-latest"), root);
  // Use the supported launcher; Windows releases can change their internal
  // CLI entry point, and .cmd launchers require a shell on current Node.
  const cliArgs = [`--user-data-dir=${profile}`, `--extensions-dir=${extensions}`];
  const cliOptions = {version: "1.126.0", spawn: {env: environment}};
  // Citet is served from citet.eu; tex-ls stays on the Marketplace.
  const citetUrl = "https://citet.eu/downloads/citet.vsix";
  const download = await fetch(citetUrl);
  if (!download.ok) throw new Error(`Citet download failed: ${download.status} ${citetUrl}`);
  const vsix = path.join(root, "citet.vsix");
  fs.writeFileSync(vsix, Buffer.from(await download.arrayBuffer()));
  for (const id of [vsix, "backmatter.tex-ls"]) {
    const result = await runVSCodeCommand([...cliArgs, "--install-extension", id, "--force"], cliOptions);
    process.stdout.write(result.stdout);
    process.stderr.write(result.stderr);
  }
  const located = await runVSCodeCommand([...cliArgs, "--locate-extension", "backmatter.citet"], cliOptions);
  const extension = located.stdout.trim();
  if (!extension || !fs.statSync(extension).isDirectory()) throw new Error("Citet installation was not found");
  const installed = JSON.parse(fs.readFileSync(path.join(extension, "package.json"), "utf8"));
  fs.writeFileSync(path.join(root, "citet-extension.json"), JSON.stringify({identifier: "backmatter.citet", source: citetUrl, version: installed.version, path: extension}, null, 2));
  const options = {
    vscodeExecutablePath: executable,
    extensionDevelopmentPath: extension,
    extensionTestsPath: path.join(__dirname, "suite.js"),
    extensionTestsEnv: { ...environment, TEXE_TEST_ROOT: root },
    launchArgs: [
      paper,
      `--user-data-dir=${profile}`,
      `--extensions-dir=${extensions}`,
      "--disable-workspace-trust",
      "--skip-welcome",
      "--skip-release-notes",
      "--disable-gpu",
    ],
  };
  if (process.platform === "win32") {
    // test-electron 2.x uses a shell on Windows and splits workspace paths
    // containing spaces. Code.exe accepts an ordinary argument array.
    await new Promise((resolve, reject) => {
      const child = spawn(
        executable,
        [
          ...options.launchArgs,
          "--no-sandbox",
          "--disable-gpu-sandbox",
          "--disable-updates",
          `--extensionDevelopmentPath=${options.extensionDevelopmentPath}`,
          `--extensionTestsPath=${options.extensionTestsPath}`,
        ],
        { env: options.extensionTestsEnv, stdio: "inherit" },
      );
      child.once("error", reject);
      child.once("exit", (code) => {
        if (code === 0) resolve();
        else reject(new Error(`VS Code tests exited with code ${code}`));
      });
    });
  } else {
    await runTests(options);
  }
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
