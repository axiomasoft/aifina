import 'dart:async';
import 'dart:convert';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:aifina_rust_bridge/src/ffi_worker_pool.dart';
import 'package:aifina_rust_bridge/src/rust_compute_config.dart';
import 'package:axioma_contracts/axioma_contracts.dart';

/// Native Assets C11 FFI implementation of [RustComputePort].
///
/// Architectural guarantees (`ADR-002`, `P1.4 §3.5`, `M13`, `M16`, `M18`):
/// - Every synchronous C11 FFI invocation runs exclusively inside a bounded, reusable
///   [FfiWorkerPool] of background worker `Isolate`s (never spawning unbounded isolates
///   per call and never blocking the caller / UI isolate).
/// - All external JSON envelopes are serialized strictly via `Rfc8785Jcs`.
/// - Every Rust-allocated [AifinaRsBuffer] is released via `aifina_rs_free_buffer` in `finally`.
/// - [streamXlsxZip64] uses the session-based `AifinaRsXlsxWriter` (`begin / push_batch / finish /
///   abort`) with a [NativeFinalizer] bound to `aifina_rs_xlsx_abort` and a race-free early
///   cancellation state machine that confirms native `abort` before invoking [onXlsxAbort].
final class FfiRustComputeAdapter implements RustComputePort {
  /// Creates an FFI-backed [RustComputePort] adapter backed by a bounded [FfiWorkerPool].
  FfiRustComputeAdapter({
    this.onXlsxAbort,
    this.config = const RustComputeAdapterConfig(),
    int? maxWorkers,
    FfiWorkerPool? workerPool,
  }) : _pool = workerPool ?? FfiWorkerPool(maxWorkers: maxWorkers),
       _ownsPool = workerPool == null;

  /// Optional diagnostic callback invoked ONLY after native `aifina_rs_xlsx_abort` has executed.
  final void Function()? onXlsxAbort;

  /// Adapter configuration (`.atcp` RAM templates, XSD catalogs, and GOST trust roots).
  final RustComputeAdapterConfig config;

  final FfiWorkerPool _pool;
  final bool _ownsPool;

  /// Underlying bounded worker `Isolate` pool (exposed for diagnostics/tests).
  FfiWorkerPool get workerPool => _pool;

  /// Shuts down owned pooled worker isolates cleanly.
  Future<void> dispose() async {
    if (_ownsPool) {
      await _pool.dispose();
    }
  }

  @override
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  ) async {
    final bundleBytes = encodeCanonicalJcsUtf8(
      buildTypstBundlePayload(request, config),
    );
    final inputsBytes = Uint8List.fromList(utf8.encode(request.payloadJcs));
    final xmlBytes = request.embeddedXmlBytes ?? Uint8List(0);
    final profile = request.hybridPdfA3u ? 3 : 2;

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'render_typst',
      'template_bundle': TransferableTypedData.fromList(<Uint8List>[
        bundleBytes,
      ]),
      'inputs_jcs': TransferableTypedData.fromList(<Uint8List>[inputsBytes]),
      'embedded_xml': TransferableTypedData.fromList(<Uint8List>[xmlBytes]),
      'profile': profile,
    });
    final rc = reply['rc']! as int;
    final diagBytes = _takeBytes(reply['jcs']);
    final pdfBytes = _takeBytes(reply['blob']);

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
    final abortCallback = onXlsxAbort;

    late final StreamController<Uint8List> controller;
    StreamSubscription<XlsxRowBatch>? rowsSub;
    PooledFfiWorker? leasedWorker;
    var cancelRequested = false;
    var nativeHandleOpened = false;
    var workerReleased = false;
    // STRICT DAG INVARIANT (#8): `inFlightWorkerOp` ONLY ever tracks a raw pool/worker RPC
    // (`_pool.lease()` or `worker.request(...)`). It NEVER wraps `abortAndRelease()` or
    // `controller.close()`, making `finishFuture <-> onCancel` / `lease <-> cleanup` cycles
    // structurally impossible!
    Future<void>? inFlightWorkerOp;
    Completer<void>? cleanupDone;

    Future<T> runWorkerOp<T>(Future<T> Function() op) async {
      final done = Completer<void>();
      inFlightWorkerOp = done.future;
      try {
        return await op();
      } finally {
        if (identical(inFlightWorkerOp, done.future)) {
          inFlightWorkerOp = null;
        }
        if (!done.isCompleted) {
          done.complete();
        }
      }
    }

    Future<void> abortAndRelease() {
      if (cleanupDone != null) {
        return cleanupDone!.future;
      }
      final done = Completer<void>();
      cleanupDone = done;
      cancelRequested = true;

      return () async {
        try {
          await rowsSub?.cancel();
          rowsSub = null;

          // Wait ONLY for any in-flight raw pool/worker RPC so we never overlap commands on
          // the same worker isolate or abandon a pending lease, without any circular wait.
          while (inFlightWorkerOp != null) {
            final inflight = inFlightWorkerOp!;
            try {
              await inflight;
            } catch (_) {
              // Caller handles the RPC error; cleanup continues cleanly.
            }
          }

          final worker = leasedWorker;
          leasedWorker = null;
          if (worker != null && !workerReleased) {
            var nativeAborted = false;
            if (nativeHandleOpened) {
              try {
                final reply = await worker.request(<String, Object?>{
                  'op': 'xlsx_abort',
                });
                nativeAborted = (reply['aborted'] as bool?) ?? false;
              } finally {
                nativeHandleOpened = false;
              }
            }
            workerReleased = true;
            _pool.release(worker);
            if (nativeAborted) {
              abortCallback?.call();
            }
          } else {
            workerReleased = true;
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
            if (cancelRequested) {
              return;
            }

            final worker = await runWorkerOp(() async {
              final w = await _pool.lease();
              leasedWorker = w;
              return w;
            });

            if (cancelRequested) {
              // Cancelled while leasing: `abortAndRelease` owns releasing `leasedWorker`
              // cleanly without calling `xlsx_begin` or `onXlsxAbort`.
              return;
            }

            final beginReply = await runWorkerOp(() async {
              final reply = await worker.request(<String, Object?>{
                'op': 'xlsx_begin',
                'spec_jcs': TransferableTypedData.fromList(<Uint8List>[
                  specBytes,
                ]),
              });
              final rc = reply['rc']! as int;
              final opened = (reply['opened'] as bool?) ?? false;
              if (rc == AifinaRsStatus.ok && opened) {
                nativeHandleOpened = true;
              }
              return reply;
            });

            if (cancelRequested) {
              // Cancelled while `xlsx_begin` ran: `abortAndRelease` owns aborting the native
              // handle (if `nativeHandleOpened == true`) and releasing `leasedWorker`.
              return;
            }

            final beginRc = beginReply['rc']! as int;
            final diagBytes = _takeBytes(beginReply['jcs']);
            final opened = (beginReply['opened'] as bool?) ?? false;

            if (beginRc != AifinaRsStatus.ok || !opened) {
              leasedWorker = null;
              workerReleased = true;
              _pool.release(worker);
              if (!controller.isClosed) {
                controller.addError(_failureFromBuffer(beginRc, diagBytes));
                await controller.close();
              }
              return;
            }

            rowsSub = rows.listen(
              (XlsxRowBatch batch) {
                if (cancelRequested || workerReleased) {
                  return;
                }
                rowsSub?.pause();
                unawaited(() async {
                  try {
                    if (cancelRequested || workerReleased) {
                      return;
                    }
                    final w = leasedWorker;
                    if (w == null) {
                      return;
                    }
                    final pushReply = await runWorkerOp(() async {
                      final reply = await w.request(<String, Object?>{
                        'op': 'xlsx_push',
                        'batch': TransferableTypedData.fromList(<Uint8List>[
                          batch.ndjsonBytes,
                        ]),
                      });
                      if ((reply['rc']! as int) != AifinaRsStatus.ok) {
                        // Pooled worker already aborted the native handle on non-OK push.
                        nativeHandleOpened = false;
                      }
                      return reply;
                    });

                    if (cancelRequested) {
                      return;
                    }

                    final rc = pushReply['rc']! as int;
                    if (rc != AifinaRsStatus.ok) {
                      leasedWorker = null;
                      workerReleased = true;
                      _pool.release(w);
                      final sub = rowsSub;
                      rowsSub = null;
                      await sub?.cancel();
                      if (!controller.isClosed) {
                        controller.addError(
                          mapAifinaStatusToFailure(
                            rc,
                            'aifina_rs_xlsx_push_batch failed with status $rc',
                          ),
                        );
                        await controller.close();
                      }
                      return;
                    }
                    final chunkBytes = _takeBytes(pushReply['blob']);
                    if (chunkBytes.isNotEmpty &&
                        !controller.isClosed &&
                        !cancelRequested) {
                      controller.add(chunkBytes);
                    }
                    if (!cancelRequested && !workerReleased) {
                      rowsSub?.resume();
                    }
                  } catch (err, st) {
                    await abortAndRelease();
                    if (!controller.isClosed) {
                      controller.addError(err, st);
                      await controller.close();
                    }
                  }
                }());
              },
              onError: (Object err, StackTrace st) {
                unawaited(() async {
                  await abortAndRelease();
                  if (!controller.isClosed) {
                    controller.addError(err, st);
                    await controller.close();
                  }
                }());
              },
              onDone: () {
                unawaited(() async {
                  try {
                    // Wait for any in-flight `xlsx_push` RPC before finalizing.
                    while (inFlightWorkerOp != null) {
                      await inFlightWorkerOp;
                    }
                    if (cancelRequested || workerReleased) {
                      return;
                    }
                    final w = leasedWorker;
                    if (w == null) {
                      return;
                    }
                    final finishReply = await runWorkerOp(() async {
                      nativeHandleOpened = false;
                      try {
                        return await w.request(<String, Object?>{
                          'op': 'xlsx_finish',
                        });
                      } finally {
                        leasedWorker = null;
                        workerReleased = true;
                        _pool.release(w);
                      }
                    });

                    if (cancelRequested) {
                      return;
                    }

                    final rc = finishReply['rc']! as int;
                    final finalBytes = _takeBytes(finishReply['blob']);
                    final statsBytes = _takeBytes(finishReply['jcs']);
                    if (rc != AifinaRsStatus.ok) {
                      if (!controller.isClosed) {
                        controller.addError(_failureFromBuffer(rc, statsBytes));
                        await controller.close();
                      }
                      return;
                    }
                    if (finalBytes.isNotEmpty && !controller.isClosed) {
                      controller.add(finalBytes);
                    }
                    // `inFlightWorkerOp` is already null and `workerReleased == true`, so
                    // `onCancel -> abortAndRelease()` returns immediately with zero deadlock!
                    if (!controller.isClosed) {
                      await controller.close();
                    }
                  } catch (err, st) {
                    await abortAndRelease();
                    if (!controller.isClosed) {
                      controller.addError(err, st);
                      await controller.close();
                    }
                  }
                }());
              },
              cancelOnError: true,
            );
          } catch (err, st) {
            // `runWorkerOp`'s `finally` cleared `inFlightWorkerOp` before rethrowing, so
            // `abortAndRelease()` completes immediately with zero deadlock!
            await abortAndRelease();
            if (!controller.isClosed) {
              controller.addError(err, st);
              await controller.close();
            }
          }
        }());
      },
      onCancel: () => abortAndRelease(),
    );

    return controller.stream;
  }

  /// Parses an `.xlsx`/`.xls`/`.ods` workbook into NDJSON rows via `aifina_rs_parse_calamine_sheet`.
  Future<Result<String>> parseCalamineSheet(
    Uint8List workbookBytes, {
    String parseOptionsJcs = '',
  }) async {
    final wb = Uint8List.fromList(workbookBytes);
    final optsBytes = Uint8List.fromList(utf8.encode(parseOptionsJcs));
    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'parse_calamine',
      'workbook': TransferableTypedData.fromList(<Uint8List>[wb]),
      'options': TransferableTypedData.fromList(<Uint8List>[optsBytes]),
    });
    final rc = reply['rc']! as int;
    final outBytes = _takeBytes(reply['jcs']);
    if (rc != AifinaRsStatus.ok) {
      return Result.err(_failureFromBuffer(rc, outBytes));
    }
    return Result.ok(utf8.decode(outBytes));
  }

  @override
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(
    XmlXsdValidationRequest request,
  ) async {
    final xmlBytes = Uint8List.fromList(request.xmlBytes);
    final envelopeBytes = buildXmlXsdValidationEnvelope(request, config);

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'validate_xml_xsd',
      'xml': TransferableTypedData.fromList(<Uint8List>[xmlBytes]),
      'catalog_pack': TransferableTypedData.fromList(<Uint8List>[
        envelopeBytes,
      ]),
    });
    final rc = reply['rc']! as int;
    final outBytes = _takeBytes(reply['jcs']);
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
    final reqJcsBytes = encodeCanonicalJcsUtf8(<String, Object?>{
      'format': formatKey,
      'max_expansion_ratio': request.maxExpansionRatio,
    });
    final blob = Uint8List.fromList(request.containerBytes);

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'call_unary',
      'op_code': AifinaRsOpCode.unpack1cContainer,
      'req_jcs': TransferableTypedData.fromList(<Uint8List>[reqJcsBytes]),
      'req_blob': TransferableTypedData.fromList(<Uint8List>[blob]),
    });
    final rc = reply['rc']! as int;
    final jcsBytes = _takeBytes(reply['jcs']);
    if (rc != AifinaRsStatus.ok) {
      throw _failureFromBuffer(rc, jcsBytes);
    }
    final map = _decodeJsonMap(jcsBytes);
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
    final bes = Uint8List.fromList(request.detachedCadesBesBytes);
    final resolved = resolveCadesEnhanceInputs(request, config.cryptoConfig);
    final bundleJcsBytes = encodeCanonicalJcsUtf8(resolved.bundleObj);
    final targetProfile = request.upgradeToCadesA ? 2 : 1;

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'enhance_cades',
      'content': TransferableTypedData.fromList(<Uint8List>[
        resolved.contentBytes,
      ]),
      'bes': TransferableTypedData.fromList(<Uint8List>[bes]),
      'bundle_jcs': TransferableTypedData.fromList(<Uint8List>[bundleJcsBytes]),
      'target_profile': targetProfile,
    });
    final rc = reply['rc']! as int;
    final auditBytes = _takeBytes(reply['jcs']);
    final derBytes = _takeBytes(reply['blob']);
    if (rc != AifinaRsStatus.ok) {
      return Result.err(_failureFromBuffer(rc, auditBytes));
    }
    final audit = _decodeJsonMap(auditBytes);
    return Result.ok(
      EnhancedCadesContainer(
        enhancedCmsBytes: derBytes,
        profile: targetProfile == 2 ? 'CAdES-A' : 'CAdES-X-Long-Type-1',
        tspTimestampEpochSeconds: (audit['t_sig_unix'] as int?) ?? 0,
      ),
    );
  }

  @override
  Future<Result<MchdCryptoVerdict>> validateMchd003(
    MchdValidationRequest request,
  ) async {
    final xml = Uint8List.fromList(request.mchdXmlBytes);
    final payloadMap = resolveMchdValidationPayload(
      request,
      config.cryptoConfig,
    );
    final payloadBytes = encodeCanonicalJcsUtf8(payloadMap);

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'call_unary',
      'op_code': AifinaRsOpCode.validateMchd003,
      'req_jcs': TransferableTypedData.fromList(<Uint8List>[payloadBytes]),
      'req_blob': TransferableTypedData.fromList(<Uint8List>[xml]),
    });
    final rc = reply['rc']! as int;
    final outBytes = _takeBytes(reply['jcs']);
    if (rc != AifinaRsStatus.ok) {
      return Result.err(_failureFromBuffer(rc, outBytes));
    }
    final map = _decodeJsonMap(outBytes);
    return Result.ok(_parseMchdVerdict(map));
  }

  @override
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(
    StorageSafetyCheckRequest request,
  ) async {
    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'storage_safety',
      'db_path': request.databasePath,
      'acquire_lock': request.acquireLock,
    });
    final rc = reply['rc']! as int;
    final diagBytes = _takeBytes(reply['jcs']);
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
  }

  @override
  Future<Result<WasmHookOutput>> runWasmHook(
    WasmHookInvocation invocation,
  ) async {
    final wasmBytes = Uint8List.fromList(invocation.wasmModuleBytes);
    final inputBytes = Uint8List.fromList(
      utf8.encode(invocation.prefetchSnapshotJcs),
    );
    final maxMemMib =
        (invocation.memoryLimitBytes + (1024 * 1024 - 1)) ~/ (1024 * 1024);

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'run_wasm',
      'wasm': TransferableTypedData.fromList(<Uint8List>[wasmBytes]),
      'fn_name': invocation.hookFunctionName,
      'input_jcs': TransferableTypedData.fromList(<Uint8List>[inputBytes]),
      'max_fuel': invocation.fuelLimit,
      'max_mem_mib': maxMemMib,
      'timeout_ms': invocation.timeoutMillis,
    });
    final rc = reply['rc']! as int;
    final resBytes = _takeBytes(reply['jcs']);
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
  }

  @override
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(
    ArrowOlapQueryRequest request,
  ) async {
    final sw = Stopwatch()..start();
    final planBytes = Uint8List.fromList(utf8.encode(request.compiledPlanJcs));
    final arrowBytes = Uint8List.fromList(request.arrowInputStreamBytes);

    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'call_unary',
      'op_code': AifinaRsOpCode.queryArrowOlap,
      'req_jcs': TransferableTypedData.fromList(<Uint8List>[planBytes]),
      'req_blob': TransferableTypedData.fromList(<Uint8List>[arrowBytes]),
    });
    final rc = reply['rc']! as int;
    final jcsBytes = _takeBytes(reply['jcs']);
    final outIpc = _takeBytes(reply['blob']);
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
  }

  /// Triggers the process-wide atomic WASM `KillSwitch` via C11 FFI (`0x0402`, `ADR-070`, `M3`).
  ///
  /// Runs out-of-band in an independent background `Isolate` so it immediately interrupts
  /// in-flight WASM hooks even when all pooled worker slots are saturated.
  Future<void> triggerWasmKillSwitch() async {
    final reply = await FfiWorkerPool.runOutOfBandUnaryControl(
      opCode: AifinaRsOpCode.wasmKillSwitch,
      reqJcsBytes: encodeCanonicalJcsUtf8(const <String, Object?>{
        'action': 'trigger',
      }),
    );
    final rc = reply['rc']! as int;
    if (rc != AifinaRsStatus.ok) {
      throw _failureFromBuffer(rc, _takeBytes(reply['jcs']));
    }
  }

  /// Resets the process-wide atomic WASM `KillSwitch` via C11 FFI (`0x0402`, `ADR-070`, `M3`).
  Future<void> resetWasmKillSwitch() async {
    final reply = await FfiWorkerPool.runOutOfBandUnaryControl(
      opCode: AifinaRsOpCode.wasmKillSwitch,
      reqJcsBytes: encodeCanonicalJcsUtf8(const <String, Object?>{
        'action': 'reset',
      }),
    );
    final rc = reply['rc']! as int;
    if (rc != AifinaRsStatus.ok) {
      throw _failureFromBuffer(rc, _takeBytes(reply['jcs']));
    }
  }

  /// Queries whether the process-wide atomic WASM `KillSwitch` is currently triggered (`0x0402`).
  Future<bool> isWasmKillSwitchTriggered() async {
    final reply = await FfiWorkerPool.runOutOfBandUnaryControl(
      opCode: AifinaRsOpCode.wasmKillSwitch,
      reqJcsBytes: encodeCanonicalJcsUtf8(const <String, Object?>{
        'action': 'status',
      }),
    );
    final rc = reply['rc']! as int;
    final jcsBytes = _takeBytes(reply['jcs']);
    if (rc != AifinaRsStatus.ok) {
      throw _failureFromBuffer(rc, jcsBytes);
    }
    final map = _decodeJsonMap(jcsBytes);
    return (map['triggered'] as bool?) ?? false;
  }

  /// Triggers the diagnostic `--release` fault-injection unwind inside `aifina_rs_call_unary(0xFFFF)`
  /// to verify `std::panic::catch_unwind -> 255` (`AIFINA_RS_ERR_PANIC_CAUGHT`) preserves Dart VM
  /// liveness (`P1.4 §4.4`).
  Future<int> triggerFaultInjectionPanic() async {
    final reply = await _pool.runUnary(<String, Object?>{
      'op': 'call_unary',
      'op_code': AifinaRsOpCode.diagFaultInjectPanic,
      'req_jcs': TransferableTypedData.fromList(<Uint8List>[Uint8List(0)]),
      'req_blob': TransferableTypedData.fromList(<Uint8List>[Uint8List(0)]),
    });
    return reply['rc']! as int;
  }
}

Uint8List _takeBytes(Object? raw) {
  if (raw is TransferableTypedData) {
    return raw.materialize().asUint8List();
  }
  if (raw is Uint8List) {
    return raw;
  }
  return Uint8List(0);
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
    mchdGuid:
        (map['guid_36'] as String?) ?? (map['mchd_guid'] as String?) ?? '',
    validFromEpochSeconds: (map['valid_from_unix'] as int?) ?? 0,
    validToEpochSeconds: (map['valid_to_unix'] as int?) ?? 0,
    reasonCode: (map['reason_code'] as String?) ?? rawVerdict,
  );
}
