use std::{
    io::{self, IsTerminal, Write},
    os::unix::process::CommandExt,
    process::{self, Command},
};

use anstream::{eprintln, println};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use owo_colors::OwoColorize;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List installed packages
    List,
    /// Search packages
    Search {
        #[arg(required = true)]
        keywords: Vec<String>,
    },
    /// Install a package
    Install { name: String },
    /// Remove a package
    Remove { name: String },
    #[command(name = "_CmdNotFound", hide = true, disable_help_flag = true)]
    _CmdNotFound {
        cmd: String,
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            hide = true
        )]
        args: Vec<String>,
    },
}

fn init_logging() {
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Info)
        .parse_env("LOGLEVEL")
        .format_timestamp(None)
        .format_target(false)
        .init();
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging();

    match &cli.command {
        Commands::List => list_packages()?,
        Commands::Search { keywords } => search_packages(keywords)?,
        Commands::Install { name } => install_package(name)?,
        Commands::Remove { name } => remove_package(name)?,
        Commands::_CmdNotFound { cmd, args } => command_not_found(cmd, args)?,
    }

    Ok(())
}

fn list_packages() -> Result<()> {
    for pkg in dive::nixpkgs::all_packages_sorted()? {
        println!("{}  ({})", pkg.name.bold(), pkg.version.dimmed());
    }
    Ok(())
}

fn search_packages(keywords: &Vec<String>) -> Result<()> {
    let matches = dive::nixpkgs::query(keywords)?;
    if matches.is_empty() {
        println!("{}", "No matches".bold());
    } else {
        for pkg in matches {
            println!("* {} ({})", pkg.name.bold(), pkg.version.dimmed());
            if let Some(description) = pkg.description {
                println!("    {}", description);
            }
            println!();
        }
    }
    Ok(())
}

fn install_package(name: &str) -> Result<()> {
    let pkgs = dive::nixpkgs::all_packages_sorted()?;
    if pkgs.iter().any(|p| p.name == name) {
        eprintln!("error: '{}' is already installed", name);
        process::exit(1);
    }
    match dive::nixpkgs::find_package(name)? {
        None => {
            eprintln!("error: '{}' does not exist", name);
            process::exit(1);
        }
        Some(pkg) => {
            if let Err(err) = dive::nixpkgs::install_package(pkg)
                .context("failed to install package")
            {
                eprintln!("error: {err}");
                process::exit(1);
            }
            Ok(())
        }
    }
}

fn remove_package(name: &str) -> Result<()> {
    let pkgs = dive::nixpkgs::all_packages_sorted()?;
    let maybe_pkg = pkgs.iter().find(|p| p.name == name);
    if maybe_pkg.is_none() {
        eprintln!("error: '{}' is not installed", name);
        process::exit(1);
    }
    let pkg = maybe_pkg.unwrap();
    if pkg.is_builtin() {
        eprintln!(
            "Error: '{}' is a built-in package and cannot be removed",
            name
        );
        process::exit(1);
    }
    dive::nixpkgs::remove_package(name).context("failed to remove package")
}

/// All packages providing `name`, in index order (sorted by package name)
fn find_program(name: &str) -> Result<Vec<String>> {
    let programs = include_bytes!("../assets/programs.csv");
    let mut rdr = csv::Reader::from_reader(programs.as_slice());
    let mut record = csv::StringRecord::new();
    let mut pkgs = Vec::new();
    while rdr.read_record(&mut record)? {
        debug_assert!(record.len() == 2, "CSV index corrupted");
        match record[0].cmp(name) {
            std::cmp::Ordering::Equal => pkgs.push(record[1].to_owned()),
            std::cmp::Ordering::Greater => break,
            _ => continue,
        }
    }
    Ok(pkgs)
}

/// Multi-call bundles and library packages: they do provide the program,
/// but are rarely what one wants to install for it.
const DEMOTED_PACKAGES: &[&str] =
    &["klibcShrunk", "libuuid", "toybox", "u-root-cmds", "ubase"];

/// Pick the package to propose for `cmd`, by order of preference:
/// 1. the package named after the command (wget, ruby),
/// 2. a package whose name starts with the command (python3 -> python311),
/// 3. any other top-level package,
/// 4. nested attributes (graalvmPackages.graalpy) and demoted packages.
///
/// Ties keep the index order.
fn best_candidate<'a>(cmd: &str, candidates: &'a [String]) -> Option<&'a str> {
    candidates
        .iter()
        .min_by_key(|pkg| {
            if *pkg == cmd {
                0
            } else if pkg.contains('.')
                || DEMOTED_PACKAGES.contains(&pkg.as_str())
            {
                3
            } else if pkg.starts_with(cmd) {
                1
            } else {
                2
            }
        })
        .map(String::as_str)
}

fn command_not_found(cmd: &str, args: &Vec<String>) -> Result<()> {
    if !io::stdin().is_terminal() {
        process::exit(1);
    }
    let candidates = match find_program(cmd) {
        Result::Err(err) => {
            eprintln!("Error: {err}");
            process::exit(1);
        }
        Result::Ok(candidates) => candidates,
    };
    let Some(pkg_name) = best_candidate(cmd, &candidates).map(str::to_owned)
    else {
        log::debug!("No match");
        process::exit(1);
    };
    // The index maps programs to packages, not to package outputs: a
    // program shipped in a non-default output (e.g. findutils.locate) is
    // missing even though its package is installed. Installing another
    // candidate does not help either, as these are often variants of the
    // same package with the same outputs (e.g. libuuid & util-linux).
    let installed = dive::nixpkgs::all_packages_sorted().unwrap_or_default();
    if let Some(pkg) = installed.iter().find(|p| candidates.contains(&p.name)) {
        println!(
            "* {} is provided by the {} package, which is installed, \
             but not in its default outputs.",
            cmd,
            pkg.name.bold()
        );
        process::exit(1);
    }
    print!(
        "* {} does not exist. Install {} package? [y/N] ",
        cmd,
        pkg_name.bold()
    );
    let _ = io::stdout().flush();
    let confirmed = match console::Term::stdout().read_key() {
        Result::Err(err) => {
            log::debug!("Error: {err}");
            process::exit(1);
        }
        Result::Ok(key) => match key {
            console::Key::Char(c) => c == 'Y' || c == 'y',
            _ => false,
        },
    };
    println!();
    if confirmed {
        install_package(&pkg_name)?;
        let err = Command::new(cmd).args(args).exec();
        eprintln!("Error: failed to exec {cmd}: {err}");
    }
    process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best(cmd: &str, candidates: &[&str]) -> Option<String> {
        let candidates: Vec<String> =
            candidates.iter().map(|s| s.to_string()).collect();
        best_candidate(cmd, &candidates).map(str::to_owned)
    }

    #[test]
    fn prefers_exact_name() {
        assert_eq!(
            best("wget", &["toybox", "u-root-cmds", "wget"]).as_deref(),
            Some("wget")
        );
    }

    #[test]
    fn prefers_prefix_over_others() {
        let python3 = [
            "graalvmPackages.graalpy",
            "ihaskell",
            "jupyter",
            "minimal-bootstrap.python",
            "python311",
            "python312",
        ];
        assert_eq!(best("python3", &python3).as_deref(), Some("python311"));
    }

    #[test]
    fn demotes_nested_and_bundles() {
        let ifconfig = ["inetutils", "net-tools", "toybox"];
        assert_eq!(best("ifconfig", &ifconfig).as_deref(), Some("inetutils"));
        let swapon = ["libuuid", "toybox", "ubase", "util-linux"];
        assert_eq!(best("swapon", &swapon).as_deref(), Some("util-linux"));
        assert_eq!(best("x", &["toybox"]).as_deref(), Some("toybox"));
        assert_eq!(best("x", &[]), None);
    }
}
