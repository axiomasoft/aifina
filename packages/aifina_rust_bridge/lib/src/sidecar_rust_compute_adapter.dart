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
///   `queryArrowOlap`, `runWasmHook`, `renderTypstPdfA`) transmit framed binary bodies
///   (`application/vnd.aifina.frame`: `[u32_le meta_len][meta_jcs][raw_blob]`) up to `128 MiB`
///   without 2x hex-JSON inflation and without placing large templates/metadata in HTTP headers.
/// - [streamXlsxZip64] streams framed `application/vnd.aifina.xlsx-stream` batches incrementally
///   and yields raw ZIP64 `.xlsx` chunks as they arrive (never buffering the whole workbook in Dart
///   or Rust) with race-free early cancellation.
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
    // #6 / M12: transmit Typst template, virtual files, inputs_jcs, AND embedded XML in the
    // framed binary request body (`application/vnd.aifina.frame`) — NEVER in an HTTP header!
    final resp = await _postFramedBinary(
      '/v1/render/typst-pdfa',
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
    Future<HttpClientRequest>? pendingOpen;
    HttpClientRequest? activeReq;
    StreamSubscription<XlsxRowBatch>? rowsSub;
    StreamSubscription<List<int>>? respSub;
    Completer<void>? uploadDone;
    Completer<void>? respDone;
    Completer<void>? cleanupDone;
    var cancelled = false;
    var reqClosedNormally = false;
    var serverRespondedError = false;

    void abortRequestSafely(HttpClientRequest req) {
      unawaited(
        req.done.then(
          (HttpClientResponse resp) async {
            try {
              final s = resp.listen((_) {});
              await s.cancel();
            } catch (_) {}
          },
          onError: (Object _) {},
        ),
      );
      try {
        req.abort();
      } catch (_) {
        // Ignore already-closed request abort.
      }
    }

    Future<void> cleanup() {
      if (cleanupDone != null) {
        return cleanupDone!.future;
      }
      final done = Completer<void>();
      cleanupDone = done;
      cancelled = true;

      return () async {
        try {
          await rowsSub?.cancel();
          rowsSub = null;

          await respSub?.cancel();
          respSub = null;

          final req = activeReq;
          activeReq = null;
          if (req != null && !reqClosedNormally) {
            abortRequestSafely(req);
          }

          // #9: If consumer cancels while `postUrl` is still opening the socket, wait for
          // `pendingOpen` to settle and immediately abort that request so zero sockets or
          // upstream `rows` subscriptions leak!
          final opening = pendingOpen;
          if (opening != null) {
            try {
              final openedReq = await opening;
              if (!identical(openedReq, req)) {
                abortRequestSafely(openedReq);
              }
            } catch (_) {
              // Socket connect failed; nothing left to abort.
            }
          }

          final uDone = uploadDone;
          if (uDone != null && !uDone.isCompleted) {
            uDone.complete();
          }
          final rDone = respDone;
          if (rDone != null && !rDone.isCompleted) {
            rDone.complete();
          }
        } finally {
          if (!done.isCompleted) {
            done.complete();
          }
        }
      }();
    }

    controller = StreamController<Uint8List>(
      onListen: () {
        unawaited(() async {
          try {
            if (cancelled) {
              return;
            }
            final openFuture = _client.postUrl(
              _uriFor('/v1/render/xlsx-stream'),
            );
            pendingOpen = openFuture;
            final HttpClientRequest req;
            try {
              req = await openFuture;
            } finally {
              if (identical(pendingOpen, openFuture)) {
                pendingOpen = null;
              }
            }

            if (cancelled) {
              abortRequestSafely(req);
              return;
            }

            activeReq = req;
            req.contentLength = -1;
            req.headers.set(
              HttpHeaders.contentTypeHeader,
              'application/vnd.aifina.xlsx-stream',
            );
            _attachAuth(req);

            // Start listening for streamed ZIP64 response chunks concurrently with upload!
            final responseFuture = req.done.then((
              HttpClientResponse resp,
            ) async {
              if (cancelled || controller.isClosed) {
                try {
                  final s = resp.listen((_) {});
                  await s.cancel();
                } catch (_) {}
                return;
              }

              final statusHeader = resp.headers.value('x-aifina-status-code');
              final parsedStatus = statusHeader != null
                  ? int.tryParse(statusHeader) ??
                        (resp.statusCode == 200 ? 0 : 255)
                  : (resp.statusCode == 200 ? 0 : 255);

              if (resp.statusCode != 200 || parsedStatus != AifinaRsStatus.ok) {
                serverRespondedError = true;
                final errBody = await utf8.decodeStream(resp);
                final failure = _failureFromSidecar(
                  _SidecarResponse(
                    httpStatus: resp.statusCode,
                    aifinaStatus: parsedStatus,
                    body: errBody,
                  ),
                );
                await rowsSub?.cancel();
                rowsSub = null;
                final uDone = uploadDone;
                if (uDone != null && !uDone.isCompleted) {
                  uDone.complete();
                }
                if (!cancelled && !controller.isClosed) {
                  controller.addError(failure);
                  await controller.close();
                }
                return;
              }

              final localRespDone = Completer<void>();
              respDone = localRespDone;
              if (cancelled || controller.isClosed) {
                try {
                  final s = resp.listen((_) {});
                  await s.cancel();
                } catch (_) {}
                if (!localRespDone.isCompleted) {
                  localRespDone.complete();
                }
                return;
              }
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
                  if (!localRespDone.isCompleted) {
                    localRespDone.complete();
                  }
                },
                onDone: () {
                  if (!localRespDone.isCompleted) {
                    localRespDone.complete();
                  }
                },
                cancelOnError: true,
              );
              await localRespDone.future;
              if (!cancelled && !controller.isClosed) {
                await controller.close();
              }
            });
            // Prevent unhandled async error if `req` is aborted during early cancellation.
            unawaited(responseFuture.catchError((Object _) {}));

            // Buffer the small framed workbook spec prefix `[u32_le spec_len][spec_jcs]` until
            // the first row batch arrives (when we disable output buffering for true O(1)
            // streaming) or until `req.close()` for empty streams — preventing HTTP/1.1 early-422
            // EPIPE races when the server immediately rejects an invalid workbook spec.
            final specHeader = ByteData(4)
              ..setUint32(0, specBytes.length, Endian.little);
            req.add(specHeader.buffer.asUint8List());
            req.add(specBytes);

            if (cancelled || serverRespondedError) {
              if (!serverRespondedError) {
                activeReq = null;
                abortRequestSafely(req);
              }
              return;
            }

            // Stream each NDJSON batch incrementally directly to the socket without buffering.
            final localUploadDone = Completer<void>();
            uploadDone = localUploadDone;
            rowsSub = rows.listen(
              (XlsxRowBatch batch) {
                if (cancelled || serverRespondedError) {
                  return;
                }
                rowsSub?.pause();
                unawaited(() async {
                  try {
                    if (cancelled || serverRespondedError) {
                      return;
                    }
                    req.add(batch.ndjsonBytes);
                    await req.flush();
                    if (!cancelled && !serverRespondedError) {
                      rowsSub?.resume();
                    }
                  } catch (err, st) {
                    if (!cancelled &&
                        !serverRespondedError &&
                        !localUploadDone.isCompleted) {
                      localUploadDone.completeError(err, st);
                    }
                  }
                }());
              },
              onError: (Object err, StackTrace st) {
                if (!localUploadDone.isCompleted) {
                  localUploadDone.completeError(err, st);
                }
              },
              onDone: () {
                if (!localUploadDone.isCompleted) {
                  localUploadDone.complete();
                }
              },
              cancelOnError: true,
            );

            try {
              await localUploadDone.future;
            } catch (err) {
              // If the server already sent an HTTP error (e.g. 422 on invalid spec) and closed
              // the socket, let `responseFuture` deliver that structured `Failure` instead of
              // a raw Broken-pipe `SocketException`.
              if (err is SocketException || err is HttpException) {
                await responseFuture;
                if (serverRespondedError || cancelled || controller.isClosed) {
                  return;
                }
              }
              rethrow;
            }
            if (cancelled || serverRespondedError) {
              return;
            }
            reqClosedNormally = true;
            try {
              await req.close();
            } catch (err) {
              if (err is SocketException || err is HttpException) {
                await responseFuture;
                if (serverRespondedError || cancelled || controller.isClosed) {
                  return;
                }
              }
              rethrow;
            }
            await responseFuture;
          } catch (err, st) {
            if (!cancelled) {
              await cleanup();
              if (!controller.isClosed) {
                controller.addError(err, st);
                await controller.close();
              }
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
    final resp = await _postFramedBinary(
      '/v1/xml/parse-calamine',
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
    final resp = await _postFramedBinary(
      '/v1/xml/validate-xsd',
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
    final resp = await _postFramedBinary(
      '/v1/xml/unpack-1c',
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
    final resp = await _postFramedBinary(
      '/v1/wasm/run-hook',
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
    final resp = await _postFramedBinary(
      '/v1/olap/query-arrow',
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

  /// Sends a binary framed request (`application/vnd.aifina.frame`: `[u32_le meta_len][meta_jcs][blob]`)
  /// carrying both JCS metadata and raw binary payload in the HTTP request body so large templates,
  /// virtual files, XSD catalogs, and OLAP plans NEVER hit HTTP header-size limits (`#6`, `M12`).
  Future<_SidecarResponse> _postFramedBinary(
    String path, {
    required Uint8List metaJcsBytes,
    required Uint8List bodyBytes,
  }) async {
    final req = await _client.postUrl(_uriFor(path));
    req.headers.set(
      HttpHeaders.contentTypeHeader,
      'application/vnd.aifina.frame',
    );
    _attachAuth(req);
    final frameHeader = ByteData(4)
      ..setUint32(0, metaJcsBytes.length, Endian.little);
    req.contentLength = 4 + metaJcsBytes.length + bodyBytes.length;
    req.add(frameHeader.buffer.asUint8List());
    if (metaJcsBytes.isNotEmpty) {
      req.add(metaJcsBytes);
    }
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
