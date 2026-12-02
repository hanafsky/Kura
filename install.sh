#!/bin/sh
# Install kura, a two-pane terminal file manager (https://github.com/hanafsky/Kura).
#
#   curl -fsSL https://hanafsky.com/Kura/install.sh | sh
#   wget -qO- https://hanafsky.com/Kura/install.sh | sh
#
# Picks the release archive for this OS and CPU (Linux: the static musl
# build, which runs on any distribution whatever its glibc), checks its
# SHA-256 and puts `kura` in ~/.local/bin. No sudo.
#
# Options and environment:
#   --file ARCHIVE       install from an archive you downloaded yourself (for
#                        a server without internet). ARCHIVE.sha256 next to
#                        it is checked when it is there.
#   KURA_VERSION=v1.5.0  a given release instead of the latest one
#   KURA_INSTALL_DIR=DIR where to put kura (default: ~/.local/bin)
#   KURA_DOWNLOAD_URL=URL where the archives are (default: the GitHub
#                        releases); for a mirror inside your network
#
# curl and wget use the proxy of https_proxy / http_proxy / no_proxy.
#
# Everything is inside main, called on the last line: a download cut off
# halfway runs nothing.

set -eu

say() {
    printf 'kura install: %s\n' "$*"
}

die() {
    printf 'kura install: error: %s\n' "$*" >&2
    exit 1
}

has() {
    command -v "$1" >/dev/null 2>&1
}

usage() {
    cat <<'EOF'
Install kura into ~/.local/bin (or $KURA_INSTALL_DIR).

  sh install.sh                     download the latest release
  sh install.sh --file ARCHIVE      install from a downloaded kura-<target>.tar.gz

  KURA_VERSION=v1.5.0               a given release instead of the latest
  KURA_INSTALL_DIR=DIR              where to put kura
  KURA_DOWNLOAD_URL=URL             a mirror of the release files
EOF
}

# The release target for `uname -s` and `uname -m`, or nothing.
target_for() {
    case "$1" in
        Darwin) os=apple-darwin ;;
        Linux) os=unknown-linux-musl ;;
        *) return 0 ;;
    esac
    case "$2" in
        x86_64 | amd64) cpu=x86_64 ;;
        arm64 | aarch64 | armv8* | aarch64_be) cpu=aarch64 ;;
        *) return 0 ;;
    esac
    printf '%s-%s\n' "$cpu" "$os"
}

detect_target() {
    sys=$(uname -s)
    mach=$(uname -m)
    # An Intel shell under Rosetta on Apple Silicon: take the native build.
    if [ "$sys" = Darwin ] && [ "$mach" = x86_64 ] &&
        [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
        mach=arm64
    fi
    t=$(target_for "$sys" "$mach")
    if [ -z "$t" ]; then
        case "$sys" in
            MINGW* | MSYS* | CYGWIN* | Windows*)
                die "native Windows is not supported; run this inside WSL2 (wsl --install)" ;;
        esac
        die "no kura build for $sys $mach (there are builds for macOS and Linux on x86_64 and arm64/aarch64); try: cargo install --git https://github.com/hanafsky/Kura"
    fi
    printf '%s\n' "$t"
}

# download URL FILE
download() {
    if has curl; then
        # https stays https through redirects; a mirror may be http or file.
        case "$1" in
            https://*) proto='=https' ;;
            *) proto='=https,http,file' ;;
        esac
        curl --proto "$proto" -fsSL --retry 3 -o "$2" "$1" ||
            die "could not download $1 (behind a proxy? set https_proxy; without internet, see --file)"
    elif has wget; then
        wget -q -O "$2" "$1" ||
            die "could not download $1 (behind a proxy? set https_proxy; without internet, see --file)"
    else
        die "neither curl nor wget was found; download the archive yourself and run: sh install.sh --file kura-<target>.tar.gz"
    fi
}

sha256_of() {
    if has sha256sum; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif has shasum; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    elif has openssl; then
        openssl dgst -sha256 "$1" | sed 's/^.*= *//'
    else
        die "no sha256sum, shasum or openssl to check the download with"
    fi
}

# verify ARCHIVE SUMFILE
verify() {
    want=$(sed -n '1s/^\([0-9A-Fa-f]\{64\}\).*/\1/p' "$2" | tr 'A-F' 'a-f')
    [ -n "$want" ] || die "$2 does not hold a SHA-256"
    got=$(sha256_of "$1" | tr 'A-F' 'a-f')
    if [ "$want" != "$got" ]; then
        die "checksum mismatch for $(basename "$1"): expected $want, got $got; nothing was installed"
    fi
    say "checksum OK ($got)"
}

main() {
    file=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --file)
                [ $# -ge 2 ] || die "--file needs an archive"
                file=$2
                shift 2
                ;;
            --file=*)
                file=${1#--file=}
                shift
                ;;
            -h | --help)
                usage
                return 0
                ;;
            *) die "unknown option $1 (see --help)" ;;
        esac
    done

    dir=${KURA_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}
    tmp=$(mktemp -d 2>/dev/null || mktemp -d -t kura-install)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    if [ -n "$file" ]; then
        [ -f "$file" ] || die "no such file: $file"
        archive=$file
        if [ -f "$file.sha256" ]; then
            verify "$archive" "$file.sha256"
        else
            say "no $(basename "$file").sha256 next to the archive: the checksum is not checked"
        fi
    else
        target=$(detect_target)
        version=${KURA_VERSION:-latest}
        base=${KURA_DOWNLOAD_URL:-https://github.com/hanafsky/Kura/releases}
        base=${base%/}
        case "$version" in
            latest) url="$base/latest/download" ;;
            v*) url="$base/download/$version" ;;
            *) url="$base/download/v$version" ;;
        esac
        name="kura-$target.tar.gz"
        say "downloading $name ($version)"
        archive="$tmp/$name"
        download "$url/$name" "$archive"
        download "$url/$name.sha256" "$tmp/$name.sha256"
        verify "$archive" "$tmp/$name.sha256"
    fi

    mkdir -p "$tmp/x"
    tar -xzf "$archive" -C "$tmp/x" || die "could not extract $archive"
    bin=""
    for f in "$tmp"/x/kura-*/kura "$tmp"/x/kura; do
        if [ -f "$f" ]; then
            bin=$f
            break
        fi
    done
    [ -n "$bin" ] || die "no kura binary in $archive"

    mkdir -p "$dir" || die "could not create $dir (set KURA_INSTALL_DIR to a folder you can write)"
    # A new file moved over the old one: a running kura keeps its copy.
    # It must run here before it replaces anything.
    new="$dir/.kura.new.$$"
    cp "$bin" "$new" || die "could not write to $dir (set KURA_INSTALL_DIR to a folder you can write)"
    chmod 755 "$new"
    if ! v=$("$new" --version 2>/dev/null); then
        rm -f "$new"
        die "the kura in $(basename "$archive") does not run on this machine (an archive for another OS or CPU?); nothing was installed"
    fi
    mv -f "$new" "$dir/kura"
    say "installed $v to $dir/kura"

    case ":${PATH:-}:" in
        *":$dir:"*) ;;
        *)
            say "$dir is not on your PATH. Add it, e.g. for bash or zsh:"
            # shellcheck disable=SC2016 # printed as written, for the user's shell
            printf '\n    echo '\''export PATH="%s:$PATH"'\'' >> ~/.bashrc   # or ~/.zshrc\n\n' "$dir"
            say "then open a new terminal"
            ;;
    esac
}

main "$@"
