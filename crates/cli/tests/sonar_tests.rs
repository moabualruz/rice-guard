//! `rguard enroll` and `rguard report` against a local stand-in for the SonarQube Web API.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use assert_cmd::prelude::*;
use predicates::prelude::*;

type Requests = Arc<Mutex<Vec<String>>>;

/// Answer every request with the first route whose text starts the request line, 404 otherwise.
/// Returns the base URL and the requests seen, each as `METHOD path body`.
fn sonar(routes: &'static [(&'static str, u16, &'static str)]) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Requests::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let request = request.trim_end().trim_end_matches(" HTTP/1.1").to_string();
            let (mut length, mut authorized) = (0, false);
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end().to_ascii_lowercase();
                if header.is_empty() {
                    break;
                }
                if let Some(value) = header.strip_prefix("content-length: ") {
                    length = value.parse().unwrap();
                }
                authorized |= header.starts_with("authorization: basic ");
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let (status, answer) = match routes.iter().find(|r| request.starts_with(r.0)) {
                _ if !authorized => (401, "{}"),
                Some(route) => (route.1, route.2),
                None => (404, "{}"),
            };
            log.lock().unwrap().push(
                format!("{request} {}", String::from_utf8(body).unwrap())
                    .trim_end()
                    .to_string(),
            );
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
        }
    });
    (url, seen)
}

fn project(url: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        r#"version: "1"
project:
  name: demo
  languages: [rust]
  topology: monolith
  architecture: none
scanners:
  sonarqube:
    enabled: true
    host: {url}
    project_key: demo-key
"#
    );
    std::fs::write(dir.path().join(".rguard.yaml"), config).unwrap();
    dir
}

fn rguard(command: &str, dir: &Path) -> assert_cmd::assert::Assert {
    std::process::Command::cargo_bin("rguard")
        .unwrap()
        .args([command, dir.to_str().unwrap()])
        .env("SONARQUBE_TOKEN", "stand-in")
        .env("NO_PROXY", "127.0.0.1")
        .assert()
}

#[test]
fn enroll_creates_a_missing_project() {
    let (url, seen) = sonar(&[
        ("GET /api/projects/search", 200, r#"{"components":[]}"#),
        (
            "POST /api/projects/create",
            200,
            r#"{"project":{"key":"demo-key"}}"#,
        ),
    ]);
    let dir = project(&url);
    rguard("enroll", dir.path()).success();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "GET /api/projects/search?projects=demo-key",
            "POST /api/projects/create project=demo-key&name=demo"
        ]
    );
    let properties = std::fs::read_to_string(dir.path().join("sonar-project.properties")).unwrap();
    assert!(properties.contains("sonar.projectKey=demo-key\n"));
    assert!(dir.path().join("reports/demo/sonar-issues.json").exists());
}

#[test]
fn enroll_does_not_create_an_existing_project() {
    let (url, seen) = sonar(&[(
        "GET /api/projects/search",
        200,
        r#"{"components":[{"key":"demo-key","name":"demo"}]}"#,
    )]);
    let dir = project(&url);
    rguard("enroll", dir.path()).success();
    assert_eq!(
        *seen.lock().unwrap(),
        ["GET /api/projects/search?projects=demo-key"]
    );
    assert!(dir.path().join("sonar-project.properties").exists());
}

#[test]
fn enroll_fails_when_the_project_is_not_created() {
    let (url, _) = sonar(&[
        ("GET /api/projects/search", 200, r#"{"components":[]}"#),
        (
            "POST /api/projects/create",
            403,
            r#"{"errors":[{"msg":"Insufficient privileges"}]}"#,
        ),
    ]);
    let dir = project(&url);
    rguard("enroll", dir.path())
        .code(2)
        .stdout(predicate::str::contains("Project enrolled").not())
        .stderr(predicate::str::contains("Insufficient privileges"));
}

#[test]
fn report_writes_the_quality_gate() {
    let (url, _) = sonar(&[
        (
            "GET /api/qualitygates/project_status?projectKey=demo-key",
            200,
            r#"{"projectStatus":{"status":"ERROR","conditions":[]}}"#,
        ),
        (
            "GET /api/measures/component?component=demo-key",
            200,
            r#"{"component":{"measures":[{"metric":"bugs","value":"3"}]}}"#,
        ),
        (
            "GET /api/issues/search?componentKeys=demo-key",
            200,
            r#"{"total":1,"issues":[{"key":"k","rule":"r","severity":"BLOCKER","component":"c","message":"m","type":"BUG"}]}"#,
        ),
    ]);
    let dir = project(&url);
    rguard("report", dir.path())
        .success()
        .stdout(predicate::str::contains("Quality Gate: ERROR"));
    let status: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("reports/demo/sonar-status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(status["quality_gate_status"], "ERROR");
    assert_eq!(status["metrics"]["bugs"], "3");
    assert_eq!(status["total_critical"], 1);
    assert_eq!(status["critical_issues"][0]["severity"], "BLOCKER");
}
