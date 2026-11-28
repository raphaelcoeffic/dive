pub mod base_image;
mod base_sync;
pub mod cleanup;
pub mod fork;
pub mod image_builder;
pub mod namespaces;
pub mod nixos;
pub mod nixpkgs;
pub mod overlay;
pub mod pid_lookup;
pub mod shared_mount;
pub mod shell;

#[cfg(feature = "embedded_image")]
mod embedded_image;

mod pid_file;

pub(crate) const NIX_VERSION: &str = "2.34.9";
pub(crate) const NIXOS_VERSION: &str = "26.05";

pub(crate) const CACHE_HOME: &str = "/nix/.cache";
pub(crate) const CONFIG_HOME: &str = "/nix/.config";

pub(crate) const USER_ENV_DIR: &str = "/nix/.env";
pub(crate) const BASE_DIR: &str = "/nix/.base";
pub(crate) const BASE_PACKAGES_FILE: &str = "/nix/.base.packages";
pub(crate) const ETC_DIR: &str = "/nix/etc";

pub(crate) const SSL_CERTS: &str = "/nix/.base/etc/ssl/certs/ca-bundle.crt";

pub const BASE_PACKAGES: &[&str] = &[
    "bash",
    "cacert",
    "coreutils",
    "curl",
    "diffutils",
    "dig",
    "findutils",
    // locate & updatedb live in a separate output
    "findutils.locate",
    "gnugrep",
    "gnused",
    "gnutar",
    "gzip",
    "helix",
    "htop",
    "iproute2",
    "iputils",
    "jq",
    "kitty.terminfo",
    "less",
    "lsof",
    "man",
    "nano",
    "netcat-openbsd",
    "procps",
    "sngrep",
    "sqlite",
    "strace",
    "tcpdump",
    "util-linux",
    // mount & umount live in a separate output
    "util-linux.mount",
    "vim",
    "xz",
    "zsh",
    "zsh-prezto",
    "zsh-autosuggestions",
    "zsh-completions",
    "zsh-fast-syntax-highlighting",
];
