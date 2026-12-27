/// Contracts, immutable DTOs, and formatting helpers for partner service handover
/// (`I43c`, Z96/Z97/Z98/Z100), mirroring accepted `I38`/`I39`/`I43a`/`I43b` contracts:
/// - `POST /api/v1/partner/clients/{clientOrgId}/handover`
/// - `GET /api/v1/partner/clients/{clientOrgId}/handover/status`
///
/// Zero `double`/`num` for money, zero secrets, never sends client-side `isVerifiedEio`.
library;

const String kPartnerHandoverIntent = 'TERMINATE_PARTNER_HANDOVER';
const String kPartnerHandoverStatusSchema = 'partner.handover.status.v1';
const String kPartnerHandoverArchivePath = '/api/v1/org/archive/exports';
const String kPartnerHandoverLocalLimitationMsg =
    'Прямой локальный вызов передачи обслуживания через FRB не подключён в этой сборке. '
    'Доступный проверенный канал: сетевой API (/api/v1/partner/clients/{clientOrgId}/handover).';
const String kPartnerHandoverNoSlaMsg =
    'Обработчик поддержки не назначен — срок восстановления не обещан.';

final RegExp _kSafeHandoverIdRe = RegExp(r'^[A-Za-z0-9._:-]{1,128}$');

int _handoverIdempSeq = 0;

/// Returns `true` only for roles permitted by `handover.rs`/`handover_status.rs` to review or initiate handover.
/// Server still enforces Control Plane owner identity and EGRUL-verified EIO on every call.
bool isHandoverOwnerRole(String role) =>
    role == 'owner' ||
    role == 'builtin.owner' ||
    role == 'OWNER' ||
    role == 'CEO' ||
    role == 'OWNER_CEO';

/// Generates an `Idempotency-Key` matching `aifina-api` Barrier 6 (`16..=128` printable ASCII).
String makeHandoverIdempotencyKey([String prefix = 'handover']) {
  final safePrefix = prefix.replaceAll(RegExp(r'[^A-Za-z0-9._:-]'), '-');
  final capped = safePrefix.length > 48 ? safePrefix.substring(0, 48) : safePrefix;
  final head = capped.isEmpty ? 'handover' : capped;
  final stamp = DateTime.now().toUtc().microsecondsSinceEpoch.toRadixString(36);
  final key = '$head-$stamp-${(++_handoverIdempSeq).toRadixString(36)}';
  final bounded = key.length > 128 ? key.substring(0, 128) : key;
  return bounded.length >= 16 ? bounded : bounded.padRight(16, '0');
}

/// Formats Unix epoch seconds UTC into compact ISO-8601 UTC string (`YYYY-MM-DDTHH:MM:SSZ`).
String formatHandoverUtcSecs(int? epochSecs) {
  if (epochSecs == null) return '—';
  final dt = DateTime.fromMillisecondsSinceEpoch(epochSecs * 1000, isUtc: true);
  final raw = dt.toIso8601String();
  final dot = raw.indexOf('.');
  return dot >= 0 ? '${raw.substring(0, dot)}Z' : raw;
}

String handoverStepLabelRu(String stepName) => switch (stepName) {
  'POD_REVOKE' => 'Отзыв сеансов и разрешений в рабочей базе',
  'KEK_REWRAP' => 'Смена защиты данных (ключ организации)',
  'DIRECT_AXLIC_ISSUE' => 'Выдача прямого доступа (лицензия)',
  'MCHD_REVOKE' => 'Внешний отзыв доверенности (МЧД)',
  _ => stepName,
};

String handoverEffectiveStatusLabelRu(String status) => switch (status) {
  'CONFIRMED' => 'Подтверждено',
  'COMPLETED' => 'Записано в базе',
  'PENDING' => 'Ожидает выполнения',
  'AWAITING_EXECUTOR_RECEIPT' => 'Отметка в базе есть, квитанция исполнителя не получена',
  'AWAITING_EXTERNAL_CONFIRMATION' => 'Ожидает внешнего подтверждения',
  'SUSPENDED_NO_BASIS' => 'Приостановлено: нет основания при отключённой подписке',
  'HOLD_VERIFY_TERM' => 'Удержано: проверить срок',
  'NEEDS_RECONCILE' => 'Требуется сверка документа и журнала',
  _ => status,
};

final class ActiveEngagementView {
  const ActiveEngagementView({
    required this.partnerFirmId,
    required this.grantId,
    required this.engagementEpoch,
    this.partnerTitle,
    this.scopeSummary,
    this.payerLabel,
  });

  final String partnerFirmId;
  final String grantId;
  final int engagementEpoch;
  final String? partnerTitle;
  final String? scopeSummary;
  final String? payerLabel;
}

final class HandoverCommandReceiptView {
  const HandoverCommandReceiptView({
    required this.receiptId,
    required this.idempotencyKey,
    required this.commandType,
    required this.status,
    this.statusCode,
  });

  final String receiptId;
  final String idempotencyKey;
  final String commandType;
  final String status;

  /// Nullable HTTP status code from `public.cmd_receipt.status_code` (`I43A-B1`).
  final int? statusCode;
}

final class HandoverProgressView {
  const HandoverProgressView({
    required this.handoverId,
    required this.idempotencyKey,
    required this.intent,
    required this.partnerFirmId,
    required this.revokedGrantId,
    required this.oldEngagementEpoch,
    required this.newEngagementEpoch,
    required this.status,
    required this.isHistoricalOnly,
    required this.podRevoked,
    required this.kekRewrappedFlag,
    this.legacyStatusNote,
    this.directAxlicId,
  });

  final String handoverId;
  final String idempotencyKey;
  final String intent;
  final String partnerFirmId;
  final String revokedGrantId;
  final int oldEngagementEpoch;
  final int newEngagementEpoch;
  final String status;
  final String? legacyStatusNote;
  final bool isHistoricalOnly;
  final bool podRevoked;
  final bool kekRewrappedFlag;
  final String? directAxlicId;
}

final class HandoverStepView {
  const HandoverStepView({
    required this.stepName,
    required this.dbStatus,
    required this.effectiveStatus,
    required this.receiptConfirmed,
    required this.externalReceiptRequired,
    required this.attemptCount,
    this.detail,
  });

  final String stepName;
  final String dbStatus;
  final String effectiveStatus;
  final bool receiptConfirmed;
  final bool externalReceiptRequired;
  final int attemptCount;
  final String? detail;
}

final class UnavailableStepView {
  const UnavailableStepView({
    required this.step,
    required this.reasonCode,
    required this.detail,
  });

  final String step;
  final String reasonCode;
  final String detail;
}

final class HandoverLicenseBasisView {
  const HandoverLicenseBasisView({
    required this.graceBasisStatus,
    required this.grantGraceMismatch,
    required this.termVerified,
    this.basisStartedAtSecs,
    this.graceUntilSecs,
    this.grantGraceSecs,
    this.paidThroughSecs,
    this.directAxlicId,
  });

  final String graceBasisStatus;
  final int? basisStartedAtSecs;
  final int? graceUntilSecs;
  final int? grantGraceSecs;
  final int? paidThroughSecs;
  final bool grantGraceMismatch;
  final String? directAxlicId;
  final bool termVerified;
}

final class MchdRevocationView {
  const MchdRevocationView({
    required this.taskId,
    required this.status,
    required this.externalConfirmed,
  });

  final String taskId;
  final String status;
  final bool externalConfirmed;
}

final class HandoverStatusResponse {
  const HandoverStatusResponse({
    required this.schema,
    required this.orgId,
    required this.state,
    required this.steps,
    required this.unavailableSteps,
    required this.externalPending,
    required this.nextSafeAction,
    required this.serviceNotice,
    required this.archiveAccessSeparate,
    required this.archivePath,
    required this.checkedAtSecs,
    this.activeEngagement,
    this.handover,
    this.commandReceipt,
    this.licenseBasis,
    this.mchdRevocation,
    this.lastConfirmedStep,
    this.lastConfirmedOperation,
    this.supportChannel,
  });

  final String schema;
  final String orgId;
  final String state;
  final ActiveEngagementView? activeEngagement;
  final HandoverProgressView? handover;
  final HandoverCommandReceiptView? commandReceipt;
  final List<HandoverStepView> steps;
  final List<UnavailableStepView> unavailableSteps;
  final HandoverLicenseBasisView? licenseBasis;
  final MchdRevocationView? mchdRevocation;
  final bool externalPending;
  final String? lastConfirmedStep;
  final String? lastConfirmedOperation;
  final String nextSafeAction;
  final String? supportChannel;
  final String serviceNotice;
  final bool archiveAccessSeparate;
  final String archivePath;
  final int checkedAtSecs;
}

/// Request payload for `POST /api/v1/partner/clients/{clientOrgId}/handover`.
/// Deliberately omits any client-side `isVerifiedEio`: server verifies owner and EGRUL EIO.
final class HandoverConfirmInput {
  const HandoverConfirmInput({
    required this.idempotencyKey,
    required this.expectedPartnerFirmId,
    required this.expectedGrantId,
    required this.expectedEngagementEpoch,
    this.intent = kPartnerHandoverIntent,
  });

  final String idempotencyKey;
  final String intent;
  final String expectedPartnerFirmId;
  final String expectedGrantId;
  final int expectedEngagementEpoch;
}

final class HandoverExecuteResult {
  const HandoverExecuteResult({
    required this.handoverId,
    required this.orgId,
    required this.partnerFirmId,
    required this.newEngagementEpoch,
    required this.mchdRevokeTaskId,
    required this.mchdTaskStatus,
    required this.directAxlicId,
    required this.directAxlicMode,
    required this.graceUntilSecs,
    required this.podRevoked,
    required this.kekRewrapped,
    required this.status,
  });

  final String handoverId;
  final String orgId;
  final String partnerFirmId;
  final int newEngagementEpoch;
  final String mchdRevokeTaskId;
  final String mchdTaskStatus;
  final String directAxlicId;
  final String directAxlicMode;
  final int graceUntilSecs;
  final bool podRevoked;
  final bool kekRewrapped;
  final String status;
}

/// Typed RFC 9457 problem payload returned by `handover.rs` / `handover_status.rs`.
final class HandoverProblemException implements Exception {
  const HandoverProblemException({
    required this.status,
    required this.code,
    required this.detail,
    this.traceId = '',
    this.phase,
    this.commandDispatched,
    this.unavailableStep,
    this.lastConfirmedStep,
    this.supportChannel,
    this.serviceNotice,
    this.nextSafeAction,
    this.idempotencyKey,
  });

  final int status;
  final String code;
  final String detail;
  final String traceId;
  final String? phase;
  final bool? commandDispatched;
  final String? unavailableStep;
  final String? lastConfirmedStep;
  final String? supportChannel;
  final String? serviceNotice;
  final String? nextSafeAction;
  final String? idempotencyKey;

  bool get isDefinitivelyNotDispatched =>
      phase != 'after_dispatch' &&
      commandDispatched != true &&
      (phase == 'before_dispatch' || status == 403 || status == 409);

  @override
  String toString() => '[$status] $code: $detail';
}

enum HandoverAttemptPhase { dispatching, unknownOutcome, confirmed, rejected }

/// Persisted handover attempt pointer (no secrets, no tokens) stored outside destroyed widgets.
final class SavedHandoverAttempt {
  const SavedHandoverAttempt({
    required this.idempotencyKey,
    required this.handoverId,
    required this.expectedPartnerFirmId,
    required this.expectedGrantId,
    required this.expectedEngagementEpoch,
    required this.phase,
  });

  final String idempotencyKey;
  final String handoverId;
  final String expectedPartnerFirmId;
  final String expectedGrantId;
  final int expectedEngagementEpoch;
  final HandoverAttemptPhase phase;
}

/// Safe pointer store surviving panel collapse, resize, and client restart.
abstract interface class PartnerHandoverAttemptStore {
  SavedHandoverAttempt? read(String orgId);
  void write(String orgId, SavedHandoverAttempt? attempt);
}

final class InMemoryPartnerHandoverAttemptStore implements PartnerHandoverAttemptStore {
  final Map<String, SavedHandoverAttempt> _entries = <String, SavedHandoverAttempt>{};

  @override
  SavedHandoverAttempt? read(String orgId) => orgId.isEmpty ? null : _entries[orgId];

  @override
  void write(String orgId, SavedHandoverAttempt? attempt) {
    if (orgId.isEmpty) return;
    if (attempt == null || (attempt.idempotencyKey.isEmpty && attempt.handoverId.isEmpty)) {
      _entries.remove(orgId);
      return;
    }
    final safeKey = _kSafeHandoverIdRe.hasMatch(attempt.idempotencyKey)
        ? attempt.idempotencyKey
        : '';
    final safeHid = _kSafeHandoverIdRe.hasMatch(attempt.handoverId) ? attempt.handoverId : '';
    if (safeKey.isEmpty && safeHid.isEmpty) {
      _entries.remove(orgId);
      return;
    }
    _entries[orgId] = SavedHandoverAttempt(
      idempotencyKey: safeKey,
      handoverId: safeHid,
      expectedPartnerFirmId: attempt.expectedPartnerFirmId.length > 128
          ? attempt.expectedPartnerFirmId.substring(0, 128)
          : attempt.expectedPartnerFirmId,
      expectedGrantId: attempt.expectedGrantId.length > 128
          ? attempt.expectedGrantId.substring(0, 128)
          : attempt.expectedGrantId,
      expectedEngagementEpoch: attempt.expectedEngagementEpoch,
      phase: attempt.phase,
    );
  }
}

abstract interface class PartnerHandoverDataSource {
  Future<HandoverStatusResponse> getStatus({
    required String orgId,
    String? idempotencyKey,
    String? handoverId,
  });

  Future<HandoverExecuteResult> executeHandover({
    required String orgId,
    required HandoverConfirmInput input,
  });
}
