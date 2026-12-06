import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:ffi/ffi.dart';

/// Bounded, reusable background worker `Isolate` pool for C11 FFI execution (`ADR-002`, `M18`).
///
/// Guarantees:
/// - Never spawns more than [maxWorkers] background isolates simultaneously.
/// - Queues excess unary and streaming requests in strict FIFO order without dropping work.
/// - Reuses live worker isolates across calls (zero `Isolate.run` / `Isolate.spawn` churn per call).
/// - Supports clean shutdown via [dispose], terminating all pooled isolates cleanly.
final class FfiWorkerPool {
  /// Creates a bounded worker pool capped at [maxWorkers] isolates.
  FfiWorkerPool({int? maxWorkers})
    : maxWorkers = (maxWorkers ?? Platform.numberOfProcessors.clamp(2, 4))
          .clamp(1, 32);

  /// Maximum concurrent worker isolates allowed in this pool.
  final int maxWorkers;

  final Queue<PooledFfiWorker> _idleWorkers = Queue<PooledFfiWorker>();
  final Queue<Completer<PooledFfiWorker>> _waitQueue =
      Queue<Completer<PooledFfiWorker>>();

  int _totalSpawned = 0;
  int _activeCount = 0;
  int _peakActiveCount = 0;
  int _totalQueuedCount = 0;
  bool _disposed = false;

  /// Number of worker isolates currently leased by in-flight unary calls or streams.
  int get activeWorkers => _activeCount;

  /// Peak concurrent leased workers observed over this pool's lifetime.
  int get peakActiveWorkers => _peakActiveCount;

  /// Total number of live worker isolates currently owned by this pool (`<= maxWorkers`).
  int get totalSpawnedWorkers => _totalSpawned;

  /// Number of requests currently waiting in the FIFO queue.
  int get pendingQueueLength => _waitQueue.length;

  /// Total number of requests that waited in the FIFO queue over this pool's lifetime.
  int get totalQueuedRequests => _totalQueuedCount;

  /// Leases a worker isolate from the pool, waiting in FIFO order if all [maxWorkers] are busy.
  Future<PooledFfiWorker> lease() async {
    if (_disposed) {
      throw StateError('FfiWorkerPool has already been disposed');
    }

    if (_idleWorkers.isNotEmpty) {
      final worker = _idleWorkers.removeFirst();
      _markAcquired();
      return worker;
    }

    if (_totalSpawned < maxWorkers) {
      _totalSpawned += 1;
      _markAcquired();
      try {
        return await PooledFfiWorker._spawn();
      } catch (_) {
        _totalSpawned -= 1;
        _activeCount -= 1;
        rethrow;
      }
    }

    _totalQueuedCount += 1;
    final waiter = Completer<PooledFfiWorker>();
    _waitQueue.addLast(waiter);
    return waiter.future;
  }

  /// Executes a single unary FFI request inside a leased pooled worker and immediately returns
  /// the worker to the pool (waking the next queued waiter if any).
  Future<Map<Object?, Object?>> runUnary(Map<String, Object?> request) async {
    final worker = await lease();
    try {
      return await worker.request(request);
    } finally {
      release(worker);
    }
  }

  /// Executes an out-of-band control unary FFI call (such as `AifinaRsOpCode.wasmKillSwitch`)
  /// in an independent background `Isolate` so it NEVER queues behind busy pooled compute workers.
  static Future<Map<Object?, Object?>> runOutOfBandUnaryControl({
    required int opCode,
    required Uint8List reqJcsBytes,
  }) {
    final transferred = _transfer(Uint8List.fromList(reqJcsBytes));
    return Isolate.run<Map<Object?, Object?>>(() {
      final jcsBytes = transferred.materialize().asUint8List();
      final arena = Arena();
      try {
        final jcsSlice = allocSlice(arena, jcsBytes);
        final blobSlice = allocSlice(arena, Uint8List(0));
        final outJcs = arena<AifinaRsBuffer>();
        final outBlob = arena<AifinaRsBuffer>();
        outJcs.ref.ptr = nullptr;
        outBlob.ref.ptr = nullptr;
        try {
          final rc = aifinaRsCallUnary(
            opCode,
            jcsSlice.ref,
            blobSlice.ref,
            outJcs,
            outBlob,
          );
          final jcs = copyAifinaBufferBytes(outJcs.ref);
          final blob = copyAifinaBufferBytes(outBlob.ref);
          return <String, Object?>{
            'rc': rc,
            'jcs': _transfer(jcs),
            'blob': _transfer(blob),
          };
        } finally {
          aifinaRsFreeBuffer(outJcs.ref);
          aifinaRsFreeBuffer(outBlob.ref);
        }
      } finally {
        arena.releaseAll();
      }
    });
  }

  /// Releases a leased worker back to the pool (or transfers it directly to the next FIFO waiter).
  void release(PooledFfiWorker worker) {
    if (worker.isClosed) {
      _totalSpawned = (_totalSpawned - 1).clamp(0, maxWorkers);
      _activeCount = (_activeCount - 1).clamp(0, maxWorkers);
      _pumpWaiterAfterWorkerExit();
      return;
    }

    if (_disposed) {
      _activeCount = (_activeCount - 1).clamp(0, maxWorkers);
      _totalSpawned = (_totalSpawned - 1).clamp(0, maxWorkers);
      unawaited(worker.shutdown());
      return;
    }

    while (_waitQueue.isNotEmpty) {
      final next = _waitQueue.removeFirst();
      if (!next.isCompleted) {
        next.complete(worker);
        return;
      }
    }

    _activeCount = (_activeCount - 1).clamp(0, maxWorkers);
    _idleWorkers.addLast(worker);
  }

  /// Gracefully shuts down all idle worker isolates (and marks the pool disposed so any in-flight
  /// leased workers shut down immediately on release).
  Future<void> dispose() async {
    if (_disposed) {
      return;
    }
    _disposed = true;

    while (_waitQueue.isNotEmpty) {
      final waiter = _waitQueue.removeFirst();
      if (!waiter.isCompleted) {
        waiter.completeError(
          StateError('FfiWorkerPool disposed while request was queued'),
        );
      }
    }

    final toShutdown = <PooledFfiWorker>[];
    while (_idleWorkers.isNotEmpty) {
      toShutdown.add(_idleWorkers.removeFirst());
      _totalSpawned = (_totalSpawned - 1).clamp(0, maxWorkers);
    }
    await Future.wait(toShutdown.map((w) => w.shutdown()));
  }

  void _markAcquired() {
    _activeCount += 1;
    if (_activeCount > _peakActiveCount) {
      _peakActiveCount = _activeCount;
    }
  }

  void _pumpWaiterAfterWorkerExit() {
    if (_disposed || _waitQueue.isEmpty || _totalSpawned >= maxWorkers) {
      return;
    }
    final waiter = _waitQueue.removeFirst();
    if (waiter.isCompleted) {
      return;
    }
    _totalSpawned += 1;
    _markAcquired();
    unawaited(
      PooledFfiWorker._spawn().then(
        (worker) {
          if (!waiter.isCompleted) {
            waiter.complete(worker);
          } else {
            release(worker);
          }
        },
        onError: (Object err, StackTrace st) {
          _totalSpawned = (_totalSpawned - 1).clamp(0, maxWorkers);
          _activeCount = (_activeCount - 1).clamp(0, maxWorkers);
          if (!waiter.isCompleted) {
            waiter.completeError(err, st);
          }
        },
      ),
    );
  }
}

/// A single persistent background worker `Isolate` owned by [FfiWorkerPool].
final class PooledFfiWorker {
  PooledFfiWorker._(this._isolate, this._cmdPort);

  final Isolate _isolate;
  final SendPort _cmdPort;
  bool _closed = false;

  /// Whether this worker isolate has been shut down.
  bool get isClosed => _closed;

  static Future<PooledFfiWorker> _spawn() async {
    final handshake = ReceivePort();
    try {
      final isolate = await Isolate.spawn<SendPort>(
        _pooledFfiWorkerMain,
        handshake.sendPort,
      );
      final cmdPort = (await handshake.first) as SendPort;
      return PooledFfiWorker._(isolate, cmdPort);
    } finally {
      handshake.close();
    }
  }

  /// Sends a synchronous command to this leased worker and awaits its reply map.
  Future<Map<Object?, Object?>> request(Map<String, Object?> payload) async {
    if (_closed) {
      throw StateError('PooledFfiWorker is already closed');
    }
    final replyPort = ReceivePort();
    try {
      _cmdPort.send(<String, Object?>{
        ...payload,
        'reply_port': replyPort.sendPort,
      });
      final raw = await replyPort.first;
      if (raw is Map<Object?, Object?>) {
        return raw;
      }
      throw StateError('Unexpected FFI worker reply: $raw');
    } finally {
      replyPort.close();
    }
  }

  /// Shuts down this worker isolate cleanly, ensuring any active XLSX handle is aborted.
  Future<void> shutdown() async {
    if (_closed) {
      return;
    }
    _closed = true;
    final ackPort = ReceivePort();
    try {
      _cmdPort.send(<String, Object?>{
        'op': 'shutdown',
        'reply_port': ackPort.sendPort,
      });
      await ackPort.first.timeout(const Duration(seconds: 3));
    } on TimeoutException {
      _isolate.kill(priority: Isolate.immediate);
    } finally {
      ackPort.close();
    }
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

  bool abortNow() {
    if (!_closed && ptr != nullptr) {
      _closed = true;
      _finalizer.detach(this);
      final raw = ptr;
      ptr = nullptr;
      aifinaRsXlsxAbort(raw);
      return true;
    }
    return false;
  }
}

Uint8List _materialize(Object? raw) {
  if (raw == null) {
    return Uint8List(0);
  }
  if (raw is TransferableTypedData) {
    return raw.materialize().asUint8List();
  }
  if (raw is Uint8List) {
    return raw;
  }
  return Uint8List(0);
}

TransferableTypedData _transfer(Uint8List bytes) =>
    TransferableTypedData.fromList(<Uint8List>[bytes]);

void _pooledFfiWorkerMain(SendPort initReplyPort) {
  final cmdPort = ReceivePort();
  initReplyPort.send(cmdPort.sendPort);

  _ManagedXlsxWriter? activeXlsx;

  cmdPort.listen((Object? rawMsg) {
    if (rawMsg is! Map<Object?, Object?>) {
      return;
    }
    final op = rawMsg['op'] as String?;
    final replyPort = rawMsg['reply_port'] as SendPort?;

    if (op == 'shutdown') {
      activeXlsx?.abortNow();
      activeXlsx = null;
      replyPort?.send(<String, Object?>{'ok': true});
      cmdPort.close();
      return;
    }

    if (replyPort == null) {
      return;
    }

    try {
      switch (op) {
        case 'render_typst':
          final tpl = _materialize(rawMsg['template_bundle']);
          final inputs = _materialize(rawMsg['inputs_jcs']);
          final xml = _materialize(rawMsg['embedded_xml']);
          final profile = rawMsg['profile']! as int;
          final arena = Arena();
          try {
            final tplSlice = allocSlice(arena, tpl);
            final inSlice = allocSlice(arena, inputs);
            final xmlSlice = allocSlice(arena, xml);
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
              final pdf = copyAifinaBufferBytes(outPdf.ref);
              final diag = copyAifinaBufferBytes(outDiag.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'blob': _transfer(pdf),
                'jcs': _transfer(diag),
              });
            } finally {
              aifinaRsFreeBuffer(outPdf.ref);
              aifinaRsFreeBuffer(outDiag.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'parse_calamine':
          final wb = _materialize(rawMsg['workbook']);
          final opts = _materialize(rawMsg['options']);
          final arena = Arena();
          try {
            final wbSlice = allocSlice(arena, wb);
            final optsSlice = allocSlice(arena, opts);
            final outNdjson = arena<AifinaRsBuffer>();
            outNdjson.ref.ptr = nullptr;
            try {
              final rc = aifinaRsParseCalamineSheet(
                wbSlice.ref,
                optsSlice.ref,
                outNdjson,
              );
              final out = copyAifinaBufferBytes(outNdjson.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'jcs': _transfer(out),
              });
            } finally {
              aifinaRsFreeBuffer(outNdjson.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'validate_xml_xsd':
          final xml = _materialize(rawMsg['xml']);
          final pack = _materialize(rawMsg['catalog_pack']);
          final arena = Arena();
          try {
            final xmlSlice = allocSlice(arena, xml);
            final packSlice = allocSlice(arena, pack);
            final outReport = arena<AifinaRsBuffer>();
            outReport.ref.ptr = nullptr;
            try {
              final rc = aifinaRsValidateXmlXsd(
                xmlSlice.ref,
                packSlice.ref,
                outReport,
              );
              final out = copyAifinaBufferBytes(outReport.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'jcs': _transfer(out),
              });
            } finally {
              aifinaRsFreeBuffer(outReport.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'enhance_cades':
          final content = _materialize(rawMsg['content']);
          final bes = _materialize(rawMsg['bes']);
          final bundle = _materialize(rawMsg['bundle_jcs']);
          final targetProfile = rawMsg['target_profile']! as int;
          final arena = Arena();
          try {
            final cSlice = allocSlice(arena, content);
            final besSlice = allocSlice(arena, bes);
            final bSlice = allocSlice(arena, bundle);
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
              final der = copyAifinaBufferBytes(outDer.ref);
              final audit = copyAifinaBufferBytes(outAudit.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'blob': _transfer(der),
                'jcs': _transfer(audit),
              });
            } finally {
              aifinaRsFreeBuffer(outDer.ref);
              aifinaRsFreeBuffer(outAudit.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'storage_safety':
          final dbPath = rawMsg['db_path']! as String;
          final acquireLock = rawMsg['acquire_lock']! as bool;
          final arena = Arena();
          try {
            final pathPtr = dbPath.toNativeUtf8(allocator: arena);
            final outDiag = arena<AifinaRsBuffer>();
            outDiag.ref.ptr = nullptr;
            try {
              final rc = aifinaRsCheckStorageSafety(
                pathPtr,
                acquireLock,
                outDiag,
              );
              final diag = copyAifinaBufferBytes(outDiag.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'jcs': _transfer(diag),
              });
            } finally {
              aifinaRsFreeBuffer(outDiag.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'run_wasm':
          final wasm = _materialize(rawMsg['wasm']);
          final fnName = rawMsg['fn_name']! as String;
          final inputJcs = _materialize(rawMsg['input_jcs']);
          final maxFuel = rawMsg['max_fuel']! as int;
          final maxMemMib = rawMsg['max_mem_mib']! as int;
          final timeoutMs = rawMsg['timeout_ms']! as int;
          final arena = Arena();
          try {
            final wasmSlice = allocSlice(arena, wasm);
            final fnPtr = fnName.toNativeUtf8(allocator: arena);
            final inputSlice = allocSlice(arena, inputJcs);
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
              final res = copyAifinaBufferBytes(outRes.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'jcs': _transfer(res),
              });
            } finally {
              aifinaRsFreeBuffer(outRes.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'call_unary':
          final opCode = rawMsg['op_code']! as int;
          final reqJcs = _materialize(rawMsg['req_jcs']);
          final reqBlob = _materialize(rawMsg['req_blob']);
          final arena = Arena();
          try {
            final jcsSlice = allocSlice(arena, reqJcs);
            final blobSlice = allocSlice(arena, reqBlob);
            final outJcs = arena<AifinaRsBuffer>();
            final outBlob = arena<AifinaRsBuffer>();
            outJcs.ref.ptr = nullptr;
            outBlob.ref.ptr = nullptr;
            try {
              final rc = aifinaRsCallUnary(
                opCode,
                jcsSlice.ref,
                blobSlice.ref,
                outJcs,
                outBlob,
              );
              final jcs = copyAifinaBufferBytes(outJcs.ref);
              final blob = copyAifinaBufferBytes(outBlob.ref);
              replyPort.send(<String, Object?>{
                'rc': rc,
                'jcs': _transfer(jcs),
                'blob': _transfer(blob),
              });
            } finally {
              aifinaRsFreeBuffer(outJcs.ref);
              aifinaRsFreeBuffer(outBlob.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'xlsx_begin':
          activeXlsx?.abortNow();
          activeXlsx = null;
          final specBytes = _materialize(rawMsg['spec_jcs']);
          final arena = Arena();
          try {
            final specSlice = allocSlice(arena, specBytes);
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
              final diag = copyAifinaBufferBytes(outDiag.ref);
              if (rc == AifinaRsStatus.ok && outWriter.value != nullptr) {
                activeXlsx = _ManagedXlsxWriter(outWriter.value);
              }
              replyPort.send(<String, Object?>{
                'rc': rc,
                'opened': activeXlsx != null,
                'jcs': _transfer(diag),
              });
            } finally {
              aifinaRsFreeBuffer(outDiag.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'xlsx_push':
          final active = activeXlsx;
          if (active == null || active.ptr == nullptr) {
            replyPort.send(<String, Object?>{
              'rc': AifinaRsStatus.errXlsxStreamIoFailed,
              'jcs': _transfer(
                Uint8List.fromList(
                  utf8.encode('{"error":"XLSX writer handle is not open"}'),
                ),
              ),
            });
            break;
          }
          final batchBytes = _materialize(rawMsg['batch']);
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
              final chunk = copyAifinaBufferBytes(outChunk.ref);
              if (rc != AifinaRsStatus.ok) {
                active.abortNow();
                activeXlsx = null;
              }
              replyPort.send(<String, Object?>{
                'rc': rc,
                'blob': _transfer(chunk),
              });
            } finally {
              aifinaRsFreeBuffer(outChunk.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'xlsx_finish':
          final active = activeXlsx;
          activeXlsx = null;
          if (active == null || active.ptr == nullptr) {
            replyPort.send(<String, Object?>{
              'rc': AifinaRsStatus.ok,
              'blob': _transfer(Uint8List(0)),
              'jcs': _transfer(Uint8List(0)),
            });
            break;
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
              replyPort.send(<String, Object?>{
                'rc': rc,
                'blob': _transfer(finalBytes),
                'jcs': _transfer(statsBytes),
              });
            } finally {
              aifinaRsFreeBuffer(outFinal.ref);
              aifinaRsFreeBuffer(outStats.ref);
            }
          } finally {
            arena.releaseAll();
          }

        case 'xlsx_abort':
          final didAbort = activeXlsx?.abortNow() ?? false;
          activeXlsx = null;
          replyPort.send(<String, Object?>{'aborted': didAbort});

        default:
          replyPort.send(<String, Object?>{
            'rc': AifinaRsStatus.errInvalidJcsInput,
            'jcs': _transfer(
              Uint8List.fromList(utf8.encode('{"error":"unknown worker op"}')),
            ),
          });
      }
    } catch (err) {
      replyPort.send(<String, Object?>{
        'rc': AifinaRsStatus.errPanicCaught,
        'jcs': _transfer(
          Uint8List.fromList(utf8.encode('{"error":"$err"}')),
        ),
      });
    }
  });
}
