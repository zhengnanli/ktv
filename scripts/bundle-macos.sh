#!/bin/bash
# Builds dist/KTV.app. macOS only offers the microphone to a program that says in its
# Info.plist what it is for, so the bare program cannot be opened from the Finder.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --locked --release -p ktv-app
app=dist/KTV.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp target/release/ktv "$app/Contents/MacOS/ktv"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>KTV</string>
    <key>CFBundleIdentifier</key><string>io.github.zhengnanli.ktv</string>
    <key>CFBundleExecutable</key><string>ktv</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>KTV adds echo, reverb and auto-tune to your voice while you sing. Nothing is recorded.</string>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
codesign --force --sign - "$app"
echo "Built $PWD/$app"
