#!/usr/bin/env bash
# Portable CI contract checks. Native release scripts also verify the signed artifacts.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
for script in "$here"/*.sh; do bash -n "$script"; done
python3 - "$here" <<'PY'
from pathlib import Path
import json, sys
root = Path(sys.argv[1])
raw = (root / "release-compatibility.json").read_bytes()
manifest = json.loads(raw)
assert raw == json.dumps(manifest, separators=(",", ":"), sort_keys=True).encode()
assert manifest["schemaVersion"] == "axioma.release_compat.v1"
assert manifest["dbSchema"]["supportsRollbackNMinus1"] is True
def requires(file, *items):
    source = (root / file).read_text()
    for item in items:
        if item not in source:
            raise SystemExit(f"{file} missing {item}")
    return source
iss = requires("windows.iss", "6.4.3", "PrivilegesRequiredOverridesAllowed=dialog commandline",
               "S-1-15-2-1:(OI)(CI)(RX)", "S-1-15-2-2:(OI)(CI)(RX)", "ExpandConstant('{app}')")
assert "[UninstallDelete]" not in iss
requires("build-windows.ps1", "Get-FileHash", "ISCC.exe", "signtool sign /as", "/CURRENTUSER")
requires("build-macos.sh", "lipo -verify_arch arm64 x86_64", "check-apple-cert-g2.sh",
         "--timestamp", "notarytool submit", "stapler validate", "spctl --assess")
requires("aifina-sandbox", "/opt/aifina/libexec/aifina-bwrap-shim", "userns,")
PY
if [[ $(uname -s) = Linux ]]; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    mkdir "$tmp/bundle"
    # Stand-in payload only for checking the package layout on unsigned CI hosts.
    for file in aifina_client aifina-launcher aifina-parser-worker; do
        install -m755 /bin/true "$tmp/bundle/$file"
    done
    export SOURCE_DATE_EPOCH=1780000000
    for name in first second; do
        bash "$here/build-deb.sh" "$tmp/bundle" "$(command -v bwrap)" "$tmp/$name.deb"
    done
    cmp "$tmp/first.deb" "$tmp/second.deb"
    dpkg-deb --raw-extract "$tmp/first.deb" "$tmp/install"
    test "$(dpkg-deb -f "$tmp/first.deb" Package)" = aifina
    test -x "$tmp/install/DEBIAN/postinst"
    sh -n "$tmp/install/DEBIAN/postinst"
    opt=$tmp/install/opt/aifina
    grep -Fxq 'update_mode = "managed"' "$opt/MANAGED_DEB"
    "$opt/libexec/aifina-bwrap-shim" --version
    cmp "$here/release-compatibility.json" "$opt/release-compatibility.json"
    test ! -e "$tmp/install/usr/bin/bwrap"
    apparmor_parser -Q -T "$tmp/install/etc/apparmor.d/aifina-sandbox"
fi
echo 'Desktop packaging smoke passed'
