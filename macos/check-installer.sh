#!/bin/sh
set -eu
cd build
version=$(plutil -extract CFBundleShortVersionString raw Dust.app/Contents/Info.plist)
pkg="Dust-$version-macOS-$(uname -m).pkg"
shasum -a 256 -c "$pkg.sha256"
work=$(mktemp -d "${TMPDIR:-/tmp}/dust-check.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
pkgutil --expand "$pkg" "$work/expanded"
test -s "$work/expanded/Resources/Dust.tiff"
textutil -convert txt -stdout "$work/expanded/Resources/Welcome.rtf" | grep -F "What's new in Dust $version"

# Exercise Installer's actual JavaScript evaluator without changing /Applications.
app="$work/Applications/Dust.app"
sed -i '' "s|/Applications/Dust.app/Contents/Info.plist|$app/Contents/Info.plist|" "$work/expanded/Distribution"
pkgutil --flatten "$work/expanded" "$work/fixture.pkg"
check_choices() {
    installer -showChoicesXML -pkg "$work/fixture.pkg" -target / > "$work/choices.plist"
    for i in 0 1; do
        key="0.childItems.$i"
        if [ "$i" = "$1" ]; then
            visible=true selected=1
        else
            visible=false selected=0
        fi
        test "$(plutil -extract "$key.choiceIsVisible" raw "$work/choices.plist")" = "$visible"
        test "$(plutil -extract "$key.choiceIsSelected" raw "$work/choices.plist")" = "$selected"
    done
    test "$(plutil -extract "0.childItems.$1.choiceTitle" raw "$work/choices.plist")" = "$2"
    echo "Verified $2"
}
check_choices 0 "Install Dust $version"
mkdir -p "$app/Contents"
cp Dust.app/Contents/Info.plist "$app/Contents/Info.plist"
check_choices 1 "Update Dust to $version"
plutil -replace CFBundleIdentifier -string example.unrelated "$app/Contents/Info.plist"
check_choices 0 "Install Dust $version"
