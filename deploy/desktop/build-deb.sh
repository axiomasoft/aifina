#!/usr/bin/env bash
# Inputs are the release bundle, a separately built non-setuid bubblewrap and output filename.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bundle=${1:?release directory}
shim=${2:?bubblewrap executable}
out=${3:?output .deb}
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:?release timestamp required}
umask 022
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
opt=$root/opt/aifina
for file in aifina_client aifina-launcher aifina-parser-worker; do
    test -x "$bundle/$file"
done
test -x "$shim" && test ! -u "$shim" || exit 1
"$shim" --version | grep -q '^bubblewrap '
install -d "$root/DEBIAN" "$opt" "$root/usr/share/applications"
cp -a "$bundle/." "$opt/"
install -Dm755 "$shim" "$opt/libexec/aifina-bwrap-shim"
install -Dm644 "$here/aifina-sandbox" "$root/etc/apparmor.d/aifina-sandbox"
install -m644 "$here/release-compatibility.json" "$opt/"
printf 'update_mode = "managed"\n' > "$opt/MANAGED_DEB"
version=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["releaseVersion"])' "$opt/release-compatibility.json")
cat > "$root/DEBIAN/control" <<CONTROL
Package: aifina
Version: $version
Section: office
Priority: optional
Architecture: $(dpkg --print-architecture)
Maintainer: AiFina Release Engineering <release@aifina.ru>
Depends: libc6, libgtk-3-0, libstdc++6, libcap2, apparmor (>= 4.0)
Description: AiFina desktop client
CONTROL
cat > "$root/DEBIAN/postinst" <<'POST'
#!/bin/sh
set -eu
if [ "$1" = configure ]; then
    apparmor_parser -r /etc/apparmor.d/aifina-sandbox
fi
POST
chmod 755 "$root/DEBIAN/postinst"
echo /etc/apparmor.d/aifina-sandbox > "$root/DEBIAN/conffiles"
cat > "$root/usr/share/applications/aifina.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=AiFina
Exec=/opt/aifina/aifina_client
Categories=Office;Finance;
Terminal=false
DESKTOP
find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
dpkg-deb --root-owner-group -Zxz -z6 --build "$root" "$out"
