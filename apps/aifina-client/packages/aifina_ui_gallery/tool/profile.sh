#!/usr/bin/env bash
# Standalone Linux gallery without the client's native bridge and WebView plugins.
set -euo pipefail
cd "$(dirname "$0")/../../.."
host=build/atelier
flutter create --no-pub --empty --platforms=linux --project-name=atelier "$host"
for package in aifina_ui aifina_contracts; do
  mkdir -p "$host/$package"
  cp -R "packages/$package/lib" "$host/$package/"
  sed '/resolution: workspace/d; /aifina_contracts: any/c\  aifina_contracts: {path: ../aifina_contracts}' \
    "packages/$package/pubspec.yaml" > "$host/$package/pubspec.yaml"
done
cp -R packages/aifina_ui/fonts "$host/aifina_ui/"
cp packages/aifina_ui_gallery/lib/*.dart "$host/lib/"
{
  sed '/resolution: workspace/d; s/name: aifina_ui_gallery/name: atelier/; s@aifina_ui: any@aifina_ui: {path: aifina_ui}@' \
    packages/aifina_ui_gallery/pubspec.yaml
  sed -n '/^flutter:$/,$p' pubspec.yaml | sed 's@packages/aifina_ui/@aifina_ui/@g'
} > "$host/pubspec.yaml"
cd "$host"
flutter build linux --profile --dart-define="AF_BENCH=${AF_BENCH:-true}"
exec build/linux/x64/profile/bundle/atelier
