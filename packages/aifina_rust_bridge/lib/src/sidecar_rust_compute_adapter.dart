import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:axioma_contracts/axioma_contracts.dart';

/// Transport configuration for connecting to `aifina-sidecar`.
sealed class SidecarTransport {
  const SidecarTransport();

  /// Linux / macOS Unix domain socket transport (default `/run/aifina/sidecar.sock`).
  const factory SidecarTransport.unixDomainSocket(String socketPath) =
      UnixDomainSocketTransport;

  /// Loopback TCP transport (e.g. `127.0.0.1:8088`, with optional Bearer token for Windows On-Prem).
  const factory SidecarTransport.tcp({
    required String host,
    required int port,
    String? bearerToken,
  }) = LoopbackTcpTransport;
}

/// Unix domain socket transport (`ADR-002`).
final class UnixDomainSocketTransport extends SidecarTransport {
  /// Creates a UDS transport targeting [socketPath].
  const UnixDomainSocketTransport(this.socketPath);

  /// Filesystem path to the sidecar Unix domain socket.
  final String socketPath;
}

/// Loopback TCP transport with optional Bearer token authentication.
final class LoopbackTcpTransport extends SidecarTransport {
  /// Creates a loopback TCP transport targeting `http://[host]:[port]`.
  const LoopbackTcpTransport({
    required this.host,
    required this.port,
    this.bearerToken,
  });

  /// Loopback IP / hostname (typically `127.0.0.1`).
  final String host;

  /// Bound TCP port.
  final int port;

  /// Optional Bearer token sent in `Authorization: Bearer <token>`.
  final String? bearerToken;
}

/// Cloud & On-Prem HTTP/UDS adapter implementing [RustComputePort] over `aifina-sidecar` (`Axum 0.8`).
///
/// Maps `x-aifina-status-code` and RFC 9457 responses through the exact same
/// [mapAifinaStatusToFailure] taxonomy as `FfiRustComputeAdapter`.
final class SidecarRustComputeAdapter implements RustComputePort {
  /// Creates a sidecar adapter over [transport].
  SidecarRustComputeAdapter({required this.transport})
    : _client = _buildHttpClient(transport);

  /// Configured transport (UDS or authenticated loopback TCP).
  final SidecarTransport transport;
  final HttpClient _client;

  /// Closes underlying HTTP sockets.
  void close({bool force = false}) {
    _client.close(force: force);
  }

  /// Queries `GET /readyz` returning the parsed `StartupPreflight` + 3-OS Sandbox Matrix JSON.
  Future<Map<String, Object?>> checkReadyz() async {
    final resp = await _sendGet('/readyz');
    return _decodeJsonObject(resp.body);
  }

  @override
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  ) async {
    final payload = <String, Object?>{
      'doc_id': 'doc-${request.templateId}',
      'revision': 1,
      'template_id': request.templateId,
      'inputs_jcs': request.payloadJcs,
      'pdfa_profile': request.hybridPdfA3u ? 3 : 2,
      if (request.embeddedXmlBytes != null)
        'embedded_xml_hex': encodeHex(request.embeddedXmlBytes!),
    };
    final resp = await _postJson('/v1/render/typst-pdfa', payload);
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    return Result.ok(
      RenderedPdfArtifact(
        pdfBytes: decodeHex((map['pdf_bytes_hex'] as String?) ?? ''),
        sha256Hex: (map['sha256_hex'] as String?) ?? '',
        pageCount: (map['page_count'] as int?) ?? 1,
        elapsedMicros: (map['elapsed_micros'] as int?) ?? 0,
      ),
    );
  }

  @override
  Stream<Uint8List> streamXlsxZip64(
    XlsxStreamSpec spec,
    Stream<XlsxRowBatch> rows,
  ) async* {
    final batches = <String>[];
    await for (final batch in rows) {
      batches.add(utf8.decode(batch.ndjsonBytes));
    }
    final payload = <String, Object?>{
      'spec': <String, Object?>{
        'sheet_name': spec.sheetName,
        'headers': spec.headers,
        'with_subtotal_row': spec.withSubtotalRow,
      },
      'batches_ndjson': batches,
    };
    final resp = await _postJson('/v1/render/xlsx-stream', payload);
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      throw _failureFromSidecar(resp);
    }
    final map = _decodeJsonObject(resp.body);
    final bytes = decodeHex((map['xlsx_bytes_hex'] as String?) ?? '');
    yield bytes;
  }

  /// Parses an `.xlsx`/`.xls`/`.ods` workbook into NDJSON rows via `POST /v1/xml/parse-calamine`.
  Future<Result<String>> parseCalamineSheet(
    Uint8List workbookBytes, {
    String parseOptionsJcs = '',
  }) async {
    final opts = parseOptionsJcs.trim().isEmpty
        ? const <String, Object?>{}
        : _decodeJsonObject(parseOptionsJcs);
    final resp = await _postJson('/v1/xml/parse-calamine', <String, Object?>{
      'workbook_bytes_hex': encodeHex(workbookBytes),
      if (opts.isNotEmpty) 'options': opts,
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    return Result.ok((map['rows_ndjson'] as String?) ?? '');
  }

  @override
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(
    XmlXsdValidationRequest request,
  ) async {
    final packHex = request.xsdSchemaId.trim().startsWith('{')
        ? encodeHex(Uint8List.fromList(utf8.encode(request.xsdSchemaId)))
        : '';
    final resp = await _postJson('/v1/xml/validate-xsd', <String, Object?>{
      'xml_bytes_hex': encodeHex(request.xmlBytes),
      'xsd_catalog_pack_hex': packHex,
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    final rawViolations =
        (map['violations'] as List<Object?>?) ?? const <Object?>[];
    final diagnostics = <XmlXsdDiagnostic>[];
    for (final item in rawViolations) {
      if (item is Map<String, Object?>) {
        diagnostics.add(
          XmlXsdDiagnostic(
            line: (item['line'] as int?) ?? 1,
            column: (item['column'] as int?) ?? 1,
            xpath: (item['xpath'] as String?) ?? '',
            message: (item['message'] as String?) ?? '',
          ),
        );
      }
    }
    return Result.ok(
      XmlXsdValidationReport(
        valid: (map['valid'] as bool?) ?? true,
        detectedEncoding: (map['detected_encoding'] as String?) ?? 'utf-8',
        diagnostics: diagnostics,
      ),
    );
  }

  @override
  Stream<Unpacked1cRecordBatch> unpack1cContainer(
    Unpack1cRequest request,
  ) async* {
    final formatKey = switch (request.format) {
      Unpack1cFormat.afmig => 'afmig',
      Unpack1cFormat.enterpriseDataXml => 'enterprise_data_xml',
      Unpack1cFormat.clientBankExchange103 => 'client_bank_exchange_103',
      Unpack1cFormat.xlsxCalamine => 'xlsx_calamine',
    };
    final resp = await _postJson('/v1/xml/unpack-1c', <String, Object?>{
      'format': formatKey,
      'container_bytes_hex': encodeHex(request.containerBytes),
      'max_expansion_ratio': request.maxExpansionRatio,
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      throw _failureFromSidecar(resp);
    }
    final map = _decodeJsonObject(resp.body);
    yield Unpacked1cRecordBatch(
      batchIndex: 0,
      recordsJcs: (map['records_jcs'] as String?) ?? '{}',
      recordCount: (map['record_count'] as int?) ?? 0,
      detectedEncoding: (map['detected_encoding'] as String?) ?? 'utf-8',
    );
  }

  @override
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(
    CadesEnhanceRequest request,
  ) async {
    final targetProfile = request.upgradeToCadesA ? 2 : 1;
    String contentHex;
    Map<String, Object?> bundleObj;
    final tspText = utf8
        .decode(request.tspResponseBytes, allowMalformed: true)
        .trim();
    if (tspText.startsWith('{')) {
      final parsed = _decodeJsonObject(tspText);
      contentHex = (parsed['content_bytes_hex'] as String?) ?? '';
      bundleObj =
          (parsed['tsp_ocsp_bundle'] as Map<String, Object?>?) ?? parsed;
    } else {
      contentHex = '';
      bundleObj = <String, Object?>{
        'signature_tsp_der_hex': encodeHex(request.tspResponseBytes),
        'ocsp_response_der_hex': encodeHex(request.ocspOrCrlBytes),
        'chain_certs_der_hex': const <String>[],
        'trusted_roots_der_hex': const <String>[],
        'esc_tsp_der_hex': '',
      };
    }

    final resp = await _postJson('/v1/crypto/cades-enhance', <String, Object?>{
      'content_bytes_hex': contentHex,
      'cades_bes_der_hex': encodeHex(request.detachedCadesBesBytes),
      'tsp_ocsp_bundle': bundleObj,
      'target_profile': targetProfile,
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    final audit = (map['audit'] as Map<String, Object?>?) ?? const {};
    return Result.ok(
      EnhancedCadesContainer(
        enhancedCmsBytes: decodeHex(
          (map['enhanced_cades_der_hex'] as String?) ?? '',
        ),
        profile: targetProfile == 2 ? 'CAdES-A' : 'CAdES-X-Long-Type-1',
        tspTimestampEpochSeconds: (audit['t_sig_unix'] as int?) ?? 0,
      ),
    );
  }

  @override
  Future<Result<MchdCryptoVerdict>> validateMchd003(
    MchdValidationRequest request,
  ) async {
    final tSigIso = formatEpochSecondsUtcIso(request.signingTimeEpochSeconds);
    final revokedIso = request.revokedEffectiveAtEpochSeconds != null
        ? formatEpochSecondsUtcIso(request.revokedEffectiveAtEpochSeconds!)
        : null;
    final resp = await _postJson('/v1/crypto/mchd-validate', <String, Object?>{
      'mchd_xml_bytes_hex': encodeHex(request.mchdXmlBytes),
      'mchd_detached_sig_der_hex': encodeHex(request.signatureBytes),
      'trusted_roots_der_hex': const <String>[],
      'signer_inn_fl': '',
      'signer_snils': '',
      't_precheck_utc_iso': tSigIso,
      't_tsp_utc_iso': tSigIso,
      'required_authority_code': '03',
      'cprr_evidence': <String, Object?>{
        'status': revokedIso == null ? 'ACTIVE' : 'REVOKED',
        if (revokedIso != null) 'revoked_effective_at_utc_iso': revokedIso,
      },
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    final rawVerdict = (map['verdict'] as String?) ?? 'REJECT';
    final status = switch (rawVerdict) {
      'VALID' => MchdVerdictStatus.valid,
      'HOLD' => MchdVerdictStatus.intervalAmbiguous,
      _ => MchdVerdictStatus.invalid,
    };
    return Result.ok(
      MchdCryptoVerdict(
        status: status,
        mchdGuid: (map['mchd_guid'] as String?) ?? '',
        validFromEpochSeconds: (map['valid_from_unix'] as int?) ?? 0,
        validToEpochSeconds: (map['valid_to_unix'] as int?) ?? 0,
        reasonCode: (map['reason_code'] as String?) ?? rawVerdict,
      ),
    );
  }

  @override
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(
    StorageSafetyCheckRequest request,
  ) async {
    return Result.err(
      InfraFailure(
        message:
            'checkStorageSafety is local-FFI only (ADR-005); not applicable in Cloud Sidecar',
        retryable: false,
        details: const <String, Object?>{'status_code': 13},
      ),
    );
  }

  @override
  Future<Result<WasmHookOutput>> runWasmHook(
    WasmHookInvocation invocation,
  ) async {
    final maxMemMib = (invocation.memoryLimitBytes + (1024 * 1024 - 1)) ~/
        (1024 * 1024);
    final resp = await _postJson('/v1/wasm/run-hook', <String, Object?>{
      'wasm_bytes_hex': encodeHex(invocation.wasmModuleBytes),
      'entrypoint_name': invocation.hookFunctionName,
      'input_jcs': invocation.prefetchSnapshotJcs,
      'max_fuel': invocation.fuelLimit,
      'max_memory_mib': maxMemMib,
      'timeout_ms': invocation.timeoutMillis,
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    return Result.ok(
      WasmHookOutput(
        resultJcs: (map['result_jcs'] as String?) ?? '{}',
        fuelConsumed: (map['fuel_consumed'] as int?) ?? 0,
        elapsedMicros: (map['elapsed_micros'] as int?) ?? 0,
      ),
    );
  }

  @override
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(
    ArrowOlapQueryRequest request,
  ) async {
    final sw = Stopwatch()..start();
    final resp = await _postJson('/v1/olap/query-arrow', <String, Object?>{
      'plan_jcs': request.compiledPlanJcs,
      'arrow_ipc_bytes_hex': encodeHex(request.arrowInputStreamBytes),
    });
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      return Result.err(_failureFromSidecar(resp));
    }
    final map = _decodeJsonObject(resp.body);
    return Result.ok(
      ArrowIpcBatchResult(
        arrowIpcStreamBytes: decodeHex(
          (map['output_arrow_ipc_hex'] as String?) ?? '',
        ),
        rowCount: (map['row_count'] as int?) ?? 0,
        elapsedMicros: sw.elapsedMicroseconds,
      ),
    );
  }

  Uri _uriFor(String path) => switch (transport) {
    UnixDomainSocketTransport() => Uri.http('localhost', path),
    LoopbackTcpTransport(:final host, :final port) => Uri.http(
      '$host:$port',
      path,
    ),
  };

  void _attachAuth(HttpClientRequest req) {
    if (transport case LoopbackTcpTransport(:final bearerToken?)) {
      req.headers.set(HttpHeaders.authorizationHeader, 'Bearer $bearerToken');
    }
  }

  Future<_SidecarResponse> _sendGet(String path) async {
    final req = await _client.getUrl(_uriFor(path));
    _attachAuth(req);
    final resp = await req.close();
    final body = await utf8.decodeStream(resp);
    final statusHeader = resp.headers.value('x-aifina-status-code');
    final parsedStatus = statusHeader != null
        ? int.tryParse(statusHeader) ?? (resp.statusCode == 200 ? 0 : 255)
        : (resp.statusCode == 200 ? 0 : 255);
    return _SidecarResponse(
      httpStatus: resp.statusCode,
      aifinaStatus: parsedStatus,
      body: body,
    );
  }

  Future<_SidecarResponse> _postJson(
    String path,
    Map<String, Object?> payload,
  ) async {
    final req = await _client.postUrl(_uriFor(path));
    req.headers.contentType = ContentType.json;
    _attachAuth(req);
    final encoded = utf8.encode(jsonEncode(payload));
    req.contentLength = encoded.length;
    req.add(encoded);
    final resp = await req.close();
    final body = await utf8.decodeStream(resp);
    final statusHeader = resp.headers.value('x-aifina-status-code');
    final parsedStatus = statusHeader != null
        ? int.tryParse(statusHeader) ?? (resp.statusCode == 200 ? 0 : 255)
        : (resp.statusCode == 200 ? 0 : 255);
    return _SidecarResponse(
      httpStatus: resp.statusCode,
      aifinaStatus: parsedStatus,
      body: body,
    );
  }

  static HttpClient _buildHttpClient(SidecarTransport transport) {
    final client = HttpClient();
    if (transport case UnixDomainSocketTransport(:final socketPath)) {
      client.connectionFactory =
          (Uri uri, String? proxyHost, int? proxyPort) {
            final address = InternetAddress(
              socketPath,
              type: InternetAddressType.unix,
            );
            return Socket.startConnect(address, 0);
          };
    }
    return client;
  }
}

final class _SidecarResponse {
  const _SidecarResponse({
    required this.httpStatus,
    required this.aifinaStatus,
    required this.body,
  });

  final int httpStatus;
  final int aifinaStatus;
  final String body;
}

Map<String, Object?> _decodeJsonObject(String raw) {
  if (raw.trim().isEmpty) {
    return const <String, Object?>{};
  }
  final decoded = jsonDecode(raw);
  if (decoded is Map<String, Object?>) {
    return decoded;
  }
  return const <String, Object?>{};
}

Failure _failureFromSidecar(_SidecarResponse resp) {
  String message = 'aifina-sidecar failed with status ${resp.aifinaStatus}';
  String? timeoutOutcome;
  try {
    final map = _decodeJsonObject(resp.body);
    final err = (map['detail'] as String?) ?? (map['error'] as String?);
    if (err != null && err.isNotEmpty) {
      message = err;
    }
    timeoutOutcome = map['timeout_outcome'] as String?;
  } on FormatException {
    // Keep fallback message.
  }
  return mapAifinaStatusToFailure(
    resp.aifinaStatus,
    message,
    timeoutOutcome: timeoutOutcome,
  );
}
