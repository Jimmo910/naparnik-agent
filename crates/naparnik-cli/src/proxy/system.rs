//! Reads the proxy settings of the system; `naparnik_core::proxy` makes sense of them. Linux has no
//! common place for them: only the variables count there.

use naparnik_core::config::{EnvSource, SystemEnv};
use naparnik_core::proxy::SystemProxy;

use super::text;

/// Whether this system has settings to read.
pub(super) const IS_READ: bool = cfg!(any(windows, target_os = "macos"));

/// Lets a debug build read the settings.
const READ_IN_DEBUG: &str = "NAPARNIK_READ_SYSTEM_PROXY";

/// The settings, or why they could not be read.
pub(super) fn read() -> SystemProxy {
    if !IS_READ {
        return SystemProxy::default();
    }
    if !is_allowed(cfg!(debug_assertions), &SystemEnv) {
        return SystemProxy::unread(text::NOT_IN_DEBUG.to_owned());
    }
    settings().unwrap_or_else(SystemProxy::unread)
}

/// The tests run a debug build of the program, and what they see must not depend on the computer, nor
/// may an invented request go to its real proxy, also when a test forgets to set a proxy variable.
fn is_allowed(is_debug: bool, env: &dyn EnvSource) -> bool {
    !is_debug || env.var(READ_IN_DEBUG).as_deref() == Some("1")
}

#[cfg(windows)]
fn settings() -> Result<SystemProxy, String> {
    let values = windows_values().map_err(|e| text::registry_failed(&e))?;
    Ok(SystemProxy::of_windows(&values))
}

#[cfg(windows)]
fn windows_values() -> std::io::Result<naparnik_core::proxy::WindowsValues> {
    use naparnik_core::proxy::WindowsValues;
    use naparnik_winsandbox::{user_bytes, user_number, user_text};

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    const CONNECTIONS: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Connections";
    let connection = user_bytes(CONNECTIONS, "DefaultConnectionSettings")?;
    let script = user_text(KEY, "AutoConfigURL")?;
    Ok(WindowsValues {
        enabled: user_number(KEY, "ProxyEnable")?.is_some_and(|number| number != 0),
        server: user_text(KEY, "ProxyServer")?.unwrap_or_default(),
        bypass: user_text(KEY, "ProxyOverride")?.unwrap_or_default(),
        script: script.is_some_and(|address| !address.trim().is_empty()),
        detection: WindowsValues::detection_in(&connection.unwrap_or_default()),
    })
}

#[cfg(target_os = "macos")]
fn settings() -> Result<SystemProxy, String> {
    let mut scutil = std::process::Command::new("/usr/sbin/scutil");
    let text = output::of(scutil.arg("--proxy"), output::LIMIT)?;
    SystemProxy::of_macos(&text).ok_or_else(|| text::NOT_SETTINGS.to_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn settings() -> Result<SystemProxy, String> {
    Ok(SystemProxy::default())
}

/// The output of a small program of the system.
#[cfg(any(target_os = "macos", all(unix, test)))]
mod output {
    use std::io::{self, Read as _};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::thread;
    use std::time::Duration;

    use super::text;

    /// For the output and the exit together.
    #[cfg(target_os = "macos")]
    pub(super) const LIMIT: Duration = Duration::from_secs(2);
    /// How often the end is looked for.
    const TICK: Duration = Duration::from_millis(5);
    /// The longest output, in bytes: settings are a thousand times shorter.
    const MOST: u64 = 1024 * 1024;

    /// What `command` prints, if it ends well within `limit`. It gets no input and no variables, and
    /// does not outlive the call.
    pub(super) fn of(command: &mut Command, limit: Duration) -> Result<String, String> {
        let mut child = command
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| text::program_failed(&e))?;
        let output = wait(&mut child, limit);
        if output.is_err() {
            // One that has ended gets nothing.
            let _ = child.kill();
        }
        let _ = child.wait();
        output
    }

    /// Counts the ticks of `limit` down, first for the output, then for the exit.
    fn wait(child: &mut Child, limit: Duration) -> Result<String, String> {
        let output = reader(child).map_err(|e| text::program_failed(&e))?;
        let mut printed = None;
        for _ in 0..limit.as_millis() / TICK.as_millis() {
            if printed.is_none() {
                printed = received(&output)?;
            } else if let Some(status) = child.try_wait().map_err(|e| text::program_failed(&e))? {
                return checked(status, printed.unwrap_or_default());
            } else {
                thread::sleep(TICK);
            }
        }
        Err(text::TOO_SLOW.to_owned())
    }

    /// Reads the output aside: a read cannot be given up.
    fn reader(child: &mut Child) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
        let (sender, receiver) = channel();
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            let read = stdout.take(MOST + 1).read_to_end(&mut bytes);
            let _ = sender.send(read.map(|_| bytes));
        })?;
        Ok(receiver)
    }

    /// The whole output, waited for during one tick.
    fn received(output: &Receiver<io::Result<Vec<u8>>>) -> Result<Option<Vec<u8>>, String> {
        let bytes = match output.recv_timeout(TICK) {
            Ok(read) => read.map_err(|e| text::program_failed(&e))?,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => return Err(text::NOT_SETTINGS.to_owned()),
        };
        if u64::try_from(bytes.len()).is_ok_and(|length| length <= MOST) {
            Ok(Some(bytes))
        } else {
            Err(text::NOT_SETTINGS.to_owned())
        }
    }

    fn checked(status: ExitStatus, printed: Vec<u8>) -> Result<String, String> {
        if !status.success() {
            return Err(text::program_ended_badly(status.code()));
        }
        String::from_utf8(printed).map_err(|_| text::NOT_SETTINGS.to_owned())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn shell(script: &str, limit: Duration) -> Result<String, String> {
            of(Command::new("/bin/sh").args(["-c", script]), limit)
        }

        const LONG: Duration = Duration::from_secs(20);
        const SHORT: Duration = Duration::from_millis(300);

        #[test]
        fn a_program_that_ends_well_is_heard() {
            assert_eq!(shell("echo one; echo two >&2", LONG).unwrap(), "one\n");
            // The exit comes after the end of the output, and within the limit.
            assert_eq!(
                shell("echo one; exec >&-; /bin/sleep 0.2", LONG).unwrap(),
                "one\n"
            );
        }

        #[test]
        fn a_program_that_fails_is_not_heard() {
            assert_eq!(
                shell("echo part; exit 3", LONG),
                Err(text::program_ended_badly(Some(3)))
            );
            let bad = shell(r"printf '\377'", LONG);
            assert_eq!(bad, Err(text::NOT_SETTINGS.to_owned()));
            let missing = of(&mut Command::new("/no/such/program"), LONG);
            assert!(missing.is_err());
        }

        /// It would never end by itself: that the call comes back shows the cap and the kill.
        #[test]
        fn an_endless_output_is_cut() {
            let endless = shell("while :; do echo 0123456789; done", LONG);
            assert_eq!(endless, Err(text::NOT_SETTINGS.to_owned()));
        }

        /// The call waits for the end of the program, which would come an hour later without the kill.
        #[test]
        fn one_limit_holds_for_the_output_and_for_the_exit() {
            for script in ["exec /bin/sleep 3600", "echo x; exec /bin/sleep 3600 >&-"] {
                let slow = shell(script, SHORT);
                assert_eq!(slow, Err(text::TOO_SLOW.to_owned()), "{script}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The guard of the whole test run: the program the tests start is built like this test.
    #[test]
    fn a_debug_build_does_not_read_the_settings_of_the_computer() {
        let none = HashMap::<String, String>::new();
        assert!(!is_allowed(true, &none));
        assert!(is_allowed(false, &none));
        let asked = |value: &str| HashMap::from([(READ_IN_DEBUG.to_owned(), value.to_owned())]);
        assert!(is_allowed(true, &asked("1")));
        assert!(!is_allowed(true, &asked("")));
        assert!(!is_allowed(true, &asked("0")));
    }
}
