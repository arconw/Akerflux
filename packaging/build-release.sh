#!/bin/sh
# Builds a release file into dist/.
#
#   packaging/build-release.sh desktop   akerflux-TARGET.tar.gz: one executable
#                                        that is the window and the server, for
#                                        one machine. The first window starts
#                                        the server in the tray.
#   packaging/build-release.sh server    akerflux-server-TARGET.tar.gz: server
#                                        and CLI only, with no window, audio or
#                                        font libraries, for a remote machine.
#                                        `akerflux server install --from
#                                        release` downloads this file.
#
# Add --container to build inside Debian 11 with podman, so the binary runs on
# glibc 2.31 and newer (Ubuntu 22.04+, Fedora 36+).
set -eu

kind=${1:-}
case "$kind" in
    desktop|server) ;;
    *) printf 'Usage: %s desktop|server [--container]\n' "$0" >&2; exit 2 ;;
esac

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo_dir"

if [ "${2:-}" = --container ]; then
    packages=
    if [ "$kind" = desktop ]; then
        packages="libfontconfig-dev libfreetype-dev libasound2-dev cmake clang libclang-dev pkg-config"
    fi
    exec podman run --rm -v "$repo_dir:/src:Z" -w /src docker.io/library/rust:1-bullseye \
        sh -ec "${packages:+apt-get update && apt-get install -y $packages && }packaging/build-release.sh $kind"
fi

target=$(rustc -vV | sed -n 's/^host: //p')
if [ "$kind" = server ]; then
    cargo build --locked --release --bin akerflux --no-default-features --features server
    name="akerflux-server-$target"
else
    cargo build --locked --release --bin akerflux
    name="akerflux-$target"
fi
binary="${CARGO_TARGET_DIR:-target}/release/akerflux"

if [ "$kind" = server ] && command -v ldd >/dev/null 2>&1 &&
    ldd "$binary" | grep -E 'libfontconfig|libfreetype|libasound|libwayland|libX11|libxkbcommon|libQt'; then
    printf 'the server build links desktop libraries\n' >&2
    exit 1
fi

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
install -m 755 "$binary" "$stage/akerflux"
"$stage/akerflux" build
if [ "$kind" = desktop ]; then
    install -m 644 ui/icons/akerflux.svg "$stage/akerflux.svg"
fi
mkdir -p dist
tar -czf "dist/$name.tar.gz" -C "$stage" .
(cd dist && sha256sum "$name.tar.gz" >> SHA256SUMS)
printf 'dist/%s.tar.gz\n' "$name"
