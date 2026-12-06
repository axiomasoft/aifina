import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';
import 'package:path/path.dart' as p;

/// Cross-platform Native Assets build hook for `crates/aifina-rs/crates/aifina-ffi`.
///
/// Registers the compiled C11 dynamic library (`libaifina_ffi.so` on Linux x64/arm64,
/// `aifina_ffi.dll` on Windows x64/arm64 MSVC, `libaifina_ffi.dylib` on macOS arm64/x64)
/// built with `--release` (`panic = "unwind"`).
void main(List<String> args) async {
  await build(args, (input, output) async {
    if (!input.config.buildCodeAssets) {
      return;
    }

    final targetOS = input.config.code.targetOS;
    final targetArch = input.config.code.targetArchitecture;
    final libFileName = _libraryFileName(targetOS);
    final rustTargetTriple = _rustTargetTriple(targetOS, targetArch);

    final packageRootDir = Directory.fromUri(input.packageRoot);
    final repoRootDir = packageRootDir.parent.parent;
    final rustWorkspaceDir = Directory(
      p.join(repoRootDir.path, 'crates', 'aifina-rs'),
    );
    final manifestPath = p.join(rustWorkspaceDir.path, 'Cargo.toml');

    // Track Rust workspace/FFI manifests and sources for incremental hook caching.
    output.dependencies.addAll([
      File(manifestPath).uri,
      File(p.join(rustWorkspaceDir.path, 'crates', 'aifina-ffi', 'Cargo.toml'))
          .uri,
      File(
        p.join(
          rustWorkspaceDir.path,
          'crates',
          'aifina-ffi',
          'src',
          'lib.rs',
        ),
      ).uri,
      File(
        p.join(
          rustWorkspaceDir.path,
          'crates',
          'aifina-ffi',
          'include',
          'aifina_rs_ffi.h',
        ),
      ).uri,
    ]);

    final prebuiltOverride = Platform.environment['AIFINA_FFI_PREBUILT_PATH'];
    final File builtLib;

    if (prebuiltOverride != null && prebuiltOverride.isNotEmpty) {
      builtLib = File(prebuiltOverride);
      if (!builtLib.existsSync()) {
        throw StateError(
          'AIFINA_FFI_PREBUILT_PATH does not exist: $prebuiltOverride',
        );
      }
    } else {
      final isHostTarget = _isHostTarget(targetOS, targetArch);
      final cargoArgs = <String>[
        'build',
        '--manifest-path',
        manifestPath,
        '-p',
        'aifina-ffi',
        '--release',
        if (!isHostTarget) ...['--target', rustTargetTriple],
      ];

      final result = await Process.run(
        'cargo',
        cargoArgs,
        workingDirectory: rustWorkspaceDir.path,
      );
      if (result.exitCode != 0) {
        throw ProcessException(
          'cargo',
          cargoArgs,
          'Failed to build aifina-ffi (--release):\n${result.stderr}',
          result.exitCode,
        );
      }

      final builtPath = isHostTarget
          ? p.join(rustWorkspaceDir.path, 'target', 'release', libFileName)
          : p.join(
              rustWorkspaceDir.path,
              'target',
              rustTargetTriple,
              'release',
              libFileName,
            );
      builtLib = File(builtPath);
      if (!builtLib.existsSync()) {
        throw StateError(
          'Expected built native library at $builtPath, but file was not found.',
        );
      }
    }

    final stagedFile = File.fromUri(
      input.outputDirectory.resolve(libFileName),
    );
    await stagedFile.parent.create(recursive: true);
    await builtLib.copy(stagedFile.path);

    output.assets.code.add(
      CodeAsset(
        package: input.packageName,
        name: 'src/ffi_bindings.dart',
        linkMode: DynamicLoadingBundled(),
        file: stagedFile.uri,
      ),
    );
  });
}

String _libraryFileName(OS targetOS) {
  if (targetOS == OS.linux) {
    return 'libaifina_ffi.so';
  }
  if (targetOS == OS.windows) {
    return 'aifina_ffi.dll';
  }
  if (targetOS == OS.macOS) {
    return 'libaifina_ffi.dylib';
  }
  throw UnsupportedError('Unsupported target OS for aifina_ffi: $targetOS');
}

String _rustTargetTriple(OS targetOS, Architecture arch) {
  if (targetOS == OS.linux) {
    return switch (arch) {
      Architecture.x64 => 'x86_64-unknown-linux-gnu',
      Architecture.arm64 => 'aarch64-unknown-linux-gnu',
      _ => throw UnsupportedError('Unsupported Linux arch: $arch'),
    };
  }
  if (targetOS == OS.windows) {
    return switch (arch) {
      Architecture.x64 => 'x86_64-pc-windows-msvc',
      Architecture.arm64 => 'aarch64-pc-windows-msvc',
      _ => throw UnsupportedError('Unsupported Windows arch: $arch'),
    };
  }
  if (targetOS == OS.macOS) {
    return switch (arch) {
      Architecture.arm64 => 'aarch64-apple-darwin',
      Architecture.x64 => 'x86_64-apple-darwin',
      _ => throw UnsupportedError('Unsupported macOS arch: $arch'),
    };
  }
  throw UnsupportedError('Unsupported target ($targetOS, $arch)');
}

bool _isHostTarget(OS targetOS, Architecture arch) {
  final currentOS = OS.current;
  final currentArch = Architecture.current;
  return targetOS == currentOS && arch == currentArch;
}
