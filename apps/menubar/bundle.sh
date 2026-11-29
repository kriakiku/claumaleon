#!/usr/bin/env bash
# Builds apps/menubar/build/Claumaleon.app (the menu bar app with the daemon inside) and
# apps/menubar/build/Claumaleon.dmg. `bundle.sh --no-dmg` skips the disk image.
#
# Environment:
#   CLAUMALEON_SIGN     the signing identity; ad hoc when unset. A "Developer ID Application"
#                       identity also gets the hardened runtime and a timestamp (notarization
#                       needs both); any other (the self-signed release certificate) signs
#                       without them: the hardened runtime would refuse to load Sparkle, whose
#                       signature carries no Team ID.
#   CLAUMALEON_BUILD    CFBundleVersion (Sparkle compares it); default: the commit count
# The version (CFBundleShortVersionString) is the workspace version of Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
identity=${CLAUMALEON_SIGN:--}

cargo build --release --locked -p claumaleon --manifest-path "$root/Cargo.toml"
metadata=$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml")
target=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' <<<"$metadata")
version=$(python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "claumaleon"))' <<<"$metadata")
build=${CLAUMALEON_BUILD:-$(git -C "$root" rev-list --count HEAD 2>/dev/null || echo 0)}
swift build -c release --scratch-path build/swift

app=build/Claumaleon.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks" \
    "$app/Contents/Library/LaunchAgents"
cp build/swift/release/Claumaleon "$app/Contents/MacOS/Claumaleon"
cp "$target/release/claumaleon" "$app/Contents/MacOS/claumaleond"
ditto build/swift/release/Sparkle.framework "$app/Contents/Frameworks/Sparkle.framework"
cp Info.plist "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" \
    -c "Set :CFBundleVersion $build" "$app/Contents/Info.plist"
cp LaunchAgents/dev.kriakiku.claumaleon.daemon.plist "$app/Contents/Library/LaunchAgents/"
# App icon: Resources/AppIcon.icon (Icon Composer: light, dark, tinted) compiled into Assets.car
# for macOS 26+; Resources/AppIcon.icns (the drawn one) for older systems.
# actool resolves relative paths against the caller's directory, so every path is absolute.
xcrun actool "$PWD/Resources/AppIcon.icon" --compile "$PWD/$app/Contents/Resources" \
    --platform macosx --minimum-deployment-target 14.0 --app-icon AppIcon \
    --output-partial-info-plist "$PWD/build/icon-partial.plist" >/dev/null
cp Resources/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
cp Resources/MenuBar/ClaumaleonTemplate*.png "$app/Contents/Resources/"
plutil -lint "$app/Contents/Info.plist" "$app/Contents/Library/LaunchAgents/"*.plist >/dev/null

# Inside out: Sparkle's helpers, the framework, the daemon, then the app.
sign=(codesign --force --timestamp=none --sign "$identity")
case "$identity" in
"Developer ID Application"*) sign=(codesign --force --timestamp --options runtime --sign "$identity") ;;
esac
sparkle="$app/Contents/Frameworks/Sparkle.framework"
"${sign[@]}" "$sparkle/Versions/B/XPCServices/Installer.xpc"
"${sign[@]}" --preserve-metadata=entitlements "$sparkle/Versions/B/XPCServices/Downloader.xpc"
"${sign[@]}" "$sparkle/Versions/B/Autoupdate"
"${sign[@]}" "$sparkle/Versions/B/Updater.app"
"${sign[@]}" "$sparkle"
"${sign[@]}" --identifier dev.kriakiku.claumaleon.daemon "$app/Contents/MacOS/claumaleond"
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"
echo "built $PWD/$app ($version, build $build)"

[ "${1:-}" = --no-dmg ] && exit 0
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
ditto "$app" "$stage/Claumaleon.app"
ln -s /Applications "$stage/Applications"
rm -f build/Claumaleon.dmg
hdiutil create -quiet -volname Claumaleon -srcfolder "$stage" -fs HFS+ -format UDZO build/Claumaleon.dmg
case "$identity" in
-) ;;
"Developer ID Application"*) codesign --force --timestamp --sign "$identity" build/Claumaleon.dmg ;;
*) codesign --force --timestamp=none --sign "$identity" build/Claumaleon.dmg ;;
esac
echo "built $PWD/build/Claumaleon.dmg"
