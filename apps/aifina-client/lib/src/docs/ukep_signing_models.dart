/// Wire DTOs, compatibility gate, and ports for UKEP certificate selection,
/// refusal recovery, and verified receipt reading (B62a).
///
/// Mirrors the live backend contracts in:
/// - `crates/aifina-api/src/routes/ukep.rs`
/// - `crates/aifina-api/src/routes/ukep/confirmation_receipt_tests.rs`
/// - `crates/aifina-api/src/routes/action_results.rs` (`evaluate_compatibility`)
/// - `crates/aifina-client-bridge/src/core/ukep.rs`
///
/// Zero `double`/`num` for money; zero test-actor fallback; zero auto-selection.
library;

import '../transport/aifina_transport.dart';

enum UkepCompatibilityMode {
  newClientNewCore('new_client_new_core'),
  oldClientNewCore('old_client_new_core'),
  incompatibleClientCore('incompatible_client_core');

  const UkepCompatibilityMode(this.wire);
  final String wire;
}

final class UkepCompatibilityDecision {
  const UkepCompatibilityDecision({
    required this.mode,
    required this.readAllowed,
    required this.writeAllowed,
    this.actionPrompt,
  });

  final UkepCompatibilityMode mode;
  final bool readAllowed;
  final bool writeAllowed;
  final String? actionPrompt;
}

/// Mirrors `crates/aifina-api/src/routes/action_results.rs::evaluate_compatibility` (Z155).
UkepCompatibilityDecision evaluateUkepClientCompatibility(String clientVersion) {
  switch (clientVersion.trim()) {
    case '1':
    case '1.0':
      return const UkepCompatibilityDecision(
        mode: UkepCompatibilityMode.newClientNewCore,
        readAllowed: true,
        writeAllowed: true,
      );
    case '0.9':
      return const UkepCompatibilityDecision(
        mode: UkepCompatibilityMode.oldClientNewCore,
        readAllowed: true,
        writeAllowed: false,
        actionPrompt: 'Чтение квитанции разрешено; для новой подписи обновите клиент до v1.',
      );
    default:
      return const UkepCompatibilityDecision(
        mode: UkepCompatibilityMode.incompatibleClientCore,
        readAllowed: false,
        writeAllowed: false,
        actionPrompt: 'Версия клиента не поддерживается. Откройте поддерживаемый вход контракта v1.',
      );
  }
}

enum UkepSignViewStatus {
  idle,
  loading,
  ready,
  noSignerDevice,
  signing,
  cancelled,
  pendingRecovery,
  confirmed,
  conflict,
  incompatible,
  forbidden,
  unavailable,
  notFound,
  error,
}

enum UkepVerifiedSignatureStatus {
  none('Не подписан'),
  pendingReceipt('Ожидается проверка квитанции'),
  verified('Подпись подтверждена квитанцией');

  const UkepVerifiedSignatureStatus(this.labelRu);
  final String labelRu;
}

enum UkepSeparateDeliveryStatus {
  notRequested('not_requested', 'Доставка не запрашивалась'),
  queued('queued', 'Доставка в очереди'),
  acceptedByOperator('accepted_by_operator', 'Принято оператором'),
  rejected('rejected', 'Отказано оператором');

  const UkepSeparateDeliveryStatus(this.wire, this.labelRu);
  final String wire;
  final String labelRu;

  static UkepSeparateDeliveryStatus parse(String? raw) {
    for (final v in values) {
      if (v.wire == raw) return v;
    }
    return notRequested;
  }
}

enum UkepArtifactOpenMode { signedOriginal, printedView }

final class UkepCertificateOption {
  const UkepCertificateOption({
    required this.thumbprint,
    required this.subjectLabel,
    required this.issuerLabel,
    required this.validUntil,
    this.isTestActor = false,
  });

  final String thumbprint;
  final String subjectLabel;
  final String issuerLabel;
  final String validUntil;
  final bool isTestActor;
}

final class UkepSigningContext {
  const UkepSigningContext({
    required this.orgId,
    required this.orgTitle,
    required this.actorId,
    required this.signerLabel,
    required this.envelopeId,
    required this.documentTitle,
    required this.documentRevision,
    required this.recipient,
    required this.amount,
    required this.mandateId,
    required this.mandateVersion,
    required this.permissionVersion,
    required this.draftPath,
    required this.lastConfirmedVersion,
    this.signedOriginalRef,
    this.printedViewRef,
    this.expiresAtSecs,
    this.deliveryStatus = UkepSeparateDeliveryStatus.notRequested,
    this.prepareDisabled = false,
  });

  final String orgId;
  final String orgTitle;
  final String actorId;
  final String signerLabel;
  final String envelopeId;
  final String documentTitle;
  final String documentRevision;
  final String recipient;
  final MoneyDto amount;
  final String mandateId;
  final String mandateVersion;
  final String permissionVersion;
  final String draftPath;
  final String? signedOriginalRef;
  final String? printedViewRef;
  final int? expiresAtSecs;
  final String lastConfirmedVersion;
  final UkepSeparateDeliveryStatus deliveryStatus;
  final bool prepareDisabled;
}

/// Verified server receipt mirroring `GET /api/v1/actions/{attemptKey}/result`
/// and `GET /api/v1/edo/signatures?envelopeId=...`.
final class UkepReceiptRecord {
  const UkepReceiptRecord({
    required this.orgId,
    required this.envelopeId,
    required this.attemptKey,
    required this.signatureStatus,
    required this.certThumbprint,
    required this.verified,
    required this.effects,
    this.receiptId,
    this.signatureId,
    this.mandateId,
    this.payloadStreebog256,
    this.signedOriginalRef,
    this.printedViewRef,
    this.deliveryStatus = UkepSeparateDeliveryStatus.notRequested,
    this.idempotencyReplayed = false,
    this.permissionVersion = '',
  });

  final String orgId;
  final String envelopeId;
  final String attemptKey;
  final String? receiptId;
  final String? signatureId;
  final String signatureStatus;
  final String certThumbprint;
  final String? mandateId;
  final String? payloadStreebog256;
  final String? signedOriginalRef;
  final String? printedViewRef;
  final UkepSeparateDeliveryStatus deliveryStatus;
  final bool verified;
  final int effects;
  final bool idempotencyReplayed;
  final String permissionVersion;

  factory UkepReceiptRecord.fromActionResultJson(
    PersonaJson json, {
    required String orgId,
    required String attemptKey,
  }) => UkepReceiptRecord(
    orgId: orgId,
    envelopeId: (json['objectId'] as String?) ?? '',
    attemptKey: attemptKey,
    receiptId: json['receiptId'] as String?,
    signatureId: json['signatureId'] as String?,
    signatureStatus: (json['signatureStatus'] as String?) ?? '',
    certThumbprint: (json['certThumbprint'] as String?) ?? '',
    mandateId: json['mandateId'] as String?,
    payloadStreebog256: json['payloadStreebog256'] as String?,
    signedOriginalRef: json['signedOriginalRef'] as String?,
    printedViewRef: json['printedViewRef'] as String?,
    deliveryStatus: UkepSeparateDeliveryStatus.parse(json['deliveryStatus'] as String?),
    verified: json['result'] == 'accepted' && json['signatureStatus'] == 'CADES_X_LONG_TYPE1',
    effects: json['effects'] is int ? json['effects'] as int : 0,
    idempotencyReplayed: (json['idempotencyReplayed'] as bool?) ?? false,
    permissionVersion: json['policyEpoch'] != null ? 'p${json['policyEpoch']}' : '',
  );
}

final class UkepPendingAttempt {
  const UkepPendingAttempt({
    required this.attemptKey,
    required this.orgId,
    required this.envelopeId,
    required this.documentRevision,
    required this.certThumbprint,
    required this.lastConfirmedVersion,
    required this.startedAtMs,
  });

  final String attemptKey;
  final String orgId;
  final String envelopeId;
  final String documentRevision;
  final String certThumbprint;
  final String lastConfirmedVersion;
  final int startedAtMs;
}

final class UkepSignProblem implements Exception {
  const UkepSignProblem({
    required this.status,
    required this.code,
    required this.message,
    this.supportRef = '',
    this.restrictedNoSigner = false,
    this.draftPath,
  });

  final int status;
  final String code;
  final String message;
  final String supportRef;
  final bool restrictedNoSigner;
  final String? draftPath;

  @override
  String toString() => 'UkepSignProblem($status, $code): $message';
}

final class UkepPrepareResult {
  const UkepPrepareResult({
    required this.signingIntentJws,
    required this.challengeId,
    required this.issuedAtEpochSeconds,
    required this.originalPayloadB64,
    this.ttlSeconds = 60,
    this.challengeJwsCompact = '',
    this.verifiedContext,
  });

  final String signingIntentJws;
  final String challengeId;
  final int issuedAtEpochSeconds;
  final String originalPayloadB64;
  final int ttlSeconds;
  final String challengeJwsCompact;
  final PersonaJson? verifiedContext;
}

sealed class UkepDeviceSignOutcome {
  const UkepDeviceSignOutcome();
}

final class UkepDeviceSigned extends UkepDeviceSignOutcome {
  const UkepDeviceSigned({
    required this.cmsBytes,
    required this.certThumbprint,
    this.approvalSignature,
    this.signedAtEpochSeconds,
  });
  final String cmsBytes;
  final String certThumbprint;
  final String? approvalSignature;
  final int? signedAtEpochSeconds;
}

final class UkepDeviceCancelled extends UkepDeviceSignOutcome {
  const UkepDeviceCancelled();
}

abstract interface class UkepDevicePort {
  Future<bool> probeAvailable();
  Future<List<UkepCertificateOption>> listCertificates();
  Future<UkepDeviceSignOutcome> signChallenge({
    required String envelopeId,
    required String certThumbprint,
    required String signingIntentJws,
  });
}

abstract interface class UkepSigningDataSource {
  Future<List<UkepSigningContext>> listEnvelopes({required String orgId});
  Future<UkepSigningContext> loadContext({
    required String orgId,
    required String envelopeId,
  });
  Future<UkepPrepareResult> prepareSign({
    required String orgId,
    required String envelopeId,
    required String expectedRevision,
    required String attemptKey,
    String certThumbprint = '',
    PersonaJson? binding,
  });
  Future<UkepReceiptRecord> submitSignature({
    required String orgId,
    required String envelopeId,
    required String certThumbprint,
    required String challengeId,
    required int issuedAtEpochSeconds,
    required String signingIntentJws,
    required String cmsBytes,
    required String attemptKey,
    int ttlSeconds = 60,
    String challengeJwsCompact = '',
    String? approvalSignature,
    int? signedAtEpochSeconds,
    PersonaJson? binding,
  });
  Future<UkepReceiptRecord?> readReceiptByAttemptKey({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
  });
  Future<List<UkepReceiptRecord>> listSignatures({
    required String orgId,
    required String envelopeId,
  });
}
