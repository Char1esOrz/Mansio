#!/usr/bin/env bash
# Run from the repository root. Only "publish" writes to GitHub.
set -euo pipefail
tag=${GITHUB_REF_NAME:?Expected a version tag}
version=${tag#v}
[[ "$tag" == "v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" ]] || {
  echo "Tag must match the workspace version" >&2
  exit 1
}
notes=$(awk -v key="[$version]" '$1=="##" {active=($2==key); next} active' CHANGELOG.md)
[[ -n "$notes" ]] || { echo "Missing changelog for $tag" >&2; exit 1; }
case "${1:-}" in
  check) git merge-base --is-ancestor HEAD origin/main ;;
  archive)
    arch=${2:?Expected an architecture}
    export MANSIO_SIGN_IDENTITY=-
    image=$(scripts/dmg.sh)
    app="$(dirname "$image")/Mansio.app"
    [[ "$(lipo -archs "$app/Contents/MacOS/mansio")" == "$arch" ]]
    [[ "$(plutil -extract MansioVersion raw "$app/Contents/Info.plist")" == "$version" ]]
    mkdir -p dist
    name="Mansio-$version-macos-$arch"
    cp "$image" "dist/$name.dmg"
    ditto -c -k --norsrc --keepParent "$app" "dist/$name.zip"
    cd dist
    unzip -tq "$name.zip"
    for file in "$name.zip" "$name.dmg"; do
      shasum -a 256 "$file" > "$file.sha256"
    done
    ;;
  sign)
    printf '%s' "$notes" | python3 scripts/sign-update.py "$version"
    ;;
  publish)
    cd dist
    test -s Mansio-update.json
    files=(Mansio-update.json)
    for arch in arm64 x86_64; do
      for ext in dmg zip; do
        file="Mansio-$version-macos-$arch.$ext"
        test -s "$file"
        shasum -a 256 "$file" | cmp - "$file.sha256"
        files+=("$file" "$file.sha256")
      done
    done
    if [[ "$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null)" == false ]]; then
      echo "$tag is already public. Leaving existing downloads unchanged."
      exit 0
    fi
    flags=(--verify-tag)
    if [[ "$version" == *-* ]]; then flags+=(--prerelease); fi
    gh release create "$tag" "${flags[@]}" --title "Mansio $version" --notes "## Downloads · macOS 13+

Choose **arm64** for Apple silicon or **x86_64** for Intel. Open the DMG and drag Mansio into Applications, or extract the ZIP. Both contain the same app for each architecture.

These builds are ad hoc signed and have not been notarized by Apple. macOS may block the first launch.

Apple 芯片请选择 **arm64**，Intel 请选择 **x86_64**。打开 DMG 后将 Mansio 拖入应用程序。本版本未经 Apple 公证，首次启动可能受到系统限制。

$notes" "${files[@]}"
    ;;
  *) echo "Usage: scripts/release.sh check|archive ARCH|sign|publish" >&2; exit 2 ;;
esac
