#!/bin/sh
# Install rt (review-tool) from GitHub releases.
#
#   curl -fsSL https://raw.githubusercontent.com/IgorZubov/review-tool/HEAD/install.sh | sh
#
# Private repository: pass a token (e.g. from the GitHub CLI):
#
#   export GITHUB_TOKEN=$(gh auth token)
#   curl -fsSL -H "Authorization: token $GITHUB_TOKEN" \
#     https://raw.githubusercontent.com/IgorZubov/review-tool/HEAD/install.sh | sh
#
# Environment variables:
#   RT_VERSION      release tag to install (default: latest), e.g. v0.2.0
#   RT_INSTALL_DIR  where to put the binary (default: ~/.local/bin)
#   GITHUB_TOKEN    token for private repositories / higher API rate limits
#   RT_FROM_SOURCE  set to 1 to build with cargo instead of downloading
set -eu

REPO="${RT_REPO:-IgorZubov/review-tool}"
VERSION="${RT_VERSION:-latest}"
INSTALL_DIR="${RT_INSTALL_DIR:-$HOME/.local/bin}"
TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-}}"
API="${RT_API_BASE:-https://api.github.com}/repos/$REPO"

say() { printf '\033[1;34mrt:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31mrt: error:\033[0m %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# fetch URL [extra curl/wget header]
fetch() {
    url=$1
    accept=${2:-application/vnd.github+json}
    if have curl; then
        if [ -n "$TOKEN" ]; then
            curl -fsSL -H "Accept: $accept" -H "Authorization: token $TOKEN" "$url"
        else
            curl -fsSL -H "Accept: $accept" "$url"
        fi
    elif have wget; then
        if [ -n "$TOKEN" ]; then
            wget -qO- --header="Accept: $accept" --header="Authorization: token $TOKEN" "$url"
        else
            wget -qO- --header="Accept: $accept" "$url"
        fi
    else
        die "need curl or wget"
    fi
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) return 1 ;;
    esac
    case "$os" in
        Linux) echo "$arch-unknown-linux-musl" ;;
        Darwin) echo "$arch-apple-darwin" ;;
        *) return 1 ;;
    esac
}

install_from_source() {
    have cargo || die "no prebuilt binary for this platform and cargo is not installed (https://rustup.rs)"
    say "building from source with cargo (needs git and a C compiler)..."
    if [ -n "$TOKEN" ]; then
        url="https://x-access-token:$TOKEN@github.com/$REPO"
    else
        url="https://github.com/$REPO"
    fi
    ref_args=""
    [ "$VERSION" != latest ] && ref_args="--tag $VERSION"
    # shellcheck disable=SC2086
    cargo install --locked --force --git "$url" $ref_args --root "$(dirname "$INSTALL_DIR")" review-tool
    if [ "$(basename "$INSTALL_DIR")" != bin ]; then
        mv "$(dirname "$INSTALL_DIR")/bin/rt" "$INSTALL_DIR/rt"
    fi
}

install_binary() {
    target=$1
    asset="rt-$target.tar.gz"
    if [ "$VERSION" = latest ]; then
        release_url="$API/releases/latest"
    else
        release_url="$API/releases/tags/$VERSION"
    fi
    say "looking up ${VERSION} release of ${REPO}..."
    json=$(fetch "$release_url" 2>/dev/null) || return 1
    tag=$(printf '%s' "$json" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n1)
    # The asset's API URL works for public and private repositories alike.
    asset_api=$(printf '%s' "$json" | tr ',' '\n' | grep -B6 "\"name\": *\"$asset\"" |
        sed -n 's/.*"url": *"\([^"]*\/releases\/assets\/[0-9]*\)".*/\1/p' | tail -n1)
    [ -n "$asset_api" ] || return 1

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    say "downloading ${asset} (${tag})..."
    fetch "$asset_api" application/octet-stream >"$tmp/$asset" || die "download failed"
    tar -xzf "$tmp/$asset" -C "$tmp"
    [ -f "$tmp/rt" ] || die "archive does not contain rt"
    chmod +x "$tmp/rt"
    mv "$tmp/rt" "$INSTALL_DIR/rt"
}

main() {
    mkdir -p "$INSTALL_DIR"
    if [ "${RT_FROM_SOURCE:-0}" = 1 ]; then
        install_from_source
    elif target=$(detect_target) && install_binary "$target"; then
        :
    else
        say "no prebuilt binary found for $(uname -s)/$(uname -m)"
        install_from_source
    fi

    say "installed: $("$INSTALL_DIR/rt" --version) -> ${INSTALL_DIR}/rt"
    case ":$PATH:" in
        *":$INSTALL_DIR:"*) say "run 'rt' inside any git repository" ;;
        *)
            say "$INSTALL_DIR is not on your PATH; add this to your shell profile:"
            printf '\n    export PATH="%s:$PATH"\n\n' "$INSTALL_DIR" >&2
            ;;
    esac
}

main "$@"
