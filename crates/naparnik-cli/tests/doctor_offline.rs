//! Exercises the actual offline CLI in an isolated project and home.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Command, Stdio};

use naparnik_testkit::MockServer;

const FAKE_KEY: &str = "fake-key-offline-doctor";

struct Sandbox {
    tmp: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let sb = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(sb.project_dir().join(".git")).unwrap();
        std::fs::create_dir_all(sb.tmp.path().join("home")).unwrap();
        sb
    }

    fn project_dir(&self) -> PathBuf {
        self.tmp.path().join("project")
    }

    fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    fn key_file(&self) -> PathBuf {
        self.config_dir().join("api_key")
    }

    fn run(&self, base_url: Option<&str>) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        let home = self.tmp.path().join("home");
        cmd.current_dir(self.project_dir())
            .env("NAPARNIK_CONFIG_DIR", self.config_dir())
            .env("NAPARNIK_DATA_DIR", self.tmp.path().join("data"))
            .env("NAPARNIK_WORKMATE_HOME", &home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .stdin(Stdio::null());
        if let Some(url) = base_url {
            cmd.env("NAPARNIK_BASE_URL", url);
        }
        let output = cmd.args(["doctor", "--offline"]).output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!stdout.contains(FAKE_KEY) && !stderr.contains(FAKE_KEY));
        Run {
            code: output.status.code(),
            stdout,
            stderr,
        }
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

#[test]
fn offline_doctor_skips_api_and_http_mcp() {
    let sb = Sandbox::new();
    let server = MockServer::start();
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        format!(
            "[mcp_servers.offline-test]\nurl = \"{}/mcp\"\nstartup_timeout_sec = 1\n",
            server.url()
        ),
    )
    .unwrap();
    std::fs::write(sb.key_file(), FAKE_KEY).unwrap();

    let r = sb.run(Some(&server.url()));
    assert_eq!(r.code, Some(0), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("Локальные проверки завершены"));
    assert!(r.stdout.contains("Связь с сервером и лимиты: пропущено"));
    assert!(r.stdout.contains("MCP: пропущено"));
    assert!(r.stdout.contains("Песочница команд: пропущено"));
    assert!(!r.stdout.contains(&server.url()));
    assert!(server.received().is_empty(), "offline mode sent a request");

    std::fs::remove_file(sb.key_file()).unwrap();
    let r = sb.run(Some(&server.url()));
    assert_eq!(r.code, Some(1), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("Ключ: не найден"));
    assert!(r.stdout.contains("Связь с сервером и лимиты: пропущено"));
    assert!(server.received().is_empty(), "offline mode sent a request");
}

#[cfg(unix)]
#[test]
fn offline_doctor_does_not_start_stdio_mcp() {
    let sb = Sandbox::new();
    let marker = sb.project_dir().join("mcp-started");
    std::fs::create_dir_all(sb.config_dir()).unwrap();
    std::fs::write(
        sb.config_dir().join("config.toml"),
        "[mcp_servers.offline-test]\ncommand = \"sh\"\n\
         args = [\"-c\", \"touch mcp-started\"]\nstartup_timeout_sec = 1\n",
    )
    .unwrap();
    let r = sb.run(None);
    assert_eq!(r.code, Some(1), "{}\n{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("MCP: пропущено"));
    assert!(!marker.exists(), "offline doctor started an MCP process");
}
