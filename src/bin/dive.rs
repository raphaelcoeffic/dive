use std::{
    fs::{read_link, File},
    io::{self, IsTerminal, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{exit, Command},
};

use anyhow::{bail, Context, Result};
use clap::{error::ErrorKind, CommandFactory, Parser};
use indicatif::HumanBytes;
use procfs::process::Process;
use rustix::{
    fs::{flock, FlockOperation},
    process::geteuid,
    runtime::{fork, Fork},
};

use dive::base_image::*;
use dive::namespaces::*;
use dive::pid_lookup::*;
use dive::shared_mount::*;
use dive::shell::*;

const APP_NAME: &str = "dive";
const IMG_DIR: &str = "base-img";

const ENV_IMG_DIR: &str = "_IMG_DIR";
const ENV_STATE_DIR: &str = "_STATE_DIR";
const ENV_LEAD_PID: &str = "_LEAD_PID";

/// Container debug CLI
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    /// Base image directory
    #[arg(short, long, env)]
    img_dir: Option<String>,

    /// Base image name
    #[arg(short, long, env)]
    base_img: Option<String>,

    /// Container ID
    #[arg(required_unless_present = "cleanup")]
    container_id: Option<String>,

    /// Command to execute instead of an interactive shell
    #[arg(last = true)]
    command: Vec<String>,

    /// Remove all local files: base image, installed packages, history
    #[arg(long, conflicts_with_all = ["container_id", "command"])]
    cleanup: bool,

    /// Do not ask for confirmation (with --cleanup)
    #[arg(short, long)]
    yes: bool,
}

fn get_lead_pid(container_id: &str) -> Option<i32> {
    std::env::var(ENV_LEAD_PID)
        .ok()
        .and_then(|pid| pid.parse().ok())
        .or_else(|| pid_lookup(container_id))
}

fn base_state_dir() -> PathBuf {
    let cfg_state_dir = option_env!("CONFIG_STATE_DIR");
    if std::env::var_os("XDG_STATE_HOME").is_none() {
        cfg_state_dir
            .map(PathBuf::from)
            .or(dirs::state_dir())
            .unwrap()
    } else {
        dirs::state_dir().unwrap()
    }
}

fn get_img_dir(args: &Args) -> PathBuf {
    if let Ok(img_dir) = std::env::var(ENV_IMG_DIR) {
        return PathBuf::from(img_dir);
    }
    if args.img_dir.is_some() {
        return PathBuf::from(args.img_dir.clone().unwrap());
    }
    base_state_dir().join(APP_NAME).join(IMG_DIR)
}

fn get_state_dir() -> PathBuf {
    if let Ok(ovl_dir) = std::env::var(ENV_STATE_DIR) {
        return PathBuf::from(ovl_dir);
    }
    base_state_dir().join(APP_NAME)
}

fn init_logging() {
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Info)
        .parse_env("LOGLEVEL")
        .format_timestamp(None)
        .format_target(false)
        .init();
}

fn reexec_with_sudo(
    container_id: &str,
    command: &[String],
    lead_pid: i32,
    img_dir: &Path,
    state_dir: &Path,
) -> Result<(), io::Error> {
    let self_exe = read_link("/proc/self/exe")?;
    let loglevel = std::env::var("LOGLEVEL").unwrap_or_default();
    Err(Command::new("sudo")
        .arg("_WITH_SUDO=1")
        .args([
            format!("LOGLEVEL={}", loglevel),
            format!("{}={}", ENV_LEAD_PID, lead_pid),
            format!("{}={}", ENV_IMG_DIR, img_dir.display()),
            format!("{}={}", ENV_STATE_DIR, state_dir.display()),
            format!("{}", self_exe.display()),
        ])
        .arg(container_id)
        .arg("--")
        .args(command)
        .exec())
}

fn runs_with_sudo() -> bool {
    std::env::var("_WITH_SUDO").is_ok()
}

fn prepare_shell_environment(
    shared_mount: &SharedMount,
    lead_pid: i32,
) -> Result<()> {
    let detached_mount = match shared_mount.make_detached_mount() {
        Err(err) => {
            bail!("could not make detached mount: {:?}", err);
        }
        Ok(m) => m,
    };

    if let Err(err) = enter_namespaces_as_root(lead_pid) {
        bail!("cannot enter container namespaces: {err}");
    }
    if let Err(err) = detached_mount.mount_in_new_namespace("/nix") {
        bail!("cannot mount /nix: {err}");
    }
    Ok(())
}

/// What a top-level entry of the state directory holds
fn describe_state_entry(name: &str) -> &'static str {
    match name {
        IMG_DIR => "base image, re-extracted on next run",
        "rootful" | "rootless" => "installed packages, shell history",
        _ => "",
    }
}

fn confirm(prompt: &str) -> Result<bool> {
    print!("{prompt} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn cleanup(args: &Args) -> Result<()> {
    let state_dir = get_state_dir();
    let img_dir = get_img_dir(args);

    let mut targets = Vec::new();
    if img_dir.exists() && !img_dir.starts_with(&state_dir) {
        targets.push(img_dir);
    }
    if state_dir.exists() {
        targets.push(state_dir.clone());
    }
    if targets.is_empty() {
        println!("Nothing to clean up");
        return Ok(());
    }

    let sessions = dive::cleanup::active_sessions(&state_dir);
    if !sessions.is_empty() {
        let pids: Vec<String> = sessions.iter().map(i32::to_string).collect();
        bail!(
            "dive sessions are still running (PID {}): exit them first",
            pids.join(", ")
        );
    }

    for target in &targets {
        println!("This will remove {}:", target.display());
        let mut entries: Vec<_> =
            target.read_dir()?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let size = dive::cleanup::disk_usage(&entry.path());
            let description = if *target == state_dir {
                describe_state_entry(&name)
            } else {
                ""
            };
            println!(
                "  {name:<10} {:>10}  {description}",
                HumanBytes(size).to_string()
            );
        }
    }

    if !args.yes {
        if !io::stdin().is_terminal() {
            bail!("not a terminal: use --yes to confirm");
        }
        if !confirm("Proceed?")? {
            println!("Aborted");
            return Ok(());
        }
    }

    for target in &targets {
        if let Err(err) = dive::cleanup::remove_all(target) {
            if err.kind() == io::ErrorKind::PermissionDenied {
                bail!(
                    "could not remove {}: {err}\n\
                     Some files are owned by root, remove them with:\n  \
                     sudo rm -rf {}",
                    target.display(),
                    target.display()
                );
            }
            return Err(err).with_context(|| {
                format!("could not remove {}", target.display())
            });
        }
        println!("Removed {}", target.display());
    }
    Ok(())
}

/// Lock the overlays in `state_dir`: sessions hold the lock while they
/// join or create the shared mount and write their pid file.
fn lock_overlays(state_dir: &Path) -> Result<Vec<File>> {
    let mut locks = Vec::new();
    for overlay in ["rootful", "rootless"] {
        let lock_file = state_dir.join(overlay).join("lock");
        let file = match File::open(&lock_file) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            res => res.with_context(|| format!("cannot open {lock_file:?}"))?,
        };
        flock(&file, FlockOperation::LockExclusive)
            .with_context(|| format!("cannot lock {lock_file:?}"))?;
        locks.push(file);
    }
    Ok(locks)
}

/// Update the base image, unless dive sessions are running: new sessions
/// join their shared mount, on the current base image, and replacing it
/// under the mounted overlay would break them.
fn update_base_image_unless_in_use(
    img_dir: &Path,
    state_dir: &Path,
    base_img: Option<String>,
) -> Result<()> {
    // no session may start meanwhile: released when dropped
    let _locks = lock_overlays(state_dir)?;

    let sessions = dive::cleanup::active_sessions(state_dir);
    if !sessions.is_empty() && base_image_outdated(img_dir, base_img.as_ref())?
    {
        let (n, them) = match sessions.len() {
            1 => ("1 dive session is".to_owned(), "it exits"),
            n => (format!("{n} dive sessions are"), "they exit"),
        };
        log::warn!("{n} running: base image update postponed until {them}");
        return Ok(());
    }
    update_base_image(img_dir, base_img)
}

fn main() -> Result<()> {
    let args = Args::parse();
    init_logging();

    // `requires = "cleanup"` would not work: clap counts the default
    // value of a flag as present
    if args.yes && !args.cleanup {
        Args::command()
            .error(ErrorKind::ArgumentConflict, "--yes requires --cleanup")
            .exit();
    }
    if args.cleanup {
        return cleanup(&args);
    }
    let container_id = args
        .container_id
        .clone()
        .expect("container ID required unless --cleanup");

    let lead_pid = if let Some(pid) = get_lead_pid(&container_id) {
        pid
    } else {
        log::error!("could not find container PID");
        exit(exitcode::NOINPUT);
    };
    log::debug!("container PID: {}", lead_pid);

    let img_dir = get_img_dir(&args);
    let state_dir = get_state_dir();
    if !runs_with_sudo() {
        update_base_image_unless_in_use(&img_dir, &state_dir, args.base_img)?;
    }

    let mnt_builder = SharedMountBuilder::new(&state_dir, &img_dir)?;

    if !geteuid().is_root() {
        log::debug!("re-executing with sudo...");
        reexec_with_sudo(
            &container_id,
            &args.command,
            lead_pid,
            &img_dir,
            &state_dir,
        )?
    }

    let shared_mount = mnt_builder
        .make_mount(lead_pid)
        .context("could not init shared mount")?;

    // SAFETY: fork() requires the process to be single-threaded — the
    // child only inherits the calling thread, and the child branch runs
    // Rust code before exec().
    dive::fork::assert_single_threaded();
    match unsafe { fork()? } {
        // The child inherits a copy of `shared_mount`, and must never drop
        // it: that would remove the parent's pid file. Only leave this
        // branch through exit().
        Fork::Child(_) => {
            if let Err(err) = prepare_shell_environment(&shared_mount, lead_pid)
            {
                log::error!("{err}");
                exit(1);
            }

            let proc_env = match Process::new(1).and_then(|p| p.environ()) {
                Err(err) => {
                    log::error!(
                        "could not fetch the process environment: {err}"
                    );
                    exit(1);
                }
                Ok(env) => env,
            };

            let mut shell = Shell::new(&container_id);
            shell.env(proc_env).command(args.command);

            match shell.spawn() {
                Err(err) => {
                    log::error!("cannot execute shell: {err}");
                    exit(1);
                }
                Ok(exit_code) => exit(exit_code),
            }
        }
        Fork::Parent(child_pid) => {
            let res = wait_for_child(child_pid)?;
            // exit() skips destructors: drop explicitly to remove the pid
            // file, or the next session may enter the mount namespace of
            // an unrelated process reusing the PID
            drop(shared_mount);
            exit(res);
        }
    }
}
