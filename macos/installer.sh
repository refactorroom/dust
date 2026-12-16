#!/bin/sh
set -eu

app=build/Dust.app
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
minimum=$(plutil -extract LSMinimumSystemVersion raw "$app/Contents/Info.plist")
arch=$(uname -m)
name="Dust-$version-macOS-$arch.pkg"
if [ "$("$app/Contents/MacOS/dust-cli" --version)" != "dust $version" ]; then
    echo "App and CLI versions differ" >&2
    exit 1
fi
codesign --verify --deep --strict "$app"
work=$(mktemp -d "${TMPDIR:-/tmp}/dust-installer.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/root"
ditto "$app" "$work/root/Dust.app"

# Always replace the copy in Applications, even when a development build exists.
pkgbuild --analyze --root "$work/root" "$work/components.plist"
plutil -replace 0.BundleIsRelocatable -bool false "$work/components.plist"
plutil -replace 0.BundleOverwriteAction -string upgrade "$work/components.plist"
pkgbuild --root "$work/root" --component-plist "$work/components.plist" \
    --install-location /Applications --identifier dev.refactorroom.dust.pkg \
    --version "$version" "$work/Dust.pkg"

mkdir "$work/resources"
# Center a 128-point mascot in Installer's left column, with Retina resolution.
swift - "$app/Contents/Resources/mascot.png" "$work/resources/Dust.tiff" <<'SWIFT'
import AppKit
let logo = NSImage(contentsOfFile: CommandLine.arguments[1])!
let canvas = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 360, pixelsHigh: 360,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: canvas)
logo.draw(in: NSRect(x: 52, y: 52, width: 256, height: 256))
NSGraphicsContext.current = nil
canvas.size = NSSize(width: 180, height: 180)
try canvas.tiffRepresentation(using: .lzw, factor: 0)!.write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
SWIFT
cp "macos/installer/$version.rtf" "$work/resources/Welcome.rtf"
cat > "$work/Distribution" <<XML
<installer-gui-script minSpecVersion="2">
    <title>Dust $version</title>
    <background file="Dust.tiff" alignment="bottomleft" scaling="none"/>
    <background-darkAqua file="Dust.tiff" alignment="bottomleft" scaling="none"/>
    <welcome file="Welcome.rtf" mime-type="text/rtf"/>
    <options customize="always" require-scripts="true" hostArchitectures="$arch"/>
    <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
    <volume-check>
        <allowed-os-versions><os-version min="$minimum"/></allowed-os-versions>
    </volume-check>
    <script><![CDATA[
        function hasDust() {
            var info = system.files.plistAtPath('/Applications/Dust.app/Contents/Info.plist');
            return !!info && info.CFBundleIdentifier === 'dev.refactorroom.dust';
        }
    ]]></script>
    <choices-outline>
        <line choice="install"/>
        <line choice="update"/>
    </choices-outline>
    <choice id="install" title="Install Dust $version" visible="!hasDust()" selected="!hasDust()" enabled="false"
            description="Adds Dust to your Applications folder.">
        <pkg-ref id="dev.refactorroom.dust.pkg"/>
    </choice>
    <choice id="update" title="Update Dust to $version" visible="hasDust()" selected="hasDust()" enabled="false"
            description="Replaces the copy in Applications, even if it already has this version. Your caches are kept.">
        <pkg-ref id="dev.refactorroom.dust.pkg"/>
    </choice>
    <pkg-ref id="dev.refactorroom.dust.pkg" version="$version">Dust.pkg</pkg-ref>
</installer-gui-script>
XML
productbuild --distribution "$work/Distribution" --resources "$work/resources" \
    --package-path "$work" "$work/$name"
# Finder stores a custom file icon separately from the package contents.
swift - "$app/Contents/Resources/Dust.icns" "$work/$name" <<'SWIFT'
import AppKit
guard let icon = NSImage(contentsOfFile: CommandLine.arguments[1]),
      NSWorkspace.shared.setIcon(icon, forFile: CommandLine.arguments[2], options: []) else {
    fatalError("Could not set the Dust installer icon")
}
SWIFT
mv "$work/$name" "build/$name"
cd build
shasum -a 256 "$name" > "$name.sha256"
echo "Installer ready at build/$name"
