use super::*;

const X32_BIT: u32 = 0x4000_0000;
const STREAM: u32 = 1;
const SEQPACKET: u32 = 5;
/// `SOCK_CLOEXEC | SOCK_NONBLOCK`.
const FLAGS: u32 = 0o2_004_000;

/// Runs the filter for `arch` as the kernel does on one call.
fn verdict(arch: &str, convention: u32, number: u32, args: [u32; 2]) -> u32 {
    let program = instructions(arch).unwrap();
    let mut value = 0;
    let mut at = 0;
    loop {
        let (code, yes, no, operand) = program[at];
        at += 1;
        match code {
            0x20 => {
                value = match operand {
                    NUMBER => number,
                    ARCH => convention,
                    ARG_0 => args[0],
                    ARG_1 => args[1],
                    other => panic!("a load from {other}"),
                }
            }
            0x54 => value &= operand,
            0x15 => at += usize::from(if value == operand { yes } else { no }),
            0x06 => return operand,
            other => panic!("the instruction {other:#x}"),
        }
    }
}

/// `socket` and `socketpair` with these numbers under `convention`.
fn check_sockets(arch: &str, convention: u32, socket: u32, socketpair: u32) {
    let run = |number, args| verdict(arch, convention, number, args);
    assert_eq!(run(socket, [AF_UNIX, STREAM]), EACCES);
    assert_eq!(run(socket, [AF_UNIX, SOCK_DGRAM | FLAGS]), EACCES);
    for family in GLOBAL_FAMILIES {
        assert_eq!(run(socket, [family, STREAM]), EACCES, "family {family}");
    }
    for family in [2, 10, 16, 17, 29, 38, 41, 43] {
        assert_eq!(run(socket, [family, STREAM]), ALLOW, "family {family}");
    }
    for kind in [STREAM, SEQPACKET] {
        assert_eq!(run(socketpair, [AF_UNIX, kind]), ALLOW);
        assert_eq!(run(socketpair, [AF_UNIX, kind | FLAGS]), ALLOW);
    }
    for kind in [SOCK_DGRAM, SOCK_RAW] {
        assert_eq!(run(socketpair, [AF_UNIX, kind]), EACCES);
        assert_eq!(run(socketpair, [AF_UNIX, kind | FLAGS]), EACCES);
    }
    assert_eq!(run(IO_URING_SETUP, [4, 0]), ENOSYS);
    assert_eq!(run(0, [AF_UNIX, SOCK_DGRAM]), ALLOW, "another call");
}

/// Numbers from the kernel's tables: arch/x86/entry/syscalls/syscall_64.tbl and syscall_32.tbl.
#[test]
fn x86_64_refuses_unix_sockets_in_every_convention() {
    check_sockets("x86_64", 0xC000_003E, 41, 53);
    check_sockets("x86_64", 0xC000_003E, 41 | X32_BIT, 53 | X32_BIT);
    check_sockets("x86_64", 0x4000_0003, 359, 360);
    let socketcall = |operation| verdict("x86_64", 0x4000_0003, 102, [operation, 0]);
    assert_eq!(socketcall(1), EACCES, "socket");
    assert_eq!(socketcall(8), EACCES, "socketpair");
    assert_eq!(socketcall(3), ALLOW, "connect");
    let uring = verdict("x86_64", 0xC000_003E, IO_URING_SETUP | X32_BIT, [4, 0]);
    assert_eq!(uring, ENOSYS);
}

/// We run no aarch64 Linux: this checks the program itself. Numbers from the kernel's
/// include/uapi/asm-generic/unistd.h and arch/arm/tools/syscall.tbl.
#[test]
fn aarch64_refuses_unix_sockets_in_both_conventions() {
    check_sockets("aarch64", 0xC000_00B7, 198, 199);
    check_sockets("aarch64", 0x4000_0028, 281, 288);
}

/// A convention the program does not know kills the process, a processor without a program is
/// refused.
#[test]
fn unknown_conventions_and_processors_get_nothing_through() {
    for (arch, foreign) in [("x86_64", 0xC000_00B7), ("aarch64", 0xC000_003E)] {
        assert_eq!(verdict(arch, foreign, 0, [0, 0]), KILL_PROCESS);
    }
    for arch in ["riscv64", "x86", "arm", ""] {
        assert_eq!(program(arch), None);
        let refused = SandboxError::NoSocketFilter(arch.to_owned());
        assert_eq!(supported(arch), Err(refused.clone()));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(file_in(dir.path(), arch), Err(refused));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

/// Every jump lands inside the program (none was cut to fit its byte), and the bytes are those of
/// `struct sock_filter`.
#[test]
fn the_program_is_well_formed() {
    for arch in ["x86_64", "aarch64"] {
        let list = instructions(arch).unwrap();
        for (at, (_, yes, no, _)) in list.iter().enumerate() {
            assert!(usize::from(*yes.max(no)) < usize::from(u8::MAX));
            assert!(at + 1 + usize::from(*yes.max(no)) < list.len() || (*yes, *no) == (0, 0));
        }
        let bytes = program(arch).unwrap();
        assert_eq!(bytes.len(), list.len() * 8);
        assert_eq!(bytes[..8], [0x20, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(bytes[bytes.len() - 8..], [6, 0, 0, 0, 0, 0, 0, 0x80]);
    }
}

/// The probe's file holds the filter, in the data directory or, when that is not there, in the
/// system's temp directory, and goes with its handle.
#[test]
fn the_file_of_the_probe_goes_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = probe_file(dir.path(), "x86_64").unwrap();
    assert_eq!(file.path().parent(), Some(dir.path()));
    assert_eq!(fs::read(file.path()).ok(), program("x86_64"));
    drop(file);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let elsewhere = probe_file(&dir.path().join("missing"), "x86_64").unwrap();
    assert_eq!(fs::read(elsewhere.path()).ok(), program("x86_64"));
    assert!(probe_file(dir.path(), "riscv64").is_none());
}

/// The file is made once, and made again when its content is not the filter's.
#[test]
fn the_file_holds_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let path = file_in(dir.path(), "x86_64").unwrap();
    assert_eq!(fs::read(&path).ok(), program("x86_64"));
    fs::write(&path, "").unwrap();
    assert_eq!(file_in(dir.path(), "x86_64").unwrap(), path);
    assert_eq!(fs::read(&path).ok(), program("x86_64"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
