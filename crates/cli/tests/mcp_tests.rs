//! `rguard mcp` as an MCP client sees it: JSON-RPC over stdin and stdout of the real binary.
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use assert_cmd::prelude::*;
use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    /// `tools` is the whole PATH of the server, so no tool of this machine takes part.
    fn start(working_dir: &Path, tools: &Path) -> Self {
        let mut child = Command::cargo_bin("rguard")
            .unwrap()
            .arg("mcp")
            .current_dir(working_dir)
            .env("PATH", tools)
            // The noisiest log level: a log line on stdout would break the protocol, and `request` below.
            .env("RUST_LOG", "trace")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            stdin,
            stdout,
            id: 0,
        };
        let answer = client.request(
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "1"}}),
        );
        assert_eq!(answer["result"]["serverInfo"]["name"], "rguard", "{answer}");
        client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("stdout has a line that is not JSON ({e}): {line}"));
        assert_eq!(answer["id"], self.id, "{answer}");
        answer
    }

    /// Call a tool and parse the JSON text it returns.
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let answer = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let text = answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} failed: {answer}"));
        serde_json::from_str(text).unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let config = r#"version: "1"
project:
  name: demo
  languages: [rust]
  topology: monolith
  architecture: none
scanners:
  semgrep: {enabled: false}
  trivy: {enabled: false}
  gitleaks: {enabled: false}
  jscpd: {enabled: false}
  scc: {enabled: false}
"#;
    std::fs::write(dir.path().join(".rguard.yaml"), config).unwrap();
    dir
}

/// The server is started somewhere else than in the project, as an editor does.
#[test]
fn issues_of_a_scan_can_be_read_also_after_a_fix() {
    let (elsewhere, dir) = (tempfile::tempdir().unwrap(), project());
    let path = json!({"path": dir.path()});
    let mut client = Client::start(elsewhere.path(), elsewhere.path());

    let summary = client.tool("scan_project", path.clone());
    assert!(summary.is_object(), "{summary}");
    assert_eq!(client.tool("get_issues", path.clone()), json!([]));
    assert!(
        !elsewhere.path().join("reports").exists(),
        "the report belongs into the project"
    );

    client.tool("fix_preview", path.clone());
    assert_eq!(client.tool("get_issues", path), json!([]));
}

#[test]
fn get_issues_filters_and_limits() {
    let dir = project();
    let report = dir.path().join("reports/demo/20260101T000000Z");
    std::fs::create_dir_all(&report).unwrap();
    let issue = |id: &str, severity: &str| {
        json!({"id": id, "rule_id": "r", "severity": severity, "file_path": "src/lib.rs", "line": 1,
               "message": "m", "scanner": "semgrep",
               "evidence": {"matched_code": "let x = 1;", "context_before": [], "context_after": [],
                            "enclosing_function": null, "enclosing_class": null, "imports": []},
               "fix": {"auto_fixable": false, "auto_fix_tool": null, "auto_fix_category": null,
                       "suggested_replacement": null, "complexity": "trivial"},
               "verification": {"rerun_command": "true", "success_condition": "no findings"},
               "priority_score": 20, "priority_tier": "medium", "cross_file": false})
    };
    let issues = json!({"schema_version": "1.0",
        "issues": [issue("a", "warning"), issue("b", "error"), issue("c", "error")]});
    std::fs::write(report.join("issues.json"), issues.to_string()).unwrap();

    let mut client = Client::start(dir.path(), dir.path());
    let mut ids = |arguments: Value| -> Vec<String> {
        let found = client.tool("get_issues", arguments);
        let found = found.as_array().expect("an array").iter();
        found.map(|i| i["id"].as_str().unwrap().into()).collect()
    };
    assert_eq!(ids(json!({"path": dir.path()})), ["a", "b", "c"]);
    assert_eq!(
        ids(json!({"path": dir.path(), "severity": "error"})),
        ["b", "c"]
    );
    assert_eq!(
        ids(json!({"path": dir.path(), "severity": "error", "limit": 1})),
        ["b"]
    );
}

/// A fixer that reads its stdin must find it empty, not the messages of the MCP client.
#[cfg(unix)]
#[test]
fn a_tool_does_not_read_the_messages_of_the_client() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, tools) = (project(), tempfile::tempdir().unwrap());
    let tool = tools.path().join("cargo");
    let seen = tools.path().join("seen");
    let script = format!(
        "#!/bin/sh\nread -r line\nprintf 'ran:%s\\n' \"$line\" >>'{}'\n",
        seen.display()
    );
    std::fs::write(&tool, script).unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut client = Client::start(dir.path(), tools.path());
    let started = std::time::Instant::now();
    client.tool(
        "fix_preview",
        json!({"path": dir.path(), "category": "formatters"}),
    );
    assert!(
        started.elapsed().as_secs() < 60,
        "a tool waited for its timeout"
    );
    let seen = std::fs::read_to_string(seen).expect("the stand-in ran");
    assert!(seen.lines().all(|line| line == "ran:"), "{seen}");
}
