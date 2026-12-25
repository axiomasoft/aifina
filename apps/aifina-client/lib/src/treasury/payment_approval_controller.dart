/// Thin client state controller & wire DTOs for treasury payment request approval,
/// escalation review, and replacement comparison (B48a: Z130, Z131, Z132, Z135, Z136).
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-treasury/src/bdds_guard.rs` (`LimitPolicy`, `Reservation`)
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/mod.rs` (`approve` response)
/// - `crates/aifina-treasury/src/escalation_decision.rs` (`HoldReason`, `EscalationOutcome`, `EscalationEvent`)
/// - `crates/aifina-treasury/src/payment_replacement.rs` (`ReplacementStatus`, `ReplacementLineage`)
/// - `crates/aifina-client-bridge/src/core/action_recovery.rs` (`core.action_result.read` envelope)
///
/// Keeps drafts, `activeAttemptKey`, `pendingUnknownOutcome`, and selected row outside
/// destructible widgets so resize, panel close, and narrow/wide switches never drop state.
/// Zero `double`/`num` for money (`MoneyDto` decimal strings only).
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';

final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kCanonicalMinorRe = RegExp(r'^[1-9][0-9]{0,17}$');

/// Budget overrun handling policy mirroring `aifina_treasury::bdds_guard::LimitPolicy`.
enum BudgetLimitPolicy {
  signal('SIGNAL', 'Signal — зарезервировать с предупреждением'),
  blockingEscalate('BLOCKING_ESCALATE', 'BlockingEscalate — остановить до решения финдиректора');

  const BudgetLimitPolicy(this.wire, this.label);
  final String wire;
  final String label;

  static BudgetLimitPolicy parse(Object? raw) => switch (raw?.toString().toUpperCase()) {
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

  static PaymentApprovalState parse(Object? raw) => switch (raw?.toString().toUpperCase()) {
    'APPROVED_IN_CALENDAR' => PaymentApprovalState.approvedInCalendar,
    'RE_REVIEW_APPROVED' => PaymentApprovalState.reReviewApproved,
    'ESCALATED_CFO' => PaymentApprovalState.escalatedCfo,
    'WAITING_CFO' => PaymentApprovalState.waitingCfo,
    'BEC_HOLD' => PaymentApprovalState.becHold,
    'HELD_BEC' => PaymentApprovalState.heldBec,
    'REJECTED_WITH_REASON' => PaymentApprovalState.rejectedWithReason,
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

  factory PaymentRequestItemDto.fromJson(PersonaJson json) {
    final limit = MoneyDto.fromJson(json['limitAmount'] as PersonaJson);
    final reserved = MoneyDto.fromJson(json['reservedBefore'] as PersonaJson);
    final available = MoneyDto.fromJson(json['availableBefore'] as PersonaJson);
    final overrun = MoneyDto.fromJson(json['overrunAmount'] as PersonaJson);
    final amount = MoneyDto.fromJson(json['amount'] as PersonaJson);
    return PaymentRequestItemDto(
      requestId: (json['requestId'] ?? '').toString(),
      orgId: (json['orgId'] ?? '').toString(),
      dayIso: (json['dayIso'] ?? '').toString(),
      limitId: (json['limitId'] ?? '').toString(),
      payeeId: (json['payeeId'] ?? '').toString(),
      payeeName: (json['payeeName'] ?? '').toString(),
      payeeAccount: (json['payeeAccount'] ?? '').toString(),
      payeeVerified: json['payeeVerified'] == true,
      amount: amount,
      limitAmount: limit,
      reservedBefore: reserved,
      availableBefore: available,
      overrunAmount: overrun,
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
  }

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
  bool get hasOverrun => !hasCurrencyMismatch && BigInt.parse(overrunAmount.minorString) > BigInt.zero;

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

/// Wire DTO matching `treasury.payment_request.approve` output from
/// `crates/aifina-treasury/src/adapters/sql/treasury_requests/mod.rs`.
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
    MoneyDto zero() => MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currencyFallback});
    MoneyDto parseOptMoney(Object? raw) =>
        raw is PersonaJson ? MoneyDto.fromJson(raw) : zero();

    final orderRaw = json['order'];
    final orderStr = orderRaw == null ? 'none' : orderRaw.toString();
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
      order: orderStr,
      payment: (json['payment'] ?? 'unconfirmed').toString(),
      reason: (json['reason'] ?? '').toString(),
      attemptKey: attemptKey,
      receiptId: receiptId,
      effects: effects,
      replayed: replayed,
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

/// Wire DTO matching `core.action_result.read` recovery envelope from
/// `crates/aifina-client-bridge/src/core/action_recovery.rs`.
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

  factory ActionResultRecoveryDto.fromJson(PersonaJson json) => ActionResultRecoveryDto(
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
    over: json['over'] is PersonaJson ? MoneyDto.fromJson(json['over'] as PersonaJson) : null,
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

/// Replacement proposal result mirroring `aifina_treasury::payment_replacement::ReplacementReceipt`.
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

/// Transport port implemented by FRB native bridge or HTTP cloud client.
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

String _safeProblemCode(Object error) {
  if (error is ProblemDetails && _kSafeCodeRe.hasMatch(error.code)) {
    return error.code;
  }
  return '';
}

bool _isAuthProblem(Object error) {
  if (error is! ProblemDetails) return false;
  return error.status == 401 ||
      error.status == 403 ||
      error.code.startsWith('aifina.auth.') ||
      error.code.startsWith('axioma.auth.');
}

bool _isNetworkFailure(Object error) {
  if (error is TimeoutException || error is IOException) return true;
  if (error is ProblemDetails) {
    if (_isAuthProblem(error)) return false;
    return error.retryable ||
        error.status == 0 ||
        error.status == 408 ||
        error.status == 429 ||
        error.status >= 500;
  }
  return false;
}

/// Persistent client state controller kept outside destructible Flutter widgets.
final class PaymentApprovalController extends ChangeNotifier {
  PaymentApprovalController({DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;
  int _contextEpoch = 0;

  String orgId = '';
  String role = '';
  int policyEpoch = 0;
  int activeBudgetRevisionNo = 1;
  bool allowConfirm = true;

  bool busy = false;
  bool protectedViewLocked = false;
  bool pendingUnknownOutcome = false;
  bool missingSelectedRequest = false;
  String missingRequestId = '';
  String activeAttemptKey = '';
  String lastConfirmedVersion = '';
  String approverContact = '';
  String errorCode = '';
  String errorMessage = '';
  String notice = '';
  double? lastRecoverySeconds;

  ApprovalPanelStage stage = ApprovalPanelStage.queue;
  String selectedRequestId = '';
  String returnFocusRequestId = '';
  int selectedHistoryIndex = -1;

  List<PaymentRequestItemDto> requests = const <PaymentRequestItemDto>[];
  List<ApprovalHistoryEntryDto> history = const <ApprovalHistoryEntryDto>[];
  PaymentApproveResultDto? lastApproveResult;
  ActionResultRecoveryDto? lastRecovery;
  PaymentReplacementResultDto? lastReplacement;

  // Drafts preserved strictly across resize, panel close, and narrow/wide navigation.
  String draftRejectionReason = '';
  String draftReplacementAmountMinor = '';
  String draftReplacementPayeeId = '';
  String draftReplacementPayeeAccount = '';
  String draftReplacementReason = '';
  bool draftReplacementPayeeVerified = false;

  DateTime? _unknownStartedAt;
  int _attemptSeq = 0;

  PaymentRequestItemDto? get selectedRequest {
    if (selectedRequestId.isEmpty) return null;
    for (final r in requests) {
      if (r.requestId == selectedRequestId) return r;
    }
    return null;
  }

  /// Bind organization, role, and rollback toggle. Clears sensitive state on org/role switch
  /// while keeping recovery `activeAttemptKey` if an outcome is still unknown.
  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    bool allowConfirm = true,
    bool notify = true,
  }) {
    final contextChanged = this.orgId != orgId || this.role != role;
    this.allowConfirm = allowConfirm;
    if (contextChanged) {
      _contextEpoch++;
      this.orgId = orgId;
      this.role = role;
      this.policyEpoch = policyEpoch;
      requests = const <PaymentRequestItemDto>[];
      history = const <ApprovalHistoryEntryDto>[];
      selectedRequestId = '';
      missingSelectedRequest = false;
      missingRequestId = '';
      protectedViewLocked = false;
      lastApproveResult = null;
      lastRecovery = null;
      lastReplacement = null;
      errorCode = '';
      errorMessage = '';
      notice = '';
      if (!pendingUnknownOutcome) {
        activeAttemptKey = '';
      }
      stage = ApprovalPanelStage.queue;
      if (notify) notifyListeners();
    } else if (this.policyEpoch != policyEpoch) {
      this.policyEpoch = policyEpoch;
      if (notify) notifyListeners();
    }
  }

  void clearOnRevocation({bool preserveAttemptKey = true}) {
    _contextEpoch++;
    requests = const <PaymentRequestItemDto>[];
    history = const <ApprovalHistoryEntryDto>[];
    selectedRequestId = '';
    lastApproveResult = null;
    lastReplacement = null;
    protectedViewLocked = true;
    busy = false;
    if (!preserveAttemptKey && !pendingUnknownOutcome) {
      activeAttemptKey = '';
    }
    notifyListeners();
  }

  void updateDraftRejectionReason(String value) {
    draftRejectionReason = value;
  }

  void updateDraftReplacement({
    String? amountMinor,
    String? payeeId,
    String? payeeAccount,
    String? reason,
    bool? payeeVerified,
  }) {
    if (amountMinor != null) draftReplacementAmountMinor = amountMinor;
    if (payeeId != null) draftReplacementPayeeId = payeeId;
    if (payeeAccount != null) draftReplacementPayeeAccount = payeeAccount;
    if (reason != null) draftReplacementReason = reason;
    if (payeeVerified != null) draftReplacementPayeeVerified = payeeVerified;
    notifyListeners();
  }

  void selectRequest(String requestId, {bool openDetail = true}) {
    selectedRequestId = requestId;
    returnFocusRequestId = requestId;
    missingSelectedRequest = false;
    missingRequestId = '';
    final req = selectedRequest;
    if (req != null && draftReplacementAmountMinor.isEmpty) {
      draftReplacementAmountMinor = req.amount.minorString;
      draftReplacementPayeeId = req.payeeId;
      draftReplacementPayeeAccount = req.payeeAccount;
      draftReplacementPayeeVerified = req.payeeVerified;
    }
    if (openDetail) {
      stage = ApprovalPanelStage.detail;
    }
    notifyListeners();
  }

  void openHistory() {
    stage = ApprovalPanelStage.history;
    notifyListeners();
  }

  void openReplacementCompare({String? fromHistoryRequestId}) {
    if (fromHistoryRequestId != null && fromHistoryRequestId.isNotEmpty) {
      final exists = requests.any((r) => r.requestId == fromHistoryRequestId);
      if (exists) {
        selectedRequestId = fromHistoryRequestId;
        returnFocusRequestId = fromHistoryRequestId;
        missingSelectedRequest = false;
        missingRequestId = '';
      } else {
        missingSelectedRequest = true;
        missingRequestId = fromHistoryRequestId;
      }
    }
    final req = selectedRequest;
    if (req != null) {
      if (draftReplacementAmountMinor.isEmpty) {
        draftReplacementAmountMinor = req.amount.minorString;
      }
      if (draftReplacementPayeeId.isEmpty) {
        draftReplacementPayeeId = req.payeeId;
      }
      if (draftReplacementPayeeAccount.isEmpty) {
        draftReplacementPayeeAccount = req.payeeAccount;
      }
    }
    stage = ApprovalPanelStage.replacementCompare;
    notifyListeners();
  }

  void backToQueue() {
    stage = requests.isEmpty ? ApprovalPanelStage.history : ApprovalPanelStage.queue;
    notifyListeners();
  }

  void backToDetail() {
    if (selectedRequest != null) {
      stage = ApprovalPanelStage.detail;
    } else {
      backToQueue();
    }
    notifyListeners();
  }

  void setCustomAttemptKey(String key) {
    if (!pendingUnknownOutcome) {
      activeAttemptKey = key.trim();
      notifyListeners();
    }
  }

  String _nextAttemptKey(String action) {
    _attemptSeq++;
    return 'att_${action}_${_contextEpoch}_$_attemptSeq';
  }

  Future<void> loadQueue(PaymentApprovalTransport transport) async {
    final epoch = _contextEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final snap = await transport.loadQueue(
        orgId: orgId,
        role: role,
        expectedPolicyEpoch: policyEpoch,
      );
      if (epoch != _contextEpoch) return;
      if (snap.orgId != orgId) {
        protectedViewLocked = true;
        errorCode = 'aifina.auth.org_mismatch';
        errorMessage = 'Получены данные другой организации. Просмотр закрыт.';
        busy = false;
        notifyListeners();
        return;
      }
      protectedViewLocked = false;
      policyEpoch = snap.policyEpoch;
      activeBudgetRevisionNo = snap.activeBudgetRevisionNo;
      approverContact = snap.approverContact;
      requests = List<PaymentRequestItemDto>.unmodifiable(snap.requests);
      history = List<ApprovalHistoryEntryDto>.unmodifiable(snap.history);
      if (selectedRequestId.isNotEmpty &&
          !requests.any((r) => r.requestId == selectedRequestId)) {
        // Never silently substitute a disappeared request with another row.
        missingSelectedRequest = true;
        missingRequestId = selectedRequestId;
        selectedRequestId = '';
      }
      if (requests.isEmpty && stage == ApprovalPanelStage.queue) {
        stage = ApprovalPanelStage.history;
        notice = 'Очередь пуста — открыта история решений.';
      }
      busy = false;
      notifyListeners();
    } catch (e) {
      if (epoch != _contextEpoch) return;
      _handleFailure(e, operation: 'загрузки очереди');
    }
  }

  Future<bool> approveSelected(
    PaymentApprovalTransport transport, {
    String? explicitAttemptKey,
    int? overrideBudgetRevisionNo,
  }) async {
    if (!allowConfirm) {
      errorCode = 'aifina.treasury.confirmation_disabled';
      errorMessage = 'Подтверждение временно скрыто. История и контакт согласующего доступны.';
      notifyListeners();
      return false;
    }
    if (pendingUnknownOutcome) {
      errorCode = 'aifina.treasury.unknown_outcome_locked';
      errorMessage = 'Результат прошлой попытки неизвестен. Сначала сверьте ключ $activeAttemptKey.';
      notifyListeners();
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      errorCode = 'aifina.treasury.request_missing';
      errorMessage = 'Заявка не выбрана или исчезла из очереди.';
      notifyListeners();
      return false;
    }
    if (req.hasCurrencyMismatch) {
      errorCode = 'aifina.treasury.budget_currency_mismatch';
      errorMessage = 'Валюта заявки не совпадает с валютой лимита. Запись заблокирована.';
      notifyListeners();
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : (activeAttemptKey.isNotEmpty ? activeAttemptKey : _nextAttemptKey('approve'));
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notice = '';
    notifyListeners();
    try {
      final res = await transport.approveRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        amount: req.amount,
        payeeAccount: req.payeeAccount,
        expectedBudgetRevisionNo: overrideBudgetRevisionNo ?? req.budgetRevisionNo,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastApproveResult = res;
      lastConfirmedVersion = 'v${res.budgetRevisionNo}';
      pendingUnknownOutcome = false;
      busy = false;
      notice = switch (res.status.disposition) {
        DecisionDisposition.accepted =>
          res.overBudget
              ? 'Зарезервировано с предупреждением (${res.warning}). Черновик поручения: ${res.order}. Списания нет.'
              : 'Зарезервировано в пределах лимита. Черновик поручения: ${res.order}. Списания нет.',
        DecisionDisposition.stopped =>
          res.status == PaymentApprovalState.becHold || res.status == PaymentApprovalState.heldBec
              ? 'Удержание BEC: подозрительные реквизиты. Резерв не изменён, поручение не создано.'
              : 'Остановлено: требуется решение (${res.nextApproverRole.isEmpty ? 'cfo' : res.nextApproverRole}). Резерв не изменён.',
        DecisionDisposition.rejected => 'Отклонено без резерва и поручений.',
        DecisionDisposition.pending => 'Ожидает решения.',
      };
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      if (_isNetworkFailure(e)) {
        pendingUnknownOutcome = true;
        _unknownStartedAt = _clock();
        busy = false;
        errorCode = _safeProblemCode(e).isNotEmpty
            ? _safeProblemCode(e)
            : 'aifina.network.unknown_outcome';
        errorMessage =
            'Связь оборвана. Результат по ключу $key неизвестен — повтор и отмена заблокированы до сверки.';
        notifyListeners();
        return false;
      }
      _handleFailure(e, operation: 'одобрения заявки');
      return false;
    }
  }

  Future<bool> rejectSelected(
    PaymentApprovalTransport transport, {
    String? explicitAttemptKey,
  }) async {
    if (pendingUnknownOutcome) {
      errorCode = 'aifina.treasury.unknown_outcome_locked';
      errorMessage = 'Сначала сверьте неизвестный результат по ключу $activeAttemptKey.';
      notifyListeners();
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      errorCode = 'aifina.treasury.request_missing';
      errorMessage = 'Заявка не выбрана.';
      notifyListeners();
      return false;
    }
    final reason = draftRejectionReason.trim();
    if (reason.isEmpty) {
      errorCode = 'aifina.validation.invalid_payload';
      errorMessage = 'Укажите причину отказа.';
      notifyListeners();
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('reject');
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final entry = await transport.rejectRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        reason: reason,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      history = List<ApprovalHistoryEntryDto>.unmodifiable(<ApprovalHistoryEntryDto>[
        entry,
        ...history,
      ]);
      lastConfirmedVersion = 'v${entry.budgetRevisionNo}';
      busy = false;
      notice = 'Заявка отклонена с причиной «$reason». Поручений и списаний нет.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'отклонения заявки');
      return false;
    }
  }

  Future<bool> reReviewSelected(
    PaymentApprovalTransport transport, {
    required int expectedBudgetRevisionNo,
    String? explicitAttemptKey,
  }) async {
    if (!allowConfirm) {
      errorCode = 'aifina.treasury.confirmation_disabled';
      errorMessage = 'Подтверждение временно скрыто.';
      notifyListeners();
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      errorCode = 'aifina.treasury.request_missing';
      errorMessage = 'Заявка не выбрана.';
      notifyListeners();
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('rereview');
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final res = await transport.reReviewRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        amount: req.amount,
        payeeAccount: req.payeeAccount,
        expectedBudgetRevisionNo: expectedBudgetRevisionNo,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastApproveResult = res;
      lastConfirmedVersion = 'v${res.budgetRevisionNo}';
      busy = false;
      notice =
          'Повторная проверка на версии v${res.budgetRevisionNo}: ${res.status.label}. Поручение: ${res.order}, списание: ${res.payment}.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'повторной проверки');
      return false;
    }
  }

  Future<bool> submitReplacement(
    PaymentApprovalTransport transport, {
    required String newRequestId,
    String? explicitAttemptKey,
  }) async {
    if (pendingUnknownOutcome) {
      errorCode = 'aifina.treasury.unknown_outcome_locked';
      errorMessage = 'Отмена и замена заблокированы до сверки ключа $activeAttemptKey.';
      notifyListeners();
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      errorCode = 'aifina.treasury.request_missing';
      errorMessage = 'Исходная заявка не выбрана.';
      notifyListeners();
      return false;
    }
    final minorStr = draftReplacementAmountMinor.trim();
    if (!_kCanonicalMinorRe.hasMatch(minorStr)) {
      errorCode = 'aifina.validation.money_scale_invalid';
      errorMessage = 'Сумма замены должна быть положительным целым в младших единицах (без дроби).';
      notifyListeners();
      return false;
    }
    final reason = draftReplacementReason.trim();
    if (reason.isEmpty) {
      errorCode = 'aifina.validation.invalid_payload';
      errorMessage = 'Укажите основание для замены.';
      notifyListeners();
      return false;
    }
    final newAmount = MoneyDto.fromJson(<String, Object?>{
      'minor': minorStr,
      'currency': req.amount.currency,
    });
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('replace');
    final priorKey = req.lastAttemptKey.isNotEmpty ? req.lastAttemptKey : activeAttemptKey;
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final result = await transport.cancelAndReplace(
        orgId: orgId,
        sourceRequestId: req.requestId,
        newRequestId: newRequestId,
        attemptKey: key,
        priorAttemptKey: priorKey,
        expectedRevision: req.requestRevisionNo,
        newAmount: newAmount,
        newPayeeId: draftReplacementPayeeId.trim().isEmpty
            ? req.payeeId
            : draftReplacementPayeeId.trim(),
        newPayeeAccount: draftReplacementPayeeAccount.trim().isEmpty
            ? req.payeeAccount
            : draftReplacementPayeeAccount.trim(),
        payeeVerified: draftReplacementPayeeVerified,
        reason: reason,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastReplacement = result;
      lastConfirmedVersion = 'v${result.newRevisionNo}';
      busy = false;
      notice = result.newState == PaymentApprovalState.becHold
          ? 'Старая заявка отменена (резерв освобождён: ${result.releasedAmount.formatDisplay()}). Замена на удержании BEC.'
          : 'Старая заявка отменена (резерв освобождён: ${result.releasedAmount.formatDisplay()}). Новая заявка ${result.newRequestId} требует нового решения.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'замены заявки');
      return false;
    }
  }

  Future<bool> recoverByAttemptKey(PaymentApprovalTransport transport) async {
    final key = activeAttemptKey.trim();
    if (key.isEmpty) {
      errorCode = 'aifina.validation.invalid_payload';
      errorMessage = 'Нет ключа попытки для сверки.';
      notifyListeners();
      return false;
    }
    final epoch = _contextEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final rec = await transport.readActionResult(
        orgId: orgId,
        attemptKey: key,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastRecovery = rec;
      pendingUnknownOutcome = false;
      lastConfirmedVersion = rec.sourceRevision;
      if (_unknownStartedAt != null) {
        final elapsedMs = _clock().difference(_unknownStartedAt!).inMicroseconds;
        lastRecoverySeconds = elapsedMs / 1000000.0;
        _unknownStartedAt = null;
      }
      busy = false;
      notice =
          'Сверка по ключу ${rec.attemptKey}: result=${rec.result}, поручение=${rec.orderState}, списание=${rec.paymentState}, эффектов=${rec.effects}.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'сверки результата по ключу');
      return false;
    }
  }

  void _handleFailure(Object error, {required String operation}) {
    busy = false;
    final code = _safeProblemCode(error);
    errorCode = code.isNotEmpty ? code : 'aifina.client.request_failed';
    if (_isAuthProblem(error)) {
      if (code == 'aifina.auth.sod_conflict') {
        errorMessage =
            'Самоодобрение запрещено ($code): решение должен принять другой сотрудник.';
      } else {
        protectedViewLocked = true;
        requests = const <PaymentRequestItemDto>[];
        history = const <ApprovalHistoryEntryDto>[];
        errorMessage =
            'Нет прав для $operation ($errorCode). Сведения скрыты; запросите допуск или смените роль вручную.';
      }
    } else if (error is ProblemDetails && error.detail.trim().isNotEmpty) {
      errorMessage = '${error.detail} ($errorCode)';
    } else {
      errorMessage = 'Ошибка $operation ($errorCode).';
    }
    notifyListeners();
  }
}
