#!/bin/sh
# Wraps the debug binary in a minimal .app bundle, so macOS treats it as a regular
# GUI application (Dock icon, menu bar, window activation, notifications).
# Usage: scripts/bundle.sh [--release]
# MANSIO_TARGET builds for another architecture, for example x86_64-apple-darwin.
set -eu
profile=debug
[ "${1:-}" = "--release" ] && profile=release
cd "$(dirname "$0")/.."
MANSIO_COMMIT=$(git describe --always --dirty 2>/dev/null || echo unknown)
export MANSIO_COMMIT
set -- -p mansio
[ "$profile" = release ] && set -- "$@" --release
output="target/$profile"
if [ -n "${MANSIO_TARGET:-}" ]; then
  set -- "$@" --target "$MANSIO_TARGET"
  output="target/$MANSIO_TARGET/$profile"
fi
# Use encoded flags so a checkout or home directory containing spaces works.
# Apply only to the release binary. xtask needs its real source path at runtime.
if [ "$profile" = release ]; then
  (
    sep=$(printf '\037')
    flags=${CARGO_ENCODED_RUSTFLAGS:-}
    if [ -z "$flags" ] && [ -n "${RUSTFLAGS:-}" ]; then
      flags=$(printf '%s' "$RUSTFLAGS" | tr -s ' ' '\037')
    fi
    remap() {
      flags="${flags:+$flags$sep}--remap-path-prefix=$1=$2"
    }
    remap "$HOME" /build/home
    remap "${CARGO_HOME:-$HOME/.cargo}" /build/cargo
    remap "${RUSTUP_HOME:-$HOME/.rustup}" /build/rustup
    remap "$(pwd -P)" /build/mansio
    CARGO_ENCODED_RUSTFLAGS="$flags" cargo build --locked "$@"
  )
  if LC_ALL=C grep -aFq -e "$HOME/" -e "$(pwd -P)/" "$output/mansio"; then
    echo "Refusing to bundle a release with private build paths." >&2
    exit 1
  fi
else
  cargo build --locked "$@"
fi
# Spotlight skips folders with this ending. Otherwise every build is listed among the
# installed apps.
app="$output/bundle.noindex/Mansio.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$output/mansio" "$app/Contents/MacOS/mansio"
cp assets/Mansio.icns "$app/Contents/Resources/Mansio.icns"
cp LICENSE-MIT LICENSE-APACHE "$app/Contents/Resources/"
# What macOS says when it asks for a permission, in each language.
cp -R assets/InfoPlist/*.lproj "$app/Contents/Resources/"
cargo xtask licenses "$app/Contents/Resources/ThirdPartyLicenses.txt" >&2
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# Apple bundle versions must be numeric. Keep the complete candidate name separately.
short_version=${version%%-*}
build=$(git rev-list --count HEAD 2>/dev/null || echo 1)
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Mansio</string>
  <key>CFBundleDisplayName</key><string>Mansio</string>
  <key>CFBundleIdentifier</key><string>dev.mansio.Mansio</string>
  <key>CFBundleExecutable</key><string>mansio</string>
  <key>CFBundleIconFile</key><string>Mansio</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$short_version</string>
  <key>CFBundleVersion</key><string>$build</string>
  <key>MansioVersion</key><string>$version</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>zh-Hans</string><string>zh-Hant</string><string>ja</string></array>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>Agents that run in Mansio reach servers and devices on your network.</string>
  <key>NSAppleEventsUsageDescription</key><string>An agent that runs in Mansio wants to control another app.</string>
  <key>NSDesktopFolderUsageDescription</key><string>Mansio or an agent that runs in it wants to open files in this folder.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>Mansio or an agent that runs in it wants to open files in this folder.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>Mansio or an agent that runs in it wants to open files in this folder.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>Mansio or an agent that runs in it wants to open files on this network volume.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>Mansio or an agent that runs in it wants to open files on this volume.</string>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoadsInWebContent</key><true/>
    <key>NSAllowsLocalNetworking</key><true/>
  </dict>
</dict>
</plist>
PLIST
# macOS only lets signed apps ask for notification permission. The certificate made by
# scripts/signing-identity.sh keeps permissions from one build to the next; without it (or
# MANSIO_SIGN_IDENTITY) the signature is ad hoc, and macOS asks again after each build.
identity=${MANSIO_SIGN_IDENTITY:-}
if [ -z "$identity" ]; then
  identity=-
  local_identity="Mansio Local Signing"
  security find-certificate -c "$local_identity" >/dev/null 2>&1 && identity=$local_identity
fi
set -- --force --sign "$identity"
case "$identity" in
  "Developer ID Application:"*) set -- "$@" --options runtime --timestamp ;;
esac
codesign "$@" "$app" >/dev/null
codesign --verify --deep --strict "$app"
plutil -lint "$app/Contents/Info.plist" >/dev/null
# Finder and the Dock reread the icon only when the bundle itself looks newer.
touch "$app"
echo "$app"
