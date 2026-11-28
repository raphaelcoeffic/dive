//! Removal of dive's local files (base image, overlays).

use std::{fs, io, path::Path};

use crate::image_builder::chmod_dirs;

/// PIDs of the dive processes still holding a session in `state_dir`.
///
/// Each session leaves a pid file in `{rootful,rootless}/pids`. A pid file
/// may outlive its process, and its PID be reused: only count processes
/// still named like dive (release binaries are named `dive-<target>`).
pub fn active_sessions(state_dir: &Path) -> Vec<i32> {
    let mut pids: Vec<i32> = ["rootful", "rootless"]
        .iter()
        .filter_map(|r| state_dir.join(r).join("pids").read_dir().ok())
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| {
            fs::read_to_string(format!("/proc/{pid}/comm"))
                .is_ok_and(|comm| comm.starts_with("dive"))
        })
        .collect();
    pids.sort();
    pids
}

/// Total size of the files below `path`, without following symlinks.
pub fn disk_usage(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !metadata.is_dir() {
        return metadata.len();
    }
    path.read_dir()
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| disk_usage(&entry.path()))
                .sum()
        })
        .unwrap_or(0)
}

/// Remove `path` and everything below it, including the read-only
/// directories of the Nix store.
pub fn remove_all(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
        Ok(metadata) if !metadata.is_dir() => return fs::remove_file(path),
        Ok(_) => {}
    }
    chmod_dirs(path, |mode| mode | 0o700)?;
    fs::remove_dir_all(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn removes_read_only_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("state");
        let store = dir.join("base-img/store/abc-pkg/bin");
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join("tool"), "#!/bin/sh\n").unwrap();
        symlink("/etc/passwd", dir.join("link")).unwrap();
        for d in [&store, &store.parent().unwrap().to_owned()] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o555)).unwrap();
        }

        // file content + symlink target path
        assert_eq!(disk_usage(&dir), 10 + "/etc/passwd".len() as u64);
        remove_all(&dir).unwrap();
        assert!(!dir.exists());
        // symlink target untouched
        assert!(Path::new("/etc/passwd").exists());
        // missing path is not an error
        remove_all(&dir).unwrap();
    }

    #[test]
    fn finds_live_dive_processes_only() {
        let tmp = tempfile::tempdir().unwrap();
        let pids = tmp.path().join("rootless/pids");
        fs::create_dir_all(&pids).unwrap();
        // cargo names this test binary dive-<hash>
        let own_pid = std::process::id();
        fs::write(pids.join(own_pid.to_string()), "").unwrap();
        // init is alive, but not dive
        fs::write(pids.join("1"), "").unwrap();
        // dead: PIDs are capped at 2^22
        fs::write(pids.join("99999999"), "").unwrap();
        fs::write(pids.join("garbage"), "").unwrap();

        assert_eq!(active_sessions(tmp.path()), vec![own_pid as i32]);
        assert!(active_sessions(&tmp.path().join("missing")).is_empty());
    }
}
