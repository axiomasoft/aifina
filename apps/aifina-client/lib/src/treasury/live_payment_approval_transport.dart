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
const String _kCalendarView = 'treasury.calendar';
const String _kLimitsView = 'treasury.bdds_limits';
const String _kBindingView = 'treasury.payment_request.binding';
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

List<PersonaJson> _unwrapList(Object? raw) {
  if (raw is List<Object?>) {
    return raw.whereType<PersonaJson>().toList(growable: false);
  }
  if (raw is PersonaJson && raw['data'] is List<Object?>) {
    return (raw['data']! as List<Object?>).whereType<PersonaJson>().toList(growable: false);
  }
  return const <PersonaJson>[];
}

MoneyDto _zeroMoney(String currency) =>
    MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currency});

({MoneyDto available, MoneyDto overrun}) _computeAvailableAndOverrun({
  required MoneyDto limit,
  required MoneyDto reserved,
  required MoneyDto amount,
}) {
  if (limit.currency != reserved.currency || limit.currency != amount.currency) {
    return (available: _zeroMoney(limit.currency), overrun: _zeroMoney(amount.currency));
  }
  final availMinor = BigInt.parse(limit.minorString) - BigInt.parse(reserved.minorString);
  final clampedAvail = availMinor > BigInt.zero ? availMinor : BigInt.zero;
  final overrunMinor = BigInt.parse(amount.minorString) - availMinor;
  final clampedOver = overrunMinor > BigInt.zero ? overrunMinor : BigInt.zero;
  return (
    available: MoneyDto.fromJson(<String, Object?>{
      'minor': clampedAvail.toString(),
      'currency': limit.currency,
    }),
    overrun: MoneyDto.fromJson(<String, Object?>{
      'minor': clampedOver.toString(),
      'currency': amount.currency,
    }),
  );
}

ApprovalQueueSnapshotDto _buildQueueSnapshot({
  required String orgId,
  required String role,
  required int policyEpoch,
  required List<PersonaJson> limits,
  required List<PersonaJson> calendarCells,
  required Map<String, PersonaJson> bindingsById,
}) {
  final primaryLimit = limits.isNotEmpty ? limits.first : const <String, Object?>{};
  final limitId = (primaryLimit['id'] ?? '').toString();
  final limitMoney = primaryLimit['limit'] is PersonaJson
      ? MoneyDto.fromJson(primaryLimit['limit']! as PersonaJson)
      : _zeroMoney('RUB');
  final reservedMoney = primaryLimit['reserved'] is PersonaJson
      ? MoneyDto.fromJson(primaryLimit['reserved']! as PersonaJson)
      : _zeroMoney(limitMoney.currency);
  final policy = BudgetLimitPolicy.parse(primaryLimit['policy']);
  final activeRev = (primaryLimit['activeRevisionNo'] as int?) ??
      (primaryLimit['revisionNo'] as int?) ??
      1;

  final requests = <PaymentRequestItemDto>[];
  for (final cell in calendarCells) {
    final dayIso = (cell['day'] ?? '').toString();
    final cellRequests = (cell['requests'] as List<Object?>?) ?? const <Object?>[];
    for (final rawReq in cellRequests) {
      if (rawReq is! PersonaJson) continue;
      final reqId = (rawReq['id'] ?? '').toString();
      if (reqId.isEmpty) continue;
      final amount = rawReq['amount'] is PersonaJson
          ? MoneyDto.fromJson(rawReq['amount']! as PersonaJson)
          : _zeroMoney(limitMoney.currency);
      final binding = bindingsById[reqId] ?? const <String, Object?>{};
      final delta = _computeAvailableAndOverrun(
        limit: limitMoney,
        reserved: reservedMoney,
        amount: amount,
      );
      requests.add(
        PaymentRequestItemDto(
          requestId: reqId,
          orgId: (cell['orgId'] ?? orgId).toString(),
          dayIso: dayIso,
          limitId: limitId,
          payeeId: (binding['payeeId'] ?? '').toString(),
          payeeName: (binding['payeeName'] ?? reqId).toString(),
          payeeAccount: (binding['bankAccount'] ?? '').toString(),
          payeeVerified: binding['becQuarantineHold'] != true,
          amount: amount,
          limitAmount: limitMoney,
          reservedBefore: reservedMoney,
          availableBefore: delta.available,
          overrunAmount: delta.overrun,
          policy: policy,
          budgetRevisionNo: activeRev,
          requestRevisionNo: (binding['revisionNo'] as int?) ?? 1,
          state: PaymentApprovalState.parse(binding['state'] ?? 'APPROVED_IN_CALENDAR'),
          initiatorId: (binding['initiatorId'] ?? '').toString(),
          orderState: (binding['orderState'] ?? 'none').toString(),
          paymentState: (binding['paymentState'] ?? 'unconfirmed').toString(),
        ),
      );
    }
  }
  return ApprovalQueueSnapshotDto(
    orgId: orgId,
    role: role,
    policyEpoch: policyEpoch,
    activeBudgetRevisionNo: activeRev,
    requests: List<PaymentRequestItemDto>.unmodifiable(requests),
    history: const <ApprovalHistoryEntryDto>[],
  );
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
    final limitsEnv = await _http.request('treasury/bdds-limits');
    final calendarEnv = await _http.request('treasury/calendar');
    return _buildQueueSnapshot(
      orgId: orgId,
      role: role,
      policyEpoch: expectedPolicyEpoch,
      limits: _unwrapList(limitsEnv),
      calendarCells: _unwrapList(calendarEnv),
      bindingsById: const <String, PersonaJson>{},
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
      body: <String, Object?>{
        'id': requestId,
        'resourceId': requestId,
        'amount': amount.toJson(),
        'bankAccount': payeeAccount,
        'budgetRevisionNo': expectedBudgetRevisionNo,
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
      body: <String, Object?>{
        'id': sourceRequestId,
        'newRequestId': newRequestId,
        'attemptKey': attemptKey,
        'newAmount': newAmount.toJson(),
        'newPayeeId': newPayeeId,
        'newPayeeAccount': newPayeeAccount,
        'becVerified': payeeVerified,
      },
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
    final limits = _unwrapList(await _native.readMetadata(_kLimitsView, const <String, Object?>{}));
    final cells = _unwrapList(await _native.readMetadata(_kCalendarView, const <String, Object?>{}));
    final bindings = <String, PersonaJson>{};
    for (final cell in cells) {
      for (final rawReq in (cell['requests'] as List<Object?>?) ?? const <Object?>[]) {
        if (rawReq is! PersonaJson) continue;
        final id = (rawReq['id'] ?? '').toString();
        if (id.isEmpty) continue;
        bindings[id] = await _native.readMetadata(_kBindingView, <String, Object?>{'id': id});
      }
    }
    return _buildQueueSnapshot(
      orgId: orgId,
      role: role,
      policyEpoch: expectedPolicyEpoch,
      limits: limits,
      calendarCells: cells,
      bindingsById: bindings,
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
      payload: <String, Object?>{
        'id': requestId,
        'resourceId': requestId,
        'amount': amount.toJson(),
        'bankAccount': payeeAccount,
        'budgetRevisionNo': expectedBudgetRevisionNo,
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
      payload: <String, Object?>{
        'id': sourceRequestId,
        'newRequestId': newRequestId,
        'attemptKey': attemptKey,
        'newAmount': newAmount.toJson(),
        'newPayeeId': newPayeeId,
        'newPayeeAccount': newPayeeAccount,
        'becVerified': payeeVerified,
      },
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
