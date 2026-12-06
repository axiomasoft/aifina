import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:ffi/ffi.dart';

/// Native Assets C11 FFI implementation of [RustComputePort].
///
/// Architectural guarantees (`ADR-002`, `P1.4 §3.5`):
/// - Every synchronous C11 FFI invocation runs exclusively inside background worker `Isolate`s
///   (never blocking the caller / UI isolate).
/// - Every Rust-allocated [AifinaRsBuffer] is released via `aifina_rs_free_buffer` in `finally`.
/// - [streamXlsxZip64] uses the session-based `AifinaRsXlsxWriter` (`begin / push_batch / finish /
///   abort`) with a [NativeFinalizer] bound to `aifina_rs_xlsx_abort` for leak-free cancellation.
final class FfiRustComputeAdapter implements RustComputePort {
  /// Creates an FFI-backed [RustComputePort] adapter.
  const FfiRustComputeAdapter({this.onXlsxAbort});

  /// Optional diagnostic callback invoked whenever a streaming XLSX session triggers `aifina_rs_xlsx_abort`.
  final void Function()? onXlsxAbort;

  @override
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  ) {
    final templateId = request.templateId;
    final payloadJcs = request.payloadJcs;
    final embeddedXml = request.embeddedXmlBytes;
    final profile = request.hybridPdfA3u ? 3 : 2;

    return Isolate.run(() {
      final bundleJson = jsonEncode(<String, Object?>{
        'doc_id': 'doc-$templateId',
        'revision': 1,
        'template_id': templateId,
      });
      final bundleBytes = Uint8List.fromList(utf8.encode(bundleJson));
      final inputsBytes = Uint8List.fromList(utf8.encode(payloadJcs));
      final xmlBytes = embeddedXml ?? Uint8List(0);

      final arena = Arena();
      try {
        final tplSlice = allocSlice(arena, bundleBytes);
        final inSlice = allocSlice(arena, inputsBytes);
        final xmlSlice = allocSlice(arena, xmlBytes);
        final outPdf = arena<AifinaRsBuffer>();
        final outDiag = arena<AifinaRsBuffer>();
        outPdf.ref.ptr = nullptr;
        outDiag.ref.ptr = nullptr;

        try {
          final rc = aifinaRsRenderTypstPdfa(
            tplSlice.ref,
            inSlice.ref,
            xmlSlice.ref,
            profile,
            outPdf,
            outDiag,
          );
          final diagBytes = copyAifinaBufferBytes(outDiag.ref);
          final pdfBytes = copyAifinaBufferBytes(outPdf.ref);

          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, diagBytes));
          }
          final diag = _decodeJsonMap(diagBytes);
          return Result.ok(
            RenderedPdfArtifact(
              pdfBytes: pdfBytes,
              sha256Hex: (diag['sha256_hex'] as String?) ?? '',
              pageCount: (diag['page_count'] as int?) ?? 1,
              elapsedMicros: (diag['elapsed_micros'] as int?) ?? 0,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outPdf.ref);
          aifinaRsFreeBuffer(outDiag.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Stream<Uint8List> streamXlsxZip64(
    XlsxStreamSpec spec,
    Stream<XlsxRowBatch> rows,
  ) {
    final specJson = jsonEncode(<String, Object?>{
      'sheet_name': spec.sheetName,
      'headers': spec.headers,
      'with_subtotal_row': spec.withSubtotalRow,
    });
    final abortCallback = onXlsxAbort;

    late final StreamController<Uint8List> controller;
    StreamSubscription<XlsxRowBatch>? rowsSub;
    Isolate? workerIsolate;
    ReceivePort? mainPort;
    SendPort? workerCmdPort;
    var finishedOrAborted = false;
    final workerReady = Completer<SendPort>();
    Completer<void>? ackCompleter;

    Future<void> abortSession() async {
      if (finishedOrAborted) {
        return;
      }
      finishedOrAborted = true;
      await rowsSub?.cancel();
      rowsSub = null;
      if (workerCmdPort != null) {
        final done = Completer<void>();
        ackCompleter = done;
        workerCmdPort!.send(<String, Object?>{'cmd': 'abort'});
        try {
          await done.future.timeout(const Duration(seconds: 5));
        } on TimeoutException {
          workerIsolate?.kill(priority: Isolate.immediate);
        }
      }
      mainPort?.close();
      mainPort = null;
      workerIsolate = null;
      abortCallback?.call();
    }

    controller = StreamController<Uint8List>(
      onListen: () {
        unawaited(() async {
          try {
            mainPort = ReceivePort();
            mainPort!.listen((Object? msg) {
              if (msg is SendPort) {
                if (!workerReady.isCompleted) {
                  workerReady.complete(msg);
                }
                return;
              }
              if (msg is Map<Object?, Object?>) {
                final type = msg['type'] as String?;
                if (type == 'chunk') {
                  final ttd = msg['data'] as TransferableTypedData?;
                  if (ttd != null) {
                    final bytes = ttd.materialize().asUint8List();
                    if (bytes.isNotEmpty && !controller.isClosed) {
                      controller.add(bytes);
                    }
                  }
                  ackCompleter?.complete();
                  ackCompleter = null;
                } else if (type == 'finished') {
                  final ttd = msg['data'] as TransferableTypedData?;
                  if (ttd != null) {
                    final bytes = ttd.materialize().asUint8List();
                    if (bytes.isNotEmpty && !controller.isClosed) {
                      controller.add(bytes);
                    }
                  }
                  finishedOrAborted = true;
                  ackCompleter?.complete();
                  ackCompleter = null;
                  mainPort?.close();
                  if (!controller.isClosed) {
                    unawaited(controller.close());
                  }
                } else if (type == 'aborted') {
                  ackCompleter?.complete();
                  ackCompleter = null;
                } else if (type == 'error') {
                  final statusCode = (msg['status_code'] as int?) ?? 22;
                  final errorMsg = (msg['message'] as String?) ?? 'XLSX error';
                  finishedOrAborted = true;
                  ackCompleter?.completeError(
                    mapAifinaStatusToFailure(statusCode, errorMsg),
                  );
                  ackCompleter = null;
                  mainPort?.close();
                  if (!controller.isClosed) {
                    controller.addError(
                      mapAifinaStatusToFailure(statusCode, errorMsg),
                    );
                    unawaited(controller.close());
                  }
                }
              }
            });

            workerIsolate = await Isolate.spawn<List<Object?>>(
              _xlsxWorkerEntrypoint,
              <Object?>[mainPort!.sendPort, specJson],
            );
            workerCmdPort = await workerReady.future;

            // Wait for `begin` ack.
            final beginAck = Completer<void>();
            ackCompleter = beginAck;
            workerCmdPort!.send(<String, Object?>{'cmd': 'begin'});
            await beginAck.future;

            rowsSub = rows.listen(
              (XlsxRowBatch batch) {
                rowsSub?.pause();
                unawaited(() async {
                  if (finishedOrAborted) {
                    return;
                  }
                  try {
                    final pushAck = Completer<void>();
                    ackCompleter = pushAck;
                    workerCmdPort!.send(<String, Object?>{
                      'cmd': 'push',
                      'data': TransferableTypedData.fromList(<Uint8List>[
                        batch.ndjsonBytes,
                      ]),
                    });
                    await pushAck.future;
                    if (!finishedOrAborted) {
                      rowsSub?.resume();
                    }
                  } on Failure {
                    await rowsSub?.cancel();
                  }
                }());
              },
              onError: (Object err, StackTrace st) {
                unawaited(() async {
                  await abortSession();
                  if (!controller.isClosed) {
                    controller.addError(err, st);
                    await controller.close();
                  }
                }());
              },
              onDone: () {
                unawaited(() async {
                  if (finishedOrAborted) {
                    return;
                  }
                  final finishAck = Completer<void>();
                  ackCompleter = finishAck;
                  workerCmdPort!.send(<String, Object?>{'cmd': 'finish'});
                  try {
                    await finishAck.future;
                  } on Failure {
                    // Already forwarded via controller.addError
                  }
                }());
              },
              cancelOnError: true,
            );
          } catch (err, st) {
            await abortSession();
            if (!controller.isClosed) {
              controller.addError(err, st);
              await controller.close();
            }
          }
        }());
      },
      onCancel: () => abortSession(),
    );

    return controller.stream;
  }

  /// Parses an `.xlsx`/`.xls`/`.ods` workbook into NDJSON rows via `aifina_rs_parse_calamine_sheet`.
  Future<Result<String>> parseCalamineSheet(
    Uint8List workbookBytes, {
    String parseOptionsJcs = '',
  }) {
    final wb = Uint8List.fromList(workbookBytes);
    final optsBytes = Uint8List.fromList(utf8.encode(parseOptionsJcs));
    return Isolate.run(() {
      final arena = Arena();
      try {
        final wbSlice = allocSlice(arena, wb);
        final optsSlice = allocSlice(arena, optsBytes);
        final outNdjson = arena<AifinaRsBuffer>();
        outNdjson.ref.ptr = nullptr;
        try {
          final rc = aifinaRsParseCalamineSheet(
            wbSlice.ref,
            optsSlice.ref,
            outNdjson,
          );
          final outBytes = copyAifinaBufferBytes(outNdjson.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, outBytes));
          }
          return Result.ok(utf8.decode(outBytes));
        } finally {
          aifinaRsFreeBuffer(outNdjson.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(
    XmlXsdValidationRequest request,
  ) {
    final xmlBytes = Uint8List.fromList(request.xmlBytes);
    final schemaId = request.xsdSchemaId;
    return Isolate.run(() {
      final catalogBytes = schemaId.trim().startsWith('{')
          ? Uint8List.fromList(utf8.encode(schemaId))
          : Uint8List(0);
      final arena = Arena();
      try {
        final xmlSlice = allocSlice(arena, xmlBytes);
        final packSlice = allocSlice(arena, catalogBytes);
        final outReport = arena<AifinaRsBuffer>();
        outReport.ref.ptr = nullptr;
        try {
          final rc = aifinaRsValidateXmlXsd(
            xmlSlice.ref,
            packSlice.ref,
            outReport,
          );
          final outBytes = copyAifinaBufferBytes(outReport.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, outBytes));
          }
          final map = _decodeJsonMap(outBytes);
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
              detectedEncoding:
                  (map['detected_encoding'] as String?) ?? 'utf-8',
              diagnostics: diagnostics,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outReport.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Stream<Unpacked1cRecordBatch> unpack1cContainer(Unpack1cRequest request) async* {
    final formatKey = switch (request.format) {
      Unpack1cFormat.afmig => 'afmig',
      Unpack1cFormat.enterpriseDataXml => 'enterprise_data_xml',
      Unpack1cFormat.clientBankExchange103 => 'client_bank_exchange_103',
      Unpack1cFormat.xlsxCalamine => 'xlsx_calamine',
    };
    final reqJcs = jsonEncode(<String, Object?>{
      'format': formatKey,
      'max_expansion_ratio': request.maxExpansionRatio,
    });
    final blob = Uint8List.fromList(request.containerBytes);

    final result = await Isolate.run(() {
      final arena = Arena();
      try {
        final jcsSlice = allocSlice(arena, Uint8List.fromList(utf8.encode(reqJcs)));
        final blobSlice = allocSlice(arena, blob);
        final outJcs = arena<AifinaRsBuffer>();
        final outBlob = arena<AifinaRsBuffer>();
        outJcs.ref.ptr = nullptr;
        outBlob.ref.ptr = nullptr;
        try {
          final rc = aifinaRsCallUnary(
            AifinaRsOpCode.unpack1cContainer,
            jcsSlice.ref,
            blobSlice.ref,
            outJcs,
            outBlob,
          );
          final jcsBytes = copyAifinaBufferBytes(outJcs.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result<Unpacked1cRecordBatch>.err(
              _failureFromBuffer(rc, jcsBytes),
            );
          }
          final map = _decodeJsonMap(jcsBytes);
          return Result.ok(
            Unpacked1cRecordBatch(
              batchIndex: 0,
              recordsJcs: (map['records_jcs'] as String?) ?? '{}',
              recordCount: (map['record_count'] as int?) ?? 0,
              detectedEncoding:
                  (map['detected_encoding'] as String?) ?? 'utf-8',
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outJcs.ref);
          aifinaRsFreeBuffer(outBlob.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });

    switch (result) {
      case Ok(:final value):
        yield value;
      case Err(:final failure):
        throw failure;
    }
  }

  @override
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(
    CadesEnhanceRequest request,
  ) {
    final bes = Uint8List.fromList(request.detachedCadesBesBytes);
    final tsp = Uint8List.fromList(request.tspResponseBytes);
    final ocsp = Uint8List.fromList(request.ocspOrCrlBytes);
    final targetProfile = request.upgradeToCadesA ? 2 : 1;

    return Isolate.run(() {
      Uint8List contentBytes;
      Uint8List bundleJcsBytes;
      final tspText = utf8.decode(tsp, allowMalformed: true).trim();
      if (tspText.startsWith('{')) {
        final parsed = jsonDecode(tspText) as Map<String, Object?>;
        final contentHex = (parsed['content_bytes_hex'] as String?) ?? '';
        contentBytes = decodeHex(contentHex);
        final bundleObj =
            (parsed['tsp_ocsp_bundle'] as Map<String, Object?>?) ?? parsed;
        bundleJcsBytes = Uint8List.fromList(utf8.encode(jsonEncode(bundleObj)));
      } else {
        contentBytes = Uint8List(0);
        bundleJcsBytes = Uint8List.fromList(
          utf8.encode(
            jsonEncode(<String, Object?>{
              'signature_tsp_der_hex': encodeHex(tsp),
              'ocsp_response_der_hex': encodeHex(ocsp),
              'chain_certs_der_hex': const <String>[],
              'trusted_roots_der_hex': const <String>[],
              'esc_tsp_der_hex': '',
            }),
          ),
        );
      }

      final arena = Arena();
      try {
        final cSlice = allocSlice(arena, contentBytes);
        final besSlice = allocSlice(arena, bes);
        final bSlice = allocSlice(arena, bundleJcsBytes);
        final outDer = arena<AifinaRsBuffer>();
        final outAudit = arena<AifinaRsBuffer>();
        outDer.ref.ptr = nullptr;
        outAudit.ref.ptr = nullptr;
        try {
          final rc = aifinaRsEnhanceCadesXLong(
            cSlice.ref,
            besSlice.ref,
            bSlice.ref,
            targetProfile,
            outDer,
            outAudit,
          );
          final auditBytes = copyAifinaBufferBytes(outAudit.ref);
          final derBytes = copyAifinaBufferBytes(outDer.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, auditBytes));
          }
          final audit = _decodeJsonMap(auditBytes);
          return Result.ok(
            EnhancedCadesContainer(
              enhancedCmsBytes: derBytes,
              profile: targetProfile == 2
                  ? 'CAdES-A'
                  : 'CAdES-X-Long-Type-1',
              tspTimestampEpochSeconds: (audit['t_sig_unix'] as int?) ?? 0,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outDer.ref);
          aifinaRsFreeBuffer(outAudit.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Future<Result<MchdCryptoVerdict>> validateMchd003(
    MchdValidationRequest request,
  ) {
    final xml = Uint8List.fromList(request.mchdXmlBytes);
    final sig = Uint8List.fromList(request.signatureBytes);
    final tSigIso = formatEpochSecondsUtcIso(request.signingTimeEpochSeconds);
    final revokedIso = request.revokedEffectiveAtEpochSeconds != null
        ? formatEpochSecondsUtcIso(request.revokedEffectiveAtEpochSeconds!)
        : null;

    return Isolate.run(() {
      final unaryPayload = jsonEncode(<String, Object?>{
        'mchd_detached_sig_der_hex': encodeHex(sig),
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

      final arena = Arena();
      try {
        final jcsSlice = allocSlice(
          arena,
          Uint8List.fromList(utf8.encode(unaryPayload)),
        );
        final xmlSlice = allocSlice(arena, xml);
        final outJcs = arena<AifinaRsBuffer>();
        final outBlob = arena<AifinaRsBuffer>();
        outJcs.ref.ptr = nullptr;
        outBlob.ref.ptr = nullptr;
        try {
          final rc = aifinaRsCallUnary(
            AifinaRsOpCode.validateMchd003,
            jcsSlice.ref,
            xmlSlice.ref,
            outJcs,
            outBlob,
          );
          final outBytes = copyAifinaBufferBytes(outJcs.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, outBytes));
          }
          final map = _decodeJsonMap(outBytes);
          return Result.ok(_parseMchdVerdict(map));
        } finally {
          aifinaRsFreeBuffer(outJcs.ref);
          aifinaRsFreeBuffer(outBlob.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(
    StorageSafetyCheckRequest request,
  ) {
    final dbPath = request.databasePath;
    final acquireLock = request.acquireLock;

    return Isolate.run(() {
      final arena = Arena();
      try {
        final pathPtr = dbPath.toNativeUtf8(allocator: arena);
        final outDiag = arena<AifinaRsBuffer>();
        outDiag.ref.ptr = nullptr;
        try {
          final rc = aifinaRsCheckStorageSafety(pathPtr, acquireLock, outDiag);
          final diagBytes = copyAifinaBufferBytes(outDiag.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, diagBytes));
          }
          final map = _decodeJsonMap(diagBytes);
          return Result.ok(
            StorageSafetyVerdict(
              status: StorageSafetyStatus.safeLocal,
              filesystemKind: (map['detected_fs'] as String?) ?? 'local',
              lockAcquired: (map['exclusive_lock_acquired'] as bool?) ?? false,
              diagnostic: map['reason'] as String?,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outDiag.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Future<Result<WasmHookOutput>> runWasmHook(WasmHookInvocation invocation) {
    final wasmBytes = Uint8List.fromList(invocation.wasmModuleBytes);
    final fnName = invocation.hookFunctionName;
    final inputJcs = invocation.prefetchSnapshotJcs;
    final maxFuel = invocation.fuelLimit;
    final maxMemMib = (invocation.memoryLimitBytes + (1024 * 1024 - 1)) ~/
        (1024 * 1024);
    final timeoutMs = invocation.timeoutMillis;

    return Isolate.run(() {
      final arena = Arena();
      try {
        final wasmSlice = allocSlice(arena, wasmBytes);
        final fnPtr = fnName.toNativeUtf8(allocator: arena);
        final inputSlice = allocSlice(
          arena,
          Uint8List.fromList(utf8.encode(inputJcs)),
        );
        final outRes = arena<AifinaRsBuffer>();
        outRes.ref.ptr = nullptr;
        try {
          final rc = aifinaRsRunWasmHook(
            wasmSlice.ref,
            fnPtr,
            inputSlice.ref,
            maxFuel,
            maxMemMib,
            timeoutMs,
            outRes,
          );
          final resBytes = copyAifinaBufferBytes(outRes.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, resBytes));
          }
          final map = _decodeJsonMap(resBytes);
          return Result.ok(
            WasmHookOutput(
              resultJcs: (map['result_jcs'] as String?) ?? '{}',
              fuelConsumed: (map['fuel_consumed'] as int?) ?? 0,
              elapsedMicros: (map['elapsed_micros'] as int?) ?? 0,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outRes.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  @override
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(
    ArrowOlapQueryRequest request,
  ) {
    final planJcs = request.compiledPlanJcs;
    final arrowBytes = Uint8List.fromList(request.arrowInputStreamBytes);

    return Isolate.run(() {
      final sw = Stopwatch()..start();
      final arena = Arena();
      try {
        final planSlice = allocSlice(
          arena,
          Uint8List.fromList(utf8.encode(planJcs)),
        );
        final dataSlice = allocSlice(arena, arrowBytes);
        final outJcs = arena<AifinaRsBuffer>();
        final outBlob = arena<AifinaRsBuffer>();
        outJcs.ref.ptr = nullptr;
        outBlob.ref.ptr = nullptr;
        try {
          final rc = aifinaRsCallUnary(
            AifinaRsOpCode.queryArrowOlap,
            planSlice.ref,
            dataSlice.ref,
            outJcs,
            outBlob,
          );
          final jcsBytes = copyAifinaBufferBytes(outJcs.ref);
          final outIpc = copyAifinaBufferBytes(outBlob.ref);
          if (rc != AifinaRsStatus.ok) {
            return Result.err(_failureFromBuffer(rc, jcsBytes));
          }
          final map = _decodeJsonMap(jcsBytes);
          return Result.ok(
            ArrowIpcBatchResult(
              arrowIpcStreamBytes: outIpc,
              rowCount: (map['row_count'] as int?) ?? 0,
              elapsedMicros: sw.elapsedMicroseconds,
            ),
          );
        } finally {
          aifinaRsFreeBuffer(outJcs.ref);
          aifinaRsFreeBuffer(outBlob.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  /// Triggers the diagnostic `--release` fault-injection unwind inside `aifina_rs_call_unary(0xFFFF)`
  /// to verify `std::panic::catch_unwind -> 255` (`AIFINA_RS_ERR_PANIC_CAUGHT`) preserves Dart VM
  /// liveness (`P1.4 §4.4`).
  Future<int> triggerFaultInjectionPanic() {
    return Isolate.run(() {
      final arena = Arena();
      try {
        final emptySlice = allocSlice(arena, Uint8List(0));
        final outJcs = arena<AifinaRsBuffer>();
        final outBlob = arena<AifinaRsBuffer>();
        outJcs.ref.ptr = nullptr;
        outBlob.ref.ptr = nullptr;
        try {
          return aifinaRsCallUnary(
            AifinaRsOpCode.diagFaultInjectPanic,
            emptySlice.ref,
            emptySlice.ref,
            outJcs,
            outBlob,
          );
        } finally {
          aifinaRsFreeBuffer(outJcs.ref);
          aifinaRsFreeBuffer(outBlob.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }
}

/// Finalizable native handle guarding an active `AifinaRsXlsxWriter*` with [NativeFinalizer].
final class _ManagedXlsxWriter implements Finalizable {
  _ManagedXlsxWriter(this.ptr) {
    _finalizer.attach(this, ptr.cast<Void>(), detach: this);
  }

  static final NativeFinalizer _finalizer = NativeFinalizer(
    aifinaRsXlsxAbortFinalizerPtr,
  );

  Pointer<AifinaRsXlsxWriter> ptr;
  bool _closed = false;

  void detachBeforeConsume() {
    if (!_closed) {
      _closed = true;
      _finalizer.detach(this);
    }
  }

  void abortNow() {
    if (!_closed && ptr != nullptr) {
      _closed = true;
      _finalizer.detach(this);
      final raw = ptr;
      ptr = nullptr;
      aifinaRsXlsxAbort(raw);
    }
  }
}

void _xlsxWorkerEntrypoint(List<Object?> initArgs) {
  final replyPort = initArgs[0]! as SendPort;
  final specJson = initArgs[1]! as String;
  final cmdPort = ReceivePort();
  replyPort.send(cmdPort.sendPort);

  _ManagedXlsxWriter? handle;

  cmdPort.listen((Object? rawMsg) {
    if (rawMsg is! Map<Object?, Object?>) {
      return;
    }
    final cmd = rawMsg['cmd'] as String?;
    if (cmd == 'begin') {
      final arena = Arena();
      try {
        final specSlice = allocSlice(
          arena,
          Uint8List.fromList(utf8.encode(specJson)),
        );
        final outWriter = arena<Pointer<AifinaRsXlsxWriter>>();
        final outDiag = arena<AifinaRsBuffer>();
        outWriter.value = nullptr;
        outDiag.ref.ptr = nullptr;
        try {
          final rc = aifinaRsXlsxBegin(
            specSlice.ref,
            nullptr,
            outWriter,
            outDiag,
          );
          final diagBytes = copyAifinaBufferBytes(outDiag.ref);
          if (rc != AifinaRsStatus.ok || outWriter.value == nullptr) {
            final msg = _extractErrorMessage(diagBytes, rc);
            replyPort.send(<String, Object?>{
              'type': 'error',
              'status_code': rc,
              'message': msg,
            });
            cmdPort.close();
            return;
          }
          handle = _ManagedXlsxWriter(outWriter.value);
          replyPort.send(<String, Object?>{'type': 'chunk'});
        } finally {
          aifinaRsFreeBuffer(outDiag.ref);
        }
      } finally {
        arena.releaseAll();
      }
    } else if (cmd == 'push') {
      final active = handle;
      if (active == null || active.ptr == nullptr) {
        replyPort.send(<String, Object?>{
          'type': 'error',
          'status_code': AifinaRsStatus.errXlsxStreamIoFailed,
          'message': 'XLSX writer handle is not open',
        });
        cmdPort.close();
        return;
      }
      final ttd = rawMsg['data']! as TransferableTypedData;
      final batchBytes = ttd.materialize().asUint8List();
      final arena = Arena();
      try {
        final batchSlice = allocSlice(arena, batchBytes);
        final outChunk = arena<AifinaRsBuffer>();
        outChunk.ref.ptr = nullptr;
        try {
          final rc = aifinaRsXlsxPushBatch(
            active.ptr,
            batchSlice.ref,
            outChunk,
          );
          final chunkBytes = copyAifinaBufferBytes(outChunk.ref);
          if (rc != AifinaRsStatus.ok) {
            active.abortNow();
            handle = null;
            replyPort.send(<String, Object?>{
              'type': 'error',
              'status_code': rc,
              'message': 'aifina_rs_xlsx_push_batch failed with status $rc',
            });
            cmdPort.close();
            return;
          }
          replyPort.send(<String, Object?>{
            'type': 'chunk',
            if (chunkBytes.isNotEmpty)
              'data': TransferableTypedData.fromList(<Uint8List>[chunkBytes]),
          });
        } finally {
          aifinaRsFreeBuffer(outChunk.ref);
        }
      } finally {
        arena.releaseAll();
      }
    } else if (cmd == 'finish') {
      final active = handle;
      handle = null;
      if (active == null || active.ptr == nullptr) {
        replyPort.send(<String, Object?>{'type': 'finished'});
        cmdPort.close();
        return;
      }
      final arena = Arena();
      try {
        final outFinal = arena<AifinaRsBuffer>();
        final outStats = arena<AifinaRsBuffer>();
        outFinal.ref.ptr = nullptr;
        outStats.ref.ptr = nullptr;
        final rawPtr = active.ptr;
        active.detachBeforeConsume();
        active.ptr = nullptr;
        try {
          final rc = aifinaRsXlsxFinish(rawPtr, outFinal, outStats);
          final finalBytes = copyAifinaBufferBytes(outFinal.ref);
          final statsBytes = copyAifinaBufferBytes(outStats.ref);
          if (rc != AifinaRsStatus.ok) {
            replyPort.send(<String, Object?>{
              'type': 'error',
              'status_code': rc,
              'message': _extractErrorMessage(statsBytes, rc),
            });
            cmdPort.close();
            return;
          }
          replyPort.send(<String, Object?>{
            'type': 'finished',
            if (finalBytes.isNotEmpty)
              'data': TransferableTypedData.fromList(<Uint8List>[finalBytes]),
          });
        } finally {
          aifinaRsFreeBuffer(outFinal.ref);
          aifinaRsFreeBuffer(outStats.ref);
        }
      } finally {
        arena.releaseAll();
        cmdPort.close();
      }
    } else if (cmd == 'abort') {
      handle?.abortNow();
      handle = null;
      replyPort.send(<String, Object?>{'type': 'aborted'});
      cmdPort.close();
    }
  });
}

Map<String, Object?> _decodeJsonMap(Uint8List bytes) {
  if (bytes.isEmpty) {
    return const <String, Object?>{};
  }
  final decoded = jsonDecode(utf8.decode(bytes));
  if (decoded is Map<String, Object?>) {
    return decoded;
  }
  return const <String, Object?>{};
}

String _extractErrorMessage(Uint8List bytes, int statusCode) {
  try {
    final map = _decodeJsonMap(bytes);
    final err = map['error'] as String?;
    if (err != null && err.isNotEmpty) {
      return err;
    }
    final detail = map['detail'] as String?;
    if (detail != null && detail.isNotEmpty) {
      return detail;
    }
  } on FormatException {
    // Fall through to status code description.
  }
  return 'aifina-rs failed with status $statusCode';
}

Failure _failureFromBuffer(int statusCode, Uint8List bytes) {
  String? timeoutOutcome;
  try {
    final map = _decodeJsonMap(bytes);
    timeoutOutcome = map['timeout_outcome'] as String?;
  } on FormatException {
    timeoutOutcome = null;
  }
  return mapAifinaStatusToFailure(
    statusCode,
    _extractErrorMessage(bytes, statusCode),
    timeoutOutcome: timeoutOutcome,
  );
}

MchdCryptoVerdict _parseMchdVerdict(Map<String, Object?> map) {
  final rawVerdict = (map['verdict'] as String?) ?? 'REJECT';
  final status = switch (rawVerdict) {
    'VALID' => MchdVerdictStatus.valid,
    'HOLD' => MchdVerdictStatus.intervalAmbiguous,
    _ => MchdVerdictStatus.invalid,
  };
  return MchdCryptoVerdict(
    status: status,
    mchdGuid: (map['mchd_guid'] as String?) ?? '',
    validFromEpochSeconds: (map['valid_from_unix'] as int?) ?? 0,
    validToEpochSeconds: (map['valid_to_unix'] as int?) ?? 0,
    reasonCode: (map['reason_code'] as String?) ?? rawVerdict,
  );
}
