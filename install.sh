#!/bin/sh
set -eu

# A fresh rustup install only adds cargo to PATH in new login shells.
if ! command -v cargo >/dev/null 2>&1 && [ -r "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# Accept `--alpha` for compatibility with older install commands.
# `--server` builds the server and CLI only, without the window, for a
# machine that has no desktop.
server=
for argument in "$@"; do
    case "$argument" in
        --alpha) ;;
        --server) server=1 ;;
        *) printf 'Usage: %s [--server]\n' "$0" >&2; exit 2 ;;
    esac
done

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
cd "$repo_dir"

platform=$(uname -s)
case "$platform" in
    Linux|Darwin) ;;
    *) printf 'Akerflux installation is supported on Linux and macOS.\n' >&2; exit 1 ;;
esac

if [ -n "$server" ]; then
    bin_dir="$HOME/.local/bin"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-"$repo_dir/target"}"
    mkdir -p "$repo_dir/.tmp" "$bin_dir"
    TMPDIR="$repo_dir/.tmp" cargo build --locked --release --bin akerflux --no-default-features --features server
    install -m 755 "$CARGO_TARGET_DIR/release/akerflux" "$bin_dir/akerflux"
    if [ ! -e "$bin_dir/af" ] || [ "$(readlink "$bin_dir/af")" = akerflux ]; then
        ln -sfn akerflux "$bin_dir/af"
    fi
    # The record tells `akerflux server update` to pull and build this
    # checkout again with the same ref and features.
    repo=$(git -C "$repo_dir" remote get-url origin 2>/dev/null || printf '%s' "$repo_dir")
    ref=$(git -C "$repo_dir" symbolic-ref -q --short HEAD 2>/dev/null || git -C "$repo_dir" rev-parse HEAD)
    json() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
    cat > "$bin_dir/akerflux.install.json" <<RECORD
{
  "method": "source",
  "repo": "$(json "$repo")",
  "dir": "$(json "$repo_dir")",
  "git_ref": "$(json "$ref")",
  "features": "server",
  "program": "~/.local/bin/akerflux",
  "profile": ""
}
RECORD
    printf 'Installed the Akerflux server. CLI: %s\n' "$bin_dir/akerflux"
    # With the system unless the profile keeps another choice.
    "$bin_dir/akerflux" server startup --apply || true
    printf 'Start it now with: akerflux host start\n'
    exit 0
fi

# Voice input is optional at build time. Local whisper.cpp inference needs
# cmake, a C++ compiler and libclang; microphone capture needs ALSA headers.
# Missing pieces only drop those features, the install never fails on them.
# Text rendering links these two; without them the build fails only at the end.
if [ "$platform" = Linux ] &&
    ! echo 'int main(void) { return 0; }' |
        "${CC:-cc}" -xc - -o /dev/null -lfreetype -lfontconfig 2>/dev/null; then
    printf 'Akerflux needs the FreeType and Fontconfig development files.\n' >&2
    printf '  Fedora: sudo dnf install freetype-devel fontconfig-devel\n' >&2
    printf '  Arch:   sudo pacman -S freetype2 fontconfig\n' >&2
    exit 1
fi

features=desktop
if [ "$platform" = Linux ]; then
    voice_missing=
    if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists alsa 2>/dev/null; then
        features="$features,voice-capture"
        command -v cmake >/dev/null 2>&1 || voice_missing="$voice_missing cmake"
        command -v c++ >/dev/null 2>&1 || voice_missing="$voice_missing c++"
        command -v clang >/dev/null 2>&1 || voice_missing="$voice_missing clang"
        if [ -z "$voice_missing" ]; then
            features="$features,voice-local"
        fi
    else
        voice_missing=" alsa-headers cmake c++ clang"
    fi
    if [ -n "$voice_missing" ]; then
        printf 'Note: building with reduced voice input (missing:%s).\n' "$voice_missing" >&2
        printf '  Fedora: sudo dnf install alsa-lib-devel cmake clang clang-devel gcc-c++ pkgconf-pkg-config\n' >&2
        printf '  Arch:   sudo pacman -S alsa-lib cmake clang pkgconf\n' >&2
    fi
else
    features=desktop,voice-capture,voice-local
fi

bin_dir="$HOME/.local/bin"
icon="$repo_dir/ui/icons/akerflux.png"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-"$repo_dir/target"}"
mkdir -p "$repo_dir/.tmp"
if [ "$platform" = Linux ] && [ -z "${SLINT_NO_QT+x}" ] &&
    command -v qmake6 >/dev/null 2>&1 && command -v pkg-config >/dev/null 2>&1 &&
    pkg-config --exists Qt6Widgets Qt6WaylandClient; then
    features="${features:+$features,}wayland-file-drop"
fi
# The server-only build of the same checkout, which "Update now" copies to a
# server-only machine of the same system. Built first, so the window's build
# is the one left in target/release.
server_binary=
if [ "$platform" = Linux ]; then
    TMPDIR="$repo_dir/.tmp" cargo build --locked --release --bin akerflux --no-default-features --features server
    server_binary="$repo_dir/.tmp/akerflux-server"
    install -m 755 "$CARGO_TARGET_DIR/release/akerflux" "$server_binary"
fi
set -- --no-default-features
if [ -n "$features" ]; then
    set -- "$@" --features "$features"
fi
TMPDIR="$repo_dir/.tmp" cargo build --locked --release --bin akerflux "$@"
binary="$CARGO_TARGET_DIR/release/akerflux"

# Agents use `af`. Another program of that name stays.
link_af() {
    if [ ! -e "$bin_dir/af" ] || [ "$(readlink "$bin_dir/af")" = "$1" ]; then
        ln -sfn "$1" "$bin_dir/af"
    fi
}

install_linux() {
    case "${XDG_DATA_HOME:-}" in
        /*) data_dir="$XDG_DATA_HOME" ;;
        *) data_dir="$HOME/.local/share" ;;
    esac
    icon_dir="$data_dir/icons/hicolor/scalable/apps"
    applications="$data_dir/applications"
    mkdir -p "$bin_dir" "$icon_dir" "$applications" "$HOME/.local/lib/akerflux"
    install -m 755 "$binary" "$bin_dir/akerflux"
    install -m 755 "$server_binary" "$HOME/.local/lib/akerflux/akerflux-server"
    rm -f -- "$server_binary"
    link_af akerflux
    install -m 644 "$repo_dir/ui/icons/akerflux.svg" "$icon_dir/akerflux.svg"
    desktop="$applications/akerflux.desktop"
    # Exec quoting is applied before desktop entry string escaping.
    exec_path=$(printf '%s' "$bin_dir/akerflux" | sed 's/["`$\\]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
    cat > "$desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Akerflux
Comment=Manage coding agent conversations
Exec="$exec_path"
Icon=akerflux
Terminal=false
Categories=Development;
StartupWMClass=akerflux
EOF
    chmod 644 "$desktop"
}

install_macos() {
    app="$HOME/Applications/Akerflux.app"
    contents="$app/Contents"
    scratch=$(mktemp -d "$repo_dir/.tmp/install.XXXXXXXX")
    trap 'rm -rf -- "$scratch"' EXIT
    iconset="$scratch/Akerflux.iconset"
    mkdir "$iconset"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$icon" --out "$iconset/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        sips -z "$double" "$double" "$icon" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns -o "$scratch/Akerflux.icns" "$iconset"
    version=$("$binary" --version)
    cat > "$scratch/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Akerflux</string>
    <key>CFBundleIdentifier</key><string>app.akerflux.desktop</string>
    <key>CFBundleExecutable</key><string>akerflux</string>
    <key>CFBundleIconFile</key><string>Akerflux.icns</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version#akerflux }</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
    plutil -lint "$scratch/Info.plist"
    mkdir -p "$contents/MacOS" "$contents/Resources" "$bin_dir"
    install -m 755 "$binary" "$contents/MacOS/akerflux"
    install -m 644 "$scratch/Akerflux.icns" "$contents/Resources/Akerflux.icns"
    install -m 644 "$scratch/Info.plist" "$contents/Info.plist"
    codesign --force --sign - "$app"
    ln -sfn "$contents/MacOS/akerflux" "$bin_dir/akerflux"
    link_af "$contents/MacOS/akerflux"
}

case "$platform" in
    Linux) install_linux ;;
    Darwin) install_macos ;;
esac
printf 'Installed Akerflux. CLI: %s\n' "$bin_dir/akerflux"
if [ "$platform" = Linux ]; then
    # This computer's server starts with the desktop session unless the
    # profile keeps another choice.
    "$bin_dir/akerflux" server startup --apply || true
fi
