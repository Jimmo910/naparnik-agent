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
        table.near(Path::new(file), &projects, |_| None, |_| None)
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
    assert!(!table.near(&config, &[project], id, |_| None));
}

#[test]
fn two_mounts_of_one_file_system_share_settings() {
    let table = Table::read(MOUNTS.as_bytes());
    let project = [PathBuf::from("/home/project")];
    let file = Path::new("/other/config");
    let id = |path: &Path| Some(if path == file { 3 } else { 2 });
    let device = |_: &Path| Some(12);
    assert!(table.near(file, &project, id, device));
    assert!(Table::default().near(file, &project, id, device));
    assert!(Table::default().near(file, &project, |_| None, device));
    assert!(!table.near(file, &project, id, |path| (path == file).then_some(12)));
}

#[test]
fn a_non_utf8_mount_point_keeps_the_other_entries() {
    let table = Table::read(
        b"1 0 8:1 / / rw - ext4 disk rw\n2 1 0:2 / /odd\xff rw - nfs share rw\n".as_slice(),
    );
    assert_eq!(table.remote.get(&1), Some(&false));
    assert_eq!(table.remote.get(&2), Some(&true));
}

#[test]
fn without_a_table_or_device_numbers_the_mount_ids_must_match() {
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
        assert!(table.near(file, &project, |_| Some(1), |_| None));
        assert!(!table.near(file, &project, other, |_| None));
        assert!(!table.near(file, &project, |_| None, |_| None));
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
    assert!(!table.near(Path::new("/work/.git"), &[], |_| Some(1), |_| None));
}

#[cfg(target_os = "linux")]
mod layouts {
    use std::fs;

    use super::*;
    use crate::git_place::outside::{Found, Outside};
    use crate::git_place::{Mounts, check_with_mounts};
    use crate::git_settings::SettingsError;

    fn mounts(points: &[(&Path, &str, u64)]) -> Mounts {
        let mut table = Table::default();
        for (index, &(point, kind, device)) in points.iter().enumerate() {
            let id = index as u64 + 1;
            table.points.insert(point.to_owned(), id);
            table.remote.insert(id, remote(kind));
            table.devices.insert(id, device);
        }
        Mounts { table }
    }

    #[test]
    fn a_copy_on_nfs_uses_the_git_directories_of_its_project() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let copy = base.join("home/copy");
        let project = base.join("project");
        let common = project.join(".git");
        let own = common.join("worktrees/copy");
        fs::create_dir_all(&copy).unwrap();
        fs::create_dir_all(&own).unwrap();
        fs::write(copy.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
        fs::write(own.join("commondir"), "../..\n").unwrap();
        fs::write(common.join("config"), "").unwrap();
        fs::write(own.join("config.worktree"), "").unwrap();

        let projects = std::slice::from_ref(&project);
        let check =
            |snapshot| check_with_mounts(&copy, &own, &common, &[], projects, snapshot).map(drop);
        let home = base.join("home");
        for kind in ["ext4", "nfs4"] {
            let layout = [(home.as_path(), "nfs4", 10), (project.as_path(), kind, 20)];
            assert_eq!(check(mounts(&layout)), Ok(()), "{kind}");
        }
        for path in [&common, &common.join("config")] {
            let other = mounts(&[
                (&home, "nfs4", 10),
                (&project, "nfs4", 20),
                (path, "nfs4", 30),
            ]);
            assert_eq!(check(other), Err(SettingsError::Network(path.to_owned())));
        }
    }

    #[test]
    fn an_absolute_include_reaches_the_project_file_system_through_a_network_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let project = home.join("project");
        let file = home.join("settings");
        let other = base.join("settings");
        let link = base.join("link");
        fs::create_dir_all(&project).unwrap();
        fs::write(&file, "").unwrap();
        fs::write(&other, "").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let snapshot = mounts(&[
            (Path::new("/"), "ext4", 1),
            (&base, "nfs4", 2),
            (&home, "nfs4", 3),
        ]);
        let outside = Outside::new(&project, &[], std::slice::from_ref(&project))
            .unwrap()
            .with_mounts(snapshot);
        assert_eq!(outside.find(&project, &file), Some(Found::File(file)));
        assert_eq!(outside.find(&project, &other), None);
        assert_eq!(outside.find(&project, &base.join("missing")), None);
        assert_eq!(outside.find(&project, &link), None);
        assert_eq!(
            outside.find(&project, &home.join("missing")),
            Some(Found::Nothing)
        );
    }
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
