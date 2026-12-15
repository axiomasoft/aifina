#!/usr/bin/env bash
# Inputs are pre-signed universal client (including frameworks), universal launcher and output.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
client=${1:?AiFinaClient.app}
launcher=${2:?universal launcher}
dmg=${3:?new dmg path}
: "${DEVELOPER_ID:?Developer ID Application identity}" "${NOTARY_PROFILE:?notarytool keychain profile}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app="$tmp/image/AiFina.app"
contents="$app/Contents"
install -d "$contents/MacOS" "$contents/Resources"
ditto "$client" "$contents/Resources/AiFinaClient.app"
install -m755 "$launcher" "$contents/MacOS/aifina-launcher"
cp "$here/release-compatibility.json" "$contents/Resources/"
version=$(plutil -extract releaseVersion raw "$here/release-compatibility.json")
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.axioma.aifina.launcher</string>
<key>CFBundleName</key><string>AiFina</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>aifina-launcher</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
</dict></plist>
PLIST
while IFS= read -r -d '' bin; do
    if file -b "$bin" | grep -q 'Mach-O'; then
        lipo -verify_arch arm64 x86_64 "$bin"
    fi
done < <(find "$contents" -type f -print0)
sign() {
    local path=$1
    shift
    codesign --force --timestamp --sign "$DEVELOPER_ID" "$@" "$path"
    codesign --display --extract-certificates="$tmp/cert" "$path"
    openssl x509 -inform DER -in "$tmp/cert0" -out "$tmp/leaf.pem"
    bash "$here/../../ci/check-apple-cert-g2.sh" "$tmp/leaf.pem"
    codesign --verify --strict "$path"
}
sign "$contents/Resources/AiFinaClient.app" --options runtime --preserve-metadata=entitlements
sign "$app" --options runtime
codesign --verify --deep --strict "$app"
ln -s /Applications "$tmp/image/Applications"
hdiutil create -volname AiFina -srcfolder "$tmp/image" -format UDZO "$dmg"
sign "$dmg"
xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
hdiutil attach -readonly -nobrowse -mountpoint "$tmp/mounted" "$dmg"
trap 'hdiutil detach "$tmp/mounted" && rm -rf "$tmp"' EXIT
spctl --assess --type execute "$tmp/mounted/AiFina.app"
