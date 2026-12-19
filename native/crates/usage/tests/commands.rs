//! Command-port tests. Every credential is synthetic and every HTTP request
//! goes to a local `TcpListener`; no real assistant data or endpoint is used.

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use commandeer_usage::{
    AGY_NOT_FOUND, AGY_SIGNED_OUT, AntigravityUsage, Clock, ProcessError, ProcessLauncher,
    ProcessOutput, ProcessSpec, RandomSource, ReqwestClient, UsageContext, UsageEndpoints,
    UsageEnvironment, UsageSession, WindowsProcessLauncher, antigravity::fetch_antigravity_usage,
    claude::fetch_claude_usage, codex::fetch_codex_usage, find_agy,
};

struct RecordedRequest {
    head: String,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn request_line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }
}

struct LocalServer {
    url: String,
    request: Arc<Mutex<RecordedRequest>>,
    handle: Option<JoinHandle<()>>,
}

impl LocalServer {
    fn start(status: u16, headers: &[(&str, &str)], body: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let body = body.to_owned();
        let request = Arc::new(Mutex::new(RecordedRequest {
            head: String::new(),
        }));
        let request_clone = request.clone();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let head = read_head(&mut stream);
            request_clone.lock().unwrap().head = head;
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                403 => "Forbidden",
                429 => "Too Many Requests",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let mut response = format!("HTTP/1.1 {status} {reason}\r\n");
            for (key, value) in &headers {
                response.push_str(&format!("{key}: {value}\r\n"));
            }
            response.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            ));
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        Self {
            url: format!("http://{address}/usage"),
            request,
            handle: Some(handle),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn finish(mut self) -> RecordedRequest {
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap();
        }
        RecordedRequest {
            head: self.request.lock().unwrap().head.clone(),
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
        if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        1_000_000
    }
}

struct FixedRandom;
impl RandomSource for FixedRandom {
    fn next_unit(&self) -> f64 {
        0.5
    }
}

struct FakeProcess {
    result: Result<ProcessOutput, ProcessError>,
    specs: Mutex<Vec<ProcessSpec>>,
}

impl FakeProcess {
    fn new(result: Result<ProcessOutput, ProcessError>) -> Arc<Self> {
        Arc::new(Self {
            result,
            specs: Mutex::new(Vec::new()),
        })
    }
}

impl ProcessLauncher for FakeProcess {
    fn run(&self, spec: &ProcessSpec) -> Result<ProcessOutput, ProcessError> {
        self.specs.lock().unwrap().push(spec.clone());
        self.result.clone()
    }
}

fn env_with_home(home: &Path) -> UsageEnvironment {
    UsageEnvironment::from_pairs([("USERPROFILE", home.as_os_str().to_owned())])
}

fn context(
    env: UsageEnvironment,
    cache_dir: &Path,
    claude_url: &str,
    codex_url: &str,
    process: Arc<dyn ProcessLauncher>,
) -> UsageContext {
    let mut context = UsageContext::new(
        env,
        cache_dir.to_path_buf(),
        Arc::new(FixedClock),
        Arc::new(FixedRandom),
        Arc::new(ReqwestClient::new()),
        process,
    );
    context.endpoints = UsageEndpoints {
        claude_usage: claude_url.to_owned(),
        codex_usage: codex_url.to_owned(),
    };
    context
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

#[test]
fn claude_fetches_synthetic_credentials_from_local_listener() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_file(
        &home.join(".claude").join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"synthetic-claude-token"}}"#,
    );
    let server = LocalServer::start(
        200,
        &[("Content-Type", "application/json")],
        r#"{
            "five_hour":{"utilization":24.5,"resets_at":"2026-08-08T17:00:00Z"},
            "seven_day":{"utilization":81.0,"resets_at":"2026-08-12T09:00:00Z"}
        }"#,
    );
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        server.url(),
        "http://127.0.0.1:1/unused",
        process,
    );
    let usage = fetch_claude_usage(&ctx).unwrap();
    assert_eq!(usage.limits.len(), 2);
    assert_eq!(usage.limits[0].kind, "session");
    assert_eq!(usage.limits[0].percent, 24.5);
    assert_eq!(usage.limits[1].kind, "weekly_all");
    assert_eq!(usage.limits[1].severity, "warning");
    let request = server.finish();
    assert!(request.request_line().starts_with("GET /usage "));
    assert_eq!(
        request.header("authorization").as_deref(),
        Some("Bearer synthetic-claude-token")
    );
    assert_eq!(
        request.header("anthropic-beta").as_deref(),
        Some("oauth-2025-04-20")
    );
    assert_eq!(
        request.header("content-type").as_deref(),
        Some("application/json")
    );
}

#[test]
fn claude_rate_limit_and_status_error_strings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_file(
        &home.join(".claude").join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"synthetic-claude-token"}}"#,
    );
    let process = || FakeProcess::new(Err(ProcessError::Failed("unused".into())));

    let server = LocalServer::start(429, &[("Retry-After", "77")], "{}");
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        server.url(),
        "http://127.0.0.1:1/unused",
        process(),
    );
    assert_eq!(
        fetch_claude_usage(&ctx).unwrap_err(),
        "rate limited; retry after 77s"
    );
    let _ = server.finish();

    let server = LocalServer::start(429, &[], "{}");
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        server.url(),
        "http://127.0.0.1:1/unused",
        process(),
    );
    assert_eq!(
        fetch_claude_usage(&ctx).unwrap_err(),
        "rate limited; retry after 300s"
    );
    let _ = server.finish();

    let server = LocalServer::start(500, &[], "{}");
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        server.url(),
        "http://127.0.0.1:1/unused",
        process(),
    );
    assert_eq!(
        fetch_claude_usage(&ctx).unwrap_err(),
        "usage endpoint returned 500 Internal Server Error"
    );
    let _ = server.finish();
}

#[test]
fn claude_missing_credentials_and_token_messages() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        "http://127.0.0.1:1/unused",
        "http://127.0.0.1:1/unused",
        process.clone(),
    );
    let error = fetch_claude_usage(&ctx).unwrap_err();
    assert!(error.starts_with("read "));
    assert!(error.contains(".credentials.json"));

    write_file(
        &home.join(".claude").join(".credentials.json"),
        r#"{"other":true}"#,
    );
    assert_eq!(
        fetch_claude_usage(&ctx).unwrap_err(),
        "no Claude OAuth access token found"
    );

    write_file(
        &home.join(".claude").join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"synthetic-claude-token"}}"#,
    );
    write_file(&home.join(".claude").join(".credentials.json"), "{broken");
    let error = fetch_claude_usage(&ctx).unwrap_err();
    assert!(error.starts_with("parse credentials:"));
    assert!(!error.contains("synthetic-claude-token"));
}

#[test]
fn codex_prefers_current_auth_and_sends_synthetic_account_header() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    write_file(
        &home.join(".codex").join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-codex-token","account_id":"synthetic-account"}}"#,
    );
    write_file(
        &home.join(".Codex").join(".credentials.json"),
        r#"{"access_token":"synthetic-legacy-token","account_id":"legacy-account"}"#,
    );
    let server = LocalServer::start(
        200,
        &[("Content-Type", "application/json")],
        r#"{
            "email":"private@example.com",
            "user_id":"private-user",
            "plan_type":"plus",
            "rate_limit":{
                "allowed":true,
                "limit_reached":false,
                "primary_window":{"used_percent":7,"limit_window_seconds":18000,"reset_at":1783944000},
                "secondary_window":null
            },
            "additional_rate_limits":null,
            "credits":{"has_credits":true,"unlimited":false,"balance":"12.50"}
        }"#,
    );
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let ctx = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        "http://127.0.0.1:1/unused",
        server.url(),
        process,
    );
    let usage = fetch_codex_usage(&ctx).unwrap();
    assert_eq!(usage.plan_type.as_deref(), Some("plus"));
    assert_eq!(
        usage
            .rate_limit
            .as_ref()
            .and_then(|limit| limit.primary_window.as_ref())
            .map(|window| window.used_percent),
        Some(7)
    );
    let serialized = serde_json::to_string(&usage).unwrap();
    assert!(!serialized.contains("private@example.com"));
    assert!(!serialized.contains("private-user"));
    let request = server.finish();
    assert_eq!(
        request.header("authorization").as_deref(),
        Some("Bearer synthetic-codex-token")
    );
    assert_eq!(
        request.header("chatgpt-account-id").as_deref(),
        Some("synthetic-account")
    );
}

#[test]
fn codex_legacy_credentials_fallback_and_error_strings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let process = || FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let ctx = || {
        context(
            env_with_home(&home),
            &dir.path().join("cache"),
            "http://127.0.0.1:1/unused",
            "http://127.0.0.1:1/unused",
            process(),
        )
    };

    let error = fetch_codex_usage(&ctx()).unwrap_err();
    assert!(error.starts_with("Codex credentials not found — "));
    assert!(error.contains(".codex"));
    assert!(error.contains(".Codex"));

    write_file(
        &home.join(".Codex").join(".credentials.json"),
        r#"{"access_token":"synthetic-legacy-token"}"#,
    );
    let server = LocalServer::start(401, &[], "{}");
    let mut healthy = ctx();
    healthy.endpoints.codex_usage = server.url().to_owned();
    assert_eq!(
        fetch_codex_usage(&healthy).unwrap_err(),
        "Codex login expired — run `codex login` and try again"
    );
    let request = server.finish();
    assert_eq!(
        request.header("authorization").as_deref(),
        Some("Bearer synthetic-legacy-token")
    );
    assert!(request.header("chatgpt-account-id").is_none());

    let server = LocalServer::start(429, &[("Retry-After", "9")], "{}");
    let mut limited = ctx();
    limited.endpoints.codex_usage = server.url().to_owned();
    assert_eq!(
        fetch_codex_usage(&limited).unwrap_err(),
        "rate limited; retry after 9s"
    );
    let _ = server.finish();

    let server = LocalServer::start(500, &[], "{}");
    let mut failing = ctx();
    failing.endpoints.codex_usage = server.url().to_owned();
    assert_eq!(
        fetch_codex_usage(&failing).unwrap_err(),
        "Codex usage endpoint returned 500 Internal Server Error"
    );
    let _ = server.finish();

    write_file(
        &home.join(".codex").join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-codex-token","account_id":"bad\naccount"}}"#,
    );
    let error = fetch_codex_usage(&ctx()).unwrap_err();
    assert!(error.starts_with("invalid Codex account id:"));
    assert!(!error.contains("bad"));
}

const AGY_SAMPLE: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"...","command":{"name":"usage","data":{"groups":[
    {"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon","buckets":[
        {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.9273,"reset_time":"2026-12-15T15:49:26Z"},
        {"id":"gemini-5h","window":"5h","remaining_fraction":0.96,"reset_time":"2026-12-09T12:41:58Z"}]}]}}}"#;

fn antigravity_context(
    env: UsageEnvironment,
    cache_dir: &Path,
    process: Arc<FakeProcess>,
) -> UsageContext {
    let mut context = UsageContext::new(
        env,
        cache_dir.to_path_buf(),
        Arc::new(FixedClock),
        Arc::new(FixedRandom),
        Arc::new(ReqwestClient::new()),
        process,
    );
    context.endpoints = UsageEndpoints::default();
    context
}

#[test]
fn antigravity_discovers_cli_runs_with_log_file_and_parses() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let install = home.join(".local").join("bin").join("agy.exe");
    write_file(&install, "synthetic placeholder");
    let env = env_with_home(&home);
    let process = FakeProcess::new(Ok(ProcessOutput {
        success: true,
        status: "exit code: 0".into(),
        stdout: AGY_SAMPLE.as_bytes().to_vec(),
        stderr: Vec::new(),
    }));
    let cache_dir = dir.path().join("cache");
    let mut context = antigravity_context(env, &cache_dir, process.clone());
    context.endpoints = UsageEndpoints::default();
    assert_eq!(find_agy(&context), Some(install.clone()));
    let usage: AntigravityUsage = fetch_antigravity_usage(&context).unwrap();
    assert_eq!(usage.groups.len(), 1);
    assert_eq!(usage.groups[0].limits.len(), 2);

    let specs = process.specs.lock().unwrap();
    assert_eq!(specs.len(), 1);
    let spec = &specs[0];
    assert_eq!(spec.program, install);
    assert_eq!(spec.timeout, Duration::from_secs(30));
    assert_eq!(spec.args[0], "--log-file");
    assert_eq!(
        spec.args[1],
        cache_dir.join("agy-usage.log").as_os_str().to_owned()
    );
    assert_eq!(spec.args[2], "usage");
    assert_eq!(spec.args[3], "--json");
    assert!(cache_dir.is_dir());
}

#[test]
fn antigravity_path_lookup_precedes_home_install_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let home_install = home.join(".agy").join("bin").join("agy.exe");
    write_file(&home_install, "placeholder");
    let path_dir = dir.path().join("path-bin");
    let path_install = path_dir.join("agy.exe");
    write_file(&path_install, "placeholder");
    let env = UsageEnvironment::from_pairs([
        ("HOME", home.as_os_str().to_owned()),
        ("PATH", path_dir.as_os_str().to_owned()),
    ]);
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let context = antigravity_context(env, &dir.path().join("cache"), process);
    assert_eq!(find_agy(&context), Some(path_install));
}

#[test]
fn antigravity_missing_cli_and_failure_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let context = antigravity_context(env_with_home(&home), &dir.path().join("cache"), process);
    assert_eq!(
        fetch_antigravity_usage(&context).unwrap_err(),
        AGY_NOT_FOUND
    );

    write_file(
        &home.join(".local").join("bin").join("agy.exe"),
        "placeholder",
    );

    let timeout = FakeProcess::new(Err(ProcessError::Timeout));
    let context = antigravity_context(env_with_home(&home), &dir.path().join("cache"), timeout);
    assert_eq!(
        fetch_antigravity_usage(&context).unwrap_err(),
        "agy usage timed out"
    );

    let spawn_failure = FakeProcess::new(Err(ProcessError::Failed("spawn failure".into())));
    let context = antigravity_context(
        env_with_home(&home),
        &dir.path().join("cache"),
        spawn_failure,
    );
    assert_eq!(
        fetch_antigravity_usage(&context).unwrap_err(),
        "run agy: spawn failure"
    );

    let signed_out = FakeProcess::new(Ok(ProcessOutput {
        success: false,
        status: "exit code: 1".into(),
        stdout: Vec::new(),
        stderr: b"error: You are not logged in".to_vec(),
    }));
    let context = antigravity_context(env_with_home(&home), &dir.path().join("cache"), signed_out);
    assert_eq!(
        fetch_antigravity_usage(&context).unwrap_err(),
        AGY_SIGNED_OUT
    );

    let exited = FakeProcess::new(Ok(ProcessOutput {
        success: false,
        status: "exit code: 2".into(),
        stdout: Vec::new(),
        stderr: b"first line\nbackend unavailable\n".to_vec(),
    }));
    let context = antigravity_context(env_with_home(&home), &dir.path().join("cache"), exited);
    assert_eq!(
        fetch_antigravity_usage(&context).unwrap_err(),
        "agy usage exited with exit code: 2: backend unavailable"
    );
}

#[test]
fn session_complete_never_persists_synthetic_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let store = Arc::new(commandeer_usage::MemoryStore::new());
    let process = FakeProcess::new(Err(ProcessError::Failed("unused".into())));
    let context = context(
        env_with_home(&home),
        &dir.path().join("cache"),
        "http://127.0.0.1:1/unused",
        "http://127.0.0.1:1/unused",
        process,
    );
    let mut session = UsageSession::new(context, Some(store.clone()));
    session.complete_claude(Err("parse credentials: expected value".into()));
    session.complete_codex(Err("no Codex OAuth access token found".into()));
    for (key, value) in store.snapshot() {
        assert!(!key.contains("token"));
        assert!(!value.contains("synthetic-claude-token"));
        assert!(!value.contains("synthetic-account"));
    }
}

#[cfg(target_os = "windows")]
#[test]
fn windows_process_launcher_runs_synthetic_command_without_console() {
    let output = WindowsProcessLauncher
        .run(&ProcessSpec {
            program: std::path::PathBuf::from("cmd.exe"),
            args: vec!["/C".into(), "echo synthetic-output".into()],
            timeout: Duration::from_secs(10),
        })
        .unwrap();
    assert!(output.success);
    assert!(String::from_utf8_lossy(&output.stdout).contains("synthetic-output"));
}
