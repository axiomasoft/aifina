import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:flutter_rust_bridge_hooks/flutter_rust_bridge_hooks.dart';

const String _kAssetName = 'src/rust/frb_generated.io.dart';
const String _kCrateName = 'aifina_client_bridge';
const String _kCrateRelPath = '../../../../crates/aifina-rs/crates/aifina-client-bridge';

Future<void> main(List<String> args) async {
  await build(args, (BuildInput input, BuildOutputBuilder output) async {
    if (!input.config.buildCodeAssets) return;

    final OS targetOS = input.config.code.targetOS;
    final Architecture targetArch = input.config.code.targetArchitecture;

    // FRB Issue #3296 workaround: register prebuilt native library without invoking Cargo.
    final Uri? prebuiltRaw = input.userDefines.path('prebuilt_lib_dir');
    if (prebuiltRaw != null) {
      final Uri prebuiltUri = prebuiltRaw.path.endsWith('/')
          ? prebuiltRaw
          : prebuiltRaw.replace(path: '${prebuiltRaw.path}/');
      final String libFileName = _dylibFileName(targetOS, _kCrateName);
      final File candidate = File.fromUri(
        prebuiltUri.resolve('${targetOS.name}_${targetArch.name}/$libFileName'),
      );
      if (candidate.existsSync()) {
        output.assets.code.add(
          CodeAsset(
            package: input.packageName,
            name: _kAssetName,
            linkMode: DynamicLoadingBundled(),
            file: candidate.uri,
          ),
        );
        output.dependencies.add(candidate.uri);
        return;
      }
    }

    // Avoid launching Cargo on every `flutter test` unless explicitly requested via user_defines
    // (`build_from_source: true`) or `AIFINA_BUILD_NATIVE_RUST=1`.
    final bool buildFromSource =
        (input.userDefines['build_from_source'] as bool? ?? false) ||
        Platform.environment['AIFINA_BUILD_NATIVE_RUST'] == '1';
    if (!buildFromSource) {
      return;
    }

    final String? modeStr = input.userDefines['build_mode'] as String?;
    final FlutterRustBridgeBuildMode buildMode = modeStr == 'debug'
        ? FlutterRustBridgeBuildMode.debug
        : FlutterRustBridgeBuildMode.release;

    await FlutterRustBridgeNativeAssetsBuilder(
      assetName: _kAssetName,
      cratePath: _kCrateRelPath,
      buildMode: buildMode,
      features: _platformFeatures(targetOS),
      assetRouting: const <AssetRouting>[ToAppBundle()],
    ).run(input: input, output: output);
  });
}

List<String> _platformFeatures(OS os) => switch (os) {
      OS.iOS || OS.android => const <String>['mobile-nfc', 'biometric-proof'],
      OS.windows || OS.macOS || OS.linux => const <String>['desktop-pkcs11'],
      _ => const <String>[],
    };

String _dylibFileName(OS os, String crate) => switch (os) {
      OS.windows => '$crate.dll',
      OS.macOS || OS.iOS => 'lib$crate.dylib',
      _ => 'lib$crate.so',
    };
