use super::*;

const MOUNTS: &str = "\
1 0 8:1 / / rw - ext4 disk rw
2 1 0:2 / /home rw shared:2 - nfs4 server.invalid:/home rw
3 1 0:2 / /other rw - nfs4 server.invalid:/home rw
4 2 0:4 / /home/project/.git/config rw - cifs share rw
5 1 0:5 / /other\\040files rw - fuse.sshfs files rw
6 1 0:6 / /local rw - fuse.gocryptfs files rw
";

#[test]
fn a_network_mount_is_shared_with_the_project_or_its_original_by_id() {
    let table = Table::read(MOUNTS.as_bytes());
    let near = |file, projects: &[&str]| {
        let projects: Vec<_> = projects.iter().map(PathBuf::from).collect();
        table.near(Path::new(file), &projects, |_| None)
    };
    assert!(near("/work/.git/config", &[]));
    assert!(near("/home/project/.git", &["/home/project"]));
    assert!(near("/home/common", &["/work/copy", "/home/project"]));
    assert!(!near("/home/common", &["/work/copy"]));
    assert!(!near("/other/config", &["/home/project"]));
    assert!(!near("/home/project/.git/config", &["/home/project"]));
    assert!(!near("/other files/config", &["/work"]));
    assert!(near("/local/config", &["/work"]));
    assert!(near("/home2/config", &["/work"]));
}

#[test]
fn the_kernel_mount_id_decides_even_for_a_mount_inside_the_project() {
    let table = Table::read(MOUNTS.as_bytes());
    let project = PathBuf::from("/work");
    let config = project.join(".git/config");
    let id = |path: &Path| Some(if path == config { 4 } else { 1 });
    assert!(!table.near(&config, &[project], id));
}

#[test]
fn without_a_table_only_the_project_mount_is_known() {
    let project = [PathBuf::from("/work")];
    let file = Path::new("/work/.git/config");
    let other = |path: &Path| Some(if path == file { 4 } else { 1 });
    let too_long = format!(
        "{MOUNTS}7 1 8:2 / /extra rw - ext4 disk {}",
        "x".repeat(LIMIT)
    );
    let partial = format!("{MOUNTS}bad record");
    for input in [
        b"".as_slice(),
        b"\xff",
        partial.as_bytes(),
        too_long.as_bytes(),
    ] {
        let table = Table::read(input);
        assert!(table.near(file, &project, |_| Some(1)));
        assert!(!table.near(file, &project, other));
        assert!(!table.near(file, &project, |_| None));
    }
}

#[test]
fn a_read_error_discards_the_table() {
    struct Failed;
    impl Read for Failed {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        }
    }
    let table = Table::read(MOUNTS.as_bytes().chain(Failed));
    assert!(!table.near(Path::new("/work/.git"), &[], |_| Some(1)));
}

#[test]
fn network_clients_and_local_fuse_drivers() {
    for kind in [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "9p",
        "ceph",
        "glusterfs",
        "afs",
        "lustre",
        "fuse.sshfs",
        "fuse.glusterfs",
        "fuse.rclone",
        "fuse.s3fs",
        "fuse",
        "fuse.unknown",
    ] {
        assert!(remote(kind), "{kind}");
    }
    for kind in [
        "ext4",
        "btrfs",
        "tmpfs",
        "fuseblk",
        "fuse.ntfs-3g",
        "fuse.gocryptfs",
        "fuse.encfs",
    ] {
        assert!(!remote(kind), "{kind}");
    }
}
