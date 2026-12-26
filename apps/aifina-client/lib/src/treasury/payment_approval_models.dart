/// Wire DTOs, state enums, and transport port for treasury payment request approval,
/// escalation review, replacement comparison, and B38 action recovery (B48a).
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-treasury/src/bdds_guard.rs` (`LimitPolicy`, `Reservation`)
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/mod.rs` (`approve`)
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/escalation.rs` (B41)
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/replacement.rs` (B44)
/// - `crates/aifina-client-bridge/src/core/action_recovery.rs` (`core.action_result.read`, B46a)
/// - `crates/aifina-api/src/routes/action_results.rs` (`/api/v1/actions/{key}/result`, B46b)
///
/// Zero `double`/`num` for money (`MoneyDto` decimal strings only).
library;

import '../transport/aifina_transport.dart';

/// Budget overrun handling policy mirroring `aifina_treasury::bdds_guard::LimitPolicy`.
enum BudgetLimitPolicy {
  signal('SIGNAL', 'Signal — зарезервировать с предупреждением'),
  blockingEscalate(
    'BLOCKING_ESCALATE',
    'BlockingEscalate — остановить до решения финдиректора',
  );

  const BudgetLimitPolicy(this.wire, this.label);
  final String wire;
  final String label;

  static BudgetLimitPolicy parse(Object? raw) =>
      switch (raw?.toString().toUpperCase()) {
        'BLOCKING_ESCALATE' => BudgetLimitPolicy.blockingEscalate,
        _ => BudgetLimitPolicy.signal,
      };
}

/// High-level disposition clearly separating rejection, stop/hold, and acceptance.
enum DecisionDisposition {
  pending('PENDING', 'Ожидает решения'),
  accepted('ACCEPTED', 'Принято (резерв и черновик поручения)'),
  stopped('STOPPED', 'Остановлено (ожидает следующего согласующего)'),
  rejected('REJECTED', 'Отклонено (без резерва и поручений)');

  const DecisionDisposition(this.wire, this.label);
  final String wire;
  final String label;
}

/// Workflow state mirroring live backend `trs_payment_request` and `EscalationOutcome`.
enum PaymentApprovalState {
  draft('DRAFT', 'Черновик заявки', DecisionDisposition.pending),
  approvedInCalendar(
    'APPROVED_IN_CALENDAR',
    'В календаре (черновик поручения)',
    DecisionDisposition.accepted,
  ),
  reReviewApproved(
    'RE_REVIEW_APPROVED',
    'Принято после повторной проверки',
    DecisionDisposition.accepted,
  ),
  escalatedCfo(
    'ESCALATED_CFO',
    'Остановлено — требуется финдиректор',
    DecisionDisposition.stopped,
  ),
  waitingCfo(
    'WAITING_CFO',
    'Ожидает решения финдиректора',
    DecisionDisposition.stopped,
  ),
  becHold(
    'BEC_HOLD',
    'Удержание: сомнительные реквизиты получателя',
    DecisionDisposition.stopped,
  ),
  heldBec(
    'HELD_BEC',
    'Удержание BEC: проверка реквизитов',
    DecisionDisposition.stopped,
  ),
  rejectedWithReason(
    'REJECTED_WITH_REASON',
    'Отклонено с причиной',
    DecisionDisposition.rejected,
  ),
  cancelledForReplacement(
    'CANCELLED_FOR_REPLACEMENT',
    'Отменено для замены',
    DecisionDisposition.rejected,
  );

  const PaymentApprovalState(this.wire, this.label, this.disposition);
  final String wire;
  final String label;
  final DecisionDisposition disposition;

  static PaymentApprovalState parse(Object? raw) =>
      switch (raw?.toString().toUpperCase()) {
        'APPROVED_IN_CALENDAR' => PaymentApprovalState.approvedInCalendar,
        'RE_REVIEW_APPROVED' => PaymentApprovalState.reReviewApproved,
        'ESCALATED_CFO' => PaymentApprovalState.escalatedCfo,
        'WAITING_CFO' => PaymentApprovalState.waitingCfo,
        'BEC_HOLD' => PaymentApprovalState.becHold,
        'HELD_BEC' => PaymentApprovalState.heldBec,
        'REJECTED_WITH_REASON' || 'CANCELLED' => PaymentApprovalState.rejectedWithReason,
        'CANCELLED_FOR_REPLACEMENT' => PaymentApprovalState.cancelledForReplacement,
        _ => PaymentApprovalState.draft,
      };
}

/// Active sub-view inside the approval panel (supports narrow sequential navigation).
enum ApprovalPanelStage {
  queue,
  detail,
  history,
  replacementCompare,
}

/// One payment request shown in the queue, limit check, and replacement comparison.
final class PaymentRequestItemDto {
  const PaymentRequestItemDto({
    required this.requestId,
    required this.orgId,
    required this.dayIso,
    required this.limitId,
    required this.payeeId,
    required this.payeeName,
    required this.payeeAccount,
    required this.payeeVerified,
    required this.amount,
    required this.limitAmount,
    required this.reservedBefore,
    required this.availableBefore,
    required this.overrunAmount,
    required this.policy,
    required this.budgetRevisionNo,
    required this.requestRevisionNo,
    required this.state,
    required this.initiatorId,
    this.nextApproverRole = '',
    this.approverContact = '',
    this.holdReason = '',
    this.rejectionReason = '',
    this.warning = '',
    this.orderState = 'none',
    this.paymentState = 'unconfirmed',
    this.linkedPreviousRequestId = '',
    this.priorAttemptKey = '',
    this.lastAttemptKey = '',
    this.lastConfirmedVersion = '',
    this.cancelAllowed = false,
  });

  factory PaymentRequestItemDto.fromJson(PersonaJson json) =>
      PaymentRequestItemDto(
        requestId: (json['requestId'] ?? '').toString(),
        orgId: (json['orgId'] ?? '').toString(),
        dayIso: (json['dayIso'] ?? '').toString(),
        limitId: (json['limitId'] ?? '').toString(),
        payeeId: (json['payeeId'] ?? '').toString(),
        payeeName: (json['payeeName'] ?? '').toString(),
        payeeAccount: (json['payeeAccount'] ?? '').toString(),
        payeeVerified: json['payeeVerified'] == true,
        amount: MoneyDto.fromJson(json['amount'] as PersonaJson),
        limitAmount: MoneyDto.fromJson(json['limitAmount'] as PersonaJson),
        reservedBefore: MoneyDto.fromJson(json['reservedBefore'] as PersonaJson),
        availableBefore: MoneyDto.fromJson(json['availableBefore'] as PersonaJson),
        overrunAmount: MoneyDto.fromJson(json['overrunAmount'] as PersonaJson),
        policy: BudgetLimitPolicy.parse(json['policy']),
        budgetRevisionNo: (json['budgetRevisionNo'] as int?) ?? 1,
        requestRevisionNo: (json['requestRevisionNo'] as int?) ?? 1,
        state: PaymentApprovalState.parse(json['state']),
        initiatorId: (json['initiatorId'] ?? '').toString(),
        nextApproverRole: (json['nextApproverRole'] ?? '').toString(),
        approverContact: (json['approverContact'] ?? '').toString(),
        holdReason: (json['holdReason'] ?? '').toString(),
        rejectionReason: (json['rejectionReason'] ?? '').toString(),
        warning: (json['warning'] ?? '').toString(),
        orderState: (json['orderState'] ?? 'none').toString(),
        paymentState: (json['paymentState'] ?? 'unconfirmed').toString(),
        linkedPreviousRequestId: (json['linkedPreviousRequestId'] ?? '').toString(),
        priorAttemptKey: (json['priorAttemptKey'] ?? '').toString(),
        lastAttemptKey: (json['lastAttemptKey'] ?? '').toString(),
        lastConfirmedVersion: (json['lastConfirmedVersion'] ?? '').toString(),
        cancelAllowed: json['cancelAllowed'] == true,
      );

  final String requestId;
  final String orgId;
  final String dayIso;
  final String limitId;
  final String payeeId;
  final String payeeName;
  final String payeeAccount;
  final bool payeeVerified;
  final MoneyDto amount;
  final MoneyDto limitAmount;
  final MoneyDto reservedBefore;
  final MoneyDto availableBefore;
  final MoneyDto overrunAmount;
  final BudgetLimitPolicy policy;
  final int budgetRevisionNo;
  final int requestRevisionNo;
  final PaymentApprovalState state;
  final String initiatorId;
  final String nextApproverRole;
  final String approverContact;
  final String holdReason;
  final String rejectionReason;
  final String warning;
  final String orderState;
  final String paymentState;
  final String linkedPreviousRequestId;
  final String priorAttemptKey;
  final String lastAttemptKey;
  final String lastConfirmedVersion;
  final bool cancelAllowed;

  bool get hasCurrencyMismatch => amount.currency != limitAmount.currency;
  bool get hasOverrun =>
      !hasCurrencyMismatch && BigInt.parse(overrunAmount.minorString) > BigInt.zero;

  String get maskedAccount {
    final clean = payeeAccount.trim();
    if (clean.length <= 8) return clean;
    return '${clean.substring(0, 5)}…${clean.substring(clean.length - 4)}';
  }

  String get consequencesSummary {
    if (!payeeVerified ||
        state == PaymentApprovalState.becHold ||
        state == PaymentApprovalState.heldBec) {
      return 'Удержание реквизитов (BEC): резерв не меняется, поручение не создаётся, списание отсутствует.';
    }
    if (hasCurrencyMismatch) {
      return 'Валюта заявки (${amount.currency}) не совпадает с валютой лимита (${limitAmount.currency}): запись невозможна.';
    }
    if (state == PaymentApprovalState.rejectedWithReason) {
      return 'Отказ зафиксирован: поручений, будущих выплат и списаний нет.';
    }
    if (state == PaymentApprovalState.approvedInCalendar ||
        state == PaymentApprovalState.reReviewApproved) {
      return 'Зарезервировано в календаре, создано 1 локальное поручение ($orderState). Передачи и списания нет ($paymentState).';
    }
    if (hasOverrun && policy == BudgetLimitPolicy.blockingEscalate) {
      return 'Превышение при BlockingEscalate: резерв не меняется, поручение не создаётся, требуется финдиректор.';
    }
    if (hasOverrun && policy == BudgetLimitPolicy.signal) {
      return 'Превышение при Signal: заявка будет зарезервирована с предупреждением и 1 черновиком поручения без списания.';
    }
    return 'В пределах лимита: резерв и 1 черновик поручения без автоматической передачи и списания.';
  }
}

/// Wire DTO matching `treasury.payment_request.approve` and `re_review` responses.
final class PaymentApproveResultDto {
  const PaymentApproveResultDto({
    required this.aggregateId,
    required this.status,
    required this.previousStatus,
    required this.budgetRevisionNo,
    required this.overBudget,
    required this.availableBefore,
    required this.overAmount,
    required this.reservedBefore,
    required this.reservedAfter,
    required this.payment,
    required this.attemptKey,
    this.receiptId = '',
    this.warning = '',
    this.nextApproverRole = '',
    this.order = 'none',
    this.reason = '',
    this.effects = 1,
    this.replayed = false,
  });

  factory PaymentApproveResultDto.fromJson(
    PersonaJson json, {
    required String attemptKey,
    String receiptId = '',
    int effects = 1,
    bool replayed = false,
  }) {
    final currencyFallback =
        (json['reservedAfter'] as PersonaJson?)?['currency']?.toString() ?? 'RUB';
    MoneyDto zero() =>
        MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currencyFallback});
    MoneyDto parseOptMoney(Object? raw) =>
        raw is PersonaJson ? MoneyDto.fromJson(raw) : zero();
    final orderRaw = json['order'];
    return PaymentApproveResultDto(
      aggregateId: (json['aggregateId'] ?? '').toString(),
      status: PaymentApprovalState.parse(json['status']),
      previousStatus: (json['previousStatus'] ?? '').toString(),
      budgetRevisionNo: (json['budgetRevisionNo'] as int?) ?? 1,
      overBudget: json['overBudget'] == true,
      availableBefore: parseOptMoney(json['availableBefore']),
      overAmount: parseOptMoney(json['overAmount']),
      reservedBefore: parseOptMoney(json['reservedBefore']),
      reservedAfter: parseOptMoney(json['reservedAfter']),
      warning: (json['warning'] ?? '').toString(),
      nextApproverRole: (json['nextApproverRole'] ?? '').toString(),
      order: orderRaw == null ? 'none' : orderRaw.toString(),
      payment: (json['payment'] ?? 'unconfirmed').toString(),
      reason: (json['reason'] ?? '').toString(),
      attemptKey: attemptKey,
      receiptId: receiptId,
      effects: effects,
      replayed: replayed || json['replayed'] == true,
    );
  }

  final String aggregateId;
  final PaymentApprovalState status;
  final String previousStatus;
  final int budgetRevisionNo;
  final bool overBudget;
  final MoneyDto availableBefore;
  final MoneyDto overAmount;
  final MoneyDto reservedBefore;
  final MoneyDto reservedAfter;
  final String warning;
  final String nextApproverRole;
  final String order;
  final String payment;
  final String reason;
  final String attemptKey;
  final String receiptId;
  final int effects;
  final bool replayed;
}

/// Wire DTO matching `core.action_result.read` (B46a) and `GET /api/v1/actions/{key}/result` (B46b).
final class ActionResultRecoveryDto {
  const ActionResultRecoveryDto({
    required this.contractVersion,
    required this.orgId,
    required this.role,
    required this.policyEpoch,
    required this.attemptKey,
    required this.result,
    required this.orderState,
    required this.paymentState,
    required this.effects,
    required this.cancelAllowed,
    required this.retryAllowed,
    this.objectId = '',
    this.priorAttemptKey = '',
    this.intentDigest = '',
    this.receiptId = '',
    this.sourceRevision = '',
    this.warning = '',
    this.reason = '',
    this.availableBefore,
    this.over,
    this.reservedAfter,
  });

  factory ActionResultRecoveryDto.fromJson(PersonaJson json) =>
      ActionResultRecoveryDto(
        contractVersion: (json['contractVersion'] ?? '').toString(),
        orgId: (json['orgId'] ?? '').toString(),
        role: (json['role'] ?? '').toString(),
        policyEpoch: (json['policyEpoch'] as int?) ?? 0,
        attemptKey: (json['attemptKey'] ?? '').toString(),
        objectId: (json['objectId'] ?? '').toString(),
        priorAttemptKey: (json['priorAttemptKey'] ?? '').toString(),
        intentDigest: (json['intentDigest'] ?? '').toString(),
        receiptId: (json['receiptId'] ?? '').toString(),
        sourceRevision: (json['sourceRevision'] ?? '').toString(),
        result: (json['result'] ?? '').toString(),
        orderState: (json['orderState'] ?? 'none').toString(),
        paymentState: (json['paymentState'] ?? 'unconfirmed').toString(),
        warning: (json['warning'] ?? '').toString(),
        reason: (json['reason'] ?? '').toString(),
        effects: (json['effects'] as int?) ?? 0,
        cancelAllowed: json['cancelAllowed'] == true,
        retryAllowed: json['retryAllowed'] == true,
        availableBefore: json['availableBefore'] is PersonaJson
            ? MoneyDto.fromJson(json['availableBefore'] as PersonaJson)
            : null,
        over: json['over'] is PersonaJson
            ? MoneyDto.fromJson(json['over'] as PersonaJson)
            : null,
        reservedAfter: json['reservedAfter'] is PersonaJson
            ? MoneyDto.fromJson(json['reservedAfter'] as PersonaJson)
            : null,
      );

  final String contractVersion;
  final String orgId;
  final String role;
  final int policyEpoch;
  final String attemptKey;
  final String objectId;
  final String priorAttemptKey;
  final String intentDigest;
  final String receiptId;
  final String sourceRevision;
  final String result;
  final String orderState;
  final String paymentState;
  final String warning;
  final String reason;
  final int effects;
  final bool cancelAllowed;
  final bool retryAllowed;
  final MoneyDto? availableBefore;
  final MoneyDto? over;
  final MoneyDto? reservedAfter;
}

/// Immutable history record tying together stops, rejections, re-reviews, and replacements.
final class ApprovalHistoryEntryDto {
  const ApprovalHistoryEntryDto({
    required this.attemptKey,
    required this.requestId,
    required this.action,
    required this.outcome,
    required this.budgetRevisionNo,
    required this.policyEpoch,
    required this.actorRole,
    required this.overrun,
    required this.reservedDelta,
    this.priorAttemptKey = '',
    this.linkedPreviousRequestId = '',
    this.intentDigest = '',
    this.orderState = 'none',
    this.paymentState = 'unconfirmed',
    this.reason = '',
    this.warning = '',
    this.approverContact = '',
    this.effects = 0,
  });

  final String attemptKey;
  final String requestId;
  final String action;
  final PaymentApprovalState outcome;
  final int budgetRevisionNo;
  final int policyEpoch;
  final String actorRole;
  final MoneyDto overrun;
  final MoneyDto reservedDelta;
  final String priorAttemptKey;
  final String linkedPreviousRequestId;
  final String intentDigest;
  final String orderState;
  final String paymentState;
  final String reason;
  final String warning;
  final String approverContact;
  final int effects;
}

/// Queue + history bundle loaded from backend/bridge.
final class ApprovalQueueSnapshotDto {
  const ApprovalQueueSnapshotDto({
    required this.orgId,
    required this.role,
    required this.policyEpoch,
    required this.requests,
    required this.history,
    this.activeBudgetRevisionNo = 1,
    this.approverContact = '',
  });

  final String orgId;
  final String role;
  final int policyEpoch;
  final int activeBudgetRevisionNo;
  final String approverContact;
  final List<PaymentRequestItemDto> requests;
  final List<ApprovalHistoryEntryDto> history;
}

/// Replacement proposal result mirroring B41 `cancel_and_replace` / B44 `replace`.
final class PaymentReplacementResultDto {
  const PaymentReplacementResultDto({
    required this.sourceRequestId,
    required this.newRequestId,
    required this.attemptKey,
    required this.priorAttemptKey,
    required this.releasedAmount,
    required this.newState,
    required this.replacementStatus,
    required this.newRevisionNo,
    this.reason = '',
    this.replayed = false,
  });

  final String sourceRequestId;
  final String newRequestId;
  final String attemptKey;
  final String priorAttemptKey;
  final MoneyDto releasedAmount;
  final PaymentApprovalState newState;
  final String replacementStatus;
  final int newRevisionNo;
  final String reason;
  final bool replayed;
}

/// Transport port implemented by FRB native bridge (B46a) or HTTP cloud client (B46b).
abstract interface class PaymentApprovalTransport {
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  });

  Future<PaymentApproveResultDto> approveRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  });

  Future<ApprovalHistoryEntryDto> rejectRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required String reason,
    required int policyEpoch,
    required String role,
  });

  Future<PaymentApproveResultDto> reReviewRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  });

  Future<PaymentReplacementResultDto> cancelAndReplace({
    required String orgId,
    required String sourceRequestId,
    required String newRequestId,
    required String attemptKey,
    required String priorAttemptKey,
    required int expectedRevision,
    required MoneyDto newAmount,
    required String newPayeeId,
    required String newPayeeAccount,
    required bool payeeVerified,
    required String reason,
    required int policyEpoch,
    required String role,
  });

  Future<ActionResultRecoveryDto> readActionResult({
    required String orgId,
    required String attemptKey,
    required int policyEpoch,
    required String role,
  });
}
