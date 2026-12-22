#!/bin/sh
# Local disk image by default. --notarize requires a Developer ID Application
# identity and an existing notarytool keychain profile. Never upload implicitly.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  "") ;;
  --notarize)
    case "${MANSIO_SIGN_IDENTITY:-}" in
      "Developer ID Application:"*) ;;
      *) echo "Set MANSIO_SIGN_IDENTITY to a Developer ID Application certificate." >&2; exit 2 ;;
    esac
    : "${MANSIO_NOTARY_PROFILE:?Set the notarytool keychain profile name}"
    ;;
  *) echo "Usage: scripts/dmg.sh [--notarize]" >&2; exit 2 ;;
esac
app=$(scripts/bundle.sh --release)
version=$(plutil -extract MansioVersion raw "$app/Contents/Info.plist")
arch=$(lipo -archs "$app/Contents/MacOS/mansio")
out="$(dirname "$app")/Mansio-$version-$arch"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/image"
ditto "$app" "$tmp/image/Mansio.app"
ln -s /Applications "$tmp/image/Applications"
image="$tmp/Mansio.dmg"
hdiutil create -quiet -volname Mansio -format UDZO -srcfolder "$tmp/image" "$image"
if [ "${1:-}" = --notarize ]; then
  codesign --timestamp --sign "$MANSIO_SIGN_IDENTITY" "$image"
  xcrun notarytool submit "$image" --keychain-profile "$MANSIO_NOTARY_PROFILE" --wait
  xcrun stapler staple "$image"
  xcrun stapler validate "$image"
  spctl --assess --type open --context context:primary-signature "$image"
else
  out="$out-local"
fi
hdiutil verify -quiet "$image"
mv "$image" "$out.dmg"
shasum -a 256 "$out.dmg" > "$out.dmg.sha256"
echo "$out.dmg"
