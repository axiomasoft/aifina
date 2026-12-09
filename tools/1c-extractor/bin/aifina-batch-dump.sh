#!/usr/bin/env bash
# Build the external processing file against the donor's configuration.
set -euo pipefail
if (( $# != 2 )); then
  echo "Usage: $0 <file-infobase-directory> <output.epf>" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT
cp -R "$root/AiFina_Extractor" "$root/AiFina_Extractor.xml" "$build/"
cat "$root/src/Manifest.bsl" >> "$build/AiFina_Extractor/Ext/ObjectModule.bsl"
form="$build/AiFina_Extractor/Forms/ФормаОбычная/Ext"
"${OOF_BIN:-oof}" build "$form/Form.xml" "$form/Form.bin"
rm -r "$form/Form" "$form/Form.xml"
"${ONEC_BIN:-1cv8}" DESIGNER /F "$1" /DisableStartupDialogs /LoadExternalDataProcessorOrReportFromFiles "$build/AiFina_Extractor.xml" "$2"
