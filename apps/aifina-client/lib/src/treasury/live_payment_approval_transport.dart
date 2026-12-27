/// Live implementations of [PaymentApprovalTransport] backed by:
/// - `HttpPersonaTransport` / `HttpWsTransport` (`aifina-api`, B46b)
/// - `NativePersonaTransport` / `FrbNativeTransport` (`aifina-client-bridge`, B46a SQLite3mc)
///
/// Mirrors exact wire fields in:
/// - `crates/aifina-api/src/routes/treasury.rs`
/// - `crates/aifina-api/src/routes/action_results.rs`
/// - `crates/aifina-treasury/src/adapters/sql/treasury_requests/{mod,escalation,projection}.rs`
/// - `crates/aifina-client-bridge/src/core/action_recovery.rs`
///
/// Zero `double`/`num` for money (`MoneyDto` + `BigInt` minor arithmetic only).
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'payment_approval_models.dart';

const String _kApproveCmd = 'treasury.payment_request.approve';
const String _kRejectEscCmd = 'treasury.payment_request.reject_escalation';
const String _kReReviewCmd = 'treasury.payment_request.re_review';
const String _kCancelReplaceCmd = 'treasury.payment_request.cancel_and_replace';
const String _kApprovalQueueView = 'treasury.approval_queue';
const String _kActionResultView = 'core.action_result.read';

/// Resolves a live [PaymentApprovalTransport] for the shell's active [PersonaTransport],
/// returning `null` only for test fakes that implement neither HTTP nor FRB native transport.
PaymentApprovalTransport? tryCreateLivePaymentApprovalTransport(PersonaTransport api) =>
    switch (api) {
      final HttpPersonaTransport http => HttpPaymentApprovalTransport(http),
      final NativePersonaTransport native => NativePaymentApprovalTransport(native),
      _ => null,
    };

({PersonaJson data, PersonaJson meta}) _unwrapEnvelope(PersonaJson raw) {
  final data = raw['data'];
  final meta = raw['meta'];
  return (
    data: data is PersonaJson ? data : raw,
    meta: meta is PersonaJson ? meta : const <String, Object?>{},
  );
}

MoneyDto _zeroMoney(String currency) =>
    MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currency});

ApprovalHistoryEntryDto _parseHistoryEntry(PersonaJson json) => ApprovalHistoryEntryDto(
  attemptKey: (json['attemptKey'] ?? '').toString(),
  requestId: (json['requestId'] ?? '').toString(),
  action: (json['action'] ?? '').toString(),
  outcome: PaymentApprovalState.parse(json['outcome']),
  budgetRevisionNo: (json['budgetRevisionNo'] as int?) ?? 0,
  policyEpoch: (json['policyEpoch'] as int?) ?? 0,
  actorRole: (json['actorRole'] ?? '').toString(),
  overrun: json['overrun'] is PersonaJson
      ? MoneyDto.fromJson(json['overrun']! as PersonaJson)
      : _zeroMoney('RUB'),
  reservedDelta: json['reservedDelta'] is PersonaJson
      ? MoneyDto.fromJson(json['reservedDelta']! as PersonaJson)
      : _zeroMoney('RUB'),
  priorAttemptKey: (json['priorAttemptKey'] ?? '').toString(),
  linkedPreviousRequestId: (json['linkedPreviousRequestId'] ?? '').toString(),
  intentDigest: (json['intentDigest'] ?? '').toString(),
  orderState: (json['orderState'] ?? 'none').toString(),
  paymentState: (json['paymentState'] ?? 'unconfirmed').toString(),
  reason: (json['reason'] ?? '').toString(),
  warning: (json['warning'] ?? '').toString(),
);

ApprovalQueueSnapshotDto _parseApprovalQueueSnapshot({
  required PersonaJson raw,
  required String fallbackOrgId,
  required String role,
  required int fallbackPolicyEpoch,
}) {
  final env = _unwrapEnvelope(raw);
  final data = env.data;
  final rawRequests = (data['requests'] as List<Object?>?) ?? const <Object?>[];
  final rawHistory = (data['history'] as List<Object?>?) ?? const <Object?>[];
  final metaEpoch = env.meta['policyEpoch'] as int?;
  return ApprovalQueueSnapshotDto(
    orgId: (data['orgId'] ?? fallbackOrgId).toString(),
    role: role,
    policyEpoch: (data['policyEpoch'] as int?) ?? metaEpoch ?? fallbackPolicyEpoch,
    activeBudgetRevisionNo: (data['activeBudgetRevisionNo'] as int?) ?? 0,
    requests: List<PaymentRequestItemDto>.unmodifiable(
      rawRequests.whereType<PersonaJson>().map(PaymentRequestItemDto.fromJson),
    ),
    history: List<ApprovalHistoryEntryDto>.unmodifiable(
      rawHistory.whereType<PersonaJson>().map(_parseHistoryEntry),
    ),
  );
}

PersonaJson _buildApproveBody({
  required String requestId,
  required MoneyDto amount,
  required String payeeAccount,
  required int expectedBudgetRevisionNo,
}) {
  final trimmedAccount = payeeAccount.trim();
  return <String, Object?>{
    'id': requestId,
    'resourceId': requestId,
    'amount': amount.toJson(),
    if (trimmedAccount.isNotEmpty) 'bankAccount': trimmedAccount,
    if (expectedBudgetRevisionNo > 0) 'budgetRevisionNo': expectedBudgetRevisionNo,
  };
}

PersonaJson _buildCancelReplaceBody({
  required String sourceRequestId,
  required String newRequestId,
  required String attemptKey,
  required MoneyDto newAmount,
  required String newPayeeId,
  required String newPayeeAccount,
  required bool payeeVerified,
}) {
  final trimmedPayeeId = newPayeeId.trim();
  return <String, Object?>{
    'id': sourceRequestId,
    'newRequestId': newRequestId,
    'attemptKey': attemptKey,
    'newAmount': newAmount.toJson(),
    if (trimmedPayeeId.isNotEmpty) 'newPayeeId': trimmedPayeeId,
    'newPayeeAccount': newPayeeAccount.trim(),
    'becVerified': payeeVerified,
  };
}

ApprovalHistoryEntryDto _parseRejectEntry({
  required PersonaJson data,
  required String requestId,
  required String attemptKey,
  required String reason,
  required int policyEpoch,
  required String role,
}) {
  final reservedAfter = data['reservedAfter'] is PersonaJson
      ? MoneyDto.fromJson(data['reservedAfter']! as PersonaJson)
      : _zeroMoney('RUB');
  final reservedDelta = data['reservedDelta'] is PersonaJson
      ? MoneyDto.fromJson(data['reservedDelta']! as PersonaJson)
      : _zeroMoney(reservedAfter.currency);
  return ApprovalHistoryEntryDto(
    attemptKey: attemptKey,
    requestId: (data['aggregateId'] ?? requestId).toString(),
    action: _kRejectEscCmd,
    outcome: PaymentApprovalState.rejectedWithReason,
    budgetRevisionNo: (data['budgetRevisionNo'] as int?) ?? 1,
    policyEpoch: policyEpoch,
    actorRole: role,
    overrun: _zeroMoney(reservedAfter.currency),
    reservedDelta: reservedDelta,
    intentDigest: (data['intentDigest'] ?? '').toString(),
    orderState: data['order'] == null ? 'none' : data['order'].toString(),
    paymentState: (data['payment'] ?? 'unconfirmed').toString(),
    reason: (data['reason'] ?? reason).toString(),
  );
}

PaymentReplacementResultDto _parseReplacementResult({
  required PersonaJson data,
  required String sourceRequestId,
  required String newRequestId,
  required String attemptKey,
  required String priorAttemptKey,
  required String reason,
  required String fallbackCurrency,
}) {
  final released = data['releasedAmount'] is PersonaJson
      ? MoneyDto.fromJson(data['releasedAmount']! as PersonaJson)
      : _zeroMoney(fallbackCurrency);
  final newState = PaymentApprovalState.parse(data['newStatus'] ?? data['newState']);
  return PaymentReplacementResultDto(
    sourceRequestId: (data['aggregateId'] ?? sourceRequestId).toString(),
    newRequestId: (data['newRequestId'] ?? newRequestId).toString(),
    attemptKey: attemptKey,
    priorAttemptKey: priorAttemptKey,
    releasedAmount: released,
    newState: newState,
    replacementStatus: (data['status'] ?? 'CANCELLED').toString(),
    newRevisionNo: (data['newRevisionNo'] as int?) ?? 1,
    reason: reason,
    replayed: data['replayed'] == true,
  );
}

/// Live cloud/on-prem [PaymentApprovalTransport] calling `aifina-api` (B46b).
final class HttpPaymentApprovalTransport implements PaymentApprovalTransport {
  const HttpPaymentApprovalTransport(this._http);

  final HttpPersonaTransport _http;

  @override
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  }) async {
    final raw = await _http.request('treasury/approval-queue');
    return _parseApprovalQueueSnapshot(
      raw: raw,
      fallbackOrgId: orgId,
      role: role,
      fallbackPolicyEpoch: expectedPolicyEpoch,
    );
  }

  @override
  Future<PaymentApproveResultDto> approveRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  }) async {
    final raw = await _http.request(
      'treasury/requests/${Uri.encodeComponent(requestId)}/approve',
      body: _buildApproveBody(
        requestId: requestId,
        amount: amount,
        payeeAccount: payeeAccount,
        expectedBudgetRevisionNo: expectedBudgetRevisionNo,
      ),
      key: attemptKey,
    );
    final env = _unwrapEnvelope(raw);
    return PaymentApproveResultDto.fromJson(
      env.data,
      attemptKey: attemptKey,
      receiptId: (env.meta['cmdReceiptId'] ?? '').toString(),
      replayed: env.meta['idempotencyReplayed'] == true,
    );
  }

  @override
  Future<ApprovalHistoryEntryDto> rejectRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required String reason,
    required int policyEpoch,
    required String role,
  }) async {
    final raw = await _http.request(
      'metadata/commands/$_kRejectEscCmd',
      body: <String, Object?>{
        'id': requestId,
        'attemptKey': attemptKey,
        'reason': reason,
      },
      key: attemptKey,
    );
    return _parseRejectEntry(
      data: _unwrapEnvelope(raw).data,
      requestId: requestId,
      attemptKey: attemptKey,
      reason: reason,
      policyEpoch: policyEpoch,
      role: role,
    );
  }

  @override
  Future<PaymentApproveResultDto> reReviewRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  }) async {
    final raw = await _http.request(
      'metadata/commands/$_kReReviewCmd',
      body: <String, Object?>{
        'id': requestId,
        'attemptKey': attemptKey,
        'budgetRevisionNo': expectedBudgetRevisionNo,
        'amount': amount.toJson(),
        'payeeAccount': payeeAccount,
      },
      key: attemptKey,
    );
    final env = _unwrapEnvelope(raw);
    return PaymentApproveResultDto.fromJson(
      env.data,
      attemptKey: attemptKey,
      receiptId: (env.meta['cmdReceiptId'] ?? '').toString(),
      replayed: env.meta['idempotencyReplayed'] == true,
    );
  }

  @override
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
  }) async {
    final raw = await _http.request(
      'metadata/commands/$_kCancelReplaceCmd',
      body: _buildCancelReplaceBody(
        sourceRequestId: sourceRequestId,
        newRequestId: newRequestId,
        attemptKey: attemptKey,
        newAmount: newAmount,
        newPayeeId: newPayeeId,
        newPayeeAccount: newPayeeAccount,
        payeeVerified: payeeVerified,
      ),
      key: attemptKey,
    );
    return _parseReplacementResult(
      data: _unwrapEnvelope(raw).data,
      sourceRequestId: sourceRequestId,
      newRequestId: newRequestId,
      attemptKey: attemptKey,
      priorAttemptKey: priorAttemptKey,
      reason: reason,
      fallbackCurrency: newAmount.currency,
    );
  }

  @override
  Future<ActionResultRecoveryDto> readActionResult({
    required String orgId,
    required String attemptKey,
    required int policyEpoch,
    required String role,
  }) async {
    final raw = await _http.request(
      'actions/${Uri.encodeComponent(attemptKey)}/result'
      '?expectedPolicyEpoch=$policyEpoch',
    );
    return ActionResultRecoveryDto.fromJson(raw);
  }
}

/// Live offline desktop/mobile [PaymentApprovalTransport] calling `aifina-client-bridge` (B46a).
final class NativePaymentApprovalTransport implements PaymentApprovalTransport {
  const NativePaymentApprovalTransport(this._native);

  final NativePersonaTransport _native;

  Future<CommandReceipt> _dispatch({
    required String orgId,
    required String attemptKey,
    required String commandType,
    required PersonaJson payload,
  }) => _native.host.dispatchCommand(
    CommandEnvelope(
      cmdId: attemptKey,
      orgId: orgId,
      idempotencyKey: attemptKey,
      commandType: commandType,
      payloadJcs: jsonEncode(payload),
    ),
  );

  @override
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  }) async {
    final raw = await _native.readMetadata(_kApprovalQueueView, const <String, Object?>{});
    return _parseApprovalQueueSnapshot(
      raw: raw,
      fallbackOrgId: orgId,
      role: role,
      fallbackPolicyEpoch: expectedPolicyEpoch,
    );
  }

  @override
  Future<PaymentApproveResultDto> approveRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  }) async {
    final ack = await _dispatch(
      orgId: orgId,
      attemptKey: attemptKey,
      commandType: _kApproveCmd,
      payload: _buildApproveBody(
        requestId: requestId,
        amount: amount,
        payeeAccount: payeeAccount,
        expectedBudgetRevisionNo: expectedBudgetRevisionNo,
      ),
    );
    final rec = await readActionResult(
      orgId: orgId,
      attemptKey: attemptKey,
      policyEpoch: policyEpoch,
      role: role,
    );
    return PaymentApproveResultDto(
      aggregateId: ack.aggregateId.isNotEmpty ? ack.aggregateId : requestId,
      status: switch (rec.result) {
        'waiting_cfo' => PaymentApprovalState.escalatedCfo,
        'rejected_no_effect' => PaymentApprovalState.becHold,
        _ => PaymentApprovalState.approvedInCalendar,
      },
      previousStatus: 'DRAFT',
      budgetRevisionNo: expectedBudgetRevisionNo,
      overBudget: rec.over != null && BigInt.parse(rec.over!.minorString) > BigInt.zero,
      availableBefore: rec.availableBefore ?? _zeroMoney(amount.currency),
      overAmount: rec.over ?? _zeroMoney(amount.currency),
      reservedBefore: _zeroMoney(amount.currency),
      reservedAfter: rec.reservedAfter ?? _zeroMoney(amount.currency),
      warning: rec.warning,
      order: rec.orderState,
      payment: rec.paymentState,
      attemptKey: attemptKey,
      receiptId: ack.cmdReceiptId,
      effects: rec.effects,
      replayed: ack.idempotencyReplayed,
    );
  }

  @override
  Future<ApprovalHistoryEntryDto> rejectRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required String reason,
    required int policyEpoch,
    required String role,
  }) async {
    await _dispatch(
      orgId: orgId,
      attemptKey: attemptKey,
      commandType: _kRejectEscCmd,
      payload: <String, Object?>{
        'id': requestId,
        'attemptKey': attemptKey,
        'reason': reason,
      },
    );
    final rec = await readActionResult(
      orgId: orgId,
      attemptKey: attemptKey,
      policyEpoch: policyEpoch,
      role: role,
    );
    return ApprovalHistoryEntryDto(
      attemptKey: attemptKey,
      requestId: requestId,
      action: _kRejectEscCmd,
      outcome: PaymentApprovalState.rejectedWithReason,
      budgetRevisionNo: 1,
      policyEpoch: policyEpoch,
      actorRole: role,
      overrun: _zeroMoney('RUB'),
      reservedDelta: _zeroMoney('RUB'),
      intentDigest: rec.intentDigest,
      orderState: rec.orderState,
      paymentState: rec.paymentState,
      reason: rec.reason.isNotEmpty ? rec.reason : reason,
      effects: rec.effects,
    );
  }

  @override
  Future<PaymentApproveResultDto> reReviewRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required MoneyDto amount,
    required String payeeAccount,
    required int expectedBudgetRevisionNo,
    required int policyEpoch,
    required String role,
  }) async {
    final ack = await _dispatch(
      orgId: orgId,
      attemptKey: attemptKey,
      commandType: _kReReviewCmd,
      payload: <String, Object?>{
        'id': requestId,
        'attemptKey': attemptKey,
        'budgetRevisionNo': expectedBudgetRevisionNo,
        'amount': amount.toJson(),
        'payeeAccount': payeeAccount,
      },
    );
    final rec = await readActionResult(
      orgId: orgId,
      attemptKey: attemptKey,
      policyEpoch: policyEpoch,
      role: role,
    );
    return PaymentApproveResultDto(
      aggregateId: ack.aggregateId.isNotEmpty ? ack.aggregateId : requestId,
      status: rec.result == 'reserved'
          ? PaymentApprovalState.reReviewApproved
          : PaymentApprovalState.escalatedCfo,
      previousStatus: 'ESCALATED_CFO',
      budgetRevisionNo: expectedBudgetRevisionNo,
      overBudget: rec.over != null && BigInt.parse(rec.over!.minorString) > BigInt.zero,
      availableBefore: rec.availableBefore ?? _zeroMoney(amount.currency),
      overAmount: rec.over ?? _zeroMoney(amount.currency),
      reservedBefore: _zeroMoney(amount.currency),
      reservedAfter: rec.reservedAfter ?? _zeroMoney(amount.currency),
      order: rec.orderState,
      payment: rec.paymentState,
      attemptKey: attemptKey,
      receiptId: ack.cmdReceiptId,
      effects: rec.effects,
      replayed: ack.idempotencyReplayed,
    );
  }

  @override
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
  }) async {
    await _dispatch(
      orgId: orgId,
      attemptKey: attemptKey,
      commandType: _kCancelReplaceCmd,
      payload: _buildCancelReplaceBody(
        sourceRequestId: sourceRequestId,
        newRequestId: newRequestId,
        attemptKey: attemptKey,
        newAmount: newAmount,
        newPayeeId: newPayeeId,
        newPayeeAccount: newPayeeAccount,
        payeeVerified: payeeVerified,
      ),
    );
    final raw = await _native.readMetadata(_kActionResultView, <String, Object?>{
      'attemptKey': attemptKey,
      'expectedPolicyEpoch': policyEpoch,
    });
    return _parseReplacementResult(
      data: raw,
      sourceRequestId: sourceRequestId,
      newRequestId: newRequestId,
      attemptKey: attemptKey,
      priorAttemptKey: priorAttemptKey,
      reason: reason,
      fallbackCurrency: newAmount.currency,
    );
  }

  @override
  Future<ActionResultRecoveryDto> readActionResult({
    required String orgId,
    required String attemptKey,
    required int policyEpoch,
    required String role,
  }) async {
    final raw = await _native.readMetadata(_kActionResultView, <String, Object?>{
      'attemptKey': attemptKey,
      'expectedPolicyEpoch': policyEpoch,
    });
    return ActionResultRecoveryDto.fromJson(raw);
  }
}
