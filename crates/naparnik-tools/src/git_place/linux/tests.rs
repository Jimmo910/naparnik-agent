use super::*;

impl Table {
    fn near(
        &self,
        path: &Path,
        projects: &[PathBuf],
        id: impl Fn(&Path) -> Option<u64>,
        device: impl Fn(&Path) -> Option<u64>,
    ) -> bool {
        self.check_with(path, projects, false, id, device).is_ok()
    }
}

const MOUNTS: &str = "\
1 0 8:1 / / rw - ext4 disk rw
2 1 0:2 / /home rw shared:2 - nfs4 server.invalid:/home rw
3 1 0:2 / /other rw - nfs4 server.invalid:/home rw
4 2 0:4 / /home/project/.git/config rw - cifs share rw
5 1 0:5 / /other\\040files rw - fuse.sshfs files rw
6 1 0:6 / /local rw - fuse.gocryptfs files rw
";

fn disk_check(kind: &str) -> Result<(), SettingsError> {
    let project = [PathBuf::from("/work")];
    let file = Path::new("/store/config");
    let input = format!("{MOUNTS}7 1 0:7 / /store rw - {kind} store rw\n");
    let table = Table::read(input.as_bytes());
    let id = |path: &Path| Some(if path == file { 7 } else { 1 });
    let by_id = table.check_with(file, &project, false, id, |_| None);
    let by_path = table.check_with(file, &project, false, |_| None, |_| None);
    assert_eq!(by_id, by_path, "{kind}");
    assert!(table.near(file, &project, |_| Some(7), |_| None), "{kind}");
    by_id
}

#[test]
fn file_servers_and_cluster_disks_must_match_the_project() {
    let expected = Err(SettingsError::Network(PathBuf::from("/store/config")));
    for kind in [
        "beegfs", "gpfs", "panfs", "wekafs", "orangefs", "pvfs2", "coda", "ncpfs", "ocfs2", "gfs2",
    ] {
        assert_eq!(disk_check(kind), expected, "{kind}");
    }
}

#[test]
fn fuse_subtypes_distinguish_local_disks_from_unknown_storage() {
    for kind in ["fuse.cryfs", "fuse.securefs", "fuse.ext2", "fuse.apfs"] {
        assert_eq!(disk_check(kind), Ok(()), "{kind}");
    }
    let expected = Err(SettingsError::UnknownDisk(PathBuf::from("/store/config")));
    for kind in [
        "fuse",
        "fuse.ext3",
        "fuse.ext4",
        "fuse.apfs-fuse",
        "fuse.cryfs.extra",
        "fuse.bindfs",
        "fuse.mergerfs",
        "fuse.unionfs",
        "fuse.rclone",
    ] {
        assert_eq!(disk_check(kind), expected, "{kind}");
    }
}

#[test]
fn a_path_under_autofs_uses_the_resolved_mount_or_the_device() {
    let table = Table::read(
        b"1 0 8:1 / / rw - ext4 disk rw\n\
          2 1 0:2 / /auto rw - autofs map rw\n\
          3 2 0:3 / /auto/local rw - ext4 disk rw\n\
          4 2 0:4 / /auto/shared rw - nfs share rw\n"
            .as_slice(),
    );
    let file = Path::new("/auto/new/config");
    let project = [PathBuf::from("/auto/other")];
    let by_path = |name| table.near(Path::new(name), &project, |_| None, |_| None);
    assert!(by_path("/auto/local/config"));
    assert!(!by_path("/auto/shared/config"));
    assert!(!by_path("/auto/new/config"));
    let trigger = Path::new("/auto");
    assert!(
        table
            .check_with(trigger, &[], true, |_| None, |_| None)
            .is_ok()
    );
    assert!(!table.near(trigger, &[], |_| None, |_| None));
    assert!(table.near(file, &project, |_| None, |_| Some(7)));
    assert!(
        table
            .check_with(trigger, &[], true, |_| Some(2), |_| None)
            .is_ok()
    );
    assert!(!table.near(trigger, &[], |_| Some(2), |_| None));
    assert!(table.near(file, &[], |_| Some(3), |_| None));
    assert!(!table.near(file, &[], |_| Some(8), |_| None));
}

#[test]
fn absolute_paths_start_on_the_process_root_in_either_record_order() {
    let local = "1 0 8:1 / / rw - ext4 disk rw\n";
    let remote = "1 1 0:1 / / rw - nfs server.invalid:/root rw\n";
    let home = "2 1 0:2 / /home rw - nfs4 server.invalid:/home rw\n";
    let over = "3 1 8:1 / / rw - ext4 disk rw\n";
    for (root, local_etc) in [(local, true), (remote, false)] {
        for input in [[root, home, over].concat(), [over, home, root].concat()] {
            let table = Table::read(input.as_bytes());
            let project = [PathBuf::from("/work")];
            let file = Path::new("/home/user/config");
            assert!(!table.near(file, &project, |_| None, |_| None));
            assert_eq!(table.at(file), Some(2));
            let etc = Path::new("/etc/config");
            let other = [PathBuf::from("/home/user/project")];
            assert_eq!(table.near(etc, &other, |_| None, |_| None), local_etc);
            assert_eq!(table.at(etc), Some(1));
            assert!(table.near(etc, &other, |_| Some(3), |_| None));
        }
    }
}

#[test]
fn mounts_below_an_unlisted_process_root_use_its_id_in_either_order() {
    let home = "4 1 0:2 / /home rw - nfs4 server.invalid:/home rw\n";
    let local = "5 1 8:1 /jail / rw - ext4 disk rw\n";
    let remote = "5 1 0:3 / / rw - nfs4 server.invalid:/other rw\n";
    let project = [PathBuf::from("/work")];
    let file = Path::new("/home/user/config");
    let etc = Path::new("/etc/config");
    for over in [local, remote] {
        for input in [[home, over].concat(), [over, home].concat()] {
            let table = Table::read(input.as_bytes());
            let check = |path| table.check_with(path, &project, false, |_| None, |_| None);
            #[cfg(target_os = "linux")]
            assert!(table.covered_root());
            assert_eq!(table.at(file), Some(4));
            assert_eq!(check(file), Err(SettingsError::Network(file.to_owned())));
            assert_eq!(table.at(etc), None);
            assert_eq!(check(etc), Err(SettingsError::UnknownDisk(etc.to_owned())));
            assert!(table.near(etc, &project, |_| None, |_| Some(7)));
        }
    }
}

#[test]
fn path_lookup_requires_a_unique_root_candidate() {
    let one = "3 1 8:1 / / rw - ext4 disk rw\n";
    let two = "4 2 0:2 / / rw - nfs4 server.invalid:/home rw\n";
    for input in [[one, two].concat(), [two, one].concat()] {
        let table = Table::read(input.as_bytes());
        let file = Path::new("/etc/config");
        assert_eq!(table.at(file), None);
        assert!(!table.near(file, &[], |_| None, |_| None));
        assert!(table.near(file, &[], |_| Some(3), |_| None));
        assert!(!table.near(file, &[], |_| Some(4), |_| None));
    }
}

#[test]
fn the_visible_parent_selects_the_mount_tree_in_either_record_order() {
    let layers = [
        "1 1 8:1 / / rw - ext4 disk rw\n",
        "2 1 0:2 / /store rw - ext4 disk rw\n",
        "3 2 0:3 / /store/sub rw - ext4 disk rw\n",
        "4 2 0:4 / /store rw - nfs share rw\n",
        "5 4 8:5 / /store/local rw - ext4 disk rw\n",
        "6 1 0:6 / /home/user rw - nfs share rw\n",
        "7 1 8:7 / /home rw - ext4 disk rw\n",
    ];
    let reversed = layers.iter().rev().copied().collect::<String>();
    for input in [layers.concat(), reversed] {
        let table = Table::read(input.as_bytes());
        let local = |name| table.near(Path::new(name), &[], |_| None, |_| None);
        assert!(!local("/store/sub/config"));
        assert!(!local("/store/config"));
        assert!(local("/store/local/config"));
        assert!(local("/home/user/config"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn path_lookup_distinguishes_byte_names_and_decodes_mountinfo_escapes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let table = Table::read(
        b"1 0 8:1 / / rw - ext4 disk rw\n\
          2 1 0:2 / /odd\xff\\040name rw - nfs share rw\n\
          3 1 8:3 / /odd\xfe\\040name rw - ext4 disk rw\n"
            .as_slice(),
    );
    let local = |name: &[u8]| {
        let path = Path::new(OsStr::from_bytes(name));
        table.near(path, &[], |_| None, |_| None)
    };
    assert!(!local(b"/odd\xff name/config"));
    assert!(local(b"/odd\xfe name/config"));
    assert!(local("/odd\u{fffd} name/config".as_bytes()));
}

#[test]
fn a_four_mib_snapshot_includes_the_last_mount() {
    let last = "7 1 8:7 / /store rw - ext4 disk rw\n";
    let mut input = format!("{MOUNTS}8 1 8:8 / /data rw - ext4 disk rw,");
    let padding = 4 * 1024 * 1024 - input.len() - last.len() - 1;
    input.push_str(&"x".repeat(padding));
    input.push('\n');
    input.push_str(last);
    let file = Path::new("/store/config");
    let local = |input: &str| Table::read(input.as_bytes()).near(file, &[], |_| None, |_| None);
    assert!(local(&input));
    input.insert(input.len() - 1, 'x');
    assert!(!local(&input));
}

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
    assert_eq!(table.kinds.get(&1), Some(&Kind::Local));
    assert_eq!(table.kinds.get(&2), Some(&Kind::Network));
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
        assert_eq!(
            table.check_with(file, &project, false, other, other),
            Err(SettingsError::UnknownDisk(file.to_owned()))
        );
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
    use crate::git_include::{Includes, Repository};
    use crate::git_place::outside::{Found, Outside};
    use crate::git_place::{Mounts, check_with_mounts};
    use crate::worktree::Closed;

    #[test]
    fn an_unidentified_disk_has_its_own_diagnostic_for_settings_and_includes() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let top = base.join("project");
        let git = top.join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("config"), "").unwrap();
        fs::write(base.join("shared"), "").unwrap();
        let mounts = || Mounts {
            table: Table::read(b"incomplete".as_slice()),
        };
        assert_eq!(
            mounts().check(&git, &[]),
            Err(SettingsError::UnknownDisk(git.clone()))
        );
        let repository = Repository {
            top: &top,
            common_dir: &git,
            git_dir: &git,
            closed: &Closed::default(),
            projects: &[],
            is_copied: false,
        };
        let listing = b"local\0file:.git/config\0include.path\n../../shared\0";
        assert_eq!(
            Includes::find(listing, repository, mounts()).map(drop),
            Err(SettingsError::UnknownIncludeDisk {
                file: "../../shared".to_owned(),
                path: base,
            })
        );
    }

    fn mounts(points: &[(&Path, &str, u64)]) -> Mounts {
        let mut table = Table::default();
        for (index, &(point, kind, device)) in points.iter().enumerate() {
            let id = index as u64 + 1;
            let parent = table.at(point).unwrap_or_default();
            let point = point.as_os_str().as_encoded_bytes().to_vec();
            table.insert(id, parent, point, classify(kind)).unwrap();
            table.root = table.process_root();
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
    fn git_directory_links_follow_the_project_mount_layout() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let store = base.join("srv/repo.git");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join("config"), "").unwrap();
        let from_root = store.strip_prefix("/").unwrap();
        let up = "../".repeat(home.components().count() - 1);
        let via_root = Path::new(&up).join(from_root);
        symlink(&via_root, home.join("directory")).unwrap();
        let relative = Path::new("..").join(via_root);
        let process = Path::new("/proc/self/root").join(from_root);
        for (name, target, reaches_root) in [
            ("relative", relative.as_path(), true),
            ("chain", Path::new("../directory"), true),
            ("process", process.as_path(), true),
            ("near", Path::new("../../srv/repo.git"), false),
            ("absolute", store.as_path(), false),
        ] {
            let top = home.join(name);
            let own = top.join(".git");
            fs::create_dir(&top).unwrap();
            symlink(target, &own).unwrap();
            let check = |extra: &str| {
                let input = format!(
                    "1 0 8:1 / / rw - ext4 disk rw\n\
                     2 1 8:2 / {} rw - ext4 disk rw\n{extra}",
                    home.display()
                );
                let mut table = Table::read(input.as_bytes());
                table.devices.extend([(1, 1), (2, 2), (3, 3)]);
                let projects = std::slice::from_ref(&top);
                check_with_mounts(&top, &own, &own, &[], projects, Mounts { table }).map(drop)
            };
            assert_eq!(check(""), Ok(()), "{name}");
            let over = "3 1 0:3 / / rw - nfs server.invalid:/other rw\n";
            let expected = if reaches_root {
                Err(SettingsError::UnknownDisk(own.clone()))
            } else {
                Ok(())
            };
            assert_eq!(check(over), expected, "{name}");
        }
    }

    #[test]
    fn an_include_that_climbs_to_a_covered_root_is_identified_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let top = base.join("project");
        let git = top.join(".git");
        let file = base.join("shared");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("config"), "").unwrap();
        fs::write(&file, "").unwrap();
        let up = "../".repeat(git.components().count() - 1);
        let relative = format!("{up}{}", file.strip_prefix("/").unwrap().display());
        let check = |name: &str, extra: &str| {
            let input = format!(
                "1 0 8:1 / / rw - ext4 disk rw\n\
                 2 1 8:2 / /home rw - ext4 disk rw\n{extra}"
            );
            let mut table = Table::read(input.as_bytes());
            table.devices.extend([(1, 1), (2, 2), (3, 3)]);
            let repository = Repository {
                top: &top,
                common_dir: &git,
                git_dir: &git,
                closed: &Closed::default(),
                projects: std::slice::from_ref(&top),
                is_copied: false,
            };
            let listing = format!("local\0file:.git/config\0include.path\n{name}\0");
            Includes::find(listing.as_bytes(), repository, Mounts { table })
                .map(|found| found.is_some_and(|it| it.question().is_some()))
        };
        let over = "3 1 0:3 / / rw - nfs server.invalid:/other rw\n";
        assert_eq!(check(&relative, ""), Ok(true));
        assert_eq!(check("../../shared", over), Ok(true));
        assert_eq!(check(file.to_str().unwrap(), over), Ok(true));
        assert_eq!(
            check(&relative, over),
            Err(SettingsError::UnknownIncludeDisk {
                file: relative,
                path: PathBuf::from("/"),
            })
        );
    }

    #[test]
    fn an_include_can_cross_autofs_to_a_local_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let project = base.join("project");
        let auto = base.join("auto");
        let local = auto.join("local");
        let file = local.join("settings");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&local).unwrap();
        fs::write(&file, "").unwrap();
        let snapshot = mounts(&[
            (Path::new("/"), "ext4", 1),
            (&auto, "autofs", 2),
            (&local, "ext4", 3),
        ]);
        let outside = Outside::new(&project, &[], std::slice::from_ref(&project))
            .unwrap()
            .with_mounts(snapshot);
        assert_eq!(outside.find(&project, &file), Some(Found::File(file)));
        assert_eq!(outside.find(&project, &auto.join("missing")), None);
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
        "fuse.s3fs",
    ] {
        assert_eq!(classify(kind), Kind::Network, "{kind}");
    }
    for kind in ["fuse.rclone", "fuse", "fuse.unknown"] {
        assert_eq!(classify(kind), Kind::Unknown, "{kind}");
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
        assert_eq!(classify(kind), Kind::Local, "{kind}");
    }
}
