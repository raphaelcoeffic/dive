//! Keep an overlay in sync with the base image beneath it.
//!
//! The base image ships its Nix database, but the first `pkg install`
//! copies it up into the overlay's upper layer. When the base image is
//! upgraded afterwards, that copy hides the new database: the new base
//! store paths are unknown to Nix, and garbage collection deletes them
//! (overlayfs records the deletions as whiteouts in the upper layer).
//!
//! When the base image changed since the overlay was last synced, the
//! whiteouts hiding base store paths are removed, and the base store paths
//! registered into the overlay's database.

use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};

use anyhow::{bail, Result};
use rustix::{
    fs::MountPropagationFlags,
    mount::mount_change,
    process::{chroot, waitpid, WaitOptions},
    runtime::{fork, Fork},
    thread::{unshare, UnshareFlags},
};

/// Hash of the base image the overlay was last synced with, in the
/// overlay directory
const SYNCED_BASE: &str = "base.sha256";

/// Hash of the base image in `base_img`, if the overlay in `overlay_dir`
/// is not synced with it.
pub(crate) fn base_to_sync(
    base_img: &Path,
    overlay_dir: &Path,
) -> Option<String> {
    let base = fs::read_to_string(base_img.join(".base.sha256")).ok()?;
    let base = base.trim();
    let synced = fs::read_to_string(overlay_dir.join(SYNCED_BASE)).ok();
    if synced.as_deref().map(str::trim) == Some(base) {
        None
    } else {
        Some(base.to_owned())
    }
}

/// Record the overlay in `overlay_dir` as synced with base image `hash`.
pub(crate) fn mark_synced(overlay_dir: &Path, hash: &str) -> io::Result<()> {
    fs::write(overlay_dir.join(SYNCED_BASE), format!("{hash}\n"))
}

/// Remove the whiteouts in `upper_store` hiding store paths present in
/// `lower_store`. Must run while the overlay is not mounted.
pub(crate) fn restore_base_store_paths(
    lower_store: &Path,
    upper_store: &Path,
) -> io::Result<usize> {
    let entries = match upper_store.read_dir() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        res => res?,
    };
    let mut restored = 0;
    for entry in entries {
        let entry = entry?;
        if is_whiteout(&entry.metadata()?)
            && fs::symlink_metadata(lower_store.join(entry.file_name())).is_ok()
        {
            fs::remove_file(entry.path())?;
            restored += 1;
        }
    }
    Ok(restored)
}

/// overlayfs whiteout: a 0/0 character device
fn is_whiteout(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_char_device() && metadata.rdev() == 0
}

/// Whether the upper layer in `layers_dir` has its own Nix database.
pub(crate) fn has_own_db(layers_dir: &Path) -> bool {
    layers_dir.join("upper/var/nix/db/db.sqlite").exists()
}

/// Register the base image store paths into the Nix database of the
/// overlay mounted at `merged_dir`.
pub(crate) fn register_base_paths(merged_dir: &Path) -> Result<()> {
    // created and removed by the parent: the child chroots into it
    let tmp = tempfile::tempdir()?;

    // SAFETY: fork() requires the process to be single-threaded — the
    // child only inherits the calling thread, and runs Rust code.
    crate::fork::assert_single_threaded();
    match unsafe { fork()? } {
        Fork::Child(_) => {
            let code = match register_in_chroot(merged_dir, tmp.path()) {
                Ok(()) => 0,
                Err(err) => {
                    log::error!("{err:#}");
                    1
                }
            };
            // exit() skips destructors: `tmp` belongs to the parent
            std::process::exit(code);
        }
        Fork::Parent(child_pid) => {
            let status = waitpid(Some(child_pid), WaitOptions::empty())?;
            if status.and_then(|s| s.exit_status()) != Some(0) {
                bail!("could not register the base image store paths");
            }
            Ok(())
        }
    }
}

/// Run `nix-store --load-db` with `/nix` pointing to `merged_dir`.
fn register_in_chroot(merged_dir: &Path, tmp: &Path) -> Result<()> {
    unshare(UnshareFlags::NEWNS)?;
    mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )?;
    crate::image_builder::bind_mount_all_dir(merged_dir, tmp)?;
    chroot(tmp)?;
    std::env::set_current_dir("/")?;

    // write as the owner of the database, as seen through the overlay
    // (root with an id-mapped overlay, the user for rootless containers)
    let db = fs::metadata("/nix/var/nix/db")?;
    switch_user(db.uid(), db.gid())?;

    crate::nixos::load_store_db("/nix/.base.reginfo")
}

fn switch_user(uid: u32, gid: u32) -> io::Result<()> {
    // SAFETY: plain syscalls, in a single-threaded child
    let failed = unsafe {
        libc::setgroups(0, std::ptr::null()) != 0
            || libc::setgid(gid) != 0
            || libc::setuid(uid) != 0
    };
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    fn mknod_whiteout(path: &Path) -> bool {
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid C string
        unsafe { libc::mknod(path.as_ptr(), libc::S_IFCHR | 0o600, 0) == 0 }
    }

    #[test]
    fn sync_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let (base, overlay) = (tmp.path().join("base"), tmp.path().join("ovl"));
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&overlay).unwrap();

        // no base image hash: nothing to sync with
        assert_eq!(base_to_sync(&base, &overlay), None);

        fs::write(base.join(".base.sha256"), "abc\n").unwrap();
        assert_eq!(base_to_sync(&base, &overlay).as_deref(), Some("abc"));
        mark_synced(&overlay, "abc").unwrap();
        assert_eq!(base_to_sync(&base, &overlay), None);

        fs::write(base.join(".base.sha256"), "def\n").unwrap();
        assert_eq!(base_to_sync(&base, &overlay).as_deref(), Some("def"));
    }

    #[test]
    fn restores_whited_out_base_paths_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (lower, upper) =
            (tmp.path().join("lower"), tmp.path().join("upper"));
        fs::create_dir_all(lower.join("aaa-base-pkg")).unwrap();
        fs::create_dir_all(lower.join("bbb-base-pkg")).unwrap();
        fs::create_dir_all(upper.join("bbb-base-pkg")).unwrap();
        fs::write(upper.join("ccc-user-pkg"), "").unwrap();

        // missing upper store: nothing to restore
        assert_eq!(
            restore_base_store_paths(&lower, &tmp.path().join("x")).unwrap(),
            0
        );
        // no whiteouts: copied-up base path and user path are kept
        assert_eq!(restore_base_store_paths(&lower, &upper).unwrap(), 0);
        assert!(upper.join("bbb-base-pkg").exists());
        assert!(upper.join("ccc-user-pkg").exists());

        // creating whiteouts (character devices) requires CAP_MKNOD
        if !mknod_whiteout(&upper.join("aaa-base-pkg")) {
            eprintln!("skipping whiteout checks: mknod not permitted");
            return;
        }
        assert!(mknod_whiteout(&upper.join("ddd-gone-pkg")));
        assert_eq!(restore_base_store_paths(&lower, &upper).unwrap(), 1);
        assert!(!upper.join("aaa-base-pkg").exists());
        // whiteout of a path not in the base image is kept
        assert!(fs::symlink_metadata(upper.join("ddd-gone-pkg")).is_ok());
    }
}
