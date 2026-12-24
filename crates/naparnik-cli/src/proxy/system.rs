//! Reads the proxy settings of the system; `naparnik_core::proxy` makes sense of them. Linux has no
//! common place for them: only the variables count there.

use naparnik_core::proxy::SystemProxy;

/// Whether this system has settings to read.
pub(super) const IS_READ: bool = cfg!(any(windows, target_os = "macos"));

#[cfg(windows)]
pub(super) fn read() -> SystemProxy {
    use naparnik_core::proxy::WindowsValues;
    use naparnik_winsandbox::{user_number, user_text};

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let text = |name| user_text(KEY, name).unwrap_or_default();
    let is_on = |name| user_number(KEY, name).is_some_and(|number| number != 0);
    SystemProxy::of_windows(&WindowsValues {
        enabled: is_on("ProxyEnable"),
        server: text("ProxyServer"),
        bypass: text("ProxyOverride"),
        automatic: is_on("AutoDetect") || !text("AutoConfigURL").trim().is_empty(),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn read() -> SystemProxy {
    scutil().map_or_else(SystemProxy::default, |text| SystemProxy::of_macos(&text))
}

/// The output of `scutil --proxy`; `None` when it fails or takes too long.
#[cfg(target_os = "macos")]
fn scutil() -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(2);
    let mut child = Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = output.read_to_string(&mut text).map(|_| text);
        let _ = sender.send(read);
    });
    let text = receiver.recv_timeout(LIMIT);
    if text.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    text.ok()?.ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn read() -> SystemProxy {
    SystemProxy::default()
}
