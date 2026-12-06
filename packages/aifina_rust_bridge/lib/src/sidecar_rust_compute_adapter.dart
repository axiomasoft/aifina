import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:aifina_rust_bridge/src/rust_compute_config.dart';
import 'package:axioma_contracts/axioma_contracts.dart';

/// Transport configuration for connecting to `aifina-sidecar`.
sealed class SidecarTransport {
  const SidecarTransport();

  /// Linux / macOS Unix domain socket transport (default `/run/aifina/sidecar.sock`).
  const factory SidecarTransport.unixDomainSocket(String socketPath) =
      UnixDomainSocketTransport;

  /// Loopback TCP transport (e.g. `127.0.0.1:8088`, with mandatory Bearer token for Windows On-Prem).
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

/// Loopback TCP transport with Bearer token authentication.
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

  /// Bearer token sent in `Authorization: Bearer <token>`.
  final String? bearerToken;
}

/// Cloud & On-Prem HTTP/UDS adapter implementing [RustComputePort] over `aifina-sidecar` (`Axum 0.8`).
///
/// Guarantees (`ADR-002`, `M8`, `M9`, `M10`, `M11`, `M12`, `M16`):
/// - All external JSON envelopes use strictly `Rfc8785Jcs`.
/// - Binary operations (`unpack1cContainer`, `parseCalamineSheet`, `validateXmlXsd`,
///   `queryArrowOlap`, `runWasmHook`, `renderTypstPdfA`) transmit raw binary bodies
///   (`application/octet-stream` / `application/vnd.apache.arrow.stream`) up to `128 MiB`
///   without 2x hex-JSON inflation.
/// - [streamXlsxZip64] streams `application/x-ndjson` batches incrementally and yields raw
///   ZIP64 `.xlsx` chunks as they arrive (never buffering the whole workbook in Dart or Rust).
/// - Maps `x-aifina-status-code` and RFC 9457 responses through the exact same
///   [mapAifinaStatusToFailure] taxonomy as `FfiRustComputeAdapter`.
final class SidecarRustComputeAdapter implements RustComputePort {
  /// Creates a sidecar adapter over [transport] with optional [config].
  SidecarRustComputeAdapter({
    required this.transport,
    this.config = const RustComputeAdapterConfig(),
  }) : _client = _buildHttpClient(transport);

  /// Configured transport (UDS or authenticated loopback TCP).
  final SidecarTransport transport;

  /// Adapter configuration (`.atcp` RAM templates, XSD catalogs, and GOST trust roots).
  final RustComputeAdapterConfig config;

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

  /// Triggers the sidecar's atomic WASM `KillSwitch` (`POST /v1/wasm/kill-switch`, `M3`).
  Future<void> triggerWasmKillSwitch() async {
    final resp = await _postCanonicalJson(
      '/v1/wasm/kill-switch',
      const <String, Object?>{'action': 'trigger'},
    );
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      throw _failureFromSidecar(resp);
    }
  }

  /// Resets the sidecar's atomic WASM `KillSwitch` (`POST /v1/wasm/kill-switch`, `M3`).
  Future<void> resetWasmKillSwitch() async {
    final resp = await _postCanonicalJson(
      '/v1/wasm/kill-switch',
      const <String, Object?>{'action': 'reset'},
    );
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      throw _failureFromSidecar(resp);
    }
  }

  @override
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  ) async {
    final bundle = buildTypstBundlePayload(request, config);
    final meta = <String, Object?>{
      ...bundle,
      'inputs_jcs': request.payloadJcs,
      'pdfa_profile': request.hybridPdfA3u ? 3 : 2,
    };
    final resp = await _postRawBinary(
      '/v1/render/typst-pdfa',
      contentType: 'application/octet-stream',
      metaJcsBytes: encodeCanonicalJcsUtf8(meta),
      bodyBytes: request.embeddedXmlBytes ?? Uint8List(0),
    );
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
  ) {
    final specBytes = encodeCanonicalJcsUtf8(<String, Object?>{
      'headers': spec.headers,
      'sheet_name': spec.sheetName,
      'with_subtotal_row': spec.withSubtotalRow,
    });

    late final StreamController<Uint8List> controller;
    HttpClientRequest? activeReq;
    StreamSubscription<XlsxRowBatch>? rowsSub;
    StreamSubscription<List<int>>? respSub;
    var cancelled = false;

    Future<void> cleanup() async {
      cancelled = true;
      await rowsSub?.cancel();
      rowsSub = null;
      await respSub?.cancel();
      respSub = null;
      try {
        activeReq?.abort();
      } catch (_) {
        // Ignore already-closed request abort.
      }
      activeReq = null;
    }

    controller = StreamController<Uint8List>(
      onListen: () {
        unawaited(() async {
          try {
            final req = await _client.postUrl(_uriFor('/v1/render/xlsx-stream'));
            activeReq = req;
            req.bufferOutput = false;
            req.contentLength = -1;
            req.headers.set(
              HttpHeaders.contentTypeHeader,
              'application/x-ndjson',
            );
            req.headers.set('x-aifina-meta-jcs-b64', base64Encode(specBytes));
            _attachAuth(req);

            // Start listening for streamed ZIP64 response chunks concurrently with upload!
            final responseFuture = req.done.then((HttpClientResponse resp) async {
              final statusHeader = resp.headers.value('x-aifina-status-code');
              final parsedStatus = statusHeader != null
                  ? int.tryParse(statusHeader) ??
                        (resp.statusCode == 200 ? 0 : 255)
                  : (resp.statusCode == 200 ? 0 : 255);

              if (resp.statusCode != 200 || parsedStatus != AifinaRsStatus.ok) {
                final errBody = await utf8.decodeStream(resp);
                final failure = _failureFromSidecar(
                  _SidecarResponse(
                    httpStatus: resp.statusCode,
                    aifinaStatus: parsedStatus,
                    body: errBody,
                  ),
                );
                if (!controller.isClosed) {
                  controller.addError(failure);
                  await controller.close();
                }
                return;
              }

              final respDone = Completer<void>();
              respSub = resp.listen(
                (List<int> chunk) {
                  if (cancelled || controller.isClosed) {
                    return;
                  }
                  if (chunk.isNotEmpty) {
                    controller.add(Uint8List.fromList(chunk));
                  }
                },
                onError: (Object err, StackTrace st) {
                  if (!cancelled && !controller.isClosed) {
                    controller.addError(err, st);
                  }
                  if (!respDone.isCompleted) {
                    respDone.complete();
                  }
                },
                onDone: () {
                  if (!respDone.isCompleted) {
                    respDone.complete();
                  }
                },
                cancelOnError: true,
              );
              await respDone.future;
              if (!controller.isClosed) {
                await controller.close();
              }
            });

            // Stream each NDJSON batch incrementally directly to the socket without buffering.
            final uploadDone = Completer<void>();
            rowsSub = rows.listen(
              (XlsxRowBatch batch) {
                if (cancelled) {
                  return;
                }
                rowsSub?.pause();
                unawaited(() async {
                  try {
                    req.add(batch.ndjsonBytes);
                    await req.flush();
                    if (!cancelled) {
                      rowsSub?.resume();
                    }
                  } catch (err, st) {
                    if (!uploadDone.isCompleted) {
                      uploadDone.completeError(err, st);
                    }
                  }
                }());
              },
              onError: (Object err, StackTrace st) {
                if (!uploadDone.isCompleted) {
                  uploadDone.completeError(err, st);
                }
              },
              onDone: () {
                if (!uploadDone.isCompleted) {
                  uploadDone.complete();
                }
              },
              cancelOnError: true,
            );

            await uploadDone.future;
            if (!cancelled) {
              await req.close();
              await responseFuture;
            }
          } catch (err, st) {
            if (!cancelled && !controller.isClosed) {
              controller.addError(err, st);
              await controller.close();
            }
          }
        }());
      },
      onCancel: () => cleanup(),
    );

    return controller.stream;
  }

  /// Parses an `.xlsx`/`.xls`/`.ods` workbook into NDJSON rows via `POST /v1/xml/parse-calamine`.
  Future<Result<String>> parseCalamineSheet(
    Uint8List workbookBytes, {
    String parseOptionsJcs = '',
  }) async {
    final optsMeta = parseOptionsJcs.trim().isEmpty
        ? Uint8List(0)
        : encodeCanonicalJcsUtf8(_decodeJsonObject(parseOptionsJcs));
    final resp = await _postRawBinary(
      '/v1/xml/parse-calamine',
      contentType: 'application/octet-stream',
      metaJcsBytes: optsMeta,
      bodyBytes: workbookBytes,
    );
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
    final envelopeBytes = buildXmlXsdValidationEnvelope(request, config);
    final resp = await _postRawBinary(
      '/v1/xml/validate-xsd',
      contentType: 'application/octet-stream',
      metaJcsBytes: envelopeBytes,
      bodyBytes: request.xmlBytes,
    );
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
    final metaBytes = encodeCanonicalJcsUtf8(<String, Object?>{
      'format': formatKey,
      'max_expansion_ratio': request.maxExpansionRatio,
    });
    final resp = await _postRawBinary(
      '/v1/xml/unpack-1c',
      contentType: 'application/octet-stream',
      metaJcsBytes: metaBytes,
      bodyBytes: request.containerBytes,
    );
    if (resp.aifinaStatus != AifinaRsStatus.ok) {
      throw _failureFromSidecar(resp);
    }
    final map = _decodeJsonObject(resp.body);
    yield Unpacked1cRecordBatch(
      batchIndex: 0,
      recordsJcs: (map['records_jcs'] as String?) ?? '[]',
      recordCount: (map['record_count'] as int?) ?? 0,
      detectedEncoding: (map['detected_encoding'] as String?) ?? 'utf-8',
    );
  }

  @override
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(
    CadesEnhanceRequest request,
  ) async {
    final targetProfile = request.upgradeToCadesA ? 2 : 1;
    final resolved = resolveCadesEnhanceInputs(request, config.cryptoConfig);

    final resp = await _postCanonicalJson(
      '/v1/crypto/cades-enhance',
      <String, Object?>{
        'cades_bes_der_hex': encodeHex(request.detachedCadesBesBytes),
        'content_bytes_hex': encodeHex(resolved.contentBytes),
        'target_profile': targetProfile,
        'tsp_ocsp_bundle': resolved.bundleObj,
      },
    );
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
    final payloadMap = resolveMchdValidationPayload(
      request,
      config.cryptoConfig,
    );
    final resp = await _postCanonicalJson(
      '/v1/crypto/mchd-validate',
      <String, Object?>{
        ...payloadMap,
        'mchd_xml_bytes_hex': encodeHex(request.mchdXmlBytes),
      },
    );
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
        mchdGuid:
            (map['guid_36'] as String?) ?? (map['mchd_guid'] as String?) ?? '',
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
    final maxMemMib =
        (invocation.memoryLimitBytes + (1024 * 1024 - 1)) ~/ (1024 * 1024);
    final metaBytes = encodeCanonicalJcsUtf8(<String, Object?>{
      'entrypoint_name': invocation.hookFunctionName,
      'input_jcs': invocation.prefetchSnapshotJcs,
      'max_fuel': invocation.fuelLimit,
      'max_memory_mib': maxMemMib,
      'timeout_ms': invocation.timeoutMillis,
    });
    final resp = await _postRawBinary(
      '/v1/wasm/run-hook',
      contentType: 'application/octet-stream',
      metaJcsBytes: metaBytes,
      bodyBytes: invocation.wasmModuleBytes,
    );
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
    final resp = await _postRawBinary(
      '/v1/olap/query-arrow',
      contentType: 'application/vnd.apache.arrow.stream',
      metaJcsBytes: Uint8List.fromList(utf8.encode(request.compiledPlanJcs)),
      bodyBytes: request.arrowInputStreamBytes,
    );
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

  Future<_SidecarResponse> _postCanonicalJson(
    String path,
    Map<String, Object?> payload,
  ) async {
    final req = await _client.postUrl(_uriFor(path));
    req.headers.contentType = ContentType.json;
    _attachAuth(req);
    final encoded = encodeCanonicalJcsUtf8(payload);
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

  Future<_SidecarResponse> _postRawBinary(
    String path, {
    required String contentType,
    required Uint8List metaJcsBytes,
    required Uint8List bodyBytes,
  }) async {
    final req = await _client.postUrl(_uriFor(path));
    req.headers.set(HttpHeaders.contentTypeHeader, contentType);
    if (metaJcsBytes.isNotEmpty) {
      req.headers.set('x-aifina-meta-jcs-b64', base64Encode(metaJcsBytes));
    }
    _attachAuth(req);
    req.contentLength = bodyBytes.length;
    if (bodyBytes.isNotEmpty) {
      req.add(bodyBytes);
    }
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
      client.connectionFactory = (Uri uri, String? proxyHost, int? proxyPort) {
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
  var message = 'aifina-sidecar failed with status ${resp.aifinaStatus}';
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
