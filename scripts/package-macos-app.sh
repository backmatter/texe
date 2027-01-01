#!/bin/bash
# Build for the processor of this Mac, with Xcode command-line tools.
set -euo pipefail
if [[ $# != 3 ]]; then
  echo "usage: $0 SUITE_BIN OUTPUT_DMG VERSION" >&2
  exit 2
fi
[[ "$(uname -s)" == Darwin ]]
suite_bin="$(cd "$1" && pwd)"
output="$2"
version="$3"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
repo="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$(dirname "$output")"
output="$(cd "$(dirname "$output")" && pwd)/$(basename "$output")"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
app="$scratch/image/texe.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
for tool in texe pqty pqty-fls; do
  test -x "$suite_bin/$tool"
  cp "$suite_bin/$tool" "$app/Contents/MacOS/$tool"
done
xcrun swiftc -swift-version 5 -O -target "$(uname -m)-apple-macos12.0" \
  -framework AppKit "$repo/desktop/macos/main.swift" -o "$app/Contents/MacOS/texe-desktop"
sed "s/@VERSION@/$version/g" "$repo/packaging/macos/Info.plist.in" > "$app/Contents/Info.plist"
cp "$repo/desktop/brand/texe/"*.png "$app/Contents/Resources/"
mkdir -p "$scratch/texe.iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$repo/desktop/brand/texe/web-app-manifest-512x512.png" --out "$scratch/texe.iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$repo/desktop/brand/texe/web-app-manifest-512x512.png" --out "$scratch/texe.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$scratch/texe.iconset" -o "$app/Contents/Resources/texe.icns"
plutil -lint "$app/Contents/Info.plist"
cp "$repo/LICENSE" "$app/Contents/Resources/LICENSE"
cp "$repo/assets/pdfjs/LICENSE" "$app/Contents/Resources/PDFJS-LICENSE"
# Developer ID identity and notary credentials are supplied by the release host.
# Ad-hoc signing supports local testing, but does not replace notarization.
identity="${TEXE_MACOS_SIGN_IDENTITY:--}"
sign_options=(--force --options runtime --sign "$identity")
if [[ "$identity" != - ]]; then sign_options+=(--timestamp); fi
# texe-desktop comes last, with the app: codesign refuses it while another program beside it has no
# signature, and only a Mac with an Apple processor gives each program one when it compiles it.
for tool in pqty pqty-fls; do
  codesign "${sign_options[@]}" "$app/Contents/MacOS/$tool"
done
codesign "${sign_options[@]}" --entitlements "$repo/packaging/macos/entitlements.plist" \
  "$app/Contents/MacOS/texe"
codesign "${sign_options[@]}" "$app"
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/texe-desktop" --smoke-test
notary=(--keychain-profile "${TEXE_MACOS_NOTARY_PROFILE:-}")
if [[ -n "${TEXE_MACOS_NOTARY_KEYCHAIN:-}" ]]; then
  notary+=(--keychain "$TEXE_MACOS_NOTARY_KEYCHAIN")
fi
if [[ -n "${TEXE_MACOS_NOTARY_PROFILE:-}" ]]; then
  [[ "$identity" != - ]]
  ditto -c -k --keepParent "$app" "$scratch/notarize.zip"
  xcrun notarytool submit "$scratch/notarize.zip" "${notary[@]}" --wait
  xcrun stapler staple "$app"
  spctl --assess --type execute "$app"
fi
ln -s /Applications "$scratch/image/Applications"
hdiutil create -volname "texe" -srcfolder "$scratch/image" -format UDZO "$output"
if [[ "$identity" != - ]]; then
  codesign --sign "$identity" --timestamp "$output"
fi
if [[ -n "${TEXE_MACOS_NOTARY_PROFILE:-}" ]]; then
  xcrun notarytool submit "$output" "${notary[@]}" --wait
  xcrun stapler staple "$output"
fi
hdiutil verify "$output"
echo "wrote $output"
