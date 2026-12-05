#!/bin/sh
# Install or upgrade dive from its GitHub releases:
#
#   curl -fsSL https://raw.githubusercontent.com/raphaelcoeffic/dive/main/install.sh | sh
#
# Environment variables:
#   DIVE_INSTALL_DIR  where to install (default: ~/.local/bin, or
#                     /usr/local/bin when run as root)
#   DIVE_VERSION      release tag to install, e.g. v0.2.7 (default: latest)

set -eu

REPO="raphaelcoeffic/dive"

say() {
    printf '%s\n' "$*"
}

err() {
    say "error: $*" >&2
    exit 1
}

download() {
    if command -v curl >/dev/null 2>&1; then
        curl -fL --proto '=https' --tlsv1.2 --progress-bar -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        err "curl or wget is required"
    fi
}

# Everything runs from main, called on the last line: a truncated download
# of this script does nothing.
main() {
    [ "$(uname -s)" = "Linux" ] || err "dive only runs on Linux"

    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) err "unsupported architecture: $(uname -m)" ;;
    esac
    asset="dive-${arch}-unknown-linux-musl"

    if [ -n "${DIVE_VERSION:-}" ]; then
        url="https://github.com/${REPO}/releases/download/${DIVE_VERSION}/${asset}"
    else
        url="https://github.com/${REPO}/releases/latest/download/${asset}"
    fi

    if [ -n "${DIVE_INSTALL_DIR:-}" ]; then
        install_dir="$DIVE_INSTALL_DIR"
    elif [ "$(id -u)" -eq 0 ]; then
        install_dir=/usr/local/bin
    else
        install_dir="${HOME:?HOME is not set}/.local/bin"
    fi
    mkdir -p "$install_dir"

    # download next to the destination, then move: never leaves a partial
    # binary, and replaces a running one
    tmp="$(mktemp "${install_dir}/.dive.XXXXXX")"
    trap 'rm -f "$tmp"' EXIT INT TERM

    say "Downloading ${url}"
    download "$url" "$tmp" || err "download failed"
    chmod 755 "$tmp"
    version="$("$tmp" --version)" || err "downloaded binary does not run"
    mv -f "$tmp" "${install_dir}/dive"

    say "Installed ${version} to ${install_dir}/dive"

    case ":${PATH}:" in
        *":${install_dir}:"*) ;;
        *) say "Note: ${install_dir} is not in your PATH, add it to your shell profile" ;;
    esac
}

main "$@"
