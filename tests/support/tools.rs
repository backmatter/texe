//! Stand-ins for the tools that texe runs.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

/// It has no packages at all. Each environment adds a line to the file `environments`
/// beside the project.
pub const PQTY: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys
arguments = sys.argv[1:]
after = lambda name: pathlib.Path(arguments[arguments.index(name) + 1])
if "capabilities" in arguments:
    print(json.dumps({
        "schema": "pqty.capabilities/v1", "version": "0.0.0", "lock_schema": "pqty.lock/v1",
        "environment_schema": "pqty.env/v1", "trace_schema": "pqty.trace/v1",
        "trace_report_schema": "pqty.trace-report/v1",
        "convergence_report_schema": "pqty.convergence-report/v1",
        "progress_schema": "pqty.progress/v1", "bundle_schema": "pqty.bundle/v1",
        "package_set": True,
    }))
elif "lock" in arguments:
    after("--output").write_text('{"schema":"pqty.lock/v1","stage":"exact"}')
elif "env" in arguments:
    with open(pathlib.Path(__file__).parent.parent / "environments", "a") as log:
        log.write("env\n")
    print(json.dumps({"schema": "pqty.env/v1", "fingerprint": "sha256:" + "a" * 64}))
elif "suggest" in arguments and (pathlib.Path(__file__).parent.parent / "no-network").exists():
    sys.exit("pqty: fetch https://backmatter.github.io/registry/registry.json: timeout: connect")
elif "suggest" in arguments:
    files = {name: [] for name in arguments[arguments.index("suggest") + 1:]}
    print(json.dumps({"schema": "pqty.suggestions/v1", "files": files}))
elif "converge" in arguments:
    inputs = json.loads(after("--trace").read_text())["inputs"]
    wanted = [
        {"requested": one["requested"], "kind": "tex", "reason": "no-provider"}
        for one in inputs if one["scope"] == "package"
    ]
    lacks = any(not one.get("optional") for one in inputs if one["scope"] == "package")
    print(json.dumps({
        "schema": "pqty.convergence-report/v1",
        "status": "unresolved" if lacks else "stable", "unresolved": wanted,
    }))
    sys.exit(lacks)
"#;

/// Write scripts that can be run into a directory.
pub fn install(directory: &Path, tools: &[(&str, &str)]) {
    fs::create_dir_all(directory).unwrap();
    for (name, body) in tools {
        let path = directory.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
