/// Production native C-ABI Dart binding (`AifinaRustLib` + `FrbNativeRustBridgeInvoker`)
/// connecting `apps/aifina-client` directly to `crates/aifina-client-bridge`
/// (`libaifina_client_bridge.{so,dylib}` / `aifina_client_bridge.dll`, Desktop & Mobile ONLY).
library;

import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:ffi/ffi.dart';

import '../../aifina_bridge.dart';

/// Native C-ABI buffer returned by `aifina_frb_*` Rust exports.
final class _AifinaFfiBuffer extends Struct {
  external Pointer<Uint8> ptr;

  @Size()
  external int len;

  @Size()
  external int cap;

  @Int32()
  external int status;
}

typedef _InitNative = Int32 Function();
typedef _InitDart = int Function();

typedef _BufferFreeNative = Void Function(_AifinaFfiBuffer buf);
typedef _BufferFreeDart = void Function(_AifinaFfiBuffer buf);

typedef _BytesReqNative = _AifinaFfiBuffer Function(Pointer<Uint8> ptr, Size len);
typedef _BytesReqDart = _AifinaFfiBuffer Function(Pointer<Uint8> ptr, int len);

typedef _HandleOnlyNative = _AifinaFfiBuffer Function(Uint64 handleId);
typedef _HandleOnlyDart = _AifinaFfiBuffer Function(int handleId);

typedef _HandleBytesNative =
    _AifinaFfiBuffer Function(Uint64 handleId, Pointer<Uint8> ptr, Size len);
typedef _HandleBytesDart =
    _AifinaFfiBuffer Function(int handleId, Pointer<Uint8> ptr, int len);

typedef _HandleMetaAndBytesNative = _AifinaFfiBuffer Function(
  Uint64 handleId,
  Pointer<Uint8> metaPtr,
  Size metaLen,
  Pointer<Uint8> bytesPtr,
  Size bytesLen,
);
typedef _HandleMetaAndBytesDart = _AifinaFfiBuffer Function(
  int handleId,
  Pointer<Uint8> metaPtr,
  int metaLen,
  Pointer<Uint8> bytesPtr,
  int bytesLen,
);

typedef _ShutdownNative = _AifinaFfiBuffer Function(Uint64 handleId, Uint32 timeoutMs);
typedef _ShutdownDart = _AifinaFfiBuffer Function(int handleId, int timeoutMs);

typedef _CloseHandleNative = Int32 Function(Uint64 handleId);
typedef _CloseHandleDart = int Function(int handleId);

final class _NativeSymbols {
  _NativeSymbols(DynamicLibrary lib)
      : init = lib.lookupFunction<_InitNative, _InitDart>('aifina_frb_init'),
        bufferFree =
            lib.lookupFunction<_BufferFreeNative, _BufferFreeDart>('aifina_frb_buffer_free'),
        initializeLocalCore = lib.lookupFunction<_BytesReqNative, _BytesReqDart>(
          'aifina_frb_initialize_local_core',
        ),
        openLocalCore = lib.lookupFunction<_BytesReqNative, _BytesReqDart>(
          'aifina_frb_open_local_core',
        ),
        authorityWriteMode = lib.lookupFunction<_HandleOnlyNative, _HandleOnlyDart>(
          'aifina_frb_authority_write_mode',
        ),
        dispatchCommand = lib.lookupFunction<_HandleBytesNative, _HandleBytesDart>(
          'aifina_frb_dispatch_command',
        ),
        fetchUiSchemaV2 = lib.lookupFunction<_HandleBytesNative, _HandleBytesDart>(
          'aifina_frb_fetch_ui_schema_v2',
        ),
        renderDocumentPdfA = lib.lookupFunction<_HandleBytesNative, _HandleBytesDart>(
          'aifina_frb_render_document_pdf_a',
        ),
        storeAttachmentBytes =
            lib.lookupFunction<_HandleMetaAndBytesNative, _HandleMetaAndBytesDart>(
          'aifina_frb_store_attachment_bytes',
        ),
        loadAttachmentBytes = lib.lookupFunction<_HandleBytesNative, _HandleBytesDart>(
          'aifina_frb_load_attachment_bytes',
        ),
        suspendStorage = lib.lookupFunction<_HandleOnlyNative, _HandleOnlyDart>(
          'aifina_frb_suspend_storage',
        ),
        resumeStorage = lib.lookupFunction<_HandleOnlyNative, _HandleOnlyDart>(
          'aifina_frb_resume_storage',
        ),
        shutdownGraceful = lib.lookupFunction<_ShutdownNative, _ShutdownDart>(
          'aifina_frb_shutdown_graceful',
        ),
        closeHandle = lib.lookupFunction<_CloseHandleNative, _CloseHandleDart>(
          'aifina_frb_close_handle',
        );

  final _InitDart init;
  final _BufferFreeDart bufferFree;
  final _BytesReqDart initializeLocalCore;
  final _BytesReqDart openLocalCore;
  final _HandleOnlyDart authorityWriteMode;
  final _HandleBytesDart dispatchCommand;
  final _HandleBytesDart fetchUiSchemaV2;
  final _HandleBytesDart renderDocumentPdfA;
  final _HandleMetaAndBytesDart storeAttachmentBytes;
  final _HandleBytesDart loadAttachmentBytes;
  final _HandleOnlyDart suspendStorage;
  final _HandleOnlyDart resumeStorage;
  final _ShutdownDart shutdownGraceful;
  final _CloseHandleDart closeHandle;
}

/// Explicit 3-slot keystore unlock credential mirroring Rust `KeystoreUnlockCredential`.
sealed class KeystoreUnlockCredential {
  const KeystoreUnlockCredential();

  Map<String, Object?> toJson();
}

/// Unlock via `SLOT_1_OS_VAULT`.
final class OsVaultUnlockCredential extends KeystoreUnlockCredential {
  const OsVaultUnlockCredential();

  @override
  Map<String, Object?> toJson() => const <String, Object?>{'kind': 'os_vault'};
}

/// Unlock via `SLOT_2_MASTER_PASSWORD` (Argon2id >= 64MiB/t=3/p=4).
final class MasterPasswordUnlockCredential extends KeystoreUnlockCredential {
  const MasterPasswordUnlockCredential({
    required this.password,
    this.rebindOsVault = false,
  });

  final String password;
  final bool rebindOsVault;

  @override
  Map<String, Object?> toJson() => <String, Object?>{
        'kind': 'master_password',
        'password': password,
        'rebind_os_vault': rebindOsVault,
      };
}

/// Unlock via `SLOT_3_RECOVERY_MNEMONIC` (24-word English BIP-39 phrase).
final class RecoveryMnemonicUnlockCredential extends KeystoreUnlockCredential {
  const RecoveryMnemonicUnlockCredential({
    required this.mnemonic24Words,
    this.newMasterPassword,
    this.rebindOsVault = false,
  });

  final String mnemonic24Words;
  final String? newMasterPassword;
  final bool rebindOsVault;

  @override
  Map<String, Object?> toJson() => <String, Object?>{
        'kind': 'recovery_mnemonic',
        'mnemonic_24_words': mnemonic24Words,
        if (newMasterPassword != null) 'new_master_password': newMasterPassword,
        'rebind_os_vault': rebindOsVault,
      };
}

/// Result returned when bootstrapping a brand-new standalone encrypted database.
final class InitializedNativeCoreResult {
  const InitializedNativeCoreResult({
    required this.invoker,
    required this.recoveryMnemonic24Words,
    required this.canonicalDbId,
    required this.sealPath,
    required this.writeMode,
  });

  final FrbNativeRustBridgeInvoker invoker;
  final String recoveryMnemonic24Words;
  final String canonicalDbId;
  final String sealPath;
  final String writeMode;
}

/// Production native entrypoint matching `dart_entrypoint_class_name: AifinaRustLib` in
/// `flutter_rust_bridge.yaml`. Loads `aifina_client_bridge` dynamic library and initializes panic
/// backtrace containment once per process.
final class AifinaRustLib {
  AifinaRustLib._();

  static _NativeSymbols? _symbols;

  /// Returns `true` after [`init`] has loaded and initialized the native Rust library.
  static bool get initialized => _symbols != null;

  static _NativeSymbols get _requireSymbols {
    final _NativeSymbols? sym = _symbols;
    if (sym == null) {
      throw StateError(
        'AifinaRustLib.init() must be called before invoking native Rust core APIs.',
      );
    }
    return sym;
  }

  /// Loads `libaifina_client_bridge.{so,dylib}` / `aifina_client_bridge.dll` and initializes Rust
  /// panic containment (`init_bridge`).
  static Future<void> init({String? libraryPath}) async {
    if (_symbols != null) return;
    final DynamicLibrary lib = _openNativeLibrary(libraryPath: libraryPath);
    final _NativeSymbols sym = _NativeSymbols(lib);
    final int rc = sym.init();
    if (rc != 0) {
      throw StateError('aifina_frb_init failed with status $rc');
    }
    _symbols = sym;
  }

  /// Resets the loaded binding reference (primarily for test isolation).
  static void dispose() {
    _symbols = null;
  }

  static DynamicLibrary _openNativeLibrary({String? libraryPath}) {
    if (libraryPath != null && libraryPath.isNotEmpty) {
      return DynamicLibrary.open(libraryPath);
    }
    final String? envPath = Platform.environment['AIFINA_NATIVE_BRIDGE_LIB'];
    if (envPath != null && envPath.isNotEmpty) {
      return DynamicLibrary.open(envPath);
    }
    if (Platform.isIOS) {
      return DynamicLibrary.process();
    }
    final String fileName = _platformLibName();
    final List<String> candidates = <String>[
      // Next to the running desktop executable (bundled native asset).
      File(Platform.resolvedExecutable).parent.uri.resolve(fileName).toFilePath(),
      File(Platform.resolvedExecutable).parent.uri.resolve('lib/$fileName').toFilePath(),
      // Standard OS dynamic loader lookup.
      fileName,
    ];
    Object? lastError;
    for (final String candidate in candidates) {
      try {
        return DynamicLibrary.open(candidate);
      } catch (e) {
        lastError = e;
      }
    }
    throw StateError(
      'Unable to load native Rust library "$fileName". Set AIFINA_NATIVE_BRIDGE_LIB or pass libraryPath. Last error: $lastError',
    );
  }

  static String _platformLibName() {
    if (Platform.isWindows) return 'aifina_client_bridge.dll';
    if (Platform.isMacOS || Platform.isIOS) return 'libaifina_client_bridge.dylib';
    return 'libaifina_client_bridge.so';
  }
}

/// Production [`NativeRustBridgeInvoker`] backed by the compiled Rust `aifina_client_bridge`
/// shared library over `dart:ffi`.
final class FrbNativeRustBridgeInvoker implements NativeRustBridgeInvoker {
  FrbNativeRustBridgeInvoker._(this._handleId);

  final int _handleId;
  bool _closed = false;
  final StreamController<IntentEvent> _intentController =
      StreamController<IntentEvent>.broadcast();

  /// Bootstraps a brand-new encrypted standalone database & 3-slot keystore with a user-supplied
  /// master password (`>= 12` bytes) and external `seal.jcs` directory strictly outside `appDataDir`.
  static Future<InitializedNativeCoreResult> initializeLocalCore({
    required String appDataDir,
    required String orgId,
    required String masterPassword,
    required String authoritySealDir,
    String osVaultMode = 'native',
  }) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Map<String, Object?> payload = <String, Object?>{
      'appDataDir': appDataDir,
      'orgId': orgId,
      'osVaultMode': osVaultMode,
      'masterPassword': masterPassword,
      'authoritySealDir': authoritySealDir,
    };
    final Uint8List respBytes = _callWithUtf8(
      sym,
      jsonEncode(payload),
      (Pointer<Uint8> ptr, int len) => sym.initializeLocalCore(ptr, len),
    );
    final Map<String, Object?> resp = _decodeJsonMap(respBytes);
    final int handleId = (resp['handleId'] as num).toInt();
    return InitializedNativeCoreResult(
      invoker: FrbNativeRustBridgeInvoker._(handleId),
      recoveryMnemonic24Words: (resp['recoveryMnemonic24Words'] ?? '') as String,
      canonicalDbId: (resp['canonicalDbId'] ?? '') as String,
      sealPath: (resp['sealPath'] ?? '') as String,
      writeMode: (resp['writeMode'] ?? '') as String,
    );
  }

  /// Opens an EXISTING encrypted standalone database using an explicit 3-slot credential and
  /// verifies external `seal.jcs` strictly read-only before opening any writable connection.
  static Future<({FrbNativeRustBridgeInvoker invoker, String writeMode})> openLocalCore({
    required String appDataDir,
    required String orgId,
    required KeystoreUnlockCredential credential,
    required String authoritySealDir,
    String osVaultMode = 'native',
  }) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Map<String, Object?> payload = <String, Object?>{
      'appDataDir': appDataDir,
      'orgId': orgId,
      'osVaultMode': osVaultMode,
      'credential': credential.toJson(),
      'authoritySealDir': authoritySealDir,
    };
    final Uint8List respBytes = _callWithUtf8(
      sym,
      jsonEncode(payload),
      (Pointer<Uint8> ptr, int len) => sym.openLocalCore(ptr, len),
    );
    final Map<String, Object?> resp = _decodeJsonMap(respBytes);
    final int handleId = (resp['handleId'] as num).toInt();
    return (
      invoker: FrbNativeRustBridgeInvoker._(handleId),
      writeMode: (resp['writeMode'] ?? '') as String,
    );
  }

  /// Returns the verified `LocalAuthorityAnchor` write mode (`ACTIVE_WRITER` |
  /// `CLONED_INSTANCE_READ_ONLY` | `FENCED_RECONCILIATION_MODE`).
  Future<String> authorityWriteMode() async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List bytes = _consumeBuffer(sym, sym.authorityWriteMode(_handleId));
    final Map<String, Object?> resp = _decodeJsonMap(bytes);
    return (resp['writeMode'] ?? '') as String;
  }

  /// Stores raw attachment bytes into Local CAS (`vault://sha256/...`).
  Future<String> storeAttachmentBytes(
    Uint8List bytes, {
    required String contentType,
    required String idempotencyKey,
  }) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List metaUtf8 = utf8.encode(
      jsonEncode(<String, Object?>{
        'contentType': contentType,
        'idempotencyKey': idempotencyKey,
      }),
    );
    final Pointer<Uint8> metaPtr = malloc<Uint8>(metaUtf8.isEmpty ? 1 : metaUtf8.length);
    final Pointer<Uint8> bytesPtr = malloc<Uint8>(bytes.isEmpty ? 1 : bytes.length);
    try {
      if (metaUtf8.isNotEmpty) {
        metaPtr.asTypedList(metaUtf8.length).setAll(0, metaUtf8);
      }
      if (bytes.isNotEmpty) {
        bytesPtr.asTypedList(bytes.length).setAll(0, bytes);
      }
      final Uint8List respBytes = _consumeBuffer(
        sym,
        sym.storeAttachmentBytes(
          _handleId,
          metaPtr,
          metaUtf8.length,
          bytesPtr,
          bytes.length,
        ),
      );
      final Map<String, Object?> resp = _decodeJsonMap(respBytes);
      return (resp['vaultUri'] ?? '') as String;
    } finally {
      malloc.free(metaPtr);
      malloc.free(bytesPtr);
    }
  }

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List respBytes = _callWithUtf8(
      sym,
      jsonEncode(envelopeJson),
      (Pointer<Uint8> ptr, int len) => sym.dispatchCommand(_handleId, ptr, len),
    );
    return _decodeJsonMap(respBytes);
  }

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List respBytes = _callWithUtf8(
      sym,
      schemaId,
      (Pointer<Uint8> ptr, int len) => sym.fetchUiSchemaV2(_handleId, ptr, len),
    );
    return _decodeJsonMap(respBytes);
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List raw = _callWithUtf8(
      sym,
      jsonEncode(<String, Object?>{
        'templateId': templateId,
        'documentId': documentId,
        'standard': standard,
      }),
      (Pointer<Uint8> ptr, int len) => sym.renderDocumentPdfA(_handleId, ptr, len),
    );
    if (raw.length < 4) {
      throw const FormatException('aifina.ffi.malformed_binary_response');
    }
    final ByteData header = ByteData.sublistView(raw, 0, 4);
    final int metaLen = header.getUint32(0, Endian.little);
    if (4 + metaLen > raw.length) {
      throw const FormatException('aifina.ffi.malformed_binary_meta_len');
    }
    final Map<String, Object?> metaMap =
        _decodeJsonMap(Uint8List.sublistView(raw, 4, 4 + metaLen));
    final Uint8List pdfBytes = Uint8List.fromList(raw.sublist(4 + metaLen));
    return (
      meta: BinaryDocumentMeta(
        mimeType: (metaMap['mime_type'] ?? metaMap['mimeType'] ?? 'application/pdf') as String,
        pdfStandard: (metaMap['pdf_standard'] ?? metaMap['pdfStandard'] ?? standard) as String,
        sha256Hex: (metaMap['sha256_hex'] ?? metaMap['sha256Hex'] ?? '') as String,
        pageCount: ((metaMap['page_count'] ?? metaMap['pageCount']) as num?)?.toInt() ?? 1,
      ),
      bytes: pdfBytes,
    );
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    return _callWithUtf8(
      sym,
      jsonEncode(<String, Object?>{
        'attachmentId': attachmentId,
        if (maxWidthPx != null) 'maxWidthPx': maxWidthPx,
      }),
      (Pointer<Uint8> ptr, int len) => sym.loadAttachmentBytes(_handleId, ptr, len),
    );
  }

  @override
  Stream<IntentEvent> subscribeIntents() => _intentController.stream;

  @override
  Future<Map<String, Object?>> suspendStorage() async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    final Uint8List respBytes = _consumeBuffer(sym, sym.suspendStorage(_handleId));
    return _decodeJsonMap(respBytes);
  }

  @override
  Future<void> resumeStorage() async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    _consumeBuffer(sym, sym.resumeStorage(_handleId));
  }

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async {
    final _NativeSymbols sym = AifinaRustLib._requireSymbols;
    try {
      final Uint8List respBytes = _consumeBuffer(
        sym,
        sym.shutdownGraceful(_handleId, timeoutMs),
      );
      return _decodeJsonMap(respBytes);
    } finally {
      closeHandle();
    }
  }

  /// Releases the underlying Rust opaque core handle and closes the local intent stream.
  void closeHandle() {
    if (_closed) return;
    _closed = true;
    final _NativeSymbols? sym = AifinaRustLib._symbols;
    if (sym != null) {
      sym.closeHandle(_handleId);
    }
    if (!_intentController.isClosed) {
      unawaited(_intentController.close());
    }
  }

  static Uint8List _callWithUtf8(
    _NativeSymbols sym,
    String text,
    _AifinaFfiBuffer Function(Pointer<Uint8> ptr, int len) invoke,
  ) {
    final Uint8List encoded = utf8.encode(text);
    final Pointer<Uint8> ptr = malloc<Uint8>(encoded.isEmpty ? 1 : encoded.length);
    try {
      if (encoded.isNotEmpty) {
        ptr.asTypedList(encoded.length).setAll(0, encoded);
      }
      final _AifinaFfiBuffer buf = invoke(ptr, encoded.length);
      return _consumeBuffer(sym, buf);
    } finally {
      malloc.free(ptr);
    }
  }

  static Uint8List _consumeBuffer(_NativeSymbols sym, _AifinaFfiBuffer buf) {
    try {
      final Uint8List copy = (buf.ptr == nullptr || buf.len == 0)
          ? Uint8List(0)
          : Uint8List.fromList(buf.ptr.asTypedList(buf.len));
      if (buf.status == 0) {
        return copy;
      }
      if (buf.status == 1) {
        final Map<String, Object?> errMap = _decodeJsonMap(copy);
        throw ProblemDetails.fromJson(errMap);
      }
      throw RustPanicContainedException(utf8.decode(copy, allowMalformed: true));
    } finally {
      sym.bufferFree(buf);
    }
  }

  static Map<String, Object?> _decodeJsonMap(Uint8List bytes) {
    final Object? decoded = jsonDecode(utf8.decode(bytes));
    if (decoded is! Map<String, Object?>) {
      throw const FormatException('aifina.ffi.expected_json_object');
    }
    return decoded;
  }
}
