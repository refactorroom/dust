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

cat > "$work/Distribution" <<XML
<installer-gui-script minSpecVersion="2">
    <title>Dust $version</title>
    <options customize="never" require-scripts="false" hostArchitectures="$arch"/>
    <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
    <volume-check>
        <allowed-os-versions><os-version min="$minimum"/></allowed-os-versions>
    </volume-check>
    <choices-outline><line choice="dust"/></choices-outline>
    <choice id="dust" title="Dust" visible="false">
        <pkg-ref id="dev.refactorroom.dust.pkg"/>
    </choice>
    <pkg-ref id="dev.refactorroom.dust.pkg" version="$version">Dust.pkg</pkg-ref>
</installer-gui-script>
XML
productbuild --distribution "$work/Distribution" --package-path "$work" "$work/$name"
mv "$work/$name" "build/$name"
cd build
shasum -a 256 "$name" > "$name.sha256"
echo "Installer ready at build/$name"
