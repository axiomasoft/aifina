/// Native C-ABI `flutter_rust_bridge` v2.13 invoker contract and production FFI binding
/// (`AifinaRustLib` + `FrbNativeRustBridgeInvoker`) for offline Desktop & Mobile.
library;

import 'dart:typed_data';

import 'package:aifina_contracts/aifina_contracts.dart';

export 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart'
    show ExternalLibrary;
export 'src/frb_native_invoker.dart'
    show
        FrbNativeRustBridgeInvoker,
        InitializedNativeCoreResult,
        KeystoreUnlockCredential,
        MasterPasswordUnlockCredential,
        OsVaultUnlockCredential,
        RecoveryMnemonicUnlockCredential,
        initAifinaRustLib,
        isAifinaRustLibInitialized;
export 'src/rust/frb_generated.dart' show AifinaRustLib;

/// Exception representing a Rust panic cleanly contained by `CatchUnwindWithBacktrace` (`panic = "unwind"`).
final class RustPanicContainedException implements Exception {
  const RustPanicContainedException(this.message);

  final String message;

  ProblemDetails toProblemDetails() => ProblemDetails(
        type: 'urn:aifina:problem:ffi:rust_panic_contained',
        code: 'aifina.ffi.rust_panic_contained',
        status: 500,
        title: 'Rust Panic Contained',
        detail: message,
        hint: 'Process remains alive; check local crash-journal for full backtrace.',
      );

  @override
  String toString() => 'RustPanicContainedException($message)';
}

/// Abstract invoker implemented by generated `AifinaRustLib` bindings (or mocked in unit tests).
abstract interface class NativeRustBridgeInvoker {
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson);
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId);
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  });
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx});
  Stream<IntentEvent> subscribeIntents();
  Future<Map<String, Object?>> suspendStorage();
  Future<void> resumeStorage();
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs);
}
