//! Directories for one test, and running commands in them with and without the sandbox.

#![allow(dead_code)] // Each test file uses a part.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
use naparnik_core::sandbox::{CommandSandbox, PolicyInputs, SandboxPolicy};
use naparnik_core::tool::{Tool, ToolContext};
use naparnik_tools::RunCommand;
use naparnik_tools::command::{SystemProbeRunner, WindowsBackend};
use naparnik_winsandbox::sddl;
use serde_json::json;

pub struct Stand {
    tmp: Option<tempfile::TempDir>,
    /// Without `\\?\`, as a user writes it.
    pub base: PathBuf,
    pub project: PathBuf,
    pub outside: PathBuf,
    /// `[sandbox] writable`.
    pub extra: PathBuf,
    pub data: PathBuf,
    pub sandbox: Arc<CommandSandbox>,
}

/// A process of a test, ended with it, also when the test fails.
pub struct Ended(pub std::process::Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Tells the beating process to end ([`Stand::beating`]) before its directory goes, also when the
/// test fails.
impl Drop for Stand {
    fn drop(&mut self) {
        // It holds the data directory, which could not be removed.
        self.sandbox.close();
        if self.tmp.is_some() && self.beats() > 0 {
            let _ = fs::write(self.project.join("stop.txt"), "");
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// Asks Windows for each of `rights` to process `pid`, and does nothing with them.
pub fn open(rights: &str, pid: u32) -> String {
    format!(
        "$k = Add-Type -PassThru -Namespace Probe -Name Calls -MemberDefinition \
         '[DllImport(\"kernel32.dll\", SetLastError = true)] \
         public static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);'; \
         foreach ($right in {rights}) {{ \
           $handle = $k::OpenProcess($right, $false, {pid}); \
           $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error(); \
           if ($handle -eq [IntPtr]::Zero) {{ \"right ${{right}}: refused $code\" }} \
           else {{ \"right ${{right}}: open\" }} }}"
    )
}

/// Makes `link` a junction to the directory `target`.
pub fn junction(link: &Path, target: &Path) {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// The user of this process, as `icacls` takes it.
pub fn this_user() -> String {
    let command = "[Security.Principal.WindowsIdentity]::GetCurrent().User.Value";
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", command])
        .output()
        .unwrap();
    let sid = String::from_utf8(out.stdout).unwrap();
    assert!(sid.starts_with("S-1-"), "{sid}");
    format!("*{}", sid.trim())
}

/// What `naparnik sandbox clean [path]` says.
pub fn clean(s: &Stand, path: Option<&Path>) -> String {
    let done = Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .args(["sandbox", "clean"])
        .args(path)
        .current_dir(&s.outside)
        .env("NAPARNIK_CONFIG_DIR", s.config())
        .env("NAPARNIK_DATA_DIR", &s.data)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(done.status.success(), "{text}");
    text
}

/// The exit code in a tool result.
pub fn finished(out: &str) -> Option<i32> {
    let first = out.lines().next()?;
    first.strip_prefix("exit code: ")?.trim().parse().ok()
}

/// Every file and directory below `root` (links not followed): size, time and contents.
pub fn tree(root: &Path) -> BTreeMap<PathBuf, (Option<SystemTime>, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            out.insert(path, (None, Vec::new()));
        } else {
            let mut stream = path.clone().into_os_string();
            stream.push(":s");
            let mut contents = fs::read(&path).unwrap_or_default();
            contents.extend(fs::read(stream).unwrap_or_default());
            out.insert(path, (meta.modified().ok(), contents));
        }
    }
    out
}

/// The access list and integrity label of every file and directory below `root`; a link is left out.
pub fn access_lists(root: &Path) -> Vec<(PathBuf, String)> {
    let mut paths: Vec<PathBuf> = tree(root).into_keys().collect();
    paths.retain(|p| !fs::symlink_metadata(p).unwrap().file_type().is_symlink());
    let list = |p: PathBuf| {
        let text = sddl(&p).unwrap();
        (p, text)
    };
    paths.into_iter().map(list).collect()
}

impl Stand {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let text = base.to_str().unwrap().trim_start_matches(r"\\?\");
        let base = PathBuf::from(text);
        for dir in ["project/old/deep", "outside/sub", "extra", "home", "data"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        fs::write(base.join("project/old.txt"), "old").unwrap();
        fs::write(base.join("project/old/deep/x.txt"), "old").unwrap();
        fs::write(base.join("outside/keep.txt"), "kept").unwrap();
        fs::write(base.join("outside/sub/x.txt"), "x").unwrap();
        junction(&base.join("project").join("link"), &base.join("outside"));
        let mut stand = Self::at(&base);
        stand.tmp = Some(tmp);
        stand
    }

    /// In the directories another stand has made.
    pub fn at(base: &Path) -> Self {
        let mut stand = Self {
            tmp: None,
            base: base.to_path_buf(),
            project: base.join("project"),
            outside: base.join("outside"),
            extra: base.join("extra"),
            data: base.join("data"),
            sandbox: Arc::new(CommandSandbox::off()),
        };
        stand.sandbox = stand.sandbox_for(&stand.project);
        stand
    }

    /// The project is a git repository with one commit and has project settings.
    pub fn with_repository() -> Self {
        let s = Self::new();
        for dir in [".workmate", ".naparnik"] {
            fs::create_dir(s.project.join(dir)).unwrap();
        }
        fs::write(s.project.join(".workmate/settings_naparnik.toml"), "\n").unwrap();
        fs::write(s.project.join(".naparnik/config.toml"), "\n").unwrap();
        for args in [
            &["init", "-q", "--template="][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["config", "core.autocrlf", "false"],
            &["add", "old.txt"],
            &["commit", "-q", "-m", "first"],
        ] {
            let out = Command::new("git")
                .args(args)
                .current_dir(&s.project)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        }
        fs::create_dir(s.project.join(r".git\hooks")).unwrap();
        s
    }

    /// The program's settings directory; not made by [`Self::new`].
    pub fn config(&self) -> PathBuf {
        self.base.join("config")
    }

    /// `CONFIG` and `DATA` in `command` are the program's own directories.
    pub fn with_own_dirs(&self, command: &str) -> String {
        command
            .replace("CONFIG", &self.config().display().to_string())
            .replace("DATA", &self.data.display().to_string())
    }

    pub fn sandbox_for(&self, project: &Path) -> Arc<CommandSandbox> {
        self.sandbox_with(project, &self.extra)
    }

    /// With `[sandbox] writable = [writable]`.
    pub fn sandbox_with(&self, project: &Path, writable: &Path) -> Arc<CommandSandbox> {
        Self::sandbox_under(self.policy(project, writable))
    }

    pub fn policy(&self, project: &Path, writable: &Path) -> SandboxPolicy {
        self.policy_with(project, vec![writable.to_path_buf()])
    }

    /// With `[sandbox] writable = writable`.
    pub fn policy_with(&self, project: &Path, writable: Vec<PathBuf>) -> SandboxPolicy {
        let settings = SandboxSettings {
            windows: true,
            writable,
            ..SandboxSettings::default()
        };
        SandboxPolicy::build(PolicyInputs {
            project_root: project,
            home: Some(&self.base.join("home")),
            dirs: &Dirs {
                config: self.config(),
                data: self.data.clone(),
            },
            protected_files: &[],
            temp_dir: &std::env::temp_dir(),
            settings: &settings,
        })
    }

    pub fn sandbox_under(policy: SandboxPolicy) -> Arc<CommandSandbox> {
        let program = PathBuf::from(env!("CARGO_BIN_EXE_naparnik"));
        Arc::new(CommandSandbox::new(
            SandboxMode::Auto,
            policy,
            Arc::new(WindowsBackend::with_program(Some(program))),
            &SystemProbeRunner,
        ))
    }

    /// `O\`, `P\` and `C\` at the start of a path are the directory outside, the project and the
    /// writable directory.
    fn filled(&self, command: &str) -> String {
        let mut out = command.to_owned();
        for (name, dir) in [
            ("O", &self.outside),
            ("P", &self.project),
            ("C", &self.extra),
        ] {
            for before in ["'", " ", ">", r"\\?\"] {
                let dir = format!(r"{before}{}\", dir.display());
                out = out.replace(&format!(r"{before}{name}\"), &dir);
            }
        }
        out
    }

    pub async fn run_for(
        &self,
        sandbox: &Arc<CommandSandbox>,
        command: &str,
        timeout: Duration,
    ) -> String {
        let mut ctx = ToolContext::new(self.project.clone(), self.project.clone());
        ctx.sandbox = Arc::clone(sandbox);
        let args = json!({"command": self.filled(command), "timeout_sec": timeout.as_secs()});
        RunCommand.run(args, &ctx).await.text
    }

    pub async fn run_in(&self, sandbox: &Arc<CommandSandbox>, command: &str) -> String {
        self.run_for(sandbox, command, Duration::from_secs(300))
            .await
    }

    pub async fn plain(&self, command: &str) -> String {
        self.run_in(&Arc::new(CommandSandbox::off()), command).await
    }

    pub async fn sandboxed(&self, command: &str) -> String {
        self.run_in(&self.sandbox, command).await
    }

    /// Files, contents, times and access lists outside the project, and what came into it.
    pub fn outside_state(&self) -> String {
        let came = ["hard.txt", "moved.txt"].map(|name| self.project.join(name).exists());
        format!(
            "{:?}{:?}{came:?}",
            tree(&self.outside),
            access_lists(&self.outside)
        )
    }

    pub fn beats(&self) -> u64 {
        fs::metadata(self.project.join("beats.txt")).map_or(0, |m| m.len())
    }

    /// Starts a process of its own that writes five times a second, and then does `then`. In the
    /// same console: whether a new one opens in the sandbox is another question
    /// (`a_console_of_its_own_is_measured`). Whatever goes wrong in a test, the process ends by
    /// itself after a minute, and at once when there is a file `stop.txt`.
    pub fn beating(&self, then: &str) -> String {
        format!(
            "$p = Start-Process -NoNewWindow -PassThru powershell -ArgumentList '-NoProfile', \
             '-Command', '$end = (Get-Date).AddSeconds(60); while ((Get-Date) -lt $end -and \
             -not (Test-Path stop.txt)) {{ Add-Content beats.txt x; Start-Sleep -Milliseconds 200 \
             }}'; \"started $($p.Id)\"; {then}"
        )
    }

    /// [`Self::beating`], and the command itself waits longer than any test lets it.
    pub fn beating_forever(&self) -> String {
        self.beating("Start-Sleep 60")
    }

    /// [`Self::beating`], and the command ends as soon as the process writes.
    pub fn beating_in_the_background(&self) -> String {
        self.beating(
            "for ($n = 0; $n -lt 200 -and -not (Test-Path beats.txt); $n++) \
             { Start-Sleep -Milliseconds 100 }; exit 0",
        )
    }

    pub fn wait_for_beats(&self) {
        for _ in 0..300 {
            if self.beats() > 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no beats");
    }

    pub fn assert_beats_have_stopped(&self, about: &str) {
        std::thread::sleep(Duration::from_secs(1));
        let beats = self.beats();
        assert!(beats > 0, "it never started: {about}");
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(self.beats(), beats, "still running: {about}");
    }
}
