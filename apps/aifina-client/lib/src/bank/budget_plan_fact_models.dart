/// Wire DTOs, integer money calculations, and compatibility guard for budget
/// plan-fact variance and versioned publication (B47a).
///
/// Mirrors the live backend contracts in:
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/budget_plan_fact.rs`
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/budget_publish.rs`
/// - `crates/aifina-api/src/routes/action_results.rs` (`evaluate_compatibility`)
///
/// All monetary values are handled strictly as `BigInt` minor units (zero `double`/`num`).
library;

import '../transport/aifina_transport.dart';

const int kSupportedBudgetSchemaVersion = 1;

enum BudgetPlanFactTab { planFact, history }

enum BudgetLimitPolicy {
  signal('SIGNAL'),
  blockingEscalate('BLOCKING_ESCALATE');

  const BudgetLimitPolicy(this.wire);
  final String wire;

  static BudgetLimitPolicy parse(String? raw) =>
      raw == blockingEscalate.wire ? blockingEscalate : signal;

  String get labelRu =>
      this == blockingEscalate ? 'Блокирующий (остановка)' : 'Сигнальный (предупреждение)';
}

enum BudgetFactBasis {
  confirmedBankDebit('confirmed_bank_debit', 'Подтверждённое списание банка'),
  zeroConfirmedExpense('zero_confirmed_expense', 'Подтверждённый нулевой расход'),
  incompleteReconciliation('incomplete_reconciliation', 'Сверка не завершена');

  const BudgetFactBasis(this.wire, this.labelRu);
  final String wire;
  final String labelRu;

  static BudgetFactBasis? parse(String? raw) {
    if (raw == null || raw.isEmpty) return null;
    for (final v in values) {
      if (v.wire == raw) return v;
    }
    return null;
  }
}

enum BudgetVarianceSign {
  underPlan('under_plan', 'Ниже плана'),
  onPlan('on_plan', 'В плане'),
  overPlan('over_plan', 'Выше плана');

  const BudgetVarianceSign(this.wire, this.labelRu);
  final String wire;
  final String labelRu;

  static BudgetVarianceSign? parse(String? raw) {
    if (raw == null || raw.isEmpty) return null;
    for (final v in values) {
      if (v.wire == raw) return v;
    }
    return null;
  }
}

enum BudgetCompatibilityMode {
  newClientNewCore('new_client_new_core'),
  oldClientNewCore('old_client_new_core'),
  incompatibleClientCore('incompatible_client_core');

  const BudgetCompatibilityMode(this.wire);
  final String wire;
}

final class BudgetCompatibilityDecision {
  const BudgetCompatibilityDecision({
    required this.mode,
    required this.readAllowed,
    required this.writeAllowed,
    this.actionPrompt,
  });

  final BudgetCompatibilityMode mode;
  final bool readAllowed;
  final bool writeAllowed;
  final String? actionPrompt;
}

/// Mirrors `crates/aifina-api/src/routes/action_results.rs::evaluate_compatibility` (Z155).
BudgetCompatibilityDecision evaluateBudgetClientCompatibility(String clientVersion) {
  switch (clientVersion.trim()) {
    case '1':
    case '1.0':
      return const BudgetCompatibilityDecision(
        mode: BudgetCompatibilityMode.newClientNewCore,
        readAllowed: true,
        writeAllowed: true,
      );
    case '0.9':
      return const BudgetCompatibilityDecision(
        mode: BudgetCompatibilityMode.oldClientNewCore,
        readAllowed: true,
        writeAllowed: false,
        actionPrompt: 'Чтение прежнего результата разрешено; для новых записей обновите клиент до v1.',
      );
    default:
      return const BudgetCompatibilityDecision(
        mode: BudgetCompatibilityMode.incompatibleClientCore,
        readAllowed: false,
        writeAllowed: false,
        actionPrompt: 'Версия клиента не поддерживается. Откройте поддерживаемый вход контракта v1.',
      );
  }
}

/// Format signed minor units strictly via integer division (0 `double`/`num`).
String formatSignedMinorRu(BigInt minor, String currency) {
  final negative = minor < BigInt.zero;
  final abs = negative ? -minor : minor;
  final sign = negative ? '−' : (minor > BigInt.zero ? '+' : '');
  final major = abs ~/ BigInt.from(100);
  final frac = (abs % BigInt.from(100)).toString().padLeft(2, '0');
  final digits = major.toString();
  final buf = StringBuffer();
  for (var i = 0; i < digits.length; i++) {
    final posFromRight = digits.length - i;
    if (i > 0 && posFromRight % 3 == 0) buf.write(' ');
    buf.write(digits[i]);
  }
  final symbol = currency == 'RUB' ? '₽' : currency;
  return '$sign$buf,$frac $symbol';
}

String formatMoneyDtoRu(MoneyDto money) =>
    formatSignedMinorRu(BigInt.parse(money.minorString), money.currency);

final class BudgetLimitSummary {
  const BudgetLimitSummary({
    required this.limitId,
    required this.articleTitle,
    required this.directionId,
    required this.articleId,
    required this.currency,
    this.activePeriodMonth,
    this.activeRevisionNo,
  });

  final String limitId;
  final String articleTitle;
  final String directionId;
  final String articleId;
  final String currency;
  final String? activePeriodMonth;
  final int? activeRevisionNo;
}

final class BudgetPlanRevision {
  const BudgetPlanRevision({
    required this.revisionId,
    required this.revisionNo,
    required this.periodMonth,
    required this.periodStartDay,
    required this.periodEndDay,
    required this.planLimit,
    required this.policy,
    required this.authorPrincipalId,
    required this.basisRef,
    required this.policyEpoch,
    this.executionLimit,
    this.executionPolicy,
    this.attemptKey = '',
    this.publishedAtMs = 0,
  });

  final String revisionId;
  final int revisionNo;
  final String periodMonth;
  final String periodStartDay;
  final String periodEndDay;
  final MoneyDto planLimit;
  final MoneyDto? executionLimit;
  final BudgetLimitPolicy policy;
  final BudgetLimitPolicy? executionPolicy;
  final String authorPrincipalId;
  final String basisRef;
  final int policyEpoch;
  final String attemptKey;
  final int publishedAtMs;

  factory BudgetPlanRevision.fromJson(PersonaJson json) => BudgetPlanRevision(
    revisionId: (json['revisionId'] as String?) ?? '',
    revisionNo: _parseInt(json['revisionNo'], fallback: 0),
    periodMonth: (json['periodMonth'] as String?) ?? '',
    periodStartDay: (json['periodStartDay'] as String?) ?? '',
    periodEndDay: (json['periodEndDay'] as String?) ?? '',
    planLimit: MoneyDto.fromJson(json['planLimit'] as PersonaJson),
    executionLimit: json['executionLimit'] is PersonaJson
        ? MoneyDto.fromJson(json['executionLimit'] as PersonaJson)
        : null,
    policy: BudgetLimitPolicy.parse(json['policy'] as String?),
    executionPolicy: json['executionPolicy'] is String
        ? BudgetLimitPolicy.parse(json['executionPolicy'] as String)
        : null,
    authorPrincipalId: (json['authorPrincipalId'] as String?) ?? '',
    basisRef: (json['basisRef'] as String?) ?? '',
    policyEpoch: _parseInt(json['policyEpoch'], fallback: 0),
    attemptKey: (json['attemptKey'] as String?) ?? '',
    publishedAtMs: _parseInt(json['publishedAtMs'], fallback: 0),
  );
}

final class BudgetReservesSnapshot {
  const BudgetReservesSnapshot({
    this.splitStatus,
    this.requestReserved,
    this.executionReserved,
    this.executed,
    this.legacyUnsplitReserved,
  });

  final String? splitStatus;
  final MoneyDto? requestReserved;
  final MoneyDto? executionReserved;
  final MoneyDto? executed;
  final MoneyDto? legacyUnsplitReserved;

  factory BudgetReservesSnapshot.fromJson(PersonaJson? json) {
    if (json == null) return const BudgetReservesSnapshot();
    MoneyDto? opt(String k) =>
        json[k] is PersonaJson ? MoneyDto.fromJson(json[k] as PersonaJson) : null;
    return BudgetReservesSnapshot(
      splitStatus: json['splitStatus'] as String?,
      requestReserved: opt('requestReserved'),
      executionReserved: opt('executionReserved'),
      executed: opt('executed'),
      legacyUnsplitReserved: opt('legacyUnsplitReserved'),
    );
  }
}

final class BudgetPlanFactSnapshot {
  const BudgetPlanFactSnapshot({
    required this.schemaVersion,
    required this.limitId,
    required this.periodMonth,
    required this.currency,
    required this.planStatus,
    required this.reconciliationComplete,
    required this.factStatus,
    required this.reserves,
    this.asOfLocalDate,
    this.selectedRevision,
    this.activeRevisionId,
    this.activeRevisionNo,
    this.factBasis,
    this.factSnapshotId,
    this.factEvidenceRefs = const <String>[],
    this.fact,
    this.plan,
    this.factMinusPlan,
    this.varianceSign,
  });

  final int schemaVersion;
  final String limitId;
  final String periodMonth;
  final String currency;
  final String planStatus;
  final bool reconciliationComplete;
  final String factStatus;
  final BudgetReservesSnapshot reserves;
  final String? asOfLocalDate;
  final BudgetPlanRevision? selectedRevision;
  final String? activeRevisionId;
  final int? activeRevisionNo;
  final BudgetFactBasis? factBasis;
  final String? factSnapshotId;
  final List<String> factEvidenceRefs;
  final MoneyDto? fact;
  final MoneyDto? plan;
  final MoneyDto? factMinusPlan;
  final BudgetVarianceSign? varianceSign;

  bool get hasPublishedPlan => planStatus == 'published' && selectedRevision != null;

  factory BudgetPlanFactSnapshot.fromJson(PersonaJson json) {
    MoneyDto? optMoney(String k) =>
        json[k] is PersonaJson ? MoneyDto.fromJson(json[k] as PersonaJson) : null;
    final rawRefs = json['factEvidenceRefs'];
    return BudgetPlanFactSnapshot(
      schemaVersion: _parseInt(json['schemaVersion'], fallback: kSupportedBudgetSchemaVersion),
      limitId: (json['limitId'] as String?) ?? '',
      periodMonth: (json['periodMonth'] as String?) ?? '',
      currency: (json['currency'] as String?) ?? 'RUB',
      planStatus: (json['planStatus'] as String?) ?? 'no_plan',
      asOfLocalDate: json['asOfLocalDate'] as String?,
      selectedRevision: json['selectedRevision'] is PersonaJson
          ? BudgetPlanRevision.fromJson(json['selectedRevision'] as PersonaJson)
          : null,
      activeRevisionId: json['activeRevisionId'] as String?,
      activeRevisionNo: json['activeRevisionNo'] == null
          ? null
          : _parseInt(json['activeRevisionNo'], fallback: 0),
      reserves: BudgetReservesSnapshot.fromJson(json['reserves'] as PersonaJson?),
      reconciliationComplete: (json['reconciliationComplete'] as bool?) ?? false,
      factStatus: (json['factStatus'] as String?) ?? 'missing',
      factBasis: BudgetFactBasis.parse(json['factBasis'] as String?),
      factSnapshotId: json['factSnapshotId'] as String?,
      factEvidenceRefs: rawRefs is List
          ? rawRefs.whereType<String>().toList(growable: false)
          : const <String>[],
      fact: optMoney('fact'),
      plan: optMoney('plan'),
      factMinusPlan: optMoney('factMinusPlan'),
      varianceSign: BudgetVarianceSign.parse(json['varianceSign'] as String?),
    );
  }
}

final class BudgetOperationRecord {
  const BudgetOperationRecord({
    required this.operationId,
    required this.attemptKey,
    required this.operationKind,
    required this.outcome,
    required this.actorPrincipalId,
    required this.policyEpoch,
    required this.recordedAtMs,
    this.revisionId,
    this.expectedRevisionNo,
    this.confirmedRevisionNo,
  });

  final String operationId;
  final String attemptKey;
  final String operationKind;
  final String outcome;
  final String actorPrincipalId;
  final int policyEpoch;
  final int recordedAtMs;
  final String? revisionId;
  final int? expectedRevisionNo;
  final int? confirmedRevisionNo;

  factory BudgetOperationRecord.fromJson(PersonaJson json) => BudgetOperationRecord(
    operationId: (json['operationId'] as String?) ?? '',
    attemptKey: (json['attemptKey'] as String?) ?? '',
    operationKind: (json['operationKind'] as String?) ?? '',
    outcome: (json['outcome'] as String?) ?? '',
    actorPrincipalId: (json['actorPrincipalId'] as String?) ?? '',
    policyEpoch: _parseInt(json['policyEpoch'], fallback: 0),
    recordedAtMs: _parseInt(json['recordedAtMs'], fallback: 0),
    revisionId: json['revisionId'] as String?,
    expectedRevisionNo: json['expectedRevisionNo'] == null
        ? null
        : _parseInt(json['expectedRevisionNo'], fallback: 0),
    confirmedRevisionNo: json['confirmedRevisionNo'] == null
        ? null
        : _parseInt(json['confirmedRevisionNo'], fallback: 0),
  );
}

final class BudgetHistorySnapshot {
  const BudgetHistorySnapshot({
    required this.schemaVersion,
    required this.limitId,
    required this.currency,
    required this.revisions,
    required this.operations,
    this.splitStatus,
    this.activeRevisionId,
    this.activeRevisionNo,
  });

  final int schemaVersion;
  final String limitId;
  final String currency;
  final String? splitStatus;
  final String? activeRevisionId;
  final int? activeRevisionNo;
  final List<BudgetPlanRevision> revisions;
  final List<BudgetOperationRecord> operations;

  factory BudgetHistorySnapshot.fromJson(PersonaJson json) {
    final rawRevs = (json['revisions'] as List<Object?>?) ?? const <Object?>[];
    final rawOps = (json['operations'] as List<Object?>?) ?? const <Object?>[];
    return BudgetHistorySnapshot(
      schemaVersion: _parseInt(json['schemaVersion'], fallback: kSupportedBudgetSchemaVersion),
      limitId: (json['limitId'] as String?) ?? '',
      currency: (json['currency'] as String?) ?? 'RUB',
      splitStatus: json['splitStatus'] as String?,
      activeRevisionId: json['activeRevisionId'] as String?,
      activeRevisionNo: json['activeRevisionNo'] == null
          ? null
          : _parseInt(json['activeRevisionNo'], fallback: 0),
      revisions: rawRevs
          .whereType<PersonaJson>()
          .map(BudgetPlanRevision.fromJson)
          .toList(growable: false),
      operations: rawOps
          .whereType<PersonaJson>()
          .map(BudgetOperationRecord.fromJson)
          .toList(growable: false),
    );
  }
}

/// Request payload mirroring `treasury.bdds_limit.publish` (`budget_publish.rs`).
final class BudgetPublishRequest {
  const BudgetPublishRequest({
    required this.limitId,
    required this.revisionId,
    required this.operationId,
    required this.directionId,
    required this.articleId,
    required this.periodMonth,
    required this.periodStartDay,
    required this.periodEndDay,
    required this.limit,
    required this.policy,
    required this.basisRef,
    required this.attemptKey,
    this.expectedRevisionNo,
    this.executionLimit,
    this.executionPolicy,
    this.schemaVersion = kSupportedBudgetSchemaVersion,
    this.policyEpoch,
  });

  final String limitId;
  final String revisionId;
  final String operationId;
  final String directionId;
  final String articleId;
  final String periodMonth;
  final String periodStartDay;
  final String periodEndDay;
  final MoneyDto limit;
  final BudgetLimitPolicy policy;
  final MoneyDto? executionLimit;
  final BudgetLimitPolicy? executionPolicy;
  final String basisRef;
  final int? expectedRevisionNo;
  final String attemptKey;
  final int schemaVersion;
  final int? policyEpoch;

  PersonaJson toJson() => <String, Object?>{
    'id': limitId,
    'revisionId': revisionId,
    'operationId': operationId,
    'directionId': directionId,
    'articleId': articleId,
    'periodMonth': periodMonth,
    'periodStartDay': periodStartDay,
    'periodEndDay': periodEndDay,
    'limit': limit.toJson(),
    'policy': policy.wire,
    if (executionLimit != null && executionPolicy != null) ...<String, Object?>{
      'executionLimit': executionLimit!.toJson(),
      'executionPolicy': executionPolicy!.wire,
    },
    'basisRef': basisRef,
    'expectedRevisionNo': expectedRevisionNo,
    'attemptKey': attemptKey,
    'schemaVersion': schemaVersion,
    // `policyEpoch` is intentionally omitted from wire JSON: `aifina-api` enforces
    // `boundary_arg_forbidden` (HTTP 400) and derives tenant/epoch context from the auth session.
  };
}

/// Exact integer preview for Z130 (`Signal` vs `BlockingEscalate`) without transfer or debit.
final class BudgetLimitPreview {
  const BudgetLimitPreview({
    required this.currency,
    required this.limitMinor,
    required this.reservedBeforeMinor,
    required this.requestMinor,
    required this.availableBeforeMinor,
    required this.overrunMinor,
    required this.projectedReservedMinor,
    required this.policy,
    required this.warningRequired,
    required this.blocked,
  });

  final String currency;
  final BigInt limitMinor;
  final BigInt reservedBeforeMinor;
  final BigInt requestMinor;
  final BigInt availableBeforeMinor;
  final BigInt overrunMinor;
  final BigInt projectedReservedMinor;
  final BudgetLimitPolicy policy;
  final bool warningRequired;
  final bool blocked;

  static BudgetLimitPreview evaluate({
    required MoneyDto limit,
    required MoneyDto reservedBefore,
    required MoneyDto requestAmount,
    required BudgetLimitPolicy policy,
  }) {
    if (limit.currency != reservedBefore.currency || limit.currency != requestAmount.currency) {
      throw const FormatException('aifina.treasury.budget_currency_mismatch');
    }
    final lim = BigInt.parse(limit.minorString);
    final res = BigInt.parse(reservedBefore.minorString);
    final req = BigInt.parse(requestAmount.minorString);
    final available = lim > res ? lim - res : BigInt.zero;
    final overrun = req > available ? req - available : BigInt.zero;
    final hasOverrun = overrun > BigInt.zero;
    final blocked = hasOverrun && policy == BudgetLimitPolicy.blockingEscalate;
    return BudgetLimitPreview(
      currency: limit.currency,
      limitMinor: lim,
      reservedBeforeMinor: res,
      requestMinor: req,
      availableBeforeMinor: available,
      overrunMinor: overrun,
      projectedReservedMinor: blocked ? res : res + req,
      policy: policy,
      warningRequired: hasOverrun && policy == BudgetLimitPolicy.signal,
      blocked: blocked,
    );
  }
}

final class BudgetPendingOutcome {
  const BudgetPendingOutcome({
    required this.attemptKey,
    required this.limitId,
    required this.periodMonth,
    required this.orgId,
    required this.policyEpoch,
    required this.startedAtMs,
    required this.message,
  });

  final String attemptKey;
  final String limitId;
  final String periodMonth;
  final String orgId;
  final int policyEpoch;
  final int startedAtMs;
  final String message;
}

final class BudgetPlanFactProblem implements Exception {
  const BudgetPlanFactProblem({
    required this.status,
    required this.code,
    required this.message,
    this.supportRef = '',
  });

  final int status;
  final String code;
  final String message;
  final String supportRef;

  @override
  String toString() => 'BudgetPlanFactProblem($status, $code): $message';
}

abstract interface class BudgetPlanFactDataSource {
  Future<List<BudgetLimitSummary>> listLimits({required String orgId});
  Future<List<String>> listPublishedPeriods({required String orgId, required String limitId});
  Future<BudgetPlanFactSnapshot> loadPlanFact({
    required String orgId,
    required String limitId,
    required String periodMonth,
    int? revisionNo,
  });
  Future<BudgetHistorySnapshot> loadHistory({
    required String orgId,
    required String limitId,
    String? periodMonth,
  });
  Future<BudgetPlanRevision> publishRevision({
    required String orgId,
    required BudgetPublishRequest request,
  });
  Future<BudgetPlanRevision?> lookupByAttemptKey({
    required String orgId,
    required String limitId,
    required String attemptKey,
  });
}

int _parseInt(Object? raw, {required int fallback}) {
  if (raw is int) return raw;
  if (raw is String) return int.tryParse(raw) ?? fallback;
  return fallback;
}
