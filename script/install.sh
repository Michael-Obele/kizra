#!/usr/bin/env sh
set -eu

# Downloads Zed and unpacks it into ~/.local/. If you'd prefer to do this
# manually, instructions are at https://zed.dev/docs/linux.
#
# Linux: downloads this fork's unofficial test build from
#     https://github.com/Michael-Obele/kizra/releases
#     (not affiliated with Zed Industries; see the README in that repo).
# macOS: unchanged upstream behaviour — downloads official Zed from https://zed.dev/releases.

main() {
    platform="$(uname -s)"
    arch="$(uname -m)"
    channel="${ZED_CHANNEL:-nightly}"
    ZED_VERSION="${ZED_VERSION:-latest}"
    # Use TMPDIR if available (for environments with non-standard temp directories)
    if [ -n "${TMPDIR:-}" ] && [ -d "${TMPDIR}" ]; then
        temp="$(mktemp -d "$TMPDIR/zed-XXXXXX")"
    else
        temp="$(mktemp -d "/tmp/zed-XXXXXX")"
    fi

    if [ "$platform" = "Darwin" ]; then
        platform="macos"
    elif [ "$platform" = "Linux" ]; then
        platform="linux"
    else
        echo "Unsupported platform $platform"
        exit 1
    fi

    case "$platform-$arch" in
        macos-arm64* | linux-arm64* | linux-aarch64)
            arch="aarch64"
            ;;
        macos-x86* | linux-x86*)
            arch="x86_64"
            ;;
        *)
            echo "Unsupported platform or architecture"
            exit 1
            ;;
    esac

    if command -v curl >/dev/null 2>&1; then
        curl () {
            command curl -fL "$@"
        }
    elif command -v wget >/dev/null 2>&1; then
        curl () {
            wget -O- "$@"
        }
    else
        echo "Could not find 'curl' or 'wget' in your path"
        exit 1
    fi

    "$platform" "$@"

    if [ "$(command -v kizra)" = "$HOME/.local/bin/kizra" ]; then
        echo "Kizra has been installed. Run with 'kizra'"
    else
        echo "To run Kizra from your terminal, you must add ~/.local/bin to your PATH"
        echo "Run:"

        case "$SHELL" in
            *zsh)
                echo "   echo 'export PATH=\$HOME/.local/bin:\$PATH' >> ~/.zshrc"
                echo "   source ~/.zshrc"
                ;;
            *fish)
                echo "   fish_add_path -U $HOME/.local/bin"
                ;;
            *)
                echo "   echo 'export PATH=\$HOME/.local/bin:\$PATH' >> ~/.bashrc"
                echo "   source ~/.bashrc"
                ;;
        esac

        echo "To run Kizra now, '~/.local/bin/kizra'"
    fi
}

linux() {
    if [ -n "${ZED_BUNDLE_PATH:-}" ]; then
        cp "$ZED_BUNDLE_PATH" "$temp/kizra-linux-$arch.tar.gz"
    else
        if [ "$ZED_VERSION" != "latest" ]; then
            echo "This fork publishes only the latest release; ignoring ZED_VERSION=$ZED_VERSION" >&2
        fi
        echo "Downloading the latest unofficial Kizra build for linux-$arch"
        # The GitHub REST API allows only 60 unauthenticated requests per hour
        # per IP, which breaks installs from shared or busy networks. The
        # releases Atom feed has no such limit. Its entry order is not
        # chronological (observed 2026-12-25: an older release led the feed
        # for hours), so pick the entry with the latest <updated> timestamp
        # instead of the first one. The tag is used still URL-encoded (e.g.
        # `%2B` for `+`), which GitHub resolves in release download paths.
        release_tag="$(
            curl "https://github.com/Michael-Obele/kizra/releases.atom" \
                | awk '/<updated>/{u=$0} /releases\/tag\//{match($0,/releases\/tag\/[^"]*/); t=substr($0,RSTART,RLENGTH); x=u; sub(/.*<updated>/,"",x); sub(/<\/updated>.*/,"",x); print x, t}' \
                | sort -r | head -n 1 | cut -d '/' -f 3
        )"
        if [ -z "$release_tag" ]; then
            echo "Could not find the latest release of Michael-Obele/kizra" >&2
            exit 1
        fi
        asset_url="https://github.com/Michael-Obele/kizra/releases/download/$release_tag/kizra-linux-$arch.tar.gz"
        curl "$asset_url" > "$temp/kizra-linux-$arch.tar.gz"
    fi

    suffix=""
    if [ "$channel" != "stable" ]; then
        suffix="-$channel"
    fi

    appid=""
    case "$channel" in
      stable)
        appid="dev.kizra.Kizra"
        ;;
      nightly)
        appid="dev.kizra.Kizra-Nightly"
        ;;
      preview)
        appid="dev.kizra.Kizra-Preview"
        ;;
      dev)
        appid="dev.kizra.Kizra-Dev"
        ;;
      *)
        echo "Unknown release channel: ${channel}. Using stable app ID."
        appid="dev.kizra.Kizra"
        ;;
    esac

    # Unpack
    rm -rf "$HOME/.local/kizra$suffix.app"
    mkdir -p "$HOME/.local/kizra$suffix.app"
    tar -xzf "$temp/kizra-linux-$arch.tar.gz" -C "$HOME/.local/"

    zed_editor="$HOME/.local/kizra$suffix.app/libexec/kizra"
    if [ -f "$zed_editor" ] && command -v ldd >/dev/null 2>&1; then
        missing="$(ldd "$zed_editor" 2>/dev/null | sed -n 's/^[[:space:]]*\(.*\) => not found$/\1/p')"
        if [ -n "$missing" ]; then
            echo "Warning: your system is missing libraries that Kizra needs:"
            echo "$missing" | sed 's/^/    /'
            echo "Install them with your package manager, or Kizra will fail to start."
        fi
    fi

    # Setup ~/.local directories
    mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications"

    # Link the binary
    if [ -f "$HOME/.local/kizra$suffix.app/bin/kizra" ]; then
        ln -sf "$HOME/.local/kizra$suffix.app/bin/kizra" "$HOME/.local/bin/kizra"
    else
        # support for versions before 0.139.x.
        ln -sf "$HOME/.local/kizra$suffix.app/bin/cli" "$HOME/.local/bin/kizra"
    fi

    # Copy .desktop file
    desktop_file_path="$HOME/.local/share/applications/${appid}.desktop"
    src_dir="$HOME/.local/kizra$suffix.app/share/applications"
    if [ -f "$src_dir/${appid}.desktop" ]; then
        cp "$src_dir/${appid}.desktop" "${desktop_file_path}"
    else
        # Fallback for older tarballs
        cp "$src_dir/kizra$suffix.desktop" "${desktop_file_path}"
    fi
    sed -i "s|Icon=kizra|Icon=$HOME/.local/kizra$suffix.app/share/icons/hicolor/512x512/apps/kizra.png|g" "${desktop_file_path}"
    sed -i "s|Exec=kizra|Exec=$HOME/.local/kizra$suffix.app/bin/kizra|g" "${desktop_file_path}"
}

macos() {
    echo "Downloading Zed version: $ZED_VERSION"
    curl "https://cloud.zed.dev/releases/$channel/$ZED_VERSION/download?asset=zed&os=macos&arch=$arch&source=install.sh" > "$temp/Zed-$arch.dmg"
    hdiutil attach -quiet "$temp/Zed-$arch.dmg" -mountpoint "$temp/mount"
    app="$(cd "$temp/mount/"; echo *.app)"
    echo "Installing $app"
    if [ -d "/Applications/$app" ]; then
        echo "Removing existing $app"
        rm -rf "/Applications/$app"
    fi
    ditto "$temp/mount/$app" "/Applications/$app"
    hdiutil detach -quiet "$temp/mount"

    mkdir -p "$HOME/.local/bin"
    # Link the binary
    ln -sf "/Applications/$app/Contents/MacOS/cli" "$HOME/.local/bin/zed"
}

main "$@"
