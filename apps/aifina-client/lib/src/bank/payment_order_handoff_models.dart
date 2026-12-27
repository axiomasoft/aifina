/// Wire DTOs and HTTP adapter for payment-order draft handoff and reconciliation (B49a).
///
/// Mirrors the live backend contract in:
/// - `crates/aifina-api/src/routes/bank_payment_orders.rs`
/// - `crates/aifina-api/src/routes/bank_payment_orders_handoff.rs`
/// - `crates/aifina-api/src/routes/bank_payment_orders_status.rs`
/// - `crates/aifina-treasury/src/execution_limit_guard.rs`
///
/// All monetary values are decoded via [MoneyDto] strictly from decimal minor-unit strings.
library;

import '../transport/aifina_transport.dart';

enum PaymentOrderDetailTab { overview, history, debits }

enum PaymentOrderHandoffOutcome {
  reservedForHandoff('RESERVED_FOR_HANDOFF'),
  escalatedBlocking('ESCALATED_BLOCKING'),
  queued('QUEUED'),
  partiallySettled('PARTIALLY_SETTLED'),
  settled('SETTLED'),
  unknownOutcome('UNKNOWN_OUTCOME'),
  terminalRejected('TERMINAL_REJECTED'),
  cancelledBeforeHandoff('CANCELLED_BEFORE_HANDOFF');

  const PaymentOrderHandoffOutcome(this.wire);
  final String wire;

  static PaymentOrderHandoffOutcome parse(String? raw) {
    for (final v in values) {
      if (v.wire == raw) return v;
    }
    return unknownOutcome;
  }

  String get labelRu => switch (this) {
    reservedForHandoff => 'Зарезервирован лимит исполнения',
    escalatedBlocking => 'Остановлено лимитом исполнения (требуется решение)',
    queued => 'В очереди на передачу черновика',
    partiallySettled => 'Частично оплачено по подтверждённому дебету',
    settled => 'Полностью оплачено по подтверждённому дебету',
    unknownOutcome => 'Неизвестный результат передачи',
    terminalRejected => 'Окончательный отказ банка',
    cancelledBeforeHandoff => 'Отменено до постановки в очередь',
  };
}

enum PaymentBankResponseKind {
  noResult('NO_RESULT'),
  draftAccepted('DRAFT_ACCEPTED'),
  terminalRejected('TERMINAL_REJECTED'),
  manualReconcileRequired('MANUAL_RECONCILE_REQUIRED');

  const PaymentBankResponseKind(this.wire);
  final String wire;

  static PaymentBankResponseKind parse(String? raw) {
    for (final v in values) {
      if (v.wire == raw) return v;
    }
    return noResult;
  }

  String get labelRu => switch (this) {
    noResult => 'Ответа банка пока нет',
    draftAccepted => 'Черновик принят банком (не оплата)',
    terminalRejected => 'Окончательный отказ банка',
    manualReconcileRequired => 'Требуется ручная сверка статуса',
  };
}

enum PaymentOrderExecutionPolicy {
  signal('SIGNAL'),
  blockingEscalate('BLOCKING_ESCALATE');

  const PaymentOrderExecutionPolicy(this.wire);
  final String wire;

  static PaymentOrderExecutionPolicy parse(String? raw) =>
      raw == blockingEscalate.wire ? blockingEscalate : signal;

  String get labelRu =>
      this == blockingEscalate ? 'Блокирующий (остановка)' : 'Сигнальный (предупреждение)';
}

final class PaymentOrderEventItem {
  const PaymentOrderEventItem({
    required this.eventId,
    required this.jobId,
    required this.attemptKey,
    required this.orderId,
    required this.orderVersion,
    required this.kind,
    required this.observedAtMs,
    this.externalRef,
    this.reason,
  });

  final String eventId;
  final String jobId;
  final String? externalRef;
  final String attemptKey;
  final String orderId;
  final int orderVersion;
  final PaymentBankResponseKind kind;
  final String? reason;
  final int observedAtMs;

  factory PaymentOrderEventItem.fromJson(PersonaJson json) => PaymentOrderEventItem(
    eventId: (json['eventId'] as String?) ?? '',
    jobId: (json['jobId'] as String?) ?? '',
    externalRef: json['externalRef'] as String?,
    attemptKey: (json['attemptKey'] as String?) ?? '',
    orderId: (json['orderId'] as String?) ?? '',
    orderVersion: _parseInt(json['orderVersion'], fallback: 1),
    kind: PaymentBankResponseKind.parse(json['kind'] as String?),
    reason: json['reason'] as String?,
    observedAtMs: _parseInt(json['observedAtMs'], fallback: 0),
  );
}

final class PaymentOrderMatchedDebit {
  const PaymentOrderMatchedDebit({
    required this.statementRowId,
    required this.amount,
    required this.status,
    required this.confirmed,
  });

  final String statementRowId;
  final MoneyDto amount;
  final String status;
  final bool confirmed;

  factory PaymentOrderMatchedDebit.fromJson(PersonaJson json) => PaymentOrderMatchedDebit(
    statementRowId: (json['statementRowId'] as String?) ?? '',
    amount: _parseMoney(json['amount'], 'matchedDebit.amount'),
    status: (json['status'] as String?) ?? 'UNKNOWN',
    confirmed: json['confirmed'] == true && json['status'] == 'POSTED_SETTLED',
  );
}

final class PaymentOrderBudgetSnapshot {
  const PaymentOrderBudgetSnapshot({
    required this.requestLimit,
    required this.requestReserved,
    required this.executionLimit,
    required this.executionReserved,
    required this.executed,
    required this.executionPolicy,
    required this.orderAmount,
    required this.overrun,
    required this.paid,
    required this.openAmount,
    this.matchedDebits = const <PaymentOrderMatchedDebit>[],
  });

  final MoneyDto requestLimit;
  final MoneyDto requestReserved;
  final MoneyDto executionLimit;
  final MoneyDto executionReserved;
  final MoneyDto executed;
  final PaymentOrderExecutionPolicy executionPolicy;
  final MoneyDto orderAmount;
  final MoneyDto overrun;
  final MoneyDto paid;
  final MoneyDto openAmount;
  final List<PaymentOrderMatchedDebit> matchedDebits;

  bool get hasOverrun => overrun.minorInt64 > 0;

  factory PaymentOrderBudgetSnapshot.fromJson(PersonaJson json) {
    final debitsRaw = json['matchedDebits'];
    return PaymentOrderBudgetSnapshot(
      requestLimit: _parseMoney(json['requestLimit'], 'requestLimit'),
      requestReserved: _parseMoney(json['requestReserved'], 'requestReserved'),
      executionLimit: _parseMoney(json['executionLimit'], 'executionLimit'),
      executionReserved: _parseMoney(json['executionReserved'], 'executionReserved'),
      executed: _parseMoney(json['executed'], 'executed'),
      executionPolicy: PaymentOrderExecutionPolicy.parse(json['executionPolicy'] as String?),
      orderAmount: _parseMoney(json['orderAmount'], 'orderAmount'),
      overrun: _parseMoney(json['overrun'], 'overrun'),
      paid: _parseMoney(json['paid'], 'paid'),
      openAmount: _parseMoney(json['openAmount'], 'openAmount'),
      matchedDebits: debitsRaw is List<Object?>
          ? debitsRaw
                .whereType<PersonaJson>()
                .map(PaymentOrderMatchedDebit.fromJson)
                .toList(growable: false)
          : const <PaymentOrderMatchedDebit>[],
    );
  }
}

final class PaymentOrderHandoffState {
  const PaymentOrderHandoffState({
    required this.attemptKey,
    required this.intentDigest,
    required this.orderId,
    required this.orderVersion,
    required this.policyEpoch,
    required this.actorId,
    required this.outcome,
    required this.statusKind,
    required this.payment,
    required this.paid,
    required this.reconcileRequired,
    required this.manualReconcileRequired,
    required this.reserveOwnerNotified,
    required this.canCancel,
    required this.canRetryPush,
    this.jobId,
    this.externalRef,
    this.reason,
    this.replacesOrderId,
    this.supersededBy,
    this.eventLog = const <PaymentOrderEventItem>[],
  });

  final String attemptKey;
  final String intentDigest;
  final String orderId;
  final int orderVersion;
  final int policyEpoch;
  final String actorId;
  final PaymentOrderHandoffOutcome outcome;
  final PaymentBankResponseKind statusKind;
  final String? jobId;
  final String? externalRef;
  final String payment;
  final MoneyDto paid;
  final bool reconcileRequired;
  final bool manualReconcileRequired;
  final bool reserveOwnerNotified;
  final bool canCancel;
  final bool canRetryPush;
  final String? reason;
  final String? replacesOrderId;
  final String? supersededBy;
  final List<PaymentOrderEventItem> eventLog;

  bool get isOutcomeUnknown =>
      outcome == PaymentOrderHandoffOutcome.unknownOutcome ||
      manualReconcileRequired ||
      statusKind == PaymentBankResponseKind.manualReconcileRequired;

  bool get isTerminalRejected =>
      outcome == PaymentOrderHandoffOutcome.terminalRejected ||
      statusKind == PaymentBankResponseKind.terminalRejected;

  factory PaymentOrderHandoffState.fromJson(PersonaJson json) {
    final eventsRaw = json['eventLog'];
    return PaymentOrderHandoffState(
      attemptKey: (json['attemptKey'] as String?) ?? '',
      intentDigest: (json['intentDigest'] as String?) ?? '',
      orderId: (json['orderId'] as String?) ?? '',
      orderVersion: _parseInt(json['orderVersion'], fallback: 1),
      policyEpoch: _parseInt(json['policyEpoch'], fallback: 0),
      actorId: (json['actorId'] as String?) ?? '',
      outcome: PaymentOrderHandoffOutcome.parse(json['outcome'] as String?),
      statusKind: PaymentBankResponseKind.parse(json['statusKind'] as String?),
      jobId: json['jobId'] as String?,
      externalRef: json['externalRef'] as String?,
      payment: (json['payment'] as String?) ?? 'unconfirmed',
      paid: _parseMoney(json['paid'], 'handoff.paid'),
      reconcileRequired: json['reconcileRequired'] == true,
      manualReconcileRequired: json['manualReconcileRequired'] == true,
      reserveOwnerNotified: json['reserveOwnerNotified'] == true,
      canCancel: json['canCancel'] == true,
      canRetryPush: json['canRetryPush'] == true,
      reason: json['reason'] as String?,
      replacesOrderId: json['replacesOrderId'] as String?,
      supersededBy: json['supersededBy'] as String?,
      eventLog: eventsRaw is List<Object?>
          ? eventsRaw
                .whereType<PersonaJson>()
                .map(PaymentOrderEventItem.fromJson)
                .toList(growable: false)
          : const <PaymentOrderEventItem>[],
    );
  }
}

final class PaymentOrderDetail {
  const PaymentOrderDetail({
    required this.orderId,
    required this.documentNumber,
    required this.documentDate,
    required this.payeeName,
    required this.payeeAccount20,
    required this.payerAccount20,
    required this.purpose,
    required this.amount,
    required this.status,
    required this.orderVersion,
    this.handoff,
    this.budgetBalances,
    this.externalDraftId,
    this.bankSignoffUrl,
  });

  final String orderId;
  final String documentNumber;
  final String documentDate;
  final String payeeName;
  final String payeeAccount20;
  final String payerAccount20;
  final String purpose;
  final MoneyDto amount;
  final String status;
  final int orderVersion;
  final PaymentOrderHandoffState? handoff;
  final PaymentOrderBudgetSnapshot? budgetBalances;
  final String? externalDraftId;
  final String? bankSignoffUrl;

  /// Effective paid amount: strictly `handoff.paid` or `budgetBalances.paid`, else zero.
  MoneyDto get effectivePaid {
    if (budgetBalances != null) return budgetBalances!.paid;
    if (handoff != null) return handoff!.paid;
    return MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': amount.currency});
  }

  /// Effective open amount: strictly `budgetBalances.openAmount`, else `amount - paid`.
  MoneyDto get effectiveOpenAmount {
    if (budgetBalances != null) return budgetBalances!.openAmount;
    final openMinor = amount.minorInt64 - effectivePaid.minorInt64;
    return MoneyDto.fromJson(<String, Object?>{
      'minor': '${openMinor < 0 ? 0 : openMinor}',
      'currency': amount.currency,
    });
  }

  bool get canPushDraft {
    final h = handoff;
    if (h == null) return status == 'DRAFT' || status == 'APPROVED';
    if (h.isOutcomeUnknown) return false;
    return h.canRetryPush && !h.isTerminalRejected;
  }

  factory PaymentOrderDetail.fromJson(PersonaJson raw) {
    final data = _unwrapObject(raw);
    final form = data['form'] is PersonaJson ? data['form'] as PersonaJson : data;
    final amount = _parseMoney(form['amount'], 'form.amount');
    final handoffJson = data['handoff'] is PersonaJson ? data['handoff'] as PersonaJson : null;
    final budgetJson =
        data['budgetBalances'] is PersonaJson ? data['budgetBalances'] as PersonaJson : null;
    final handoff = handoffJson == null ? null : PaymentOrderHandoffState.fromJson(handoffJson);
    return PaymentOrderDetail(
      orderId: (form['orderId'] as String?) ?? (data['orderId'] as String?) ?? '',
      documentNumber: (form['documentNumber'] as String?) ?? '',
      documentDate: (form['documentDate'] as String?) ?? '',
      payeeName: (form['payeeName'] as String?) ?? '',
      payeeAccount20: (form['payeeAccount20'] as String?) ?? '',
      payerAccount20: (form['payerAccount20'] as String?) ?? '',
      purpose: (form['purpose'] as String?) ?? '',
      amount: amount,
      status: (data['status'] as String?) ?? 'DRAFT',
      orderVersion: handoff?.orderVersion ?? _parseInt(data['orderVersion'], fallback: 1),
      handoff: handoff,
      budgetBalances: budgetJson == null ? null : PaymentOrderBudgetSnapshot.fromJson(budgetJson),
      externalDraftId: data['externalDraftId'] as String?,
      bankSignoffUrl: data['bankSignoffUrl'] as String?,
    );
  }
}

final class PaymentOrderHandoffSummary {
  const PaymentOrderHandoffSummary({
    required this.orderId,
    required this.documentNumber,
    required this.documentDate,
    required this.payeeName,
    required this.amount,
    required this.statusLabel,
    required this.orderVersion,
    this.hasUnknownOutcome = false,
  });

  final String orderId;
  final String documentNumber;
  final String documentDate;
  final String payeeName;
  final MoneyDto amount;
  final String statusLabel;
  final int orderVersion;
  final bool hasUnknownOutcome;
}

final class PaymentOrderReconcileOutcome {
  const PaymentOrderReconcileOutcome({
    required this.kind,
    required this.jobId,
    required this.attemptKey,
    required this.orderVersion,
    required this.reconcileRequired,
    required this.manualReconcileRequired,
    required this.replayedEvent,
    required this.ignoredStaleEvent,
    required this.reserveReleasedOnce,
    required this.reserveOwnerNotified,
    required this.payment,
    required this.paid,
    this.externalRef,
    this.reason,
    this.eventLog = const <PaymentOrderEventItem>[],
  });

  final PaymentBankResponseKind kind;
  final String jobId;
  final String? externalRef;
  final String attemptKey;
  final int orderVersion;
  final bool reconcileRequired;
  final bool manualReconcileRequired;
  final bool replayedEvent;
  final bool ignoredStaleEvent;
  final bool reserveReleasedOnce;
  final bool reserveOwnerNotified;
  final String payment;
  final MoneyDto paid;
  final String? reason;
  final List<PaymentOrderEventItem> eventLog;

  factory PaymentOrderReconcileOutcome.fromJson(PersonaJson raw) {
    final data = _unwrapObject(raw);
    final eventsRaw = data['eventLog'];
    return PaymentOrderReconcileOutcome(
      kind: PaymentBankResponseKind.parse(data['kind'] as String?),
      jobId: (data['jobId'] as String?) ?? '',
      externalRef: data['externalRef'] as String?,
      attemptKey: (data['attemptKey'] as String?) ?? '',
      orderVersion: _parseInt(data['orderVersion'], fallback: 1),
      reconcileRequired: data['reconcileRequired'] == true,
      manualReconcileRequired: data['manualReconcileRequired'] == true,
      replayedEvent: data['replayedEvent'] == true,
      ignoredStaleEvent: data['ignoredStaleEvent'] == true,
      reserveReleasedOnce: data['reserveReleasedOnce'] == true,
      reserveOwnerNotified: data['reserveOwnerNotified'] == true,
      payment: (data['payment'] as String?) ?? 'unconfirmed',
      paid: _parseMoney(data['paid'], 'reconcile.paid'),
      reason: data['reason'] as String?,
      eventLog: eventsRaw is List<Object?>
          ? eventsRaw
                .whereType<PersonaJson>()
                .map(PaymentOrderEventItem.fromJson)
                .toList(growable: false)
          : const <PaymentOrderEventItem>[],
    );
  }
}

final class PaymentOrderPushAck {
  const PaymentOrderPushAck({
    required this.jobId,
    required this.status,
    required this.payment,
  });

  final String jobId;
  final String status;
  final String payment;

  factory PaymentOrderPushAck.fromJson(PersonaJson raw) {
    final data = _unwrapObject(raw);
    final jobId = (data['jobId'] as String?) ?? (data['aggregateId'] as String?) ?? '';
    final status = (data['status'] as String?) ?? '';
    if (jobId.isEmpty || status.isEmpty) {
      throw const FormatException('aifina.client.invalid_response');
    }
    return PaymentOrderPushAck(
      jobId: jobId,
      status: status,
      payment: (data['payment'] as String?) ?? 'unconfirmed',
    );
  }
}

abstract interface class PaymentOrderHandoffDataSource {
  Future<List<PaymentOrderHandoffSummary>> listOrders({required String orgId});
  Future<PaymentOrderDetail> getOrder({required String orgId, required String orderId});
  Future<PaymentOrderPushAck> pushUnsignedDraft({
    required String orgId,
    required String orderId,
    required int orderVersion,
    required String humanProofToken,
    required String attemptKey,
  });
  Future<PaymentOrderReconcileOutcome> reconcileStatus({
    required String orgId,
    required String orderId,
    required String jobId,
    required String attemptKey,
    required int orderVersion,
    required PersonaJson poll,
    required String idempotencyKey,
  });
}

/// Live HTTP adapter backed directly by `aifina-api` `/api/v1/bank/payment-orders/*`.
final class HttpPaymentOrderHandoffDataSource implements PaymentOrderHandoffDataSource {
  HttpPaymentOrderHandoffDataSource(
    this._api, {
    Future<List<PaymentOrderHandoffSummary>> Function(String orgId)? ordersLoader,
    String Function()? clientVersionProvider,
  })  : _ordersLoader = ordersLoader,
        _clientVersionProvider = clientVersionProvider;

  final BankPaymentOrderHandoffApi _api;
  final Future<List<PaymentOrderHandoffSummary>> Function(String orgId)? _ordersLoader;
  final String Function()? _clientVersionProvider;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  @override
  Future<List<PaymentOrderHandoffSummary>> listOrders({required String orgId}) async {
    final loader = _ordersLoader;
    if (loader != null) return loader(orgId);
    // Probe treasury limits so 403/503 surface cleanly even when no order-list endpoint exists yet.
    await _api.loadBddsLimits(clientVersion: _clientVersion);
    return const <PaymentOrderHandoffSummary>[];
  }

  @override
  Future<PaymentOrderDetail> getOrder({required String orgId, required String orderId}) async {
    final raw = await _api.getPaymentOrder(orderId, clientVersion: _clientVersion);
    return PaymentOrderDetail.fromJson(raw);
  }

  @override
  Future<PaymentOrderPushAck> pushUnsignedDraft({
    required String orgId,
    required String orderId,
    required int orderVersion,
    required String humanProofToken,
    required String attemptKey,
  }) async {
    final raw = await _api.pushUnsignedPaymentDraft(
      orderId,
      body: <String, Object?>{
        'humanProofToken': humanProofToken,
        'orderVersion': orderVersion,
      },
      idempotencyKey: attemptKey,
      clientVersion: _clientVersion,
    );
    return PaymentOrderPushAck.fromJson(raw);
  }

  @override
  Future<PaymentOrderReconcileOutcome> reconcileStatus({
    required String orgId,
    required String orderId,
    required String jobId,
    required String attemptKey,
    required int orderVersion,
    required PersonaJson poll,
    required String idempotencyKey,
  }) async {
    final raw = await _api.reconcilePaymentOrderStatus(
      orderId,
      body: <String, Object?>{
        'jobId': jobId,
        'attemptKey': attemptKey,
        'orderVersion': orderVersion,
        'poll': poll,
      },
      idempotencyKey: idempotencyKey,
      clientVersion: _clientVersion,
    );
    return PaymentOrderReconcileOutcome.fromJson(raw);
  }
}

PersonaJson _unwrapObject(PersonaJson raw) {
  final inner = raw['data'];
  return inner is PersonaJson ? inner : raw;
}

MoneyDto _parseMoney(Object? raw, String field) {
  if (raw is! PersonaJson) {
    throw FormatException('aifina.treasury.missing_money:$field');
  }
  return MoneyDto.fromJson(raw);
}

int _parseInt(Object? raw, {required int fallback}) {
  if (raw is int) return raw;
  if (raw is String) return int.tryParse(raw) ?? fallback;
  return fallback;
}
