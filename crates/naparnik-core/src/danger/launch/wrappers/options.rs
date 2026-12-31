//! Options used to locate the program in a launch command.

use super::{Word, separate_value};

pub(super) struct Options<'a> {
    pub switches: &'a str,
    pub values: &'a str,
    pub long_switches: &'a [&'a str],
    pub long_values: &'a [&'a str],
}

impl Options<'_> {
    /// Keep the remaining words together if the option is ambiguous.
    pub(super) fn operands<'a>(&self, mut args: &'a [Word]) -> Result<&'a [Word], &'a [Word]> {
        while let Some((option, rest)) = args.split_first() {
            let flag = option.text.as_str();
            if flag == "--" {
                return Ok(rest);
            }
            if !flag.starts_with('-') {
                break;
            }
            let separate = self.takes_next(flag).ok_or(args)?;
            args = rest.get(usize::from(separate)..).ok_or(args)?;
        }
        Ok(args)
    }

    fn takes_next(&self, flag: &str) -> Option<bool> {
        let key = flag.split('=').next()?;
        // Optional long values are attached with '='.
        if self.long_switches.contains(&key) {
            return Some(false);
        }
        if flag.starts_with("--") {
            return self.long_values.contains(&key).then_some(key == flag);
        }
        separate_value(flag.strip_prefix('-')?, self.switches, self.values)
    }
}

pub(super) const RUNUSER: Options<'static> = Options {
    switches: "mpPT",
    values: "ugGw",
    long_switches: &["--preserve-environment", "--pty", "--no-pty"],
    long_values: &[
        "--user",
        "--group",
        "--supp-group",
        "--whitelist-environment",
    ],
};

pub(super) const CHROOT: Options<'static> = Options {
    switches: "n",
    values: "ugG",
    long_switches: &["--skip-chdir", "--help", "--version"],
    long_values: &["--userspec", "--groups"],
};

pub(super) const WINPTY: Options<'static> = Options {
    switches: "h",
    values: "",
    long_switches: &[
        "--mouse",
        "--showkey",
        "--version",
        "--help",
        "-Xallow-non-tty",
        "-Xconerr",
        "-Xplain",
    ],
    long_values: &[],
};

pub(super) const UNSHARE: Options<'static> = Options {
    switches: "cfhimnpCruUTV",
    values: "RwSGl",
    long_switches: &[
        "--ipc",
        "--mount",
        "--net",
        "--pid",
        "--uts",
        "--user",
        "--cgroup",
        "--time",
        "--fork",
        "--forward-signals",
        "--keep-caps",
        "--kill-child",
        "--mount-proc",
        "--mount-binfmt",
        "--map-auto",
        "--map-subids",
        "--map-root-user",
        "--map-current-user",
        "--clear-env",
        "--help",
        "--version",
    ],
    long_values: &[
        "--map-user",
        "--map-users",
        "--map-group",
        "--map-groups",
        "--owner",
        "--propagation",
        "--setgroups",
        "--root",
        "--wd",
        "--setuid",
        "--setgid",
        "--load-interp",
        "--monotonic",
        "--boottime",
        "--whitelist-env",
    ],
};

pub(super) const STRACE: Options<'static> = Options {
    switches: "AcCdDfFhiknNqrtTvVwxyYzZ",
    values: "abeEIoOpPsSuUX",
    long_switches: &[
        "--output-append-mode",
        "--summary-only",
        "--summary",
        "--debug",
        "--daemonize",
        "--daemonised",
        "--daemonized",
        "--follow-forks",
        "--output-separately",
        "--help",
        "--instruction-pointer",
        "--kill-on-exit",
        "--stack-trace",
        "--stack-traces",
        "--syscall-number",
        "--arg-names",
        "--relative-timestamps",
        "--absolute-timestamps",
        "--timestamps",
        "--syscall-times",
        "--no-abbrev",
        "--version",
        "--summary-wall-clock",
        "--strings-in-hex",
        "--pidns-translation",
        "--successful-only",
        "--failed-only",
        "--failing-only",
        "--seccomp-bpf",
        "--tips",
        "--always-show-pid",
        "--hyperlink",
        "--namespace",
        "--quiet",
        "--silent",
        "--silence",
        "--decode-fds",
        "--secontext",
    ],
    long_values: &[
        "--columns",
        "--detach-on",
        "--env",
        "--interruptible",
        "--stack-trace-frame-limit",
        "--syscall-limit",
        "--output",
        "--summary-syscall-overhead",
        "--attach",
        "--trace-path",
        "--string-limit",
        "--summary-sort-by",
        "--user",
        "--summary-columns",
        "--const-print-style",
        "--argv0",
        "--color",
        "--trace",
        "--trace-fds",
        "--abbrev",
        "--verbose",
        "--raw",
        "--signal",
        "--signals",
        "--status",
        "--read",
        "--write",
        "--fault",
        "--inject",
        "--kvm",
        "--decode-pids",
    ],
};
