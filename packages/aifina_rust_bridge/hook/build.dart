import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';
import 'package:path/path.dart' as p;

/// Collects ALL Rust workspace inputs that affect `libaifina_ffi` so Native Assets
/// invalidates its cache on any edit to `Cargo.toml`, `Cargo.lock`, dependent Rust crate
/// sources, C11 headers, WIT contracts, or `AIFINA_FFI_PREBUILT_PATH` (M15).
List<Uri> collectRustBuildDependencies(
  Directory rustWorkspaceDir, {
  String? prebuiltOverridePath,
}) {
  final uris = <Uri>{};

  void addIfFile(String filePath) {
    final f = File(filePath);
    if (f.existsSync()) {
      uris.add(f.absolute.uri);
    }
  }

  addIfFile(p.join(rustWorkspaceDir.path, 'Cargo.toml'));
  addIfFile(p.join(rustWorkspaceDir.path, 'Cargo.lock'));

  final cratesDir = Directory(p.join(rustWorkspaceDir.path, 'crates'));
  if (cratesDir.existsSync()) {
    for (final entry in cratesDir.listSync(followLinks: false)) {
      if (entry is! Directory) {
        continue;
      }
      addIfFile(p.join(entry.path, 'Cargo.toml'));
      addIfFile(p.join(entry.path, 'build.rs'));

      for (final subName in const <String>[
        'src',
        'include',
        'wit',
        'assets',
        'schemas',
      ]) {
        final subDir = Directory(p.join(entry.path, subName));
        if (!subDir.existsSync()) {
          continue;
        }
        for (final file in subDir.listSync(
          recursive: true,
          followLinks: false,
        )) {
          if (file is File) {
            uris.add(file.absolute.uri);
          }
        }
      }
    }
  }

  if (prebuiltOverridePath != null && prebuiltOverridePath.isNotEmpty) {
    final prebuiltFile = File(prebuiltOverridePath);
    uris.add(prebuiltFile.absolute.uri);
  }

  final sorted = uris.toList()
    ..sort((a, b) => a.toString().compareTo(b.toString()));
  return sorted;
}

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
    final prebuiltOverride = Platform.environment['AIFINA_FFI_PREBUILT_PATH'];

    // Track workspace manifests, Cargo.lock, ALL dependent Rust crate sources/headers/WIT,
    // and any prebuilt override binary for exact Native Assets cache invalidation.
    output.dependencies.addAll(
      collectRustBuildDependencies(
        rustWorkspaceDir,
        prebuiltOverridePath: prebuiltOverride,
      ),
    );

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
