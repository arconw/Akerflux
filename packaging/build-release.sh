#!/usr/bin/env bash
# Build, check and publish an x86-64 release from main.
set -euo pipefail

fail() { printf '%s\n' "$*" >&2; exit 1; }

dry_run=false
if [[ ${1:-} == --dry-run ]]; then
    dry_run=true
    shift
fi
if [[ $# != 1 || ! $1 =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
    fail "Usage: $0 [--dry-run] vMAJOR.MINOR.PATCH"
fi
tag=$1
version=${tag#v}
repo=arconw/akerflux

cd -- "$(dirname -- "$0")/.."
root=$PWD
[[ $(uname -sm) == 'Linux x86_64' ]] || fail 'Use an x86-64 Linux machine.'
[[ $(git branch --show-current) == main ]] || fail 'Switch to main first.'
[[ -z $(git status --porcelain) ]] || fail 'Commit the changes to main first.'
commit=$(git rev-parse HEAD)
build_time=$(git show -s --format=%ct "$commit")

check_main() {
    local remote_main
    git fetch --no-tags origin main
    remote_main=$(git rev-parse FETCH_HEAD)
    [[ $(git rev-parse HEAD) == "$commit" && -z $(git status --porcelain) ]] ||
        fail 'The checkout changed during the release.'
    if [[ $dry_run == false ]]; then
        [[ $remote_main == "$commit" ]] || fail 'The release commit must be the tip of origin/main.'
    else
        git merge-base --is-ancestor "$remote_main" "$commit" || fail 'Bring main up to date first.'
    fi
}

check_tag() {
    local remote_tag
    local ref="refs/tags/$tag"
    if git show-ref --verify --quiet "$ref"; then
        [[ $(git rev-parse "$ref^{commit}") == "$commit" ]] || fail "$tag points at a different commit locally."
    fi
    remote_tag=$(git ls-remote origin "$ref" "$ref^{}" | cut -f1 | tail -n 1)
    [[ -z $remote_tag || $remote_tag == "$commit" ]] || fail "$tag points at a different commit on origin."
}

check_main
if [[ $dry_run == false ]]; then
    gh auth status --hostname github.com
    check_tag
fi
for tool in cargo podman curl sha256sum rpmbuild rpm2cpio desktop-file-validate zip flock python3; do
    command -v "$tool" >/dev/null || fail "Install $tool first."
done

cache="$root/target/release-cache"
mkdir -p "$cache"
exec 9>"$cache/lock"
flock -n 9 || fail 'A release build is already running in this checkout.'

report_verification() {
    gh api --hostname github.com --method POST "repos/$repo/statuses/$commit" \
        -f context=release/local-verification -f state="$1" -f description="$2" >/dev/null
}

work=
verification_complete=false
finish() {
    local result=$1
    if (( result != 0 )) && [[ $dry_run == false && $verification_complete == false ]]; then
        report_verification failure 'Local release verification failed' ||
            printf 'Could not report the failed release verification to GitHub.\n' >&2
    fi
    if [[ -n $work ]]; then
        rm -rf -- "$work" || (( result != 0 ))
    fi
}
trap 'finish "$?"' EXIT

# An Akerflux chat runs this script through af run. Keep its credentials
# out of the tests and packaged application smoke checks.
for key in ${!AKERFLUX_@}; do
    unset "$key"
done
export AKERFLUX_RELEASE_VERSION=$version
export AKERFLUX_BUILD_COMMIT=$commit AKERFLUX_BUILD_TIME=$build_time

run_tests() (
    [[ ! -d target/linkshim ]] || export LIBRARY_PATH="$root/target/linkshim${LIBRARY_PATH:+:$LIBRARY_PATH}"
    for target in lib bin:acp-fixture bin:akerflux test:it; do
        if [[ $target == lib ]]; then
            cargo test --locked -j 4 --lib --no-run
        else
            cargo test --locked -j 4 "--${target%:*}" "${target#*:}" --no-run
        fi
    done
    cargo test --locked -j 4 --no-fail-fast
)

run_tests

tools="$cache/tools"
mkdir -p "$tools" "$cache/cargo" "$cache/linux-target" "$cache/server-target" "$cache/windows-target" dist
work=$(mktemp -d "$cache/work.XXXXXX")
source_dir="$work/source"
assets="$work/assets"
mkdir -p "$source_dir" "$assets" "$work/container"
git archive "$commit" | tar -xf - -C "$source_dir"

get_tool() {
    local name=$1 sha=$2 url=$3
    if ! printf '%s  %s\n' "$sha" "$tools/$name" | sha256sum --status -c 2>/dev/null; then
        curl --fail --location --silent --show-error --retry 3 "$url" -o "$work/$name"
        printf '%s  %s\n' "$sha" "$work/$name" | sha256sum -c
        mv -f -- "$work/$name" "$tools/$name"
    fi
}

rust_version=1.101.0
rust_toolchain="$rust_version-x86_64-unknown-linux-gnu"
win_target=x86_64-pc-windows-gnullvm
linux_target=x86_64-unknown-linux-gnu
export RUSTUP_HOME="$cache/rustup" CARGO_HOME="$cache/cargo"
if [[ ! -x $RUSTUP_HOME/toolchains/$rust_toolchain/bin/rustc ]]; then
    get_tool rustup-init 20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c \
        https://static.rust-lang.org/rustup/archive/1.28.2/x86_64-unknown-linux-gnu/rustup-init
    chmod +x "$tools/rustup-init"
    "$tools/rustup-init" -y --no-modify-path --default-toolchain "$rust_version" --profile minimal
fi
"$CARGO_HOME/bin/rustup" target add --toolchain "$rust_toolchain" "$win_target"

mingw=llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64
if [[ ! -x $tools/$mingw/bin/x86_64-w64-mingw32-clang ]]; then
    get_tool "$mingw.tar.xz" 7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be \
        "https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$mingw.tar.xz"
    tar -xJf "$tools/$mingw.tar.xz" -C "$work"
    mv -T -- "$work/$mingw" "$tools/$mingw"
fi
get_tool appimagetool-1.9.1 ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 \
    https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
get_tool runtime-x86_64-20251108 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
chmod +x "$tools/appimagetool-1.9.1"

ubuntu=docker.io/library/ubuntu:24.04
debian=localhost/akerflux-release-debian11
fedora=registry.fedoraproject.org/fedora:45

build_linux() {
    local kind=$1 base=$2 packages=$3
    shift 3
    local image="localhost/akerflux-release-$kind"
    podman build -t "$image" -f - "$work/container" <<CONTAINER
FROM $base
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $packages \
    && rm -rf /var/lib/apt/lists/*
CONTAINER
    podman run --rm \
        -v "$source_dir:/src:ro,Z" -w /src \
        -v "$RUSTUP_HOME/toolchains/$rust_toolchain:/rust:ro,z" \
        -v "$cache/cargo:/cargo:z" -e CARGO_HOME=/cargo \
        -v "$cache/$kind-target:/output:Z" -e CARGO_TARGET_DIR=/output \
        -e AKERFLUX_RELEASE_VERSION -e AKERFLUX_BUILD_COMMIT -e AKERFLUX_BUILD_TIME \
        -e SLINT_NO_QT=1 -e CARGO_PROFILE_RELEASE_OPT_LEVEL=2 -e CARGO_PROFILE_RELEASE_STRIP=debuginfo \
        "$image" sh -ec 'export PATH="/rust/bin:$PATH"; cargo build --locked --release --bin akerflux -j 4 "$@"' sh "$@"
}

build_linux linux "$ubuntu" 'build-essential ca-certificates curl pkg-config libasound2-dev libfontconfig-dev libfreetype-dev' \
    --no-default-features --features desktop,voice-capture
# Debian 11's final security packages live in the Debian archive.
podman build -t "$debian" -f - "$work/container" <<'CONTAINER'
FROM docker.io/library/debian:11-slim
RUN sed -i 's|deb.debian.org/debian-security|archive.debian.org/debian-security|' /etc/apt/sources.list
CONTAINER
build_linux server "$debian" 'build-essential ca-certificates' --no-default-features --features server

(
    export PATH="$tools/$mingw/bin:$RUSTUP_HOME/toolchains/$rust_toolchain/bin:$PATH"
    export CARGO_TARGET_DIR="$cache/windows-target"
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
    export CC_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang
    export CXX_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang++
    export AR_x86_64_pc_windows_gnullvm=llvm-ar
    export SLINT_NO_QT=1 CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_PROFILE_RELEASE_STRIP=debuginfo
    # Remap dependency and generated Slint paths as well as the checkout.
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$cache=/build"$'\x1f'"--remap-path-prefix=$source_dir=/src"
    cd "$source_dir"
    cargo build --locked --release --bin akerflux -j 4 --target "$win_target" --no-default-features --features desktop,voice-capture
)

deb_name=akerflux-linux-x64.deb
rpm_name=akerflux-linux-x64.rpm
appimage_name=akerflux-linux-x64.AppImage
zip_name=akerflux-windows-x64.zip
server_name="akerflux-server-$linux_target.tar.gz"

stage="$work/AppDir"
mkdir -p "$stage/usr/"{bin,share/applications,share/icons/hicolor/scalable/apps}
install -m 755 "$cache/linux-target/release/akerflux" "$stage/usr/bin/akerflux"
install -m 644 ui/icons/akerflux.svg "$stage/usr/share/icons/hicolor/scalable/apps/akerflux.svg"
cat > "$stage/usr/share/applications/akerflux.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Akerflux
Comment=Manage coding agent conversations
Exec=akerflux
Icon=akerflux
Terminal=false
Categories=Development;
StartupWMClass=akerflux
DESKTOP
desktop-file-validate "$stage/usr/share/applications/akerflux.desktop"

mkdir -p "$work/deb/DEBIAN"
cp -a "$stage/usr" "$work/deb/"
cat > "$work/deb/DEBIAN/control" <<CONTROL
Package: akerflux
Version: $version-1
Architecture: amd64
Section: devel
Priority: optional
Installed-Size: $(du -sk "$stage/usr" | cut -f1)
Maintainer: Akerflux <arconw@users.noreply.github.com>
Homepage: https://github.com/$repo
Depends: git, libc6 (>= 2.39), libasound2t64, libstdc++6, libgcc-s1, libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libxcursor1, libxi6, libxrandr2
Description: Native desktop client for coding agents
 Manage ACP conversations, review changes and inspect Git history.
CONTROL
(cd "$work/deb" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
podman run --rm -v "$work/deb:/deb:ro,Z" -v "$assets:/assets:Z" "$ubuntu" \
    dpkg-deb --root-owner-group --threads-max=2 -Zzstd --build /deb "/assets/$deb_name"

mkdir -p "$work/rpm"
cat > "$work/rpm/akerflux.spec" <<SPEC
Name: akerflux
Version: $version
Release: 1
Summary: Native desktop client for coding agents
License: LicenseRef-Unspecified
URL: https://github.com/$repo
Requires: git, libxkbcommon, libxkbcommon-x11, libwayland-client, libX11, libXcursor, libXi, libXrandr
%global debug_package %{nil}
%global _build_id_links none
%global _binary_payload w6.zstdio
%description
Manage conversations with ACP coding agents, review changes and inspect Git history.
%install
mkdir -p "%{buildroot}"
cp -a "%{_topdir}/../AppDir/usr" "%{buildroot}/"
%files
/usr/bin/akerflux
/usr/share/applications/akerflux.desktop
/usr/share/icons/hicolor/scalable/apps/akerflux.svg
SPEC
rpmbuild --define "_topdir $work/rpm" --define '_smp_build_ncpus 2' \
    --define '_buildhost localhost' -bb "$work/rpm/akerflux.spec"
mv -- "$work/rpm/RPMS/x86_64/akerflux-$version-1.x86_64.rpm" "$assets/$rpm_name"

ln -s usr/bin/akerflux "$stage/AppRun"
cp "$stage/usr/share/applications/akerflux.desktop" "$stage/"
ln -s usr/share/icons/hicolor/scalable/apps/akerflux.svg "$stage/akerflux.svg"
install -m 644 ui/icons/akerflux.png "$stage/akerflux.png"
ln -s akerflux.png "$stage/.DirIcon"
ARCH=x86_64 VERSION="$version" APPIMAGE_EXTRACT_AND_RUN=1 "$tools/appimagetool-1.9.1" \
    --runtime-file "$tools/runtime-x86_64-20251108" --mksquashfs-opt=-processors --mksquashfs-opt=2 \
    "$stage" "$assets/$appimage_name"

mkdir -p "$work/windows"
install -m 755 "$cache/windows-target/$win_target/release/akerflux.exe" "$work/windows/akerflux.exe"
cat > "$work/windows/Readme.txt" <<WINDOWS
Akerflux $version | Windows x64

Extract the archive and launch akerflux.exe. Install Git and the coding agents
you want to connect, then set up connectors in Settings > Agents.
Microphone capture and API transcription are included.
The local host API and cross-agent orchestration require Linux or macOS.
WINDOWS
(cd "$work/windows" && zip -q "$assets/$zip_name" akerflux.exe Readme.txt)

tar --owner=0 --group=0 --numeric-owner -czf "$assets/$server_name" -C "$cache/server-target/release" akerflux

window_check=$(cat <<'CHECK'
"$@" > /tmp/akerflux-window.log 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for n in $(seq 1 60); do
    if xwininfo -root -tree | grep -i ' "Akerflux'; then
        kill -0 "$pid"
        exit 0
    fi
    kill -0 "$pid" 2>/dev/null || break
    sleep .5
done
cat /tmp/akerflux-window.log >&2
exit 1
CHECK
)
build_check='
set -o pipefail
test "$("$@" --version | tr -d "\r")" = "akerflux $RELEASE_VERSION"
"$@" --json build | jq -e --arg kind "$BUILD_KIND" --arg target "$BUILD_TARGET" \
    "select(.version == env.RELEASE_VERSION and .commit == env.RELEASE_COMMIT and .kind == \$kind and .target == \$target)"
'

check_container() {
    local image=$1 kind=$2 target=$3
    shift 3
    podman run --rm -i -v "$assets:/assets:ro,Z" \
        -e RELEASE_VERSION="$version" -e RELEASE_COMMIT="$commit" -e BUILD_KIND="$kind" -e BUILD_TARGET="$target" \
        -e WINDOW_CHECK="$window_check" -e BUILD_CHECK="$build_check" \
        "$image" bash -se "$@"
}

printf '\nChecking DEB and AppImage on Ubuntu 24.04\n'
check_container "$ubuntu" desktop "$linux_target" -- "$deb_name" "$appimage_name" <<'CHECK'
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends "/assets/$1" jq xvfb xauth x11-utils libgl1 libgl1-mesa-dri fonts-dejavu-core
export XDG_RUNTIME_DIR=/tmp/akerflux-runtime
mkdir -m 700 "$XDG_RUNTIME_DIR"
bash -euc "$BUILD_CHECK" _ akerflux
AKERFLUX_PROFILE=/tmp/deb-profile xvfb-run -a bash -euc "$WINDOW_CHECK" _ akerflux
bash -euc "$BUILD_CHECK" _ "/assets/$2" --appimage-extract-and-run
AKERFLUX_PROFILE=/tmp/appimage-profile xvfb-run -a bash -euc "$WINDOW_CHECK" _ "/assets/$2" --appimage-extract-and-run
CHECK

printf '\nChecking RPM on Fedora 45\n'
check_container "$fedora" desktop "$linux_target" -- "$rpm_name" <<'CHECK'
dnf -y --setopt=install_weak_deps=False install "/assets/$1" jq xorg-x11-server-Xvfb xorg-x11-xauth xwininfo mesa-dri-drivers libglvnd-glx dejavu-sans-fonts
export XDG_RUNTIME_DIR=/tmp/akerflux-runtime
mkdir -m 700 "$XDG_RUNTIME_DIR"
bash -euc "$BUILD_CHECK" _ akerflux
AKERFLUX_PROFILE=/tmp/rpm-profile xvfb-run -a bash -euc "$WINDOW_CHECK" _ akerflux
CHECK

printf '\nChecking Windows ZIP under Wine\n'
check_container "$ubuntu" desktop "$win_target" -- "$zip_name" <<'CHECK'
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends wine64 unzip jq xvfb xauth x11-utils libgl1-mesa-dri fonts-dejavu-core
unzip "/assets/$1" -d /tmp/windows
cd /tmp/windows
export WINEPREFIX=/tmp/akerflux-wine WINEDEBUG=-all WINEDLLOVERRIDES='mscoree,mshtml='
timeout 90 xvfb-run -a bash -euc "$BUILD_CHECK" _ /usr/lib/wine/wine64 ./akerflux.exe
timeout 90 xvfb-run -a bash -euc "$WINDOW_CHECK" _ /usr/lib/wine/wine64 ./akerflux.exe
CHECK

printf '\nChecking the server archive and release installer on Debian 11\n'
check_container "$debian" server "$linux_target" -- "$server_name" <<'CHECK'
apt-get update -qq
apt-get install -y --no-install-recommends curl jq python3
cd /tmp
tar -xzf "/assets/$1"
bash -euc "$BUILD_CHECK" _ ./akerflux
ldd ./akerflux
if ldd ./akerflux | grep -E 'libfontconfig|libfreetype|libasound|libwayland|libX11|libxkbcommon|libQt|not found'; then
    exit 1
fi
python3 -m http.server 8765 --bind 127.0.0.1 --directory /assets &
for n in $(seq 1 50); do
    if curl -fsSI "http://127.0.0.1:8765/$1"; then break; fi
    sleep .1
done
./akerflux server install --from release --release-url http://127.0.0.1:8765 \
    --program /tmp/bin/akerflux --remote-profile /tmp/server-profile --on-demand
cmp /tmp/akerflux /tmp/bin/akerflux
CHECK

cat > "$assets/NOTES.txt" <<NOTES
Akerflux $version | x86-64
Release $tag, commit $commit.
Built and checked locally with packaging/build-release.sh, without GitHub Actions.

Install the DEB with sudo apt install ./$deb_name on Ubuntu 24.04+.
Install the RPM with sudo dnf install ./$rpm_name on Fedora.
Make $appimage_name executable and run it on Linux with glibc 2.39+.
Use --appimage-extract-and-run on machines without FUSE.
Extract $zip_name and launch akerflux.exe on Windows.
Use akerflux server install HOST --from release for a Linux x86-64 server (glibc 2.31+).

These unsigned desktop packages include microphone capture and API transcription.
Local Whisper is available in source builds. The local host API and cross-agent
orchestration require Linux or macOS. Check SHA256SUMS before installing.

Verified the installed DEB and AppImage on Ubuntu 24.04, the installed RPM
on Fedora 45, the Windows desktop under Wine and the server release installer
on Debian 11. Native Windows was outside this verification run.
NOTES
files=("$deb_name" "$rpm_name" "$appimage_name" "$zip_name" "$server_name" NOTES.txt)
(cd "$assets" && sha256sum "${files[@]}" > SHA256SUMS && sha256sum -c SHA256SUMS)
files+=(SHA256SUMS)

printf '\nChecking release files for build account details\n'
python3 - "$assets" "$work" "$ubuntu" "${files[@]}" <<'PY'
import gzip
import os
from pathlib import Path
import pwd
import re
import subprocess
import sys
import zipfile

assets = Path(sys.argv[1])
work = Path(sys.argv[2])
ubuntu = sys.argv[3]
account = pwd.getpwuid(os.getuid())
homes = {account.pw_dir, str(Path.home())}
homes.update(os.path.realpath(home) for home in tuple(homes))
home_paths = homes | {home.replace("/", "\\") for home in homes}
login_char = rb"[a-z0-9_-]"
encodings = [
    ("utf-8", login_char),
    ("utf-16-le", login_char + b"\0"),
    ("utf-16-be", b"\0" + login_char),
]
paths = {home.encode(encoding).lower() for home in home_paths for encoding, _ in encodings}
logins = []
for encoding, neighbor in encodings:
    login = account.pw_name.encode(encoding).lower()
    pattern = rb"(?<!" + neighbor + rb")" + re.escape(login) + rb"(?!" + neighbor + rb")"
    logins.append((login, re.compile(pattern)))


def scan(data, label):
    data = data.lower()
    if any(path in data for path in paths):
        sys.exit(f"{label} contains the build account's home path")
    if any(login in data and pattern.search(data) for login, pattern in logins):
        sys.exit(f"{label} contains the build account's user name")


for name in sys.argv[4:]:
    artifact = assets / name
    data = artifact.read_bytes()
    scan(os.fsencode(name), "Release filename")
    scan(data, name)
    if artifact.suffix == ".deb":
        for option in ("--ctrl-tarfile", "--fsys-tarfile"):
            archive = subprocess.check_output([
                "podman", "run", "--rm", "-v", f"{assets}:/assets:ro,Z", ubuntu,
                "dpkg-deb", option, f"/assets/{name}",
            ])
            scan(archive, f"{name} ({option})")
    elif artifact.suffix == ".rpm":
        scan(subprocess.check_output(["rpm2cpio", artifact]), f"{name} payload")
    elif artifact.suffix == ".gz":
        scan(gzip.decompress(data), f"{name} tar archive")
    elif artifact.suffix == ".zip":
        with zipfile.ZipFile(artifact) as archive:
            for entry in archive.infolist():
                scan(archive.read(entry), f"{name} payload")
    elif artifact.suffix == ".AppImage":
        subprocess.run([artifact, "--appimage-extract"], cwd=work, stdout=subprocess.DEVNULL, check=True)
        extracted = work / "squashfs-root"
        if not (extracted / "usr/bin/akerflux").is_file():
            sys.exit(f"{name} extraction did not produce the executable")
        for entry in extracted.rglob("*"):
            scan(os.fsencode(entry.relative_to(extracted)), f"{name} payload filename")
            if entry.is_symlink():
                scan(os.fsencode(os.readlink(entry)), f"{name} symlink")
            elif entry.is_file():
                scan(entry.read_bytes(), f"{name} payload")
    print(f"{name}: build account check passed", flush=True)
PY

verification_complete=true
if [[ $dry_run == false ]]; then
    report_verification success 'Local release verification passed' ||
        fail 'Could not report successful release verification to GitHub.'
fi

prepare_release_readme() {
    python3 - "$work/README.stable.md" "$repo" "$deb_name" "$rpm_name" "$zip_name" "$appimage_name" <<'PY'
from pathlib import Path
import sys

output, repo, deb, rpm, windows, appimage = sys.argv[1:]
readme = Path("README.md").read_text(encoding="utf-8")
before, heading, rest = readme.partition("## Download and install\n")
downloads, next_heading, after = rest.partition("\n## ")
base = f"https://github.com/{repo}/releases"
preview = "v0.1.0-preview.2"
preview_assets = f"{base}/download/{preview}/"
if preview_assets not in downloads:
    sys.exit(0)

replacements = [
    ("akerflux_0.1.0-2_amd64.deb", deb),
    ("akerflux-0.1.0-2.x86_64.rpm", rpm),
    ("akerflux-0.1.0-windows-x64.zip", windows),
    ("akerflux-0.1.0-x86_64.AppImage", appimage),
    (preview_assets, f"{base}/latest/download/"),
    (f"[Preview 2 release notes]({base}/tag/{preview})", f"[Latest release notes]({base}/latest)"),
]
for old, new in replacements:
    if old not in downloads:
        sys.exit(f"Cannot switch README downloads. Missing {old}.")
    downloads = downloads.replace(old, new)

windows_row = "| Windows x64 | Extract the archive and run `akerflux.exe`. |"
server_row = "| Linux x64 server (glibc 2.31+) | Run `akerflux server install HOST --from release`. |"
if server_row not in downloads:
    if windows_row not in downloads:
        sys.exit("Cannot add the server installation row to the README.")
    downloads = downloads.replace(windows_row, f"{windows_row}\n{server_row}", 1)

Path(output).write_text(before + heading + downloads + next_heading + after, encoding="utf-8")
PY
}

prepare_release_readme

out=$(mktemp -d "$root/dist/$tag.XXXXXX")
mv -T -- "$assets" "$out"
printf 'Verified release files in %s\n' "$out"

if [[ $dry_run == true ]]; then
    printf 'Dry run complete for %s at %s.\n' "$tag" "$commit"
    exit 0
fi

check_main
check_tag
if ! git show-ref --verify --quiet "refs/tags/$tag"; then
    git tag -a "$tag" -m "Akerflux $version" "$commit"
fi
git push --no-follow-tags origin "refs/tags/$tag"
(
    cd "$out"
    gh release create "$tag" "${files[@]}" --repo "$repo" --verify-tag --latest \
        --title "Akerflux $version" --notes-file NOTES.txt --generate-notes
)

if [[ -f $work/README.stable.md ]]; then
    [[ $(git branch --show-current) == main && $(git rev-parse HEAD) == "$commit" && -z $(git status --porcelain) ]] ||
        fail 'The release is published. The checkout changed before the README could be updated.'
    cp -- "$work/README.stable.md" README.md
    git add -- README.md
    git commit -m 'Point README downloads at the stable release (Akerflux issue 22)'
    git push --no-follow-tags origin HEAD:refs/heads/main ||
        fail 'The release is published. Push the README commit from main after resolving the push failure.'
fi
