#!/bin/sh
# Installs tuvok, and Chromaprint's fpcalc unless it's already installed,
# from their GitHub releases. Into ~/.local/bin, or $TUVOK_INSTALL_DIR.
#
#   curl -fsSL https://raw.githubusercontent.com/lalinsky/tuvok/main/install.sh | sh
#
# TUVOK_VERSION=v0.1.0 installs that release instead of the latest.

set -eu

REPO=lalinsky/tuvok
FPCALC_VERSION=1.6.2

fail() {
    echo "error: $*" >&2
    exit 1
}

# Prints the SHA-256 of a file.
sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

# Downloads a .tar.gz and installs the program in it. The program replaces
# an older one by a rename, which works also while it runs, and keeps
# macOS from killing the new one for the old one's code signature.
install_from() {
    url=$1 program=$2 sums=${3:-}
    echo "Downloading $url"
    curl -fsSL "$url" -o "$tmp/archive.tar.gz" || fail "cannot download $url"
    if [ -n "$sums" ]; then
        expected=$(grep " ${url##*/}\$" "$sums" | cut -d ' ' -f 1)
        [ -n "$expected" ] || fail "no checksum for ${url##*/}"
        [ "$(sha256 "$tmp/archive.tar.gz")" = "$expected" ] || fail "checksum mismatch for ${url##*/}"
    fi
    mkdir -p "$tmp/x" "$bin_dir"
    tar xzf "$tmp/archive.tar.gz" -C "$tmp/x"
    found=$(find "$tmp/x" -type f -name "$program" | head -n 1)
    [ -n "$found" ] || fail "no $program in $url"
    cp "$found" "$bin_dir/.$program.new"
    chmod 755 "$bin_dir/.$program.new"
    mv -f "$bin_dir/.$program.new" "$bin_dir/$program"
    rm -rf "$tmp/x" "$tmp/archive.tar.gz"
    echo "Installed $bin_dir/$program"
}

main() {
    bin_dir=${TUVOK_INSTALL_DIR:-$HOME/.local/bin}
    bin_dir=${bin_dir%/}

    case "$(uname -s)" in
        Linux) os=linux ;;
        Darwin) os=macos ;;
        *) fail "no tuvok builds for $(uname -s); build it from source with cargo" ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=arm64 ;;
        *) fail "no tuvok builds for $(uname -m); build it from source with cargo" ;;
    esac
    if [ "$os-$arch" = macos-x86_64 ]; then
        fail "no tuvok builds for Intel Macs; build it from source with cargo"
    fi
    command -v curl >/dev/null || fail "curl is needed"
    command -v tar >/dev/null || fail "tar is needed"

    if [ -n "${TUVOK_VERSION:-}" ]; then
        version=v${TUVOK_VERSION#v}
        base="https://github.com/$REPO/releases/download/$version"
    else
        base="https://github.com/$REPO/releases/latest/download"
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT TERM

    curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" || fail "cannot download $base/SHA256SUMS"
    install_from "$base/tuvok-$os-$arch.tar.gz" tuvok "$tmp/SHA256SUMS"

    if command -v fpcalc >/dev/null; then
        echo "Using the fpcalc already installed: $(command -v fpcalc)"
    elif [ -x "$bin_dir/fpcalc" ]; then
        echo "Using the fpcalc already installed: $bin_dir/fpcalc"
    else
        install_from "https://github.com/acoustid/chromaprint/releases/download/v$FPCALC_VERSION/chromaprint-fpcalc-$FPCALC_VERSION-$os-$arch.tar.gz" fpcalc
    fi

    case ":$PATH:" in
        *":$bin_dir:"* | *":$bin_dir/:"*) ;;
        *)
            echo
            echo "$bin_dir isn't on your PATH; tuvok needs it there, also to find fpcalc."
            echo "Add this to your shell's profile (e.g. ~/.profile or ~/.zshrc):"
            echo
            echo "    export PATH=\"$bin_dir:\$PATH\""
            ;;
    esac
}

main "$@"
