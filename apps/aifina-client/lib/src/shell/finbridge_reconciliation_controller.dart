/// Controller and wire-contract models for FinBridge three-way reconciliation (`H14b`).
///
/// Mirrors the live Rust backend contracts:
/// - `crates/aifina-store-sqlite/src/adapters/finbridge/checkpoint.rs`
///   (`ThreeWayReceiptRecord`, `StoredExposureBasis`, `StoredAdjustment`,
///   `StoredDonorExposure`, `StoredExposureDiff`, `legacy_three_way_json`)
/// - `crates/aifina-store-sqlite/src/adapters/finbridge/read.rs`
///   (`finbridge.effects` `QueryPage` payload)
/// - `crates/aifina-bridges/src/finbridge/domain/accounting.rs`
///   (`ThreeWayStatus`, `ExposureKind`, `BalanceSide`)
///
/// Zero `double`/`num` for money: all minor units and cursors are canonical
/// decimal strings evaluated via `BigInt`.
/// Read-only B3 mode: never sends ACKs and never writes to the working DB.
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';

const String kFbScreenId = 'aifina.finbridge.reconciliation';
const String kFbThreeWaySchemaVersion = 'finbridge.three_way_recon.v1';
const String kFbLegacyTwoOfThreeSchema = 'legacy.2of3';
const String kFbLegacyTwoOfThreeLabel = 'Проверены две суммы из трёх';

const String kFbUnconfiguredMessage =
    'HTTP-маршрут чтения сверки finbridge.effects и назначения дел не подключён в aifina-api '
    '(сейчас зарегистрирован только POST /api/v1/seams/finbridge/wakeup). '
    'Показано состояние ожидания подключения источника.';
const String kFbForbiddenMessage =
    'Недостаточно прав для просмотра сверки и оснований обмена (требуется seams.finbridge.read). '
    'Запросите доступ у администратора организации.';
const String kFbForeignScopeMessage =
    'Ответ другой организации, подписки или валюты отклонён. Текущая сверка не изменена.';
const String kFbEmptyMessage =
    'По выбранной подписке, валюте и срезу H квитанций сверки и открытых расхождений не найдено.';
const String kFbMissingFactMessage =
    'Запрошенное основание недоступно или скрыто правами. Автоподмена другой строкой запрещена.';
const String kFbB3ReadOnlyNotice =
    'Режим сравнения B3: запись в рабочую базу и отправка ACK запрещены. '
    'Повторное чтение среза H не формирует проводок.';
const String kFbUnknownOutcomeMessage =
    'Ответ после назначения дела потерян. Не отправляйте повторно новым ключом — '
    'проверьте исход команды по сохранённой попытке.';
const String kFbAssignForbiddenMessage =
    'Недостаточно прав для назначения дела на разбор (требуется seams.finbridge.manage).';
const String kFbCurrencyMixMessage =
    'Обнаружено смешение валют. Суммирование разных валют запрещено; выберите одну валюту среза.';
const String kFbOldClientReadOnlyMessage =
    'Старая квитанция проверила только две суммы из трёх. Переход по ней запрещён.';
const String kFbServiceUnavailableMessage =
    'Сервис сверки временно недоступен. Прежние критерии и сохранённая попытка сохранены.';

const List<String> kFbQuarantineReasons = <String>[
  'UNKNOWN_SCHEMA_VERSION',
  'MISSING_ORIGINAL_FACT_REF',
  'PAYLOAD_CONFLICT_SAME_FACT_REF',
  'VAT_HINT_MISMATCH',
];

const Map<String, String> kFbQuarantineReasonLabels = <String, String>{
  'UNKNOWN_SCHEMA_VERSION': 'Подтверждена будущая версия',
  'MISSING_ORIGINAL_FACT_REF': 'Нет исходного факта',
  'PAYLOAD_CONFLICT_SAME_FACT_REF': 'Тот же ключ с другой экономикой',
  'VAT_HINT_MISMATCH': 'Подсказка НДС противоречит правилу',
  'DIGEST_MISMATCH': 'Несоответствие контрольной суммы',
  'UNMAPPED_ORG': 'Организация не сопоставлена',
};

const Map<String, String> kFbResponsibleRoleLabels = <String, String>{
  'integrator': 'Интегратор',
  'accountant': 'Бухгалтер',
  'source_owner': 'Владелец источника',
  'methodologist': 'Методолог',
  'chief_accountant': 'Главбух',
};

const Map<String, String> kFbExposureKindLabels = <String, String>{
  'OVER_CAPTURE': 'Превышение списания (over_capture)',
  'OVER_REFUND': 'Превышение возврата (over_refund)',
  'DISCREPANCY_SHORTAGE': 'Недостача / спорное основание (−)',
  'DISCREPANCY_EXCESS': 'Излишек / спорное основание (+)',
};

String fbResponsibleRoleForReason(String reason) => switch (reason) {
  'UNKNOWN_SCHEMA_VERSION' => 'integrator',
  'MISSING_ORIGINAL_FACT_REF' => 'accountant',
  'PAYLOAD_CONFLICT_SAME_FACT_REF' => 'source_owner',
  'VAT_HINT_MISMATCH' => 'methodologist',
  _ => '',
};

final RegExp _kCanonicalIntRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _kSafeCurrencyRe = RegExp(r'^[A-Z]{3}$');
final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,96}$');

BigInt? parseFbInt(String? raw) {
  if (raw == null) return null;
  final trimmed = raw.trim();
  if (!_kCanonicalIntRe.hasMatch(trimmed)) return null;
  return BigInt.tryParse(trimmed);
}

String? _readFbDec(Object? raw, {String? fallback}) {
  if (raw is String) {
    final trimmed = raw.trim();
    if (parseFbInt(trimmed) != null) return trimmed;
  }
  return fallback;
}

String _readFbStr(Object? raw, {String fallback = ''}) =>
    raw is String ? raw.trim() : fallback;

String _safeFbErrCode(Object failure) {
  if (failure is ProblemDetails && _kSafeCodeRe.hasMatch(failure.code)) {
    return failure.code;
  }
  return '';
}

String _safeFbSupportRef(Object failure) {
  if (failure is ProblemDetails) {
    final t = failure.traceId.trim();
    if (_kSafeRefRe.hasMatch(t)) return t;
  }
  return '';
}

bool _isFbAuthFailure(Object failure) {
  if (failure is! ProblemDetails) return false;
  return failure.status == 401 ||
      failure.status == 403 ||
      failure.code.startsWith('aifina.auth.') ||
      failure.code.startsWith('aifina.authz.') ||
      failure.code.startsWith('axioma.auth.');
}

bool _isFbUnconfiguredFailure(Object failure) {
  if (failure is! ProblemDetails) return false;
  return failure.status == 404 || failure.status == 501;
}

bool _isFbNetworkOrUnavailable(Object failure) {
  if (failure is TimeoutException || failure is IOException) return true;
  if (failure is ProblemDetails) {
    if (_isFbAuthFailure(failure) || _isFbUnconfiguredFailure(failure)) return false;
    return failure.retryable ||
        failure.status == 0 ||
        failure.status == 408 ||
        failure.status == 429 ||
        failure.status >= 500 ||
        failure.code.contains('network') ||
        failure.code.contains('timeout') ||
        failure.code.contains('unavailable');
  }
  return false;
}

String fbScopeKeyForFact(String orgId, String streamId, String sourceFactRef) =>
    '$orgId:$streamId:$sourceFactRef';

String formatFbSignedKopecks(String minorStr) {
  final parsed = parseFbInt(minorStr);
  if (parsed == null) return '—';
  if (parsed > BigInt.zero) return '+$parsed';
  if (parsed < BigInt.zero) return '−${-parsed}';
  return '0';
}

String formatFbSignedMinor(String minorStr, String currency) {
  final parsed = parseFbInt(minorStr);
  if (parsed == null) return '—';
  final safeCur = _kSafeCurrencyRe.hasMatch(currency) ? currency : 'RUB';
  final scale = iso4217MinorDigits(safeCur);
  final neg = parsed.isNegative;
  final digits = (neg ? -parsed : parsed).toString();
  final String body;
  if (scale == 0) {
    body = digits;
  } else {
    final padded = digits.padLeft(scale + 1, '0');
    final split = padded.length - scale;
    body = '${padded.substring(0, split)},${padded.substring(split)}';
  }
  final sign = neg
      ? '−'
      : parsed > BigInt.zero
          ? '+'
          : '';
  return '$sign$body $safeCur';
}

enum FbThreeWayStatus {
  incompleteTwoOfThree,
  unverifiedRulePending,
  verified,
  driftDetected,
}

enum FbVerdictKind {
  incompleteTwoOfThree,
  unverifiedRulePending,
  verified,
  driftDetected,
  incompleteLag,
}

enum FbTab { overview, exposures, openings, receipts }

enum FbLoadStatus { idle, unconfigured, loading, ready, empty, forbidden, error }

enum FbAttemptStatus { submitting, unknownOutcome, accepted, rejectedNoEffect }

FbThreeWayStatus _normalizeFbStatus(String raw) => switch (raw) {
  'VERIFIED' => FbThreeWayStatus.verified,
  'DRIFT_DETECTED' => FbThreeWayStatus.driftDetected,
  'UNVERIFIED_RULE_PENDING' => FbThreeWayStatus.unverifiedRulePending,
  _ => FbThreeWayStatus.incompleteTwoOfThree,
};

String fbLabelForThreeWayStatus(FbThreeWayStatus status) => switch (status) {
  FbThreeWayStatus.incompleteTwoOfThree => kFbLegacyTwoOfThreeLabel,
  FbThreeWayStatus.unverifiedRulePending => 'Не проверено',
  FbThreeWayStatus.verified => 'Сверено',
  FbThreeWayStatus.driftDetected => 'Есть расхождения',
};

final class FbExposureBasis {
  const FbExposureBasis({
    required this.sourceFactRef,
    required this.cursor,
    required this.kind,
    required this.account,
    required this.amount,
  });

  final String sourceFactRef;
  final String cursor;
  final String kind;
  final String account;
  final String amount;
}

final class FbAdjustment {
  const FbAdjustment({
    required this.sourceFactRef,
    required this.cursor,
    required this.debitAccount,
    required this.creditAccount,
    required this.side,
    required this.amount,
    required this.exposureKind,
  });

  final String sourceFactRef;
  final String cursor;
  final String debitAccount;
  final String creditAccount;
  final String side;
  final String amount;
  final String exposureKind;
}

final class FbDonorExposure {
  const FbDonorExposure({
    required this.sourceFactRef,
    required this.kind,
    required this.amount,
  });

  final String sourceFactRef;
  final String kind;
  final String amount;
}

final class FbExposureDiff {
  const FbExposureDiff({
    required this.sourceFactRef,
    required this.kind,
    required this.localAmount,
    required this.donorAmount,
    required this.delta,
  });

  final String sourceFactRef;
  final String kind;
  final String localAmount;
  final String donorAmount;
  final String delta;
}

final class FbCorrectiveFact {
  const FbCorrectiveFact({
    required this.sourceFactRef,
    required this.cursor,
    required this.summary,
  });

  final String sourceFactRef;
  final String cursor;
  final String summary;
}

final class FbThreeWayReceipt {
  const FbThreeWayReceipt({
    required this.schemaVersion,
    required this.ruleVersion,
    required this.methodologistApproved,
    required this.currency,
    required this.cutoffCursor,
    required this.effectVersion,
    required this.deltaReceivables,
    required this.deltaUnappliedCash,
    required this.deltaExposures,
    required this.localOpenExposuresTotal,
    required this.donorOpenExposuresTotal,
    required this.itemizedChecked,
    required this.localExposures,
    required this.adjustments,
    required this.donorExposures,
    required this.exposureDiffs,
    required this.status,
    required this.completenessLabel,
    required this.cutoverAllowed,
    required this.checkedAtUtcMs,
    required this.authenticated,
    required this.legacyTwoOfThree,
    this.reconId = '',
  });

  final String schemaVersion;
  final String ruleVersion;
  final bool methodologistApproved;
  final String currency;
  final String cutoffCursor;
  final String effectVersion;
  final String deltaReceivables;
  final String deltaUnappliedCash;
  final String? deltaExposures;
  final String localOpenExposuresTotal;
  final String? donorOpenExposuresTotal;
  final bool itemizedChecked;
  final List<FbExposureBasis> localExposures;
  final List<FbAdjustment> adjustments;
  final List<FbDonorExposure>? donorExposures;
  final List<FbExposureDiff> exposureDiffs;
  final FbThreeWayStatus status;
  final String completenessLabel;
  final bool cutoverAllowed;
  final String checkedAtUtcMs;
  final bool authenticated;
  final bool legacyTwoOfThree;
  final String reconId;

  FbThreeWayReceipt copyWith({
    String? deltaReceivables,
    String? deltaUnappliedCash,
  }) => FbThreeWayReceipt(
    schemaVersion: schemaVersion,
    ruleVersion: ruleVersion,
    methodologistApproved: methodologistApproved,
    currency: currency,
    cutoffCursor: cutoffCursor,
    effectVersion: effectVersion,
    deltaReceivables: deltaReceivables ?? this.deltaReceivables,
    deltaUnappliedCash: deltaUnappliedCash ?? this.deltaUnappliedCash,
    deltaExposures: deltaExposures,
    localOpenExposuresTotal: localOpenExposuresTotal,
    donorOpenExposuresTotal: donorOpenExposuresTotal,
    itemizedChecked: itemizedChecked,
    localExposures: localExposures,
    adjustments: adjustments,
    donorExposures: donorExposures,
    exposureDiffs: exposureDiffs,
    status: status,
    completenessLabel: completenessLabel,
    cutoverAllowed: cutoverAllowed,
    checkedAtUtcMs: checkedAtUtcMs,
    authenticated: authenticated,
    legacyTwoOfThree: legacyTwoOfThree,
    reconId: reconId,
  );
}

final class FbCheckpointSummary {
  const FbCheckpointSummary({
    this.id = '',
    required this.authenticated,
    required this.currency,
    required this.openAr,
    required this.unappliedCash,
    required this.exposure,
    required this.glAr,
    required this.netFx,
    required this.glCash,
    required this.quarantineAr,
    required this.quarantineCash,
    required this.delta6201,
    required this.delta6202,
    required this.checkedMs,
  });

  final String id;
  final bool authenticated;
  final String currency;
  final String openAr;
  final String unappliedCash;
  final String exposure;
  final String glAr;
  final String netFx;
  final String glCash;
  final String quarantineAr;
  final String quarantineCash;
  final String delta6201;
  final String delta6202;
  final String checkedMs;
}

final class FbOpeningItem {
  const FbOpeningItem({
    required this.id,
    required this.sourceFactRef,
    required this.cursor,
    required this.quarantineReasonCode,
    required this.responsibleRole,
    required this.currency,
    required this.arDeltaMinor,
    required this.cashDeltaMinor,
    required this.deltaBasisSummary,
    this.caseId = '',
    this.assignedTo = '',
    this.status = '',
    this.attemptRef = '',
  });

  final String id;
  final String sourceFactRef;
  final String cursor;
  final String quarantineReasonCode;
  final String responsibleRole;
  final String currency;
  final String arDeltaMinor;
  final String cashDeltaMinor;
  final String deltaBasisSummary;
  final String caseId;
  final String assignedTo;
  final String status;
  final String attemptRef;

  FbOpeningItem copyWith({
    String? caseId,
    String? assignedTo,
    String? status,
    String? attemptRef,
  }) => FbOpeningItem(
    id: id,
    sourceFactRef: sourceFactRef,
    cursor: cursor,
    quarantineReasonCode: quarantineReasonCode,
    responsibleRole: responsibleRole,
    currency: currency,
    arDeltaMinor: arDeltaMinor,
    cashDeltaMinor: cashDeltaMinor,
    deltaBasisSummary: deltaBasisSummary,
    caseId: caseId ?? this.caseId,
    assignedTo: assignedTo ?? this.assignedTo,
    status: status ?? this.status,
    attemptRef: attemptRef ?? this.attemptRef,
  );
}

final class FbEffectsSnapshot {
  const FbEffectsSnapshot({
    required this.orgId,
    required this.streamId,
    required this.currency,
    required this.cutoffCursor,
    required this.effectVersion,
    required this.processed,
    required this.pending,
    required this.confirmed,
    required this.lag,
    required this.knownTail,
    required this.complete,
    required this.syncStatus,
    this.ownerId = '',
    this.ownerGeneration = '',
    required this.checkpoint,
    required this.threeWay,
    required this.openings,
    required this.receipts,
    this.permissionsVersion = '',
    required this.canRead,
    required this.canManage,
    required this.acksSent,
    required this.workingWrites,
    required this.correctiveFactsAfterCutoff,
  });

  final String orgId;
  final String streamId;
  final String currency;
  final String cutoffCursor;
  final String effectVersion;
  final String processed;
  final String pending;
  final String confirmed;
  final String lag;
  final String knownTail;
  final bool complete;
  final String? syncStatus;
  final String ownerId;
  final String ownerGeneration;
  final FbCheckpointSummary? checkpoint;
  final FbThreeWayReceipt? threeWay;
  final List<FbOpeningItem> openings;
  final List<FbThreeWayReceipt> receipts;
  final String permissionsVersion;
  final bool canRead;
  final bool canManage;
  final String acksSent;
  final String workingWrites;
  final List<FbCorrectiveFact> correctiveFactsAfterCutoff;

  FbEffectsSnapshot copyWith({
    FbThreeWayReceipt? threeWay,
    List<FbOpeningItem>? openings,
    List<FbThreeWayReceipt>? receipts,
    bool? canManage,
  }) => FbEffectsSnapshot(
    orgId: orgId,
    streamId: streamId,
    currency: currency,
    cutoffCursor: cutoffCursor,
    effectVersion: effectVersion,
    processed: processed,
    pending: pending,
    confirmed: confirmed,
    lag: lag,
    knownTail: knownTail,
    complete: complete,
    syncStatus: syncStatus,
    ownerId: ownerId,
    ownerGeneration: ownerGeneration,
    checkpoint: checkpoint,
    threeWay: threeWay ?? this.threeWay,
    openings: openings ?? this.openings,
    receipts: receipts ?? this.receipts,
    permissionsVersion: permissionsVersion,
    canRead: canRead,
    canManage: canManage ?? this.canManage,
    acksSent: acksSent,
    workingWrites: workingWrites,
    correctiveFactsAfterCutoff: correctiveFactsAfterCutoff,
  );
}

final class FbVerdict {
  const FbVerdict({
    required this.kind,
    required this.label,
    required this.cutoverAllowed,
    required this.disputedCount,
  });

  final FbVerdictKind kind;
  final String label;
  final bool cutoverAllowed;
  final int disputedCount;
}

sealed class FbSelectedFact {
  const FbSelectedFact(this.factRef);
  final String factRef;
}

final class FbSelectedDiff extends FbSelectedFact {
  FbSelectedDiff(this.item) : super(item.sourceFactRef);
  final FbExposureDiff item;
}

final class FbSelectedOpening extends FbSelectedFact {
  FbSelectedOpening(this.item) : super(item.sourceFactRef);
  final FbOpeningItem item;
}

final class FbDraftAssignment {
  const FbDraftAssignment({this.assignee = '', this.note = ''});
  final String assignee;
  final String note;

  FbDraftAssignment copyWith({String? assignee, String? note}) =>
      FbDraftAssignment(
        assignee: assignee ?? this.assignee,
        note: note ?? this.note,
      );
}

final class FbPendingAttempt {
  const FbPendingAttempt({
    required this.scopeKey,
    required this.orgId,
    required this.streamId,
    required this.sourceFactRef,
    required this.cutoffCursor,
    required this.assignee,
    required this.note,
    required this.idempotencyKey,
    required this.status,
    this.caseId = '',
    this.cmdReceiptId = '',
    this.effects = '',
    this.message = '',
    this.supportRef = '',
  });

  final String scopeKey;
  final String orgId;
  final String streamId;
  final String sourceFactRef;
  final String cutoffCursor;
  final String assignee;
  final String note;
  final String idempotencyKey;
  final FbAttemptStatus status;
  final String caseId;
  final String cmdReceiptId;
  final String effects;
  final String message;
  final String supportRef;

  FbPendingAttempt copyWith({
    FbAttemptStatus? status,
    String? caseId,
    String? cmdReceiptId,
    String? effects,
    String? message,
    String? supportRef,
  }) => FbPendingAttempt(
    scopeKey: scopeKey,
    orgId: orgId,
    streamId: streamId,
    sourceFactRef: sourceFactRef,
    cutoffCursor: cutoffCursor,
    assignee: assignee,
    note: note,
    idempotencyKey: idempotencyKey,
    status: status ?? this.status,
    caseId: caseId ?? this.caseId,
    cmdReceiptId: cmdReceiptId ?? this.cmdReceiptId,
    effects: effects ?? this.effects,
    message: message ?? this.message,
    supportRef: supportRef ?? this.supportRef,
  );
}

final class FbEffectsRequest {
  const FbEffectsRequest({
    required this.orgId,
    required this.streamId,
    required this.currency,
    this.cursor = '',
    this.effectVersion = '',
    this.quarantineReason = '',
  });

  final String orgId;
  final String streamId;
  final String currency;
  final String cursor;
  final String effectVersion;
  final String quarantineReason;
}

final class FbAssignCaseRequest {
  const FbAssignCaseRequest({
    required this.orgId,
    required this.streamId,
    required this.sourceFactRef,
    required this.cutoffCursor,
    required this.assignee,
    required this.note,
    required this.idempotencyKey,
    this.kind = '',
  });

  final String orgId;
  final String streamId;
  final String sourceFactRef;
  final String cutoffCursor;
  final String assignee;
  final String note;
  final String idempotencyKey;
  final String kind;
}

final class FbAssignCaseResult {
  const FbAssignCaseResult({
    required this.orgId,
    required this.streamId,
    required this.sourceFactRef,
    required this.caseId,
    required this.cmdReceiptId,
    required this.attemptKey,
    required this.assignee,
    required this.effects,
    required this.idempotencyReplayed,
  });

  final String orgId;
  final String streamId;
  final String sourceFactRef;
  final String caseId;
  final String cmdReceiptId;
  final String attemptKey;
  final String assignee;
  final String effects;
  final bool idempotencyReplayed;
}

final class FbActionLookupRequest {
  const FbActionLookupRequest({
    required this.orgId,
    required this.attemptKey,
    required this.sourceFactRef,
  });

  final String orgId;
  final String attemptKey;
  final String sourceFactRef;
}

final class FbActionLookupResult {
  const FbActionLookupResult({
    required this.found,
    required this.status,
    required this.attemptKey,
    this.orgId = '',
    this.sourceFactRef = '',
    this.caseId = '',
    this.cmdReceiptId = '',
    this.assignee = '',
    this.effects = '',
    this.message = '',
  });

  final bool found;
  final FbAttemptStatus status;
  final String attemptKey;
  final String orgId;
  final String sourceFactRef;
  final String caseId;
  final String cmdReceiptId;
  final String assignee;
  final String effects;
  final String message;
}

final class FbEffectsReply {
  const FbEffectsReply({
    required this.payload,
    this.canRead = true,
    this.canManage = true,
    this.permissionsVersion = '',
  });

  final Map<String, Object?> payload;
  final bool canRead;
  final bool canManage;
  final String permissionsVersion;
}

abstract interface class FinBridgeReconciliationDataSource {
  Future<FbEffectsReply> loadEffects(FbEffectsRequest request);
  Future<FbAssignCaseResult> assignCase(FbAssignCaseRequest request);
  Future<FbActionLookupResult> lookupActionOutcome(FbActionLookupRequest request);
}

({FbThreeWayReceipt? receipt, String? error}) parseFbThreeWayReceipt(
  Object? raw, {
  required String expectedCurrency,
  required bool authenticated,
  String fallbackCursor = '0',
  String fallbackVersion = '0',
  String reconId = '',
}) {
  if (raw is! Map) {
    return (receipt: null, error: 'Квитанция сверки имеет неверный формат.');
  }
  final map = Map<String, Object?>.from(raw);
  final schemaVersion = _readFbStr(
    map['schemaVersion'],
    fallback: kFbLegacyTwoOfThreeSchema,
  );
  final isLegacy =
      schemaVersion == kFbLegacyTwoOfThreeSchema ||
      map['status'] == 'INCOMPLETE_TWO_OF_THREE' ||
      map['deltaExposures'] == null;

  final rawCurrency = _readFbStr(
    map['currency'],
    fallback: expectedCurrency,
  ).toUpperCase();
  if (expectedCurrency.isNotEmpty &&
      rawCurrency.isNotEmpty &&
      rawCurrency != expectedCurrency.toUpperCase()) {
    return (receipt: null, error: kFbCurrencyMixMessage);
  }

  final deltaReceivables = _readFbDec(map['deltaReceivables'], fallback: '0');
  final deltaUnappliedCash = _readFbDec(map['deltaUnappliedCash'], fallback: '0');
  final Object? rawDeltaExp = map['deltaExposures'];
  final String? deltaExposures;
  if (rawDeltaExp == null) {
    deltaExposures = null;
  } else {
    deltaExposures = _readFbDec(rawDeltaExp);
    if (deltaExposures == null) {
      return (receipt: null, error: 'Некорректные целочисленные суммы в квитанции сверки.');
    }
  }
  final localExpTotal = _readFbDec(map['localOpenExposuresTotal'], fallback: '0');
  final Object? rawDonorExpTotal = map['donorOpenExposuresTotal'];
  final String? donorExpTotal;
  if (rawDonorExpTotal == null) {
    donorExpTotal = null;
  } else {
    donorExpTotal = _readFbDec(rawDonorExpTotal);
    if (donorExpTotal == null) {
      return (receipt: null, error: 'Некорректные целочисленные суммы в квитанции сверки.');
    }
  }
  final cutoffCursor = _readFbDec(map['cutoffCursor'], fallback: fallbackCursor);
  final effectVersion = _readFbDec(map['effectVersion'], fallback: fallbackVersion);
  final checkedAtUtcMs = _readFbDec(map['checkedAtUtcMs'], fallback: '0');

  if (deltaReceivables == null ||
      deltaUnappliedCash == null ||
      localExpTotal == null ||
      cutoffCursor == null ||
      effectVersion == null ||
      checkedAtUtcMs == null) {
    return (receipt: null, error: 'Некорректные целочисленные суммы в квитанции сверки.');
  }

  final localExposures = <FbExposureBasis>[];
  final rawLocalExp = map['localExposures'];
  if (rawLocalExp is List) {
    for (final entry in rawLocalExp) {
      if (entry is! Map) continue;
      final factRef = _readFbStr(entry['sourceFactRef']);
      final amount = _readFbDec(entry['amount']);
      if (factRef.isEmpty || amount == null) continue;
      localExposures.add(
        FbExposureBasis(
          sourceFactRef: factRef,
          cursor: _readFbDec(entry['cursor'], fallback: cutoffCursor) ?? cutoffCursor,
          kind: _readFbStr(entry['kind'], fallback: 'DISCREPANCY_EXCESS'),
          account: _readFbStr(entry['account'], fallback: '76.09'),
          amount: amount,
        ),
      );
    }
  }

  final adjustments = <FbAdjustment>[];
  final rawAdjustments = map['adjustments'];
  if (rawAdjustments is List) {
    for (final entry in rawAdjustments) {
      if (entry is! Map) continue;
      final factRef = _readFbStr(entry['sourceFactRef']);
      final amount = _readFbDec(entry['amount']);
      if (factRef.isEmpty || amount == null) continue;
      adjustments.add(
        FbAdjustment(
          sourceFactRef: factRef,
          cursor: _readFbDec(entry['cursor'], fallback: cutoffCursor) ?? cutoffCursor,
          debitAccount: _readFbStr(entry['debitAccount']),
          creditAccount: _readFbStr(entry['creditAccount']),
          side: _readFbStr(entry['side']),
          amount: amount,
          exposureKind: _readFbStr(entry['exposureKind']),
        ),
      );
    }
  }

  List<FbDonorExposure>? donorExposures;
  final rawDonorExp = map['donorExposures'];
  if (rawDonorExp is List) {
    donorExposures = <FbDonorExposure>[];
    for (final entry in rawDonorExp) {
      if (entry is! Map) continue;
      final factRef = _readFbStr(entry['sourceFactRef']);
      final amount = _readFbDec(entry['amount']);
      if (factRef.isEmpty || amount == null) continue;
      donorExposures.add(
        FbDonorExposure(
          sourceFactRef: factRef,
          kind: _readFbStr(entry['kind'], fallback: 'DISCREPANCY_EXCESS'),
          amount: amount,
        ),
      );
    }
  }

  final exposureDiffs = <FbExposureDiff>[];
  final rawDiffs = map['exposureDiffs'];
  if (rawDiffs is List) {
    for (final entry in rawDiffs) {
      if (entry is! Map) continue;
      final factRef = _readFbStr(entry['sourceFactRef']);
      final localAmt = _readFbDec(entry['localAmount']);
      final donorAmt = _readFbDec(entry['donorAmount']);
      final delta = _readFbDec(entry['delta']);
      if (factRef.isEmpty || localAmt == null || donorAmt == null || delta == null) {
        continue;
      }
      exposureDiffs.add(
        FbExposureDiff(
          sourceFactRef: factRef,
          kind: _readFbStr(entry['kind'], fallback: 'DISCREPANCY_EXCESS'),
          localAmount: localAmt,
          donorAmount: donorAmt,
          delta: delta,
        ),
      );
    }
  }

  final itemizedChecked = map['itemizedChecked'] == true;
  final methodologistApproved = map['methodologistApproved'] == true;
  final rawStatus = _normalizeFbStatus(
    _readFbStr(map['status'], fallback: 'INCOMPLETE_TWO_OF_THREE'),
  );

  final hasNonZeroDelta =
      parseFbInt(deltaReceivables) != BigInt.zero ||
      parseFbInt(deltaUnappliedCash) != BigInt.zero ||
      (deltaExposures != null && parseFbInt(deltaExposures) != BigInt.zero);
  final hasItemDiffs = exposureDiffs.any(
    (d) => parseFbInt(d.delta) != BigInt.zero,
  );

  // Independently derive status so a mislabeled server flag cannot hide drift
  // or authorize a legacy two-of-three receipt.
  final FbThreeWayStatus status;
  if (isLegacy) {
    status = FbThreeWayStatus.incompleteTwoOfThree;
  } else if (hasNonZeroDelta ||
      hasItemDiffs ||
      rawStatus == FbThreeWayStatus.driftDetected) {
    status = FbThreeWayStatus.driftDetected;
  } else if (!methodologistApproved ||
      rawStatus == FbThreeWayStatus.unverifiedRulePending ||
      !authenticated) {
    status = FbThreeWayStatus.unverifiedRulePending;
  } else {
    status = rawStatus;
  }

  final cutoverAllowed =
      !isLegacy &&
      status == FbThreeWayStatus.verified &&
      map['cutoverAllowed'] == true &&
      methodologistApproved &&
      authenticated &&
      !hasNonZeroDelta &&
      !hasItemDiffs &&
      deltaExposures == '0';

  final completenessLabel = isLegacy
      ? kFbLegacyTwoOfThreeLabel
      : fbLabelForThreeWayStatus(status);

  return (
    receipt: FbThreeWayReceipt(
      schemaVersion: schemaVersion,
      ruleVersion: _readFbStr(
        map['ruleVersion'],
        fallback: isLegacy ? 'legacy' : 'unversioned',
      ),
      methodologistApproved: methodologistApproved,
      currency: rawCurrency.isNotEmpty ? rawCurrency : expectedCurrency.toUpperCase(),
      cutoffCursor: cutoffCursor,
      effectVersion: effectVersion,
      deltaReceivables: deltaReceivables,
      deltaUnappliedCash: deltaUnappliedCash,
      deltaExposures: deltaExposures,
      localOpenExposuresTotal: localExpTotal,
      donorOpenExposuresTotal: donorExpTotal,
      itemizedChecked: itemizedChecked,
      localExposures: localExposures,
      adjustments: adjustments,
      donorExposures: donorExposures,
      exposureDiffs: exposureDiffs,
      status: status,
      completenessLabel: completenessLabel,
      cutoverAllowed: cutoverAllowed,
      checkedAtUtcMs: checkedAtUtcMs,
      authenticated: authenticated,
      legacyTwoOfThree: isLegacy,
      reconId: reconId.isNotEmpty ? reconId : _readFbStr(map['reconId']),
    ),
    error: null,
  );
}

FbCheckpointSummary? _parseCheckpoint(Object? raw, String expectedCurrency) {
  if (raw is! Map) return null;
  final currency = _readFbStr(raw['currency'], fallback: expectedCurrency).toUpperCase();
  return FbCheckpointSummary(
    id: _readFbStr(raw['id']),
    authenticated: raw['authenticated'] == '1' || raw['authenticated'] == true,
    currency: currency,
    openAr: _readFbDec(raw['open_ar'], fallback: '0') ?? '0',
    unappliedCash: _readFbDec(raw['unapplied_cash'], fallback: '0') ?? '0',
    exposure: _readFbDec(raw['exposure'], fallback: '0') ?? '0',
    glAr: _readFbDec(raw['gl_ar'], fallback: '0') ?? '0',
    netFx: _readFbDec(raw['net_fx'], fallback: '0') ?? '0',
    glCash: _readFbDec(raw['gl_cash'], fallback: '0') ?? '0',
    quarantineAr: _readFbDec(raw['quarantine_ar'], fallback: '0') ?? '0',
    quarantineCash: _readFbDec(raw['quarantine_cash'], fallback: '0') ?? '0',
    delta6201: _readFbDec(raw['delta_6201'], fallback: '0') ?? '0',
    delta6202: _readFbDec(raw['delta_6202'], fallback: '0') ?? '0',
    checkedMs: _readFbDec(raw['checked_ms'], fallback: '0') ?? '0',
  );
}

List<FbOpeningItem> _parseOpenings(Object? raw, String expectedCurrency) {
  if (raw is! List) return const <FbOpeningItem>[];
  final items = <FbOpeningItem>[];
  for (final row in raw) {
    if (row is! Map) continue;
    final id = _readFbStr(row['id']);
    final sourceFactRef = _readFbStr(row['source_fact_ref'] ?? row['sourceFactRef']);
    if (id.isEmpty && sourceFactRef.isEmpty) continue;
    final reason = _readFbStr(
      row['quarantine_reason_code'] ?? row['quarantineReasonCode'],
      fallback: 'UNKNOWN_SCHEMA_VERSION',
    );
    final role = _readFbStr(row['responsible_role'] ?? row['responsibleRole']);
    items.add(
      FbOpeningItem(
        id: id.isNotEmpty ? id : sourceFactRef,
        sourceFactRef: sourceFactRef.isNotEmpty ? sourceFactRef : id,
        cursor: _readFbDec(row['cursor_seq'] ?? row['cursor'], fallback: '0') ?? '0',
        quarantineReasonCode: reason,
        responsibleRole: role.isNotEmpty ? role : fbResponsibleRoleForReason(reason),
        currency: _readFbStr(row['currency'], fallback: expectedCurrency).toUpperCase(),
        arDeltaMinor: _readFbDec(row['ar_delta_minor'] ?? row['arDeltaMinor'], fallback: '0') ?? '0',
        cashDeltaMinor:
            _readFbDec(row['cash_delta_minor'] ?? row['cashDeltaMinor'], fallback: '0') ?? '0',
        deltaBasisSummary: _readFbStr(row['delta_basis_jcs'] ?? row['deltaBasisSummary']),
        caseId: _readFbStr(row['caseId']),
        assignedTo: _readFbStr(row['assignedTo']),
        status: _readFbStr(row['status']),
        attemptRef: _readFbStr(row['attemptRef']),
      ),
    );
  }
  return items;
}

({FbEffectsSnapshot? snapshot, int status, String? error})
parseFbEffectsPayload(
  Object? raw, {
  required String expectedOrgId,
  required String expectedStreamId,
  required String expectedCurrency,
  required bool canRead,
  required bool canManage,
  String permissionsVersion = '',
}) {
  if (!canRead) {
    return (snapshot: null, status: 403, error: kFbForbiddenMessage);
  }
  if (raw is! Map) {
    return (snapshot: null, status: 502, error: 'Некорректный ответ finbridge.effects.');
  }
  final outer = Map<String, Object?>.from(raw);
  final data = outer['data'] is Map
      ? Map<String, Object?>.from(outer['data']! as Map)
      : outer;

  final orgId = _readFbStr(data['orgId'], fallback: expectedOrgId);
  final streamId = _readFbStr(data['streamId'], fallback: expectedStreamId);
  if (expectedOrgId.isNotEmpty && orgId.isNotEmpty && orgId != expectedOrgId) {
    return (snapshot: null, status: 403, error: kFbForeignScopeMessage);
  }
  if (expectedStreamId.isNotEmpty &&
      streamId.isNotEmpty &&
      streamId != expectedStreamId) {
    return (snapshot: null, status: 403, error: kFbForeignScopeMessage);
  }

  final expCur = expectedCurrency.toUpperCase();
  final currency = _readFbStr(data['currency'], fallback: expCur).toUpperCase();
  if (expCur.isNotEmpty && currency.isNotEmpty && currency != expCur) {
    return (snapshot: null, status: 422, error: kFbCurrencyMixMessage);
  }

  final cutoffMap = data['cutoff'] is Map ? data['cutoff']! as Map : null;
  final cutoffCursor =
      _readFbDec(
        cutoffMap?['cursor'] ?? data['cutoffCursor'] ?? data['processed'],
        fallback: '0',
      ) ??
      '0';
  final effectVersion =
      _readFbDec(cutoffMap?['effectVersion'] ?? data['effectVersion'], fallback: '0') ?? '0';
  final processed = _readFbDec(data['processed'], fallback: cutoffCursor) ?? cutoffCursor;
  final pending = _readFbDec(data['pending'], fallback: '0') ?? '0';
  final confirmed = _readFbDec(data['confirmed'], fallback: '0') ?? '0';
  final lag = _readFbDec(data['lag'], fallback: '0') ?? '0';
  final knownTail = _readFbDec(data['knownTail'], fallback: processed) ?? processed;
  final complete = data['complete'] == false
      ? false
      : (parseFbInt(lag) ?? BigInt.zero) == BigInt.zero;

  final checkpoint = _parseCheckpoint(data['checkpoint'], expCur);
  if (checkpoint != null &&
      checkpoint.currency.isNotEmpty &&
      checkpoint.currency != expCur) {
    return (snapshot: null, status: 422, error: kFbCurrencyMixMessage);
  }

  String negateFbDec(String raw) {
    final v = BigInt.tryParse(raw);
    if (v == null) return raw;
    return (v == BigInt.zero ? BigInt.zero : -v).toString();
  }

  final authenticated = checkpoint?.authenticated ?? false;
  FbThreeWayReceipt? threeWay;
  if (data['threeWay'] is Map) {
    final parsed = parseFbThreeWayReceipt(
      data['threeWay'],
      expectedCurrency: expCur,
      authenticated: authenticated,
      fallbackCursor: cutoffCursor,
      fallbackVersion: effectVersion,
      reconId: checkpoint?.id ?? '',
    );
    if (parsed.error != null || parsed.receipt == null) {
      return (snapshot: null, status: 422, error: parsed.error ?? 'Ошибка квитанции');
    }
    if (parsed.receipt!.legacyTwoOfThree && checkpoint != null) {
      threeWay = parsed.receipt!.copyWith(
        deltaReceivables: negateFbDec(checkpoint.delta6201),
        deltaUnappliedCash: negateFbDec(checkpoint.delta6202),
      );
    } else {
      threeWay = parsed.receipt;
    }
  } else if (checkpoint != null) {
    threeWay = FbThreeWayReceipt(
      schemaVersion: kFbLegacyTwoOfThreeSchema,
      ruleVersion: 'legacy',
      methodologistApproved: false,
      currency: checkpoint.currency.isNotEmpty ? checkpoint.currency : expCur,
      cutoffCursor: cutoffCursor,
      effectVersion: effectVersion,
      deltaReceivables: negateFbDec(checkpoint.delta6201),
      deltaUnappliedCash: negateFbDec(checkpoint.delta6202),
      deltaExposures: null,
      localOpenExposuresTotal: '0',
      donorOpenExposuresTotal: null,
      itemizedChecked: false,
      localExposures: const <FbExposureBasis>[],
      adjustments: const <FbAdjustment>[],
      donorExposures: null,
      exposureDiffs: const <FbExposureDiff>[],
      status: FbThreeWayStatus.incompleteTwoOfThree,
      completenessLabel: kFbLegacyTwoOfThreeLabel,
      cutoverAllowed: false,
      checkedAtUtcMs: checkpoint.checkedMs,
      authenticated: checkpoint.authenticated,
      legacyTwoOfThree: true,
      reconId: checkpoint.id,
    );
  }

  final receipts = <FbThreeWayReceipt>[];
  final rawReceipts = data['receipts'];
  if (rawReceipts is List) {
    for (final entry in rawReceipts) {
      if (entry is! Map) continue;
      final rAuth =
          entry['authenticated'] == true || entry['authenticated'] == '1' || authenticated;
      final parsed = parseFbThreeWayReceipt(
        entry,
        expectedCurrency: expCur,
        authenticated: rAuth,
        fallbackCursor: cutoffCursor,
        fallbackVersion: effectVersion,
        reconId: _readFbStr(entry['reconId']),
      );
      if (parsed.receipt != null) receipts.add(parsed.receipt!);
    }
  }
  if (receipts.isEmpty && threeWay != null) {
    receipts.add(threeWay);
  }

  final openings = _parseOpenings(data['openings'], expCur);
  final ownerLease = data['ownerLease'] is Map ? data['ownerLease']! as Map : null;

  final correctiveFacts = <FbCorrectiveFact>[];
  final rawAfter = data['correctiveFactsAfterCutoff'];
  if (rawAfter is List) {
    final cutoffBig = parseFbInt(cutoffCursor) ?? BigInt.zero;
    for (final row in rawAfter) {
      if (row is! Map) continue;
      final ref = _readFbStr(row['sourceFactRef']);
      final cur = _readFbDec(row['cursor']);
      if (ref.isEmpty || cur == null) continue;
      final curBig = parseFbInt(cur);
      if (curBig != null && curBig > cutoffBig) {
        correctiveFacts.add(
          FbCorrectiveFact(
            sourceFactRef: ref,
            cursor: cur,
            summary: _readFbStr(row['summary']),
          ),
        );
      }
    }
  }

  final ownerRaw = ownerLease?['owner'] ?? ownerLease?['ownerId'];
  final ownerId = ownerRaw is String ? ownerRaw.trim() : '';
  final genRaw = ownerLease?['generation'];
  final ownerGeneration = genRaw is int
      ? (genRaw >= 0 ? genRaw.toString() : '')
      : (_readFbDec(genRaw) ?? '');

  return (
    snapshot: FbEffectsSnapshot(
      orgId: orgId,
      streamId: streamId,
      currency: expCur,
      cutoffCursor: cutoffCursor,
      effectVersion: effectVersion,
      processed: processed,
      pending: pending,
      confirmed: confirmed,
      lag: lag,
      knownTail: knownTail,
      complete: complete,
      syncStatus: data['syncStatus'] is String ? data['syncStatus'] as String : null,
      ownerId: ownerId,
      ownerGeneration: ownerGeneration,
      checkpoint: checkpoint,
      threeWay: threeWay,
      openings: openings,
      receipts: receipts,
      permissionsVersion: permissionsVersion,
      canRead: canRead,
      canManage: canManage,
      acksSent: '0',
      workingWrites: '0',
      correctiveFactsAfterCutoff: correctiveFacts,
    ),
    status: 200,
    error: null,
  );
}

FbVerdict evaluateFbVerdict(FbEffectsSnapshot snapshot) {
  final tw = snapshot.threeWay;
  if (tw == null) {
    return FbVerdict(
      kind: FbVerdictKind.incompleteLag,
      label: 'Не проверено',
      cutoverAllowed: false,
      disputedCount: snapshot.openings.length,
    );
  }
  final diffCount = tw.exposureDiffs
      .where((d) => parseFbInt(d.delta) != BigInt.zero)
      .length;
  final disputedCount = diffCount > 0 ? diffCount : snapshot.openings.length;

  if (tw.legacyTwoOfThree) {
    return FbVerdict(
      kind: FbVerdictKind.incompleteTwoOfThree,
      label: kFbLegacyTwoOfThreeLabel,
      cutoverAllowed: false,
      disputedCount: disputedCount,
    );
  }

  final hasDeltaDrift =
      parseFbInt(tw.deltaReceivables) != BigInt.zero ||
      parseFbInt(tw.deltaUnappliedCash) != BigInt.zero ||
      (tw.deltaExposures != null && parseFbInt(tw.deltaExposures) != BigInt.zero) ||
      diffCount > 0;

  if (hasDeltaDrift || tw.status == FbThreeWayStatus.driftDetected) {
    return FbVerdict(
      kind: FbVerdictKind.driftDetected,
      label: 'Есть расхождения',
      cutoverAllowed: false,
      disputedCount: disputedCount,
    );
  }

  final lagVal = parseFbInt(snapshot.lag) ?? BigInt.zero;
  if (!snapshot.complete || lagVal > BigInt.zero) {
    return FbVerdict(
      kind: FbVerdictKind.incompleteLag,
      label: 'Срез неполный (есть отставание)',
      cutoverAllowed: false,
      disputedCount: disputedCount,
    );
  }

  if (!tw.methodologistApproved || tw.status == FbThreeWayStatus.unverifiedRulePending) {
    return FbVerdict(
      kind: FbVerdictKind.unverifiedRulePending,
      label: 'Не проверено',
      cutoverAllowed: false,
      disputedCount: disputedCount,
    );
  }

  return FbVerdict(
    kind: FbVerdictKind.verified,
    label: 'Сверено',
    cutoverAllowed: tw.cutoverAllowed && snapshot.complete && lagVal == BigInt.zero,
    disputedCount: 0,
  );
}

List<FbExposureDiff> filterFbDiffs(
  List<FbExposureDiff> diffs,
  String searchQuery,
) {
  final q = searchQuery.trim().toLowerCase();
  if (q.isEmpty) return List<FbExposureDiff>.of(diffs);
  return diffs
      .where(
        (item) =>
            item.sourceFactRef.toLowerCase().contains(q) ||
            item.kind.toLowerCase().contains(q) ||
            (kFbExposureKindLabels[item.kind] ?? '').toLowerCase().contains(q),
      )
      .toList(growable: false);
}

List<FbOpeningItem> filterFbOpenings(
  List<FbOpeningItem> openings,
  String reasonFilter,
  String searchQuery,
) {
  final q = searchQuery.trim().toLowerCase();
  return openings
      .where((item) {
        if (reasonFilter.isNotEmpty &&
            reasonFilter != 'all' &&
            item.quarantineReasonCode != reasonFilter) {
          return false;
        }
        if (q.isEmpty) return true;
        return item.sourceFactRef.toLowerCase().contains(q) ||
            item.quarantineReasonCode.toLowerCase().contains(q) ||
            (kFbQuarantineReasonLabels[item.quarantineReasonCode] ?? '')
                .toLowerCase()
                .contains(q) ||
            item.responsibleRole.toLowerCase().contains(q) ||
            item.assignedTo.toLowerCase().contains(q) ||
            item.cursor.contains(q);
      })
      .toList(growable: false);
}

/// Session-scoped state holder kept in `_Shell` outside destroyed widgets/panels.
/// Survives resize (`>= 1366` <-> `< 1366`), closing/reopening fact detail,
/// section switches, and lost responses during assignment.
final class FinBridgeReconciliationController extends ChangeNotifier {
  int _requestEpoch = 0;
  int _attemptSeq = 0;

  String orgId = '';
  String streamId = 'billium-default';
  String currency = 'RUB';
  String cursor = '';
  String effectVersion = '';
  String reasonFilter = 'all';
  String searchQuery = '';
  FbTab activeTab = FbTab.overview;
  String permissionsVersion = '';

  FbLoadStatus status = FbLoadStatus.idle;
  FbEffectsSnapshot? snapshot;
  FbThreeWayReceipt? inspectedReceipt;
  FbSelectedFact? selectedFact;
  String selectedFactRef = '';
  String missingFactRef = '';
  String errorMessage = '';
  String errorCode = '';
  String supportRef = '';
  String noticeMessage = '';
  bool canManage = false;
  bool assignBusy = false;
  bool checkingOutcome = false;

  final Map<String, FbDraftAssignment> _drafts = <String, FbDraftAssignment>{};
  final Map<String, FbPendingAttempt> _pendingAttempts =
      <String, FbPendingAttempt>{};

  bool get hasOpenFact => selectedFact != null;

  FbEffectsSnapshot? get effectiveSnapshot {
    final snap = snapshot;
    if (snap == null) return null;
    final inspected = inspectedReceipt;
    if (inspected == null) return snap;
    return snap.copyWith(threeWay: inspected);
  }

  String _currentScopeKey(String factRef) =>
      fbScopeKeyForFact(orgId, streamId, factRef);

  FbDraftAssignment draftFor(String factRef) =>
      _drafts[_currentScopeKey(factRef)] ?? const FbDraftAssignment();

  FbPendingAttempt? attemptFor(String factRef) =>
      _pendingAttempts[_currentScopeKey(factRef)];

  void updateDraft(String factRef, {String? assignee, String? note}) {
    if (factRef.isEmpty) return;
    final key = _currentScopeKey(factRef);
    final prev = _drafts[key] ?? const FbDraftAssignment();
    _drafts[key] = prev.copyWith(assignee: assignee, note: note);
    notifyListeners();
  }

  void selectTab(FbTab tab) {
    if (activeTab == tab) return;
    activeTab = tab;
    notifyListeners();
  }

  void setStreamId(String value) {
    streamId = value.trim();
    notifyListeners();
  }

  void setCurrency(String value) {
    final upper = value.trim().toUpperCase();
    if (_kSafeCurrencyRe.hasMatch(upper)) {
      currency = upper;
      notifyListeners();
    }
  }

  void setCursor(String value) {
    cursor = value.trim();
    notifyListeners();
  }

  void setReasonFilter(String value) {
    reasonFilter = value.isEmpty ? 'all' : value;
    notifyListeners();
  }

  void setSearchQuery(String value) {
    searchQuery = value;
    notifyListeners();
  }

  void resetFilters() {
    reasonFilter = 'all';
    searchQuery = '';
    notifyListeners();
  }

  void inspectReceipt(FbThreeWayReceipt receipt) {
    inspectedReceipt = receipt;
    activeTab = FbTab.overview;
    noticeMessage = receipt.legacyTwoOfThree
        ? kFbOldClientReadOnlyMessage
        : 'Открыта квитанция H=${receipt.cutoffCursor} · v${receipt.effectVersion} (${receipt.ruleVersion}).';
    notifyListeners();
  }

  void openDiffFact(FbExposureDiff diff) {
    selectedFact = FbSelectedDiff(diff);
    selectedFactRef = diff.sourceFactRef;
    missingFactRef = '';
    noticeMessage = '';
    notifyListeners();
  }

  void openOpeningFact(FbOpeningItem opening) {
    selectedFact = FbSelectedOpening(opening);
    selectedFactRef = opening.sourceFactRef;
    missingFactRef = '';
    noticeMessage = '';
    notifyListeners();
  }

  void closeFactDetail() {
    selectedFact = null;
    missingFactRef = '';
    notifyListeners();
  }

  /// Drops protected payloads on org/role/permission revocation while keeping
  /// safe filter criteria or pending attempt lookup handles.
  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
    bool preserveCriteria = false,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    ++_requestEpoch;
    this.orgId = orgId;
    this.permissionsVersion = permissionsVersion;
    snapshot = null;
    inspectedReceipt = null;
    selectedFact = null;
    missingFactRef = '';
    errorMessage = '';
    errorCode = '';
    supportRef = '';
    noticeMessage = '';
    canManage = false;
    assignBusy = false;
    checkingOutcome = false;
    status = FbLoadStatus.idle;
    if (orgChanged || !preserveCriteria) {
      selectedFactRef = '';
      reasonFilter = 'all';
      searchQuery = '';
      cursor = '';
      effectVersion = '';
      _drafts.clear();
      _pendingAttempts.clear();
    }
    notifyListeners();
  }

  void _applyRevocation({String errorCode = '', String supportRef = ''}) {
    snapshot = null;
    inspectedReceipt = null;
    selectedFact = null;
    missingFactRef = '';
    canManage = false;
    status = FbLoadStatus.forbidden;
    errorMessage = kFbForbiddenMessage;
    this.errorCode = errorCode;
    this.supportRef = supportRef;
    noticeMessage = '';
  }

  String _nextAttemptKey() {
    final next = ++_attemptSeq;
    return 'fb_assign_${DateTime.now().microsecondsSinceEpoch}_$next';
  }

  Future<void> loadEffects(
    FinBridgeReconciliationDataSource? source, {
    required String orgId,
    String? permissionsVersion,
    String? overrideCursor,
    VoidCallback? onChanged,
  }) async {
    final epoch = ++_requestEpoch;
    this.orgId = orgId;
    if (permissionsVersion != null) {
      this.permissionsVersion = permissionsVersion;
    }
    if (overrideCursor != null) {
      cursor = overrideCursor.trim();
    }
    if (source == null) {
      snapshot = null;
      inspectedReceipt = null;
      selectedFact = null;
      missingFactRef = '';
      canManage = false;
      status = FbLoadStatus.unconfigured;
      errorMessage = '';
      errorCode = '';
      supportRef = '';
      notifyListeners();
      onChanged?.call();
      return;
    }
    final requestedStream = streamId;
    final requestedCurrency = currency;
    final requestedCursor = cursor;
    final requestedVersion = effectVersion;
    status = FbLoadStatus.loading;
    errorMessage = '';
    errorCode = '';
    supportRef = '';
    noticeMessage = '';
    notifyListeners();
    onChanged?.call();

    try {
      final reply = await source.loadEffects(
        FbEffectsRequest(
          orgId: orgId,
          streamId: requestedStream,
          currency: requestedCurrency,
          cursor: requestedCursor,
          effectVersion: requestedVersion,
          quarantineReason: reasonFilter != 'all' ? reasonFilter : '',
        ),
      );
      if (epoch != _requestEpoch) return;

      final parsed = parseFbEffectsPayload(
        reply.payload,
        expectedOrgId: orgId,
        expectedStreamId: requestedStream,
        expectedCurrency: requestedCurrency,
        canRead: reply.canRead,
        canManage: reply.canManage,
        permissionsVersion: reply.permissionsVersion.isNotEmpty
            ? reply.permissionsVersion
            : this.permissionsVersion,
      );
      if (parsed.snapshot == null) {
        if (parsed.status == 403 && !reply.canRead) {
          _applyRevocation();
        } else {
          // Foreign scope or currency mismatch MUST leave the previous valid snapshot intact.
          status = snapshot != null ? FbLoadStatus.ready : FbLoadStatus.error;
          errorMessage = parsed.error ?? kFbForeignScopeMessage;
          if (snapshot == null) {
            noticeMessage = '';
          }
        }
        notifyListeners();
        onChanged?.call();
        return;
      }

      final nextSnap = parsed.snapshot!;
      snapshot = nextSnap;
      inspectedReceipt = null;
      canManage = nextSnap.canManage;
      effectVersion = nextSnap.effectVersion;

      // Re-resolve previously opened fact strictly by exact sourceFactRef (no auto-substitution).
      if (selectedFactRef.isNotEmpty) {
        final matchDiff = nextSnap.threeWay?.exposureDiffs
            .where((d) => d.sourceFactRef == selectedFactRef)
            .firstOrNull;
        final matchOpening = nextSnap.openings
            .where((o) => o.sourceFactRef == selectedFactRef)
            .firstOrNull;
        if (selectedFact != null) {
          if (matchDiff != null) {
            selectedFact = FbSelectedDiff(matchDiff);
            missingFactRef = '';
          } else if (matchOpening != null) {
            selectedFact = FbSelectedOpening(matchOpening);
            missingFactRef = '';
          } else {
            selectedFact = null;
            missingFactRef = selectedFactRef;
          }
        }
      }

      status = nextSnap.threeWay == null && nextSnap.openings.isEmpty
          ? FbLoadStatus.empty
          : FbLoadStatus.ready;
      errorMessage = '';
      errorCode = '';
      supportRef = '';
      notifyListeners();
      onChanged?.call();
    } catch (failure) {
      if (epoch != _requestEpoch) return;
      if (_isFbAuthFailure(failure)) {
        _applyRevocation(
          errorCode: _safeFbErrCode(failure),
          supportRef: _safeFbSupportRef(failure),
        );
      } else if (_isFbUnconfiguredFailure(failure)) {
        snapshot = null;
        inspectedReceipt = null;
        selectedFact = null;
        canManage = false;
        status = FbLoadStatus.unconfigured;
        errorMessage = '';
        errorCode = _safeFbErrCode(failure);
        supportRef = _safeFbSupportRef(failure);
      } else {
        // Keep previous snapshot visible on transient network/503 failure.
        status = FbLoadStatus.error;
        errorMessage = _isFbNetworkOrUnavailable(failure)
            ? kFbServiceUnavailableMessage
            : 'Не удалось загрузить сверку с Billium.';
        errorCode = _safeFbErrCode(failure);
        supportRef = _safeFbSupportRef(failure);
      }
      notifyListeners();
      onChanged?.call();
    }
  }

  Future<void> assignSelectedCase(
    FinBridgeReconciliationDataSource? source, {
    VoidCallback? onChanged,
  }) async {
    final fact = selectedFact;
    final snap = snapshot;
    if (fact == null || snap == null || source == null || !canManage) return;
    final key = _currentScopeKey(fact.factRef);
    final existing = _pendingAttempts[key];
    if (assignBusy ||
        existing?.status == FbAttemptStatus.submitting ||
        existing?.status == FbAttemptStatus.unknownOutcome) {
      return;
    }
    final draft = draftFor(fact.factRef);
    final assignee = draft.assignee.trim();
    if (assignee.isEmpty) return;

    final epoch = _requestEpoch;
    final idempotencyKey = _nextAttemptKey();
    final attempt = FbPendingAttempt(
      scopeKey: key,
      orgId: orgId,
      streamId: snap.streamId,
      sourceFactRef: fact.factRef,
      cutoffCursor: snap.cutoffCursor,
      assignee: assignee,
      note: draft.note.trim(),
      idempotencyKey: idempotencyKey,
      status: FbAttemptStatus.submitting,
      message: 'Назначение дела отправлено…',
    );
    _pendingAttempts[key] = attempt;
    assignBusy = true;
    notifyListeners();
    onChanged?.call();

    try {
      final result = await source.assignCase(
        FbAssignCaseRequest(
          orgId: orgId,
          streamId: snap.streamId,
          sourceFactRef: fact.factRef,
          cutoffCursor: snap.cutoffCursor,
          assignee: assignee,
          note: draft.note.trim(),
          idempotencyKey: idempotencyKey,
          kind: switch (fact) {
            FbSelectedDiff(:final item) => item.kind,
            FbSelectedOpening(:final item) => item.quarantineReasonCode,
          },
        ),
      );
      if (epoch != _requestEpoch) return;
      _applyConfirmedAssignment(key, result);
      noticeMessage =
          'Дело ${result.caseId} назначено на ${result.assignee}. Квитанция: ${result.cmdReceiptId}.';
    } catch (failure) {
      if (epoch != _requestEpoch) return;
      if (_isFbAuthFailure(failure)) {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.rejectedNoEffect,
          message: kFbAssignForbiddenMessage,
          supportRef: _safeFbSupportRef(failure),
        );
        _applyRevocation(
          errorCode: _safeFbErrCode(failure),
          supportRef: _safeFbSupportRef(failure),
        );
      } else if (_isFbNetworkOrUnavailable(failure)) {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.unknownOutcome,
          message: kFbUnknownOutcomeMessage,
          supportRef: _safeFbSupportRef(failure),
        );
      } else {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.rejectedNoEffect,
          message: 'Назначение отклонено без изменения учёта.',
          supportRef: _safeFbSupportRef(failure),
        );
      }
    } finally {
      if (epoch == _requestEpoch) {
        assignBusy = false;
        notifyListeners();
        onChanged?.call();
      }
    }
  }

  Future<void> checkAttemptOutcome(
    FinBridgeReconciliationDataSource? source, {
    required String factRef,
    VoidCallback? onChanged,
  }) async {
    if (source == null || checkingOutcome) return;
    final key = _currentScopeKey(factRef);
    final attempt = _pendingAttempts[key];
    if (attempt == null) return;

    final epoch = _requestEpoch;
    checkingOutcome = true;
    notifyListeners();
    onChanged?.call();

    try {
      final result = await source.lookupActionOutcome(
        FbActionLookupRequest(
          orgId: attempt.orgId,
          attemptKey: attempt.idempotencyKey,
          sourceFactRef: attempt.sourceFactRef,
        ),
      );
      if (epoch != _requestEpoch) return;
      if (result.found && result.status == FbAttemptStatus.accepted) {
        _applyConfirmedAssignment(
          key,
          FbAssignCaseResult(
            orgId: result.orgId.isNotEmpty ? result.orgId : attempt.orgId,
            streamId: attempt.streamId,
            sourceFactRef: attempt.sourceFactRef,
            caseId: result.caseId,
            cmdReceiptId: result.cmdReceiptId,
            attemptKey: result.attemptKey,
            assignee: result.assignee.isNotEmpty ? result.assignee : attempt.assignee,
            effects: result.effects.isNotEmpty ? result.effects : '1',
            idempotencyReplayed: true,
          ),
        );
        noticeMessage =
            'По квитанции найдено дело ${result.caseId}. Повторной записи не выполнено.';
      } else if (result.status == FbAttemptStatus.rejectedNoEffect) {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.rejectedNoEffect,
          message: result.message.isNotEmpty
              ? result.message
              : 'Команда не была зафиксирована; эффектов нет.',
        );
      } else {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.unknownOutcome,
          message: kFbUnknownOutcomeMessage,
        );
      }
    } catch (failure) {
      if (epoch != _requestEpoch) return;
      if (_isFbAuthFailure(failure)) {
        _applyRevocation(
          errorCode: _safeFbErrCode(failure),
          supportRef: _safeFbSupportRef(failure),
        );
      } else {
        _pendingAttempts[key] = attempt.copyWith(
          status: FbAttemptStatus.unknownOutcome,
          message: kFbUnknownOutcomeMessage,
          supportRef: _safeFbSupportRef(failure),
        );
      }
    } finally {
      if (epoch == _requestEpoch) {
        checkingOutcome = false;
        notifyListeners();
        onChanged?.call();
      }
    }
  }

  void _applyConfirmedAssignment(String key, FbAssignCaseResult result) {
    final prev = _pendingAttempts[key];
    _pendingAttempts[key] = FbPendingAttempt(
      scopeKey: key,
      orgId: result.orgId,
      streamId: result.streamId,
      sourceFactRef: result.sourceFactRef,
      cutoffCursor: prev?.cutoffCursor ?? cursor,
      assignee: result.assignee,
      note: prev?.note ?? '',
      idempotencyKey: result.attemptKey,
      status: FbAttemptStatus.accepted,
      caseId: result.caseId,
      cmdReceiptId: result.cmdReceiptId,
      effects: result.effects,
      message: result.idempotencyReplayed
          ? 'Подтверждено по прежней квитанции (повтор без дублирования).'
          : 'Дело успешно назначено.',
    );

    final snap = snapshot;
    if (snap != null) {
      final updatedOpenings = snap.openings
          .map(
            (o) => o.sourceFactRef == result.sourceFactRef
                ? o.copyWith(
                    caseId: result.caseId,
                    assignedTo: result.assignee,
                    status: 'assigned',
                    attemptRef: result.attemptKey,
                  )
                : o,
          )
          .toList(growable: false);
      snapshot = snap.copyWith(openings: updatedOpenings);
      if (selectedFact is FbSelectedOpening &&
          selectedFact!.factRef == result.sourceFactRef) {
        final updated = updatedOpenings
            .where((o) => o.sourceFactRef == result.sourceFactRef)
            .firstOrNull;
        if (updated != null) {
          selectedFact = FbSelectedOpening(updated);
        }
      }
    }
  }
}
