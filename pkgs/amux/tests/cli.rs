use assert_cmd::cargo::*;
use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tempfile::TempDir;
use tmux_interface::{CapturePane, NewSession, SendKeys, StdIO, Tmux};

struct TestEnv {
    _cache_dir: TempDir,
    _socket_dir: TempDir,
    _server: std::process::Child,
    cache_dir: String,
    socket_path: String,
    session_name: String,
    marker_counter: AtomicU32,
}

impl TestEnv {
    fn new(test_name: &str) -> Self {
        let cache_temp = TempDir::new().unwrap();
        let cache_dir = cache_temp.path().to_string_lossy().to_string();

        let socket_temp = TempDir::new().unwrap();
        let socket_path = socket_temp.path().join("tmux.sock");
        let socket_path = socket_path.to_string_lossy().to_string();

        let session_name = format!("amux-test-{}-{}", test_name, std::process::id());

        // Start tmux server in foreground mode (no daemon) so we can kill it on drop
        // Note: -D flag cannot be combined with a command, so we start the server first
        let server = Tmux::new()
            .file("/dev/null")
            .socket_path(&socket_path)
            .no_daemon()
            .stdin(Some(StdIO::Null))
            .stdout(Some(StdIO::Null))
            .stderr(Some(StdIO::Null))
            .spawn()
            .expect("failed to start tmux server");

        // Wait for server to be ready by retrying session creation
        retry(100, || {
            Tmux::new()
                .file("/dev/null")
                .socket_path(&socket_path)
                .command(
                    NewSession::new()
                        .detached()
                        .session_name(&session_name)
                        .shell_command("bash --norc --noprofile"),
                )
                .output()
        })
        .expect("failed to create tmux session");

        let env = Self {
            _cache_dir: cache_temp,
            _socket_dir: socket_temp,
            _server: server,
            cache_dir,
            socket_path,
            session_name,
            marker_counter: AtomicU32::new(0),
        };

        // Wait for shell to be ready
        env.run_and_wait(":");

        env
    }

    fn tmux(&self) -> Tmux<'_> {
        Tmux::new().file("/dev/null").socket_path(&self.socket_path)
    }

    pub fn status_line(&self) -> String {
        let mut cmd = cargo_bin_cmd!();
        cmd.env("XDG_CACHE_HOME", &self.cache_dir)
            .args(["status-line"]);
        let output = cmd
            .assert()
            .append_context("pane content", self.capture_pane())
            .success()
            .get_output()
            .clone();
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    /// Run hook command inside the tmux session's shell.
    /// The shell stays alive, so its PID (the parent of the hook) remains valid.
    pub fn run_hook(&self, stdin: &str) -> String {
        self.run_hook_args(&["--agent", "claude"], stdin)
    }

    pub fn run_hook_args(&self, args: &[&str], stdin: &str) -> String {
        let bin_path = cargo_bin!("amux");
        let out_file = format!("{}/stdout.txt", self.cache_dir);
        let extra = args.join(" ");
        let cmd = format!(
            "printf '%s' '{}' | XDG_CACHE_HOME={} {} hook {} >{}",
            stdin.replace('\'', "'\\''"),
            self.cache_dir,
            bin_path.display(),
            extra,
            out_file,
        );
        self.run_and_wait(&cmd);
        std::fs::read_to_string(&out_file).unwrap_or_default()
    }

    /// Run a command and wait for it to complete using a marker
    fn run_and_wait(&self, cmd: &str) {
        let id = self.marker_counter.fetch_add(1, Ordering::Relaxed);
        // Use printf to add a prefix that won't appear in the command line itself
        self.send_keys(&format!("{cmd} && printf 'DONE:%s\\n' {id}"));
        self.wait_for_marker(&format!("DONE:{id}"));
    }

    fn send_keys(&self, keys: &str) {
        // Build send-keys command manually since tmux_interface's SendKeys
        // only supports a single key parameter
        let mut cmd = SendKeys::new().target_pane(&self.session_name).build();
        cmd.push_param(keys);
        cmd.push_param("Enter");

        self.tmux()
            .command(cmd)
            .output()
            .expect("failed to send keys");
    }

    fn capture_pane(&self) -> String {
        let output = self
            .tmux()
            .command(CapturePane::new().stdout().target_pane(&self.session_name))
            .stdout(Some(StdIO::Piped))
            .output()
            .expect("failed to capture pane");
        String::from_utf8_lossy(&output.0.stdout).to_string()
    }

    /// Poll until marker appears in pane output.
    /// Markers are base64 encoded in commands, so they only appear once (decoded) in output.
    fn wait_for_marker(&self, marker: &str) {
        retry(100, || {
            let content = self.capture_pane();
            if content.contains(marker) {
                Ok(())
            } else {
                Err(content)
            }
        })
        .map_err(|content| anyhow::anyhow!("marker '{}' never appeared in pane: {content}", marker))
        .unwrap();
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = self._server.kill();
        let _ = self._server.wait();
    }
}

fn retry<T, E>(max_attempts: u32, mut f: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let mut last_err = None;
    for _ in 0..max_attempts {
        match f() {
            Ok(val) => return Ok(val),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    Err(last_err.unwrap())
}

#[test]
fn test_status_line_empty() {
    let env = TestEnv::new("empty");

    insta::assert_snapshot!(env.status_line(), @"");
}

#[test]
fn test_status_line_working() {
    let env = TestEnv::new("working");

    env.run_hook(r#"{ "hook_event_name": "UserPromptSubmit" }"#);

    insta::assert_snapshot!(env.status_line(), @"#[fg=#585b70,bold] 1#[default]");
}

#[test]
fn test_status_line_waiting() {
    let env = TestEnv::new("waiting");

    env.run_hook(
        r#"{ "hook_event_name": "Notification", "notification_type": "permission_request" }"#,
    );

    insta::assert_snapshot!(env.status_line(), @"#[fg=#f38ba8,bold]󰀦 1#[default]");
}

#[test]
fn test_status_line_idle() {
    let env = TestEnv::new("idle");

    assert_eq!(env.run_hook(r#"{ "hook_event_name": "UserPromptSubmit" }"#), "");
    assert_eq!(env.run_hook(r#"{ "hook_event_name": "Stop" }"#), "");

    insta::assert_snapshot!(env.status_line(), @"#[fg=#cdd6f4,bold]󰒲 1#[default]");
}

#[test]
fn test_portable_pre_and_post_tool_use_question() {
    let env = TestEnv::new("portable-question");

    let out = env.run_hook_args(
        &["--agent", "agy"],
        r#"{ "hook_event_name": "PreToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t1", "tool_name": "ask_question", "tool_input": {} }"#,
    );
    assert_eq!(out, "");
    insta::assert_snapshot!(env.status_line(), @"#[fg=#f38ba8,bold]󰀦 1#[default]");

    let out = env.run_hook_args(
        &["--agent", "agy"],
        r#"{ "hook_event_name": "PostToolUse", "session_id": "s1", "cwd": "/repo", "tool_use_id": "t1", "tool_name": "ask_question", "tool_input": {}, "tool_result": {} }"#,
    );
    assert_eq!(out, "");
    insta::assert_snapshot!(env.status_line(), @"#[fg=#585b70,bold] 1#[default]");
}
