/// Native C-ABI `flutter_rust_bridge` v2.13 invoker contract for offline Desktop & Mobile.
library;

import 'dart:typed_data';

import 'package:aifina_contracts/aifina_contracts.dart';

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
