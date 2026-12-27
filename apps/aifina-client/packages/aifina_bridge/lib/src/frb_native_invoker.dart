/// Production `flutter_rust_bridge` v2.13.0 Native invoker (`FrbNativeRustBridgeInvoker` +
/// `initAifinaRustLib`) built strictly on top of code-generated `AifinaRustLib` (`frb_generated.dart`)
/// and `lib/src/rust/api.dart` (ZERO hand-written `dart:ffi` / `extern "C"` bindings).
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart';

import '../aifina_bridge.dart';
import 'rust/api.dart' as frb_api;
import 'rust/api/grid.dart' as grid_api;

/// Initializes the generated FRB v2 entrypoint [`AifinaRustLib`] once per isolate.
///
/// Uses FRB's built-in Native Assets loader when `libraryPath` and `AIFINA_NATIVE_BRIDGE_LIB` are
/// unset, or [`ExternalLibrary.open`] when an explicit compiled library path is supplied (e.g.
/// integration tests or CLI `--native-lib`).
Future<void> initAifinaRustLib({String? libraryPath}) async {
  if (AifinaRustLib.instance.initialized) return;
  final String? explicitPath = (libraryPath != null && libraryPath.isNotEmpty)
      ? libraryPath
      : Platform.environment['AIFINA_NATIVE_BRIDGE_LIB'];
  if (explicitPath != null && explicitPath.isNotEmpty) {
    await AifinaRustLib.init(
      externalLibrary: ExternalLibrary.open(explicitPath),
    );
    return;
  }
  await AifinaRustLib.init();
}

/// Returns `true` after [`AifinaRustLib.init`] / [`initAifinaRustLib`] has completed.
bool get isAifinaRustLibInitialized => AifinaRustLib.instance.initialized;

/// Explicit 3-slot keystore unlock credential mapped onto FRB v2 `KeystoreUnlockCredential`.
sealed class KeystoreUnlockCredential {
  const KeystoreUnlockCredential();

  frb_api.KeystoreUnlockCredential _toFrb();
}

/// Unlock via `SLOT_1_OS_VAULT`.
final class OsVaultUnlockCredential extends KeystoreUnlockCredential {
  const OsVaultUnlockCredential();

  @override
  frb_api.KeystoreUnlockCredential _toFrb() => const frb_api.KeystoreUnlockCredential(
        kind: frb_api.KeystoreUnlockKind.osVault,
        rebindOsVault: false,
      );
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
  frb_api.KeystoreUnlockCredential _toFrb() => frb_api.KeystoreUnlockCredential(
        kind: frb_api.KeystoreUnlockKind.masterPassword,
        password: password,
        rebindOsVault: rebindOsVault,
      );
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
  frb_api.KeystoreUnlockCredential _toFrb() => frb_api.KeystoreUnlockCredential(
        kind: frb_api.KeystoreUnlockKind.recoveryMnemonic,
        mnemonic24Words: mnemonic24Words,
        newMasterPassword: newMasterPassword,
        rebindOsVault: rebindOsVault,
      );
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

/// Production [`NativeRustBridgeInvoker`] backed by code-generated `flutter_rust_bridge` v2.13.0
/// (`AifinaRustLib` SSE + CST+DCO zero-copy `Uint8List` + explicit `RustOpaque<AifinaLocalCore>`).
final class FrbNativeRustBridgeInvoker implements NativeRustBridgeInvoker {
  FrbNativeRustBridgeInvoker._(this._core);

  final frb_api.AifinaLocalCore _core;
  bool _disposed = false;

  /// Bootstraps a brand-new encrypted standalone database & 3-slot keystore with a user-supplied
  /// master password (`>= 12` bytes) and external `seal.jcs` directory strictly outside `appDataDir`.
  static Future<InitializedNativeCoreResult> initializeLocalCore({
    required String appDataDir,
    required String orgId,
    required String masterPassword,
    required String authoritySealDir,
    String osVaultMode = 'native',
  }) async {
    return _guardFrbCall(() async {
      final frb_api.InitializedLocalCore res = await frb_api.initializeLocalCore(
        appDataDir: appDataDir,
        orgId: orgId,
        osVaultMode: osVaultMode,
        masterPassword: masterPassword,
        authoritySealDir: authoritySealDir,
      );
      return InitializedNativeCoreResult(
        invoker: FrbNativeRustBridgeInvoker._(res.core),
        recoveryMnemonic24Words: res.recoveryMnemonic24Words,
        canonicalDbId: res.canonicalDbId,
        sealPath: res.sealPath,
        writeMode: res.writeMode,
      );
    });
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
    return _guardFrbCall(() async {
      final frb_api.AifinaLocalCore core = await frb_api.openLocalCore(
        appDataDir: appDataDir,
        orgId: orgId,
        osVaultMode: osVaultMode,
        credential: credential._toFrb(),
        authoritySealDir: authoritySealDir,
      );
      final String writeMode = await frb_api.authorityWriteMode(core: core);
      return (
        invoker: FrbNativeRustBridgeInvoker._(core),
        writeMode: writeMode,
      );
    });
  }

  /// Returns the verified `LocalAuthorityAnchor` write mode (`ACTIVE_WRITER` |
  /// `CLONED_INSTANCE_READ_ONLY` | `FENCED_RECONCILIATION_MODE`).
  Future<String> authorityWriteMode() =>
      _guardFrbCall(() => frb_api.authorityWriteMode(core: _core));

  Future<frb_api.GridSession>? _grid;
  Future<frb_api.FormSession>? _form;

  Future<Map<String,Object?>> formRequest(bool edit, String request) => _guardFrbCall(() async {
    final raw=edit ? await grid_api.applyFormEdit(session:await (_form ??= frb_api.openFormSession(core:_core,docType:'ledger.manual_memo')), requestJcs:request) :
      await grid_api.fetchGridWindow(session:await (_grid ??= frb_api.openGridSession(core:_core,viewKey:'reports.card')), requestJcs:request);
    return jsonDecode(raw) as Map<String,Object?>;
  });

  /// Stores raw attachment bytes into Local CAS (`vault://sha256/...`) via FRB v2 CST+DCO.
  Future<String> storeAttachmentBytes(
    Uint8List bytes, {
    required String contentType,
    required String idempotencyKey,
  }) =>
      _guardFrbCall(
        () => frb_api.storeAttachmentBytes(
          core: _core,
          bytes: bytes,
          contentType: contentType,
          idempotencyKey: idempotencyKey,
        ),
      );

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async {
    return _guardFrbCall(() async {
      final Object? rawExpected =
          envelopeJson['expectedVersion'] ?? envelopeJson['expected_version'];
      final BigInt? expectedVersion = switch (rawExpected) {
        final int v => BigInt.from(v),
        final BigInt v => v,
        _ => null,
      };
      final Object? rawProof = envelopeJson['actorProof'] ?? envelopeJson['actor_proof'];
      final frb_api.HumanActorProofDto? proof = rawProof is Map<String, Object?>
          ? frb_api.HumanActorProofDto(
              challengeId: (rawProof['challengeId'] ?? rawProof['challenge_id'] ?? '') as String,
              keyId: (rawProof['keyId'] ?? rawProof['key_id'] ?? '') as String,
              algorithm: (rawProof['algorithm'] ?? '') as String,
              digestHex: (rawProof['digestHex'] ?? rawProof['digest_hex'] ?? '') as String,
              signatureB64:
                  (rawProof['signatureB64'] ?? rawProof['signature_b64'] ?? '') as String,
              attestationLevel:
                  (rawProof['attestationLevel'] ?? rawProof['attestation_level'] ?? '') as String,
            )
          : null;

      final frb_api.CommandEnvelopeDto dto = frb_api.CommandEnvelopeDto(
        cmdId: (envelopeJson['cmdId'] ?? envelopeJson['cmd_id'] ?? '') as String,
        idempotencyKey:
            (envelopeJson['idempotencyKey'] ?? envelopeJson['idempotency_key'] ?? '') as String,
        orgId: (envelopeJson['orgId'] ?? envelopeJson['org_id'] ?? '') as String,
        commandType:
            (envelopeJson['commandType'] ?? envelopeJson['command_type'] ?? '') as String,
        payloadJcs: (envelopeJson['payloadJcs'] ?? envelopeJson['payload_jcs'] ?? '') as String,
        expectedVersion: expectedVersion,
        actorProof: proof,
      );

      final frb_api.CommandReceiptDto receipt = await frb_api.dispatchCommand(
        core: _core,
        envelope: dto,
      );
      return <String, Object?>{
        'cmdReceiptId': receipt.cmdReceiptId,
        'aggregateId': receipt.aggregateId,
        'newVersion': receipt.newVersion.toInt(),
        'idempotencyReplayed': receipt.idempotencyReplayed,
        'committedAtUtcMs': receipt.committedAtUtcMs,
      };
    });
  }

  Future<Map<String,Object?>> readMigration(String key,String filters) =>
      _guardFrbCall(() async =>
          jsonDecode(await frb_api.queryMetadata(core:_core,viewKey:key,filtersJcs:filters)) as Map<String,Object?>);

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    return _guardFrbCall(() async {
      final String schemaJcs = await frb_api.fetchUiSchemaV2(
        core: _core,
        schemaId: schemaId,
      );
      final Object? decoded = jsonDecode(schemaJcs);
      if (decoded is! Map<String, Object?>) {
        throw const FormatException('aifina.frb.expected_json_object');
      }
      return decoded;
    });
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async {
    return _guardFrbCall(() async {
      final (frb_api.BinaryDocumentMeta meta, Uint8List pdfBytes) =
          await frb_api.renderDocumentPdfA(
        core: _core,
        templateId: templateId,
        documentId: documentId,
        standard: standard,
      );
      return (
        meta: BinaryDocumentMeta(
          mimeType: meta.mimeType,
          pdfStandard: meta.pdfStandard,
          sha256Hex: meta.sha256Hex,
          pageCount: meta.pageCount,
        ),
        bytes: pdfBytes,
      );
    });
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) =>
      _guardFrbCall(
        () => frb_api.loadAttachmentBytes(
          core: _core,
          attachmentId: attachmentId,
          maxWidthPx: maxWidthPx,
        ),
      );

  @override
  Stream<IntentEvent> subscribeIntents() => frb_api
      .subscribeIntents(core: _core)
      .map(_mapIntentEvent)
      .handleError((Object err, StackTrace st) {
        throw _translateFrbError(err);
      });

  @override
  Future<Map<String, Object?>> suspendStorage() async {
    return _guardFrbCall(() async {
      final frb_api.ShutdownReport r = await frb_api.suspendStorage(core: _core);
      return _shutdownReportToJson(r);
    });
  }

  @override
  Future<void> resumeStorage() =>
      _guardFrbCall(() => frb_api.resumeStorage(core: _core));

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async {
    return _guardFrbCall(() async {
      final frb_api.ShutdownReport r = await frb_api.shutdownGraceful(
        core: _core,
        timeoutMs: timeoutMs,
      );
      return _shutdownReportToJson(r);
    });
  }

  /// Deterministically disposes the underlying `RustOpaque<AifinaLocalCore>` handle.
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    unawaited(_grid?.then((session)=>session.dispose()));
    unawaited(_form?.then((session)=>session.dispose()));
    _core.dispose();
  }
}

Map<String, Object?> _shutdownReportToJson(frb_api.ShutdownReport r) => <String, Object?>{
      'walBusy': r.walBusy,
      'walLogFrames': r.walLogFrames,
      'walCheckpointedFrames': r.walCheckpointedFrames,
      'openSqliteConnections': r.openSqliteConnections,
      'drainedCleanly': r.drainedCleanly,
    };

IntentEvent _mapIntentEvent(frb_api.IntentEvent ev) => switch (ev.kind) {
      frb_api.IntentEventKind.ledgerInvalidated => IntentEvent(
          kind: 'ledger_invalidated',
          payload: <String, Object?>{
            'orgId': ev.orgId,
            'affectedAccounts': ev.affectedAccounts,
            if (ev.watermarkSeq != null) 'watermarkSeq': ev.watermarkSeq!.toInt(),
          },
        ),
      frb_api.IntentEventKind.syncStateChanged => IntentEvent(
          kind: 'sync_state_changed',
          payload: <String, Object?>{
            'pendingOutboxCount': ev.pendingOutboxCount,
            'isOnline': ev.isOnline,
            'lastSyncedUtcMs': ev.lastSyncedUtcMs,
          },
        ),
      frb_api.IntentEventKind.hardwareTokenStatus => IntentEvent(
          kind: 'hardware_token_status',
          payload: <String, Object?>{
            'slotId': ev.slotId,
            'tokenLabel': ev.tokenLabel,
            'transport': ev.transport,
            'connected': ev.connected,
          },
        ),
      frb_api.IntentEventKind.securityVaultLocked => IntentEvent(
          kind: 'security_vault_locked',
          payload: <String, Object?>{'reason': ev.reason},
        ),
      frb_api.IntentEventKind.walHealthAlert => IntentEvent(
          kind: 'wal_health_alert',
          payload: <String, Object?>{
            'walFrames': ev.walFrames,
            'checkpointOk': ev.checkpointOk,
          },
        ),
    };

Future<T> _guardFrbCall<T>(Future<T> Function() op) async {
  try {
    return await op();
  } on frb_api.ProblemDetailsDto catch (err) {
    throw _problemFromFrb(err);
  } on PanicException catch (err) {
    throw RustPanicContainedException(err.message);
  }
}

Object _translateFrbError(Object err) {
  if (err is frb_api.ProblemDetailsDto) return _problemFromFrb(err);
  if (err is PanicException) return RustPanicContainedException(err.message);
  return err;
}

ProblemDetails _problemFromFrb(frb_api.ProblemDetailsDto dto) => ProblemDetails(
      type: dto.type,
      code: dto.code,
      status: dto.status,
      title: dto.title,
      detail: dto.detail,
      hint: dto.hint,
      instance: dto.instance,
      traceId: dto.traceId,
      fieldErrors: dto.fieldErrors
          .map(
            (frb_api.FieldViolationDto f) => FieldViolationDto(
              fieldPointer: f.fieldPointer,
              code: f.code,
              message: f.message,
            ),
          )
          .toList(growable: false),
    );
