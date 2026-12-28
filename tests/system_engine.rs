//! Builds with a stand-in for the TeX of a computer.
#![cfg(unix)]

use std::fs;
use std::process::Command;

use serde_json::Value;

#[path = "support/tools.rs"]
mod tools;

/// pdfTeX writes the text of a wide line in the encoding of its font.
const PDFLATEX: &str = r#"#!/usr/bin/env python3
import pathlib, sys
if sys.argv[1] == "--version":
    sys.exit(print("pdfTeX 0.0.0"))
output = [one for one in sys.argv if one.startswith("-output-directory=")][0]
output = pathlib.Path(output.removeprefix("-output-directory="))
broken = "\\mistake" in pathlib.Path("main.tex").read_text()
(output / "main.aux").write_text("\\relax\n")
(output / "main.log").write_bytes(
    b"This is pdfTeX\n"
    b"Overfull \\hbox (9.0pt too wide) in paragraph at lines 3--3\n[]\\T1/cmr/m/n/10 f\xfcr\n\n"
    + (b"! Undefined control sequence.\nl.3 \\mistake\n" if broken else
       b"LaTeX Warning: Reference `a' on page 1 undefined on input line 3.\n\n"))
if broken:
    sys.exit(1)
objects = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
           "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>"]
text, table = "%PDF-1.7\n", "0000000000 65535 f \n"
for number, one in enumerate(objects, 1):
    table += f"{len(text):010} 00000 n \n"
    text += f"{number} 0 obj\n{one}\nendobj\n"
trailer = f"trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{len(text)}\n%%EOF\n"
(output / "main.pdf").write_text(f"{text}xref\n0 4\n{table}{trailer}")
"#;

#[test]
fn a_byte_that_is_not_utf8_does_not_hide_what_a_log_says() {
    let place = tempfile::tempdir().unwrap();
    let (project, tools) = (place.path().join("project"), place.path().join("tools"));
    fs::create_dir(&project).unwrap();
    let kpsewhich = "#!/bin/sh\nfor one in 1 2 3 4 5; do echo /usr; done\n";
    tools::install(
        &tools,
        &[
            ("pqty", tools::PQTY),
            ("pqty-fls", "#!/bin/sh\nexit 0\n"),
            ("kpsewhich", kpsewhich),
            ("pdflatex", PDFLATEX),
        ],
    );
    let tool = |name: &str| toml::Value::from(tools.join(name).to_string_lossy().into_owned());
    let manifest = format!(
        "schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n[toolchain]\n\
         provider = \"system\"\nengine = \"pdflatex\"\n[packages]\nremote = false\n\
         manager = {}\ntrace_adapter = {}\n",
        tool("pqty"),
        tool("pqty-fls"),
    );
    fs::write(project.join("texe.toml"), manifest).unwrap();
    let build = |body: &str| -> Value {
        let source =
            format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n");
        fs::write(project.join("main.tex"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_texe"))
            .args(["build", "--offline", "--json"])
            .current_dir(&project)
            .env("PATH", format!("{}:/usr/bin:/bin", tools.display()))
            .env("TEXE_HOME", place.path().join("home"))
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!("no JSON: {}", String::from_utf8_lossy(&output.stderr));
        })
    };
    let report = build("Text");
    assert_eq!(report["warning_count"], 1, "{report:#}");
    assert_eq!(report["diagnostics"][0]["code"], "undefined-reference");

    let error = &build("\\mistake")["error"];
    assert_eq!(
        error["diagnostics"][0]["code"], "undefined-command",
        "{error:#}"
    );
}
