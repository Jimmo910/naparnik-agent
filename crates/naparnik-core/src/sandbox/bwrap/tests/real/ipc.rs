//! `--unshare-ipc`: the shared memory of the system is out of a command's sight.

use super::*;

/// A System V shared memory segment the test made outside the sandbox, removed by its own id
/// when dropped (also when the test fails).
struct Segment(String);

impl Segment {
    fn new() -> Self {
        let out = Command::new("ipcmk")
            .args(["-M", "4096"])
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(out.status.success(), "ipcmk failed: {out:?}");
        // "Shared memory id: 12"
        let said = String::from_utf8(out.stdout).unwrap();
        let id = said.split_whitespace().last().unwrap();
        assert!(id.parse::<u64>().is_ok(), "no id in: {said}");
        Self(id.to_owned())
    }

    /// Whether `table` (the text of `/proc/sysvipc/shm`: a header, then `key shmid ...`) lists it.
    fn listed_in(&self, table: &str) -> bool {
        table
            .lines()
            .skip(1)
            .any(|line| line.split_whitespace().nth(1) == Some(self.0.as_str()))
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        let _ = Command::new("ipcrm").args(["-m", &self.0]).status();
    }
}

/// Whether the util-linux tools of [`Segment`] run here; otherwise a visible skip.
fn have_ipc_tools() -> bool {
    let ok = ["ipcmk", "ipcrm"].iter().all(|tool| {
        Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if !ok {
        skip("no ipcmk and ipcrm (util-linux)");
    }
    ok
}

const TABLE: &str = "/proc/sysvipc/shm";

/// A segment of the system is listed outside and not inside, with and without the network. The
/// same command without `--unshare-ipc` does list it: it is the flag that hides it.
#[test]
fn a_shared_memory_segment_of_the_system_is_not_visible() {
    let Some(b) = backend() else { return };
    if !have_ipc_tools() {
        return;
    }
    let f = fixture("proj", "tmp");
    let segment = Segment::new();
    let outside = fs::read_to_string(TABLE).unwrap();
    assert!(segment.listed_in(&outside), "control: {outside}");
    let argv = ["cat", TABLE].map(str::to_owned);
    for network in [false, true] {
        let mut wrapped = b.wrap(&policy(&f, network), &argv).unwrap();
        let (ok, inside) = execute(&wrapped, &f.project);
        assert!(ok && inside.contains("shmid"), "no table: {inside}");
        assert!(!segment.listed_in(&inside), "network {network}: {inside}");
        wrapped.retain(|arg| arg != "--unshare-ipc");
        let (ok, shared) = execute(&wrapped, &f.project);
        assert!(ok && segment.listed_in(&shared), "control: {shared}");
    }
}

/// POSIX shared memory is a file in `/dev/shm`: a command has a `/dev/shm` of its own.
#[test]
fn a_shared_memory_file_of_the_system_is_not_visible() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let Ok(file) = tempfile::NamedTempFile::new_in("/dev/shm") else {
        skip("no writable /dev/shm");
        return;
    };
    let script = format!("test -d /dev/shm && test ! -e '{}'", file.path().display());
    let (ok, out) = run(&b, &policy(&f, false), &f.project, &script);
    assert!(ok, "{out}");
}
