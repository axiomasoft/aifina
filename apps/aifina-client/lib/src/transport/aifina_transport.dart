/// Unified transport contract (`FrbNativeTransport` for Offline Desktop/Mobile +
/// `HttpWsTransport` for Cloud/On-Prem) for Thin Flutter Native client (`0%` business logic,
/// `0%` direct SQLite/PG, `0%` Flutter Web).
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_bridge/aifina_bridge.dart';
import 'package:aifina_contracts/aifina_contracts.dart';

export 'package:aifina_bridge/aifina_bridge.dart'
    show
        AifinaRustLib,
        ExternalLibrary,
        FrbNativeRustBridgeInvoker,
        InitializedNativeCoreResult,
        KeystoreUnlockCredential,
        MasterPasswordUnlockCredential,
        NativeRustBridgeInvoker,
        OsVaultUnlockCredential,
        RecoveryMnemonicUnlockCredential,
        RustPanicContainedException,
        initAifinaRustLib,
        isAifinaRustLibInitialized;
export 'package:aifina_contracts/aifina_contracts.dart';

part 'persona_transport.dart';

/// Canonical key order for grid DTOs (strings, bounded integers, maps and null).
String _formJson(Map<String,Object?> request) {
  Object? order(Object? value) {
    if(value is List<Object?>) return value.map(order).toList();
    if(value is! Map<String,Object?>) return value;
    return {for(final key in value.keys.toList()..sort()) key:order(value[key])};
  }
  return jsonEncode(order(request));
}

abstract interface class ConfirmationTransport {
  Future<Map<String,Object?>> confirmation(Map<String,Object?> rpc);
}
abstract interface class ManagedFormTransport {
  Future<Map<String,Object?>> formRequest(bool edit, Map<String,Object?> input);
}

/// Unified transport abstraction eliminating `if (isOffline)` branches from UI widgets.
abstract interface class AifinaTransport {
  /// Dispatches an idempotent mutating command envelope.
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope);

  /// Fetches and validates a Managed Forms 2.0 `UiSchemaV2` document via `ClientCatalogGuard`.
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId);

  /// Renders a PDF/A binary artifact (CST+DCO zero-copy `Uint8List` offline; HTTP 200/206 cloud).
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  });

  /// Loads raw attachment bytes by vault URI or attachment ID.
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx});

  /// Watches push intent events (`StreamSink` offline; ticketed WebSocket in Cloud/On-Prem).
  Stream<IntentEvent> watchIntents();

  /// Mobile backgrounding (`0xdead10cc` guard): flushes WAL and closes all SQLite FDs.
  Future<ShutdownReport?> suspendStorage();

  /// Mobile foreground resume: reopens encrypted SQLite after `suspendStorage`.
  Future<void> resumeStorage();

  /// Desktop window close / TUF slot swap: deterministic WAL `TRUNCATE` + Tokio drain.
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500});

  /// Releases transport resources deterministically.
  Future<void> dispose();
}

/// Offline Native Desktop & Mobile transport backed by `flutter_rust_bridge =2.13.0`.
final class FrbNativeTransport implements AifinaTransport, ManagedFormTransport, ConfirmationTransport {
  FrbNativeTransport(this._invoker);

  final NativeRustBridgeInvoker _invoker;

  @override
  Future<Map<String,Object?>> confirmation(Map<String,Object?> rpc)=>(_invoker as FrbNativeRustBridgeInvoker).readMigration('/mcp/v1',_formJson(rpc));
  @override
  Future<Map<String,Object?>> formRequest(bool edit,Map<String,Object?> input) =>
      (_invoker as FrbNativeRustBridgeInvoker).formRequest(edit,_formJson(input));

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async {
    try {
      final Map<String, Object?> raw =
          await _invoker.dispatchCommand(envelope.toJson());
      return CommandReceipt.fromJson(raw);
    } on ProblemDetails {
      rethrow;
    } on RustPanicContainedException catch (err) {
      throw err.toProblemDetails();
    }
  }

  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async {
    try {
      final Map<String, Object?> raw = await _invoker.fetchUiSchemaV2(schemaId);
      return UiSchemaV2.fromValidatedJson(raw);
    } on ProblemDetails {
      rethrow;
    } on RustPanicContainedException catch (err) {
      throw err.toProblemDetails();
    }
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async {
    try {
      return await _invoker.renderDocumentPdfA(
        templateId: templateId,
        documentId: documentId,
        standard: standard,
      );
    } on ProblemDetails {
      rethrow;
    } on RustPanicContainedException catch (err) {
      throw err.toProblemDetails();
    }
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async {
    try {
      return await _invoker.loadAttachmentBytes(
        attachmentId,
        maxWidthPx: maxWidthPx,
      );
    } on ProblemDetails {
      rethrow;
    } on RustPanicContainedException catch (err) {
      throw err.toProblemDetails();
    }
  }

  @override
  Stream<IntentEvent> watchIntents() => _invoker.subscribeIntents();

  @override
  Future<ShutdownReport?> suspendStorage() async {
    final Map<String, Object?> raw = await _invoker.suspendStorage();
    return ShutdownReport.fromJson(raw);
  }

  @override
  Future<void> resumeStorage() => _invoker.resumeStorage();

  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async {
    final Map<String, Object?> raw = await _invoker.shutdownGraceful(timeoutMs);
    return ShutdownReport.fromJson(raw);
  }

  @override
  Future<void> dispose() async {
    await shutdownGraceful();
  }
}

/// Low-level HTTP executor injectable for deterministic unit testing of `HttpWsTransport`.
typedef HttpJsonExecutor = Future<({int statusCode, Map<String, Object?> body})> Function({
  required String method,
  required Uri uri,
  required Map<String, String> headers,
  String? bodyJson,
});

/// Cloud & On-Prem HTTPS + WebSocket transport communicating with `crates/aifina-api`.
final class HttpWsTransport implements AifinaTransport, ManagedFormTransport, ConfirmationTransport {
  HttpWsTransport({
    required Uri baseUri,
    String apiVersion = '2026-10-01',
    HttpJsonExecutor? httpExecutor,
    Stream<IntentEvent>? intentStream,
  })  : _baseUri = _requireSecureBase(baseUri),
        _apiVersion = apiVersion,
        _httpExecutor = httpExecutor,
        _intentStream = intentStream;

  final Uri _baseUri;
  final String _apiVersion;
  final HttpJsonExecutor? _httpExecutor;
  final Stream<IntentEvent>? _intentStream;
  final HttpClient _client = HttpClient()
    ..connectionTimeout = const Duration(seconds: 15);

  /// Every request carries the bearer token, so a cleartext base is refused unless it is loopback
  /// (local development server).
  static Uri _requireSecureBase(Uri baseUri) {
    final bool loopback = baseUri.host == 'localhost' ||
        baseUri.host == '127.0.0.1' ||
        baseUri.host == '::1';
    if (baseUri.scheme == 'https' || (baseUri.scheme == 'http' && loopback)) {
      return baseUri;
    }
    throw ArgumentError.value(
      baseUri.scheme,
      'baseUri.scheme',
      'must be https (http is accepted for loopback hosts only)',
    );
  }

  Future<({int statusCode, Map<String, Object?> body})> _sendJson({
    required String method,
    required String path,
    Map<String, String> extraHeaders = const <String, String>{},
    String? bodyJson,
  }) async {
    final Uri uri = _baseUri.resolve(path);
    final Map<String, String> headers = <String, String>{
      HttpHeaders.acceptHeader: 'application/json',
      'AiFina-Version': _apiVersion,
      if (bodyJson != null) HttpHeaders.contentTypeHeader: 'application/json; charset=utf-8',
      if (Platform.environment['AIFINA_BEARER_TOKEN'] case final String token) HttpHeaders.authorizationHeader:'Bearer $token',
      ...extraHeaders,
    };

    if (_httpExecutor != null) {
      return _httpExecutor(
        method: method,
        uri: uri,
        headers: headers,
        bodyJson: bodyJson,
      );
    }

    final HttpClientRequest req = await _client.openUrl(method, uri);
    headers.forEach(req.headers.set);
    if (bodyJson != null) {
      req.write(bodyJson);
    }
    final HttpClientResponse res;
    final String text;
    try {
      res = await req.close().timeout(const Duration(seconds: 60));
      text = await utf8.decodeStream(res).timeout(const Duration(seconds: 60));
    } on TimeoutException {
      // `Future.timeout` only stops waiting; abort so the socket is not held open by a stalled peer.
      req.abort();
      rethrow;
    }
    final Object? decoded;
    try {
      decoded = text.isEmpty ? <String, Object?>{} : jsonDecode(text);
    } on FormatException {
      // A proxy/gateway error page is not JSON. Surface the status only: the raw FormatException
      // message quotes the response body, and the caller would otherwise lose the HTTP status.
      throw ProblemDetails(
        type: 'urn:aifina:problem:client:invalid-response',
        code: 'aifina.client.invalid_response',
        status: res.statusCode,
        title: 'Invalid server response',
        detail: 'HTTP ${res.statusCode}: response body was not valid JSON',
      );
    }
    final Map<String, Object?> map =
        decoded is Map<String, Object?> ? decoded : <String, Object?>{};
    return (statusCode: res.statusCode, body: map);
  }

  void _throwIfError(int statusCode, Map<String, Object?> body) {
    if (statusCode >= 200 && statusCode < 300) return;
    throw ProblemDetails.fromJson(<String, Object?>{
      ...body,
      'status': body['status'] ?? statusCode,
    });
  }

  @override
  Future<Map<String,Object?>> confirmation(Map<String,Object?> rpc) async {
    final reply=await _sendJson(method:'POST',path:'/mcp/v1',extraHeaders:{'MCP-Protocol-Version':'2026-07-28','MCP-Method':'tools/call','MCP-Name':'aifina_edo_post_primary_doc'},bodyJson:_formJson(rpc));
    _throwIfError(reply.statusCode,reply.body);
    return reply.body;
  }
  @override
  Future<Map<String,Object?>> formRequest(bool edit,Map<String,Object?> input) async {
    final reply=await _sendJson(method:'POST',path:edit?'/api/v1/ui/form-preview':'/api/v1/analytics/grid-window', bodyJson:_formJson(input));
    _throwIfError(reply.statusCode,reply.body);
    return reply.body;
  }

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'POST',
      path: '/api/v1/commands/${Uri.encodeComponent(envelope.commandType)}',
      extraHeaders: <String, String>{
        'Idempotency-Key': envelope.idempotencyKey,
      },
      bodyJson: jsonEncode(envelope.toJson()),
    );
    _throwIfError(res.statusCode, res.body);
    return CommandReceipt.fromJson(res.body);
  }

  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'GET',
      path: '/api/v1/ui/screens/${Uri.encodeComponent(schemaId)}',
    );
    _throwIfError(res.statusCode, res.body);
    return UiSchemaV2.fromValidatedJson(res.body);
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'POST',
      path: '/api/v1/render/pdf-a',
      bodyJson: jsonEncode(<String, String>{
        'templateId': templateId,
        'documentId': documentId,
        'standard': standard,
      }),
    );
    _throwIfError(res.statusCode, res.body);
    final String b64 = (res.body['pdfBase64'] ?? '') as String;
    final Uint8List bytes = Uint8List.fromList(base64Decode(b64));
    return (
      meta: BinaryDocumentMeta(
        mimeType: (res.body['mimeType'] ?? 'application/pdf') as String,
        pdfStandard: (res.body['pdfStandard'] ?? standard) as String,
        sha256Hex: (res.body['sha256Hex'] ?? '') as String,
        pageCount: (res.body['pageCount'] as num?)?.toInt() ?? 1,
      ),
      bytes: bytes,
    );
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'GET',
      path: '/api/v1/attachments/${Uri.encodeComponent(attachmentId)}',
    );
    _throwIfError(res.statusCode, res.body);
    final String b64 = (res.body['bytesBase64'] ?? '') as String;
    return Uint8List.fromList(base64Decode(b64));
  }

  @override
  Stream<IntentEvent> watchIntents() =>
      _intentStream ?? const Stream<IntentEvent>.empty();

  @override
  Future<ShutdownReport?> suspendStorage() async => null;

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async => null;

  @override
  Future<void> dispose() async {
    _client.close();
  }
}
