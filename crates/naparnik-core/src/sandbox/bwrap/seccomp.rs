//! The system call filter of commands without the network. A socket file is reachable by
//! its path whatever the network namespace and the read-only mounts say, so a command must not get
//! a Unix socket of its own at all: a seccomp BPF program refuses to make one.
//!
//! What it refuses (`EACCES`, the ordinary "Permission denied"):
//! - `socket(AF_UNIX, ...)`;
//! - `socket` of the families that reach past the network namespace ([`GLOBAL_FAMILIES`]);
//! - `socketpair` of datagram sockets: such a pair can still send to any socket file by its path.
//!   Pairs of stream and seqpacket sockets are connected for good, so they stay allowed (cargo,
//!   node and Python use them);
//! - on 32-bit x86 every `socket` and `socketpair` made through `socketcall`: its arguments lie in
//!   memory, where a filter cannot look.
//!
//! `io_uring_setup` gets `ENOSYS`: its operations make sockets without the system calls above.
//! Programs then use ordinary system calls, as on an older kernel.
//!
//! The program looks at the calling convention first: 64-bit, x32 and 32-bit calls each have
//! numbers of their own; one it does not know kills the process. For a processor without a program
//! here ([`program`] is `None`) the command is refused.
//!
//! `bwrap --seccomp FD` reads the program from an inherited descriptor. Rust opens files
//! close-on-exec, and changing that takes `unsafe` code or one more dependency; so `/bin/sh` opens
//! the file and becomes `bwrap` ([`with_filter`]). The file lies in the session's directory
//! ([`super::private_tmp`]), which commands do not see. When it cannot be opened the shell ends
//! without starting anything, and the kernel refuses a damaged program: no way leads to a command
//! without the filter.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::private_tmp::TmpProblem;
use crate::sandbox::SandboxError;

/// The file with the program in the session's directory.
pub const FILE_NAME: &str = "socket-filter.bpf";

/// The shell that opens the file: a fixed path, never one from `PATH`.
const SHELL: &str = "/bin/sh";
/// Opens its `$0` as descriptor 3 and becomes the program in its arguments.
const OPEN_AND_EXEC: &str = "exec 3<\"$0\" \"$@\"";

const AF_UNIX: u32 = 1;
/// Families whose sockets reach the same peers from every network namespace, so that a namespace of
/// its own does not cut a command off from them; no everyday tool uses them. From the kernel's
/// sources (6.8 and the development tree of 7.4): the `create` of the other families refuses a
/// namespace that is not the first one, wants a capability of the host, or keeps its peers per
/// namespace.
const GLOBAL_FAMILIES: [u32; 4] = [
    // AF_RDS: its InfiniBand transport works in the first namespace whatever the caller's
    // (net/rds/ib.c, `rds_ib_laddr_check`; newer kernels refuse).
    21,
    // AF_ISDN: a channel of any ISDN card, no check at all (drivers/isdn/mISDN/socket.c).
    34,
    // AF_VSOCK: from a virtual machine to services of its host. Since 7.0 a namespace can be made
    // "local", by default it is "global" (net/vmw_vsock/af_vsock.c).
    40,
    // AF_QIPCRTR: the services of a Qualcomm modem, one table for all namespaces
    // (net/qrtr/af_qrtr.c; newer kernels refuse).
    42,
];
/// The bits of the `type` argument that hold the socket's type (the rest are flags).
const TYPE_MASK: u32 = 0xf;
const SOCK_DGRAM: u32 = 2;
/// The kernel makes a datagram socket of a raw Unix one.
const SOCK_RAW: u32 = 3;
/// The operations of `socketcall`.
const CALL_SOCKET: u32 = 1;
const CALL_SOCKETPAIR: u32 = 8;
/// The same number everywhere.
const IO_URING_SETUP: u32 = 425;

// What the filter answers (linux/seccomp.h); an error number goes into the low bits.
const ALLOW: u32 = 0x7fff_0000;
const KILL_PROCESS: u32 = 0x8000_0000;
const EACCES: u32 = 0x0005_0000 | 13;
const ENOSYS: u32 = 0x0005_0000 | 38;

// Offsets in `struct seccomp_data`. The kernel takes these arguments as 32-bit numbers, which on
// our (little-endian) processors are the first half of each 64-bit field.
const NUMBER: u32 = 0;
const ARCH: u32 = 4;
const ARG_0: u32 = 16;
const ARG_1: u32 = 24;

/// One BPF instruction (`struct sock_filter`): code, jump if true, jump if false, operand.
type Instruction = (u16, u8, u8, u32);

/// One calling convention: its `AUDIT_ARCH_*` value and system call numbers.
struct Convention {
    arch: u32,
    /// Bits of a call's number that count (x32 calls differ from 64-bit ones by one bit).
    number_mask: u32,
    socket: u32,
    socketpair: u32,
    socketcall: Option<u32>,
}

const X86_64: Convention = Convention {
    arch: 0xC000_003E,
    number_mask: !0x4000_0000,
    socket: 41,
    socketpair: 53,
    socketcall: None,
};
const X86: Convention = Convention {
    arch: 0x4000_0003,
    number_mask: u32::MAX,
    socket: 359,
    socketpair: 360,
    socketcall: Some(102),
};
const AARCH64: Convention = Convention {
    arch: 0xC000_00B7,
    number_mask: u32::MAX,
    socket: 198,
    socketpair: 199,
    socketcall: None,
};
const ARM: Convention = Convention {
    arch: 0x4000_0028,
    number_mask: u32::MAX,
    socket: 281,
    socketpair: 288,
    socketcall: None,
};

fn load(offset: u32) -> Instruction {
    (0x20, 0, 0, offset)
}

fn and(mask: u32) -> Instruction {
    (0x54, 0, 0, mask)
}

fn answer(value: u32) -> Instruction {
    (0x06, 0, 0, value)
}

/// `body` when the loaded value is `value`, otherwise on to what follows it.
fn when(value: u32, body: Vec<Instruction>) -> Vec<Instruction> {
    // A body has a few dozen instructions at most (a test checks every jump).
    let skip = u8::try_from(body.len()).unwrap_or(u8::MAX);
    let mut out = vec![(0x15, 0, skip, value)];
    out.extend(body);
    out
}

/// Loads with `loads`, then `EACCES` for each of `refused` and yes to anything else.
fn refuse(loads: Vec<Instruction>, refused: &[u32]) -> Vec<Instruction> {
    let mut out = loads;
    for value in refused {
        out.extend(when(*value, vec![answer(EACCES)]));
    }
    out.push(answer(ALLOW));
    out
}

/// The rules for the calls of one convention; other conventions go on after them.
fn rules(convention: &Convention) -> Vec<Instruction> {
    let mut body = vec![load(NUMBER), and(convention.number_mask)];
    let mut families = vec![AF_UNIX];
    families.extend(GLOBAL_FAMILIES);
    body.extend(when(
        convention.socket,
        refuse(vec![load(ARG_0)], &families),
    ));
    body.extend(when(
        convention.socketpair,
        refuse(vec![load(ARG_1), and(TYPE_MASK)], &[SOCK_DGRAM, SOCK_RAW]),
    ));
    body.extend(when(IO_URING_SETUP, vec![answer(ENOSYS)]));
    if let Some(socketcall) = convention.socketcall {
        body.extend(when(
            socketcall,
            refuse(vec![load(ARG_0)], &[CALL_SOCKET, CALL_SOCKETPAIR]),
        ));
    }
    body.push(answer(ALLOW));
    when(convention.arch, body)
}

fn instructions(arch: &str) -> Option<Vec<Instruction>> {
    let conventions = match arch {
        "x86_64" => [X86_64, X86],
        "aarch64" => [AARCH64, ARM],
        _ => return None,
    };
    let mut out = vec![load(ARCH)];
    out.extend(conventions.iter().flat_map(rules));
    out.push(answer(KILL_PROCESS));
    Some(out)
}

/// The filter for the processor `arch` ([`std::env::consts::ARCH`]) as `bwrap` reads it; `None`:
/// there is none for it.
pub fn program(arch: &str) -> Option<Vec<u8>> {
    let encode = |(code, yes, no, operand): Instruction| {
        let mut bytes = code.to_le_bytes().to_vec();
        bytes.extend([yes, no]);
        bytes.extend(operand.to_le_bytes());
        bytes
    };
    Some(instructions(arch)?.into_iter().flat_map(encode).collect())
}

/// `Err` when `arch` has no filter.
pub fn supported(arch: &str) -> Result<(), SandboxError> {
    match instructions(arch) {
        Some(_) => Ok(()),
        None => Err(SandboxError::NoSocketFilter(arch.to_owned())),
    }
}

/// The file with the filter for `arch` in the session's directory `session`, made when it is not
/// there or holds anything else. It appears whole, so a command starting meanwhile reads a
/// complete one.
pub fn file_in(session: &Path, arch: &str) -> Result<PathBuf, SandboxError> {
    let program = program(arch).ok_or_else(|| SandboxError::NoSocketFilter(arch.to_owned()))?;
    let path = session.join(FILE_NAME);
    if fs::read(&path).is_ok_and(|bytes| bytes == program) {
        return Ok(path);
    }
    let write = || {
        let mut file = tempfile::NamedTempFile::new_in(session)?;
        file.write_all(&program)?;
        file.persist(&path).map_err(|e| e.error)
    };
    write().map_err(|e| SandboxError::PrivateTmp {
        dir: session.to_path_buf(),
        problem: TmpProblem::Io(e.to_string()),
    })?;
    Ok(path)
}

/// A file with the filter for `arch` for the probe at the start of the session, when the session's
/// directory is not made yet: in the program's data directory `data_dir`, which commands do not
/// see, or where that fails in the system's temp directory; gone when dropped. `None`: no filter for
/// `arch`, or no file could be made.
pub fn probe_file(data_dir: &Path, arch: &str) -> Option<tempfile::NamedTempFile> {
    let program = program(arch)?;
    // A policy without a data directory has an empty path: that would be the current directory.
    let in_data = data_dir
        .is_absolute()
        .then(|| tempfile::NamedTempFile::new_in(data_dir).ok())
        .flatten();
    let mut file = match in_data {
        Some(file) => file,
        None => tempfile::NamedTempFile::new().ok()?,
    };
    file.write_all(&program).ok()?;
    Some(file)
}

/// `bwrap` (its program, then its arguments) started with the filter in `file`.
pub fn with_filter(bwrap: Vec<String>, file: &Path) -> Result<Vec<String>, SandboxError> {
    let mut out = [SHELL, "-c", OPEN_AND_EXEC].map(str::to_owned).to_vec();
    out.push(super::path_arg(file)?);
    let mut bwrap = bwrap.into_iter();
    out.extend(bwrap.next());
    out.extend(["--seccomp", "3"].map(str::to_owned));
    out.extend(bwrap);
    Ok(out)
}

#[cfg(test)]
mod tests;
