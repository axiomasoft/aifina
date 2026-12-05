import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// HTTP method supported by the controlled egress proxy.
enum EgressHttpMethod {
  /// HTTP GET.
  get,

  /// HTTP POST.
  post,

  /// HTTP PUT.
  put,
}

/// Outbound request routed through Proxyma with SSRF and draft-only guards.
@immutable
final class EgressRequest {
  /// Creates a controlled egress request.
  const EgressRequest({
    required this.orgId,
    required this.connectorKey,
    required this.method,
    required this.targetUri,
    this.headers = const {},
    this.bodyBytes,
    this.enforceDraftOnlyPayloadGuard = false,
    this.tlsPinSha256,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Named connector/allowlist key (e.g. `diadoc`, `sber_business`).
  final String connectorKey;

  /// HTTP method.
  final EgressHttpMethod method;

  /// Destination HTTPS URI (RFC 1918, loopback, and link-local are blocked).
  final Uri targetUri;

  /// Request headers.
  final Map<String, String> headers;

  /// Optional raw request body.
  final Uint8List? bodyBytes;

  /// Enables `DraftOnlyPayloadGuard` to strip signature/execution fields.
  final bool enforceDraftOnlyPayloadGuard;

  /// Optional pinned SPKI/certificate SHA-256 hex fingerprint.
  final String? tlsPinSha256;
}

/// Response returned from controlled egress.
@immutable
final class EgressResponse {
  /// Creates an egress response.
  const EgressResponse({
    required this.statusCode,
    required this.headers,
    required this.bodyBytes,
  });

  /// HTTP status code.
  final int statusCode;

  /// Response headers.
  final Map<String, String> headers;

  /// Raw response body bytes.
  final Uint8List bodyBytes;
}

/// Port for SSRF-safe, TLS-pinned, draft-guarded outbound HTTP egress.
abstract interface class EgressPort {
  /// Sends a signed or TLS-pinned outbound request via the egress gateway.
  Future<Result<EgressResponse>> sendSignedOrPinnedRequest(
    EgressRequest request,
  );
}
