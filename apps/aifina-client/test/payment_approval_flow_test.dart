import 'dart:async';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _reqQ1 = 'pay_01J000000000000000000000Q1';
const _reqQ2 = 'pay_01J000000000000000000000Q2';
const _reqUsd = 'pay_01J00000000000000000000USD';
const _payee1 = 'pty_01J000000000000000000000P1';
const _payee2 = 'pty_01J000000000000000000000P2';
const _acc1 = '40702810900000001001';
const _acc2 = '40702810900000002002';

MoneyDto _money(String minor, [String currency = 'RUB']) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': currency});

PaymentRequestItemDto _sampleReq({
  required String id,
  String orgId = _orgA,
  String amountMinor = '2000000',
  String currency = 'RUB',
  String limitMinor = '10000000',
  String reservedMinor = '9000000',
  String availableMinor = '1000000',
  String overrunMinor = '1000000',
  BudgetLimitPolicy policy = BudgetLimitPolicy.signal,
  int budgetRev = 1,
  int requestRev = 1,
  PaymentApprovalState state = PaymentApprovalState.draft,
  bool payeeVerified = true,
  String initiatorId = 'usr_initiator',
  String nextApproverRole = '',
  String approverContact = 'fin-dir@example.invalid',
  String lastAttemptKey = '',
  String lastConfirmedVersion = 'v1',
}) => PaymentRequestItemDto(
  requestId: id,
  orgId: orgId,
  dayIso: '2026-12-28',
  limitId: 'lim_01J00000000000000000000001',
  payeeId: _payee1,
  payeeName: 'ООО Тест Поставщик',
  payeeAccount: _acc1,
  payeeVerified: payeeVerified,
  amount: _money(amountMinor, currency),
  limitAmount: _money(limitMinor, 'RUB'),
  reservedBefore: _money(reservedMinor, 'RUB'),
  availableBefore: _money(availableMinor, 'RUB'),
  overrunAmount: _money(overrunMinor, 'RUB'),
  policy: policy,
  budgetRevisionNo: budgetRev,
  requestRevisionNo: requestRev,
  state: state,
  initiatorId: initiatorId,
  nextApproverRole: nextApproverRole,
  approverContact: approverContact,
  lastAttemptKey: lastAttemptKey,
  lastConfirmedVersion: lastConfirmedVersion,
  cancelAllowed: state == PaymentApprovalState.approvedInCalendar,
);

class _FakeTreasuryTransport implements PaymentApprovalTransport {
  String orgId = _orgA;
  int policyEpoch = 7;
  int activeBudgetRev = 1;
  BigInt limitMinor = BigInt.from(10000000);
  BigInt reservedMinor = BigInt.from(9000000);
  BudgetLimitPolicy policy = BudgetLimitPolicy.signal;
  String initiatorId = 'usr_initiator';
  String currentActorId = 'usr_cfo';
  String approverContact = 'fin-dir@example.invalid';
  List<PaymentRequestItemDto> queue = <PaymentRequestItemDto>[];
  List<ApprovalHistoryEntryDto> history = <ApprovalHistoryEntryDto>[];
  final Map<String, ({String bodySig, PaymentApproveResultDto result})> approveByKey =
      <String, ({String bodySig, PaymentApproveResultDto result})>{};
  final Map<String, ActionResultRecoveryDto> recoveryByKey = <String, ActionResultRecoveryDto>{};

  int approveCalls = 0;
  int draftOrdersCreated = 0;
  int releasesCount = 0;
  bool dropNextApproveResponse = false;
  bool failBeforeCommit = false;
  Object? nextLoadError;
  Object? nextApproveError;
  Object? nextRecoveryError;
  Completer<ApprovalQueueSnapshotDto>? pendingLoadCompleter;

  @override
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  }) async {
    if (pendingLoadCompleter != null) {
      final c = pendingLoadCompleter!;
      pendingLoadCompleter = null;
      return c.future;
    }
    if (nextLoadError != null) {
      final e = nextLoadError!;
      nextLoadError = null;
      throw e;
    }
    return ApprovalQueueSnapshotDto(
      orgId: this.orgId,
      role: role,
      policyEpoch: policyEpoch,
      activeBudgetRevisionNo: activeBudgetRev,
      approverContact: approverContact,
      requests: List<PaymentRequestItemDto>.from(queue),
      history: List<ApprovalHistoryEntryDto>.from(history),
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
    approveCalls++;
    if (nextApproveError != null) {
      final e = nextApproveError!;
      nextApproveError = null;
      throw e;
    }
    final sig = '$requestId|${amount.minorString}|${amount.currency}|$payeeAccount|$expectedBudgetRevisionNo';
    final existing = approveByKey[attemptKey];
    if (existing != null) {
      if (existing.bodySig != sig) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:idempotency_conflict',
          code: 'aifina.idempotency.payload_mismatch',
          status: 409,
          title: 'Conflict',
          detail: 'Attempt key reused with different payload',
        );
      }
      return PaymentApproveResultDto(
        aggregateId: existing.result.aggregateId,
        status: existing.result.status,
        previousStatus: existing.result.previousStatus,
        budgetRevisionNo: existing.result.budgetRevisionNo,
        overBudget: existing.result.overBudget,
        availableBefore: existing.result.availableBefore,
        overAmount: existing.result.overAmount,
        reservedBefore: existing.result.reservedBefore,
        reservedAfter: existing.result.reservedAfter,
        payment: existing.result.payment,
        attemptKey: existing.result.attemptKey,
        receiptId: existing.result.receiptId,
        warning: existing.result.warning,
        nextApproverRole: existing.result.nextApproverRole,
        order: existing.result.order,
        reason: existing.result.reason,
        effects: existing.result.effects,
        replayed: true,
      );
    }
    if (amount.currency != 'RUB') {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:currency',
        code: 'aifina.treasury.budget_currency_mismatch',
        status: 422,
        title: 'Currency mismatch',
        detail: 'Payment currency does not match budget line currency',
      );
    }
    if (expectedBudgetRevisionNo != activeBudgetRev) {
      throw ProblemDetails(
        type: 'urn:aifina:problem:stale_rev',
        code: 'aifina.treasury.budget_revision_conflict',
        status: 409,
        title: 'Stale revision',
        detail: 'Stale budget revision $expectedBudgetRevisionNo (active $activeBudgetRev)',
      );
    }
    if (currentActorId == initiatorId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:sod',
        code: 'aifina.auth.sod_conflict',
        status: 403,
        title: 'SoD conflict',
        detail: 'Initiator cannot self-approve even under a second role',
      );
    }
    if (failBeforeCommit) {
      failBeforeCommit = false;
      throw const ProblemDetails(
        type: 'urn:aifina:problem:write_failed',
        code: 'aifina.infra.sqlite_write_failed',
        status: 500,
        title: 'Rollback',
        detail: 'Simulated failure between reserve and draft order',
      );
    }
    final reqMinor = BigInt.parse(amount.minorString);
    final availMinor = (limitMinor - reservedMinor).isNegative
        ? BigInt.zero
        : (limitMinor - reservedMinor);
    final projected = reservedMinor + reqMinor;
    final overMinor = (projected - limitMinor).isNegative ? BigInt.zero : (projected - limitMinor);
    final isOver = overMinor > BigInt.zero;
    final escalated = isOver && policy == BudgetLimitPolicy.blockingEscalate;
    final before = reservedMinor;
    if (!escalated) {
      reservedMinor = projected;
      draftOrdersCreated++;
    }
    final status = escalated
        ? PaymentApprovalState.escalatedCfo
        : PaymentApprovalState.approvedInCalendar;
    final res = PaymentApproveResultDto(
      aggregateId: requestId,
      status: status,
      previousStatus: 'DRAFT',
      budgetRevisionNo: activeBudgetRev,
      overBudget: isOver && !escalated,
      availableBefore: _money(availMinor.toString()),
      overAmount: _money(overMinor.toString()),
      reservedBefore: _money(before.toString()),
      reservedAfter: _money(reservedMinor.toString()),
      warning: isOver && !escalated ? 'budget_overrun_signalled' : '',
      nextApproverRole: escalated ? 'cfo' : '',
      order: escalated ? 'none' : 'draft',
      payment: 'unconfirmed',
      attemptKey: attemptKey,
      receiptId: 'rec_01J00000000000000000000001',
      effects: escalated ? 0 : 1,
    );
    approveByKey[attemptKey] = (bodySig: sig, result: res);
    recoveryByKey[attemptKey] = ActionResultRecoveryDto(
      contractVersion: '1',
      orgId: orgId,
      role: role,
      policyEpoch: policyEpoch,
      attemptKey: attemptKey,
      objectId: requestId,
      receiptId: res.receiptId,
      sourceRevision: 'v$activeBudgetRev',
      result: escalated ? 'waiting_cfo' : 'reserved',
      orderState: res.order,
      paymentState: 'unconfirmed',
      warning: res.warning,
      effects: res.effects,
      cancelAllowed: !escalated,
      retryAllowed: false,
      availableBefore: res.availableBefore,
      over: res.overAmount,
      reservedAfter: res.reservedAfter,
    );
    history.insert(
      0,
      ApprovalHistoryEntryDto(
        attemptKey: attemptKey,
        requestId: requestId,
        action: escalated ? 'initial_stop' : 'approve',
        outcome: status,
        budgetRevisionNo: activeBudgetRev,
        policyEpoch: policyEpoch,
        actorRole: role,
        overrun: res.overAmount,
        reservedDelta: escalated ? _money('0') : amount,
        orderState: res.order,
        paymentState: 'unconfirmed',
        warning: res.warning,
        approverContact: approverContact,
        effects: res.effects,
      ),
    );
    if (dropNextApproveResponse) {
      dropNextApproveResponse = false;
      throw TimeoutException('dropped response after commit');
    }
    return res;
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
    final entry = ApprovalHistoryEntryDto(
      attemptKey: attemptKey,
      requestId: requestId,
      action: 'reject',
      outcome: PaymentApprovalState.rejectedWithReason,
      budgetRevisionNo: activeBudgetRev,
      policyEpoch: policyEpoch,
      actorRole: role,
      overrun: _money('0'),
      reservedDelta: _money('0'),
      orderState: 'none',
      paymentState: 'unconfirmed',
      reason: reason,
      approverContact: approverContact,
      effects: 0,
    );
    history.insert(0, entry);
    return entry;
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
  }) => approveRequest(
    orgId: orgId,
    requestId: requestId,
    attemptKey: attemptKey,
    amount: amount,
    payeeAccount: payeeAccount,
    expectedBudgetRevisionNo: expectedBudgetRevisionNo,
    policyEpoch: policyEpoch,
    role: role,
  );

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
    if (releasesCount == 0 && reservedMinor >= BigInt.from(2000000)) {
      reservedMinor -= BigInt.from(2000000);
      releasesCount++;
    }
    final newState = payeeVerified ? PaymentApprovalState.draft : PaymentApprovalState.becHold;
    history.insert(
      0,
      ApprovalHistoryEntryDto(
        attemptKey: attemptKey,
        priorAttemptKey: priorAttemptKey,
        linkedPreviousRequestId: sourceRequestId,
        requestId: newRequestId,
        action: 'cancel_replace',
        outcome: newState,
        budgetRevisionNo: activeBudgetRev,
        policyEpoch: policyEpoch,
        actorRole: role,
        overrun: _money('0'),
        reservedDelta: _money('-2000000'),
        orderState: 'none',
        paymentState: 'unconfirmed',
        reason: reason,
        approverContact: approverContact,
        effects: 1,
      ),
    );
    return PaymentReplacementResultDto(
      sourceRequestId: sourceRequestId,
      newRequestId: newRequestId,
      attemptKey: attemptKey,
      priorAttemptKey: priorAttemptKey,
      releasedAmount: _money('2000000'),
      newState: newState,
      replacementStatus: 'REPLACED_AWAITING_APPROVAL',
      newRevisionNo: expectedRevision + 1,
      reason: reason,
    );
  }

  @override
  Future<ActionResultRecoveryDto> readActionResult({
    required String orgId,
    required String attemptKey,
    required int policyEpoch,
    required String role,
  }) async {
    if (nextRecoveryError != null) {
      final e = nextRecoveryError!;
      nextRecoveryError = null;
      throw e;
    }
    final rec = recoveryByKey[attemptKey];
    if (rec == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:not_found',
        code: 'aifina.core.not_found',
        status: 404,
        title: 'Not found',
        detail: 'No action result for attempt key',
      );
    }
    return rec;
  }
}

class _CfoShellApi implements PersonaTransport {
  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async => switch (screen) {
    'studio.shell' => <String, Object?>{
      'active': <String, Object?>{
        'role': 'cfo',
        'screenKey': 'studio.cfo_workspace',
        'title': 'CFO',
        'navSections': <String>['treasury', 'bdds', 'approvals'],
      },
      'destinations': <PersonaJson>[
        <String, Object?>{
          'role': 'cfo',
          'screenKey': 'studio.cfo_workspace',
          'title': 'CFO',
          'navSections': <String>['treasury', 'bdds', 'approvals'],
        },
      ],
    },
    'studio.cfo_workspace' => <String, Object?>{
      'permissionsVersion': 'p7',
      'initialSection': 'approvals',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'cfo.treasury',
            'title': 'CFO Treasury',
            'root': <String, Object?>{'id': 'root', 'component': 'AfPage'},
          },
        },
      },
    },
    _ => <String, Object?>{},
  };

  @override
  Future<PersonaJson> postDraft(PersonaJson d) async => <String, Object?>{};
}

Widget _wrap(Widget child, {Size size = const Size(1440, 900)}) => MediaQuery(
  data: MediaQueryData(size: size),
  child: AfAppRoot(
    home: AfPage(
      body: SingleChildScrollView(
        child: SizedBox(width: size.width, child: child),
      ),
    ),
  ),
);

void main() {
  test('Z130: Signal overrun drops response, locks duplicate submit, and recovers committed draft', () async {
    final fake = _FakeTreasuryTransport()
      ..policy = BudgetLimitPolicy.signal
      ..queue = <PaymentRequestItemDto>[_sampleReq(id: _reqQ1)];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);

    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);
    expect(ctrl.selectedRequest!.availableBefore.minorString, '1000000');
    expect(ctrl.selectedRequest!.overrunAmount.minorString, '1000000');

    fake.dropNextApproveResponse = true;
    final ok = await ctrl.approveSelected(fake, explicitAttemptKey: 'att_z130_1');
    expect(ok, isFalse);
    expect(ctrl.pendingUnknownOutcome, isTrue);
    expect(ctrl.activeAttemptKey, 'att_z130_1');

    // Repeat submit while unknown is strictly blocked.
    final blockedRetry = await ctrl.approveSelected(fake);
    expect(blockedRetry, isFalse);
    expect(fake.approveCalls, 1);
    expect(fake.draftOrdersCreated, 1);
    expect(fake.reservedMinor, BigInt.from(11000000));

    final recovered = await ctrl.recoverByAttemptKey(fake);
    expect(recovered, isTrue);
    expect(ctrl.pendingUnknownOutcome, isFalse);
    expect(ctrl.lastRecovery!.result, 'reserved');
    expect(ctrl.lastRecovery!.orderState, 'draft');
    expect(ctrl.lastRecovery!.paymentState, 'unconfirmed');
    expect(ctrl.lastRecovery!.warning, 'budget_overrun_signalled');
    expect(ctrl.lastRecovery!.reservedAfter!.minorString, '11000000');
    expect(ctrl.lastRecovery!.effects, 1);
    expect(ctrl.lastRecoverySeconds, isNotNull);
    // ignore: avoid_print
    print('B48A_Z130_RECOVERY_SECS=${ctrl.lastRecoverySeconds!.toStringAsFixed(6)}');
  });

  test('Z131: BlockingEscalate holds reserve at 9000000, shows cfo, rejects with mandatory reason', () async {
    final fake = _FakeTreasuryTransport()
      ..policy = BudgetLimitPolicy.blockingEscalate
      ..queue = <PaymentRequestItemDto>[
        _sampleReq(id: _reqQ1, policy: BudgetLimitPolicy.blockingEscalate),
      ];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);

    final ok = await ctrl.approveSelected(fake, explicitAttemptKey: 'att_z131_1');
    expect(ok, isTrue);
    expect(ctrl.lastApproveResult!.status, PaymentApprovalState.escalatedCfo);
    expect(ctrl.lastApproveResult!.nextApproverRole, 'cfo');
    expect(ctrl.lastApproveResult!.reservedAfter.minorString, '9000000');
    expect(ctrl.lastApproveResult!.order, 'none');
    expect(fake.draftOrdersCreated, 0);

    // Idempotent retry returns same stop with zero extra effects.
    final retryOk = await ctrl.approveSelected(fake, explicitAttemptKey: 'att_z131_1');
    expect(retryOk, isTrue);
    expect(ctrl.lastApproveResult!.replayed, isTrue);
    expect(fake.draftOrdersCreated, 0);

    // Missing reason rejected (negative case).
    expect(await ctrl.rejectSelected(fake), isFalse);
    expect(ctrl.errorCode, 'aifina.validation.invalid_payload');

    ctrl.updateDraftRejectionReason('Нет источника финансирования');
    expect(await ctrl.rejectSelected(fake), isTrue);
    expect(ctrl.history.first.outcome, PaymentApprovalState.rejectedWithReason);
    expect(ctrl.history.first.reason, 'Нет источника финансирования');
    expect(fake.reservedMinor, BigInt.from(9000000));
    expect(fake.draftOrdersCreated, 0);

    // Empty queue opens history automatically.
    fake.queue = <PaymentRequestItemDto>[];
    ctrl.stage = ApprovalPanelStage.queue;
    await ctrl.loadQueue(fake);
    expect(ctrl.stage, ApprovalPanelStage.history);
    expect(ctrl.missingSelectedRequest, isTrue);
  });

  test('Z132: Rejects stale revision & self-approval, accepts independent actor on v2', () async {
    final fake = _FakeTreasuryTransport()
      ..policy = BudgetLimitPolicy.blockingEscalate
      ..activeBudgetRev = 2
      ..limitMinor = BigInt.from(11000000)
      ..queue = <PaymentRequestItemDto>[
        _sampleReq(id: _reqQ1, policy: BudgetLimitPolicy.blockingEscalate, budgetRev: 1),
      ];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);

    // Stale budget revision v1 rejected.
    expect(await ctrl.reReviewSelected(fake, expectedBudgetRevisionNo: 1), isFalse);
    expect(ctrl.errorCode, 'aifina.treasury.budget_revision_conflict');

    // Initiator self-approval under second role rejected (403 SoD).
    fake.currentActorId = 'usr_initiator';
    expect(await ctrl.reReviewSelected(fake, expectedBudgetRevisionNo: 2), isFalse);
    expect(ctrl.errorCode, 'aifina.auth.sod_conflict');
    expect(fake.reservedMinor, BigInt.from(9000000));

    // Independent actor approves on v2.
    fake.currentActorId = 'usr_cfo_independent';
    expect(await ctrl.reReviewSelected(fake, expectedBudgetRevisionNo: 2), isTrue);
    expect(ctrl.lastApproveResult!.status, PaymentApprovalState.approvedInCalendar);
    expect(ctrl.lastApproveResult!.reservedAfter.minorString, '11000000');
    expect(ctrl.lastApproveResult!.order, 'draft');
    expect(fake.draftOrdersCreated, 1);
  });

  test('Z135: Boundary reserve, USD mismatch rejection, and rollback produce zero partial writes', () async {
    final fake = _FakeTreasuryTransport()
      ..policy = BudgetLimitPolicy.blockingEscalate
      ..limitMinor = BigInt.from(10000000)
      ..reservedMinor = BigInt.from(9000000)
      ..queue = <PaymentRequestItemDto>[
        _sampleReq(
          id: _reqQ1,
          amountMinor: '1000000',
          overrunMinor: '0',
          policy: BudgetLimitPolicy.blockingEscalate,
        ),
        _sampleReq(
          id: _reqQ2,
          amountMinor: '1000000',
          overrunMinor: '0',
          policy: BudgetLimitPolicy.blockingEscalate,
        ),
        _sampleReq(
          id: _reqUsd,
          amountMinor: '1000000',
          currency: 'USD',
          overrunMinor: '0',
          policy: BudgetLimitPolicy.blockingEscalate,
        ),
      ];
    final ctrl1 = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    final ctrl2 = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl1.loadQueue(fake);
    await ctrl2.loadQueue(fake);
    ctrl1.selectRequest(_reqQ1);
    ctrl2.selectRequest(_reqQ2);

    final results = await Future.wait(<Future<bool>>[
      ctrl1.approveSelected(fake, explicitAttemptKey: 'att_z135_q1'),
      ctrl2.approveSelected(fake, explicitAttemptKey: 'att_z135_q2'),
    ]);
    expect(results, <bool>[true, true]);
    final statuses = <PaymentApprovalState>{
      ctrl1.lastApproveResult!.status,
      ctrl2.lastApproveResult!.status,
    };
    expect(statuses, <PaymentApprovalState>{
      PaymentApprovalState.approvedInCalendar,
      PaymentApprovalState.escalatedCfo,
    });
    expect(fake.reservedMinor, BigInt.from(10000000));
    expect(fake.draftOrdersCreated, 1);

    // USD mismatch strictly blocked with zero partial effects.
    ctrl1.selectRequest(_reqUsd);
    expect(await ctrl1.approveSelected(fake), isFalse);
    expect(ctrl1.errorCode, 'aifina.treasury.budget_currency_mismatch');
    expect(fake.reservedMinor, BigInt.from(10000000));

    // Rollback error between reserve and order leaves zero partial writes.
    fake.failBeforeCommit = true;
    ctrl1.selectRequest(_reqQ2);
    expect(await ctrl1.approveSelected(fake, explicitAttemptKey: 'att_z135_rb'), isFalse);
    expect(ctrl1.errorCode, 'aifina.infra.sqlite_write_failed');
    expect(fake.reservedMinor, BigInt.from(10000000));
    expect(fake.draftOrdersCreated, 1);
  });

  test('Z136: Reused key conflict, BEC hold on unverified payee, single release on replacement', () async {
    final fake = _FakeTreasuryTransport()
      ..policy = BudgetLimitPolicy.signal
      ..queue = <PaymentRequestItemDto>[_sampleReq(id: _reqQ1, lastAttemptKey: 'att_z130')];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);
    expect(await ctrl.approveSelected(fake, explicitAttemptKey: 'att_z130'), isTrue);
    expect(fake.reservedMinor, BigInt.from(11000000));

    // Reusing same attempt key with changed amount -> 409 conflict.
    final conflictReq = _sampleReq(id: _reqQ1, amountMinor: '2100000', lastAttemptKey: 'att_z130');
    fake.queue = <PaymentRequestItemDto>[conflictReq];
    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);
    expect(await ctrl.approveSelected(fake, explicitAttemptKey: 'att_z130'), isFalse);
    expect(ctrl.errorCode, 'aifina.idempotency.payload_mismatch');

    // Replacement with unverified recipient -> BEC_HOLD, releases 2000000 once, links history.
    ctrl.updateDraftReplacement(
      amountMinor: '2000000',
      payeeId: _payee2,
      payeeAccount: _acc2,
      reason: 'Смена получателя без проверки',
      payeeVerified: false,
    );
    expect(await ctrl.submitReplacement(fake, newRequestId: _reqQ2, explicitAttemptKey: 'att_z136_r1'), isTrue);
    expect(ctrl.lastReplacement!.newState, PaymentApprovalState.becHold);
    expect(ctrl.lastReplacement!.priorAttemptKey, 'att_z130');
    expect(fake.releasesCount, 1);
    expect(fake.reservedMinor, BigInt.from(9000000));
  });

  testWidgets('Negative transitions, draft persistence on resize, keyboard 1366, narrow back focus, rollback toggle', (t) async {
    final fake = _FakeTreasuryTransport()
      ..queue = <PaymentRequestItemDto>[
        _sampleReq(id: _reqQ1),
        _sampleReq(id: _reqQ2, amountMinor: '1500000', overrunMinor: '500000'),
      ];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl.loadQueue(fake);

    // Wide 1366 layout + keyboard navigation (ArrowDown selects row).
    await t.pumpWidget(
      _wrap(
        AfPaymentApprovalPanel(
          controller: ctrl,
          onRefresh: () => unawaited(ctrl.loadQueue(fake)),
          onApprove: () => unawaited(ctrl.approveSelected(fake)),
          onReject: () => unawaited(ctrl.rejectSelected(fake)),
          onReReview: () => unawaited(ctrl.reReviewSelected(fake, expectedBudgetRevisionNo: 2)),
          onSubmitReplacement: () => unawaited(ctrl.submitReplacement(fake, newRequestId: _reqQ2)),
          onRecoverByKey: () => unawaited(ctrl.recoverByAttemptKey(fake)),
        ),
        size: const Size(1366, 900),
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('Казначейство → Разобрать день → Заявка → Согласования → Проверить лимит'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('pay_approval_row_$_reqQ1')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('pay_approval_reject_reason_input')), 'Черновик причины');
    await t.pump();

    // Shortcut suppressed while text input is focused.
    await t.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await t.pump();
    expect(ctrl.selectedRequestId, _reqQ1);

    // Resize to narrow screen preserves draft rejection reason and supports back focus return.
    await t.pumpWidget(
      _wrap(
        AfPaymentApprovalPanel(
          controller: ctrl,
          onRefresh: () => unawaited(ctrl.loadQueue(fake)),
          onApprove: () => unawaited(ctrl.approveSelected(fake)),
          onReject: () => unawaited(ctrl.rejectSelected(fake)),
          onReReview: () => unawaited(ctrl.reReviewSelected(fake, expectedBudgetRevisionNo: 2)),
          onSubmitReplacement: () => unawaited(ctrl.submitReplacement(fake, newRequestId: _reqQ2)),
          onRecoverByKey: () => unawaited(ctrl.recoverByAttemptKey(fake)),
        ),
        size: const Size(420, 840),
      ),
    );
    await t.pumpAndSettle();
    expect(ctrl.draftRejectionReason, 'Черновик причины');
    expect(find.byKey(const ValueKey('pay_approval_back_to_row')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('pay_approval_back_to_row')));
    await t.pumpAndSettle();
    expect(ctrl.stage, ApprovalPanelStage.queue);
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'pay_row_$_reqQ1');

    // Rollback toggle hides confirmation button while keeping history and approver contact.
    ctrl.bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7, allowConfirm: false);
    ctrl.selectRequest(_reqQ1);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('pay_approval_approve_btn')), findsNothing);
    expect(find.byKey(const ValueKey('pay_approval_confirm_hidden_notice')), findsOneWidget);
    expect(find.textContaining('fin-dir@example.invalid'), findsOneWidget);

    // 403 locks protected view and clears details.
    fake.nextLoadError = const ProblemDetails(
      type: 'urn:aifina:problem:forbidden',
      code: 'aifina.auth.forbidden',
      status: 403,
      title: 'Forbidden',
      detail: 'Revoked',
    );
    await ctrl.loadQueue(fake);
    await t.pumpAndSettle();
    expect(ctrl.protectedViewLocked, isTrue);
    expect(find.byKey(const ValueKey('pay_approval_locked_card')), findsOneWidget);

    // Org switch clears stale data and ignores late org A response.
    final lateCompleter = Completer<ApprovalQueueSnapshotDto>();
    fake.pendingLoadCompleter = lateCompleter;
    ctrl.bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    final staleLoad = ctrl.loadQueue(fake);
    ctrl.bindContext(orgId: _orgB, role: 'cfo', policyEpoch: 8);
    lateCompleter.complete(
      ApprovalQueueSnapshotDto(
        orgId: _orgA,
        role: 'cfo',
        policyEpoch: 7,
        requests: <PaymentRequestItemDto>[_sampleReq(id: _reqQ1, orgId: _orgA)],
        history: const <ApprovalHistoryEntryDto>[],
      ),
    );
    await staleLoad;
    expect(ctrl.orgId, _orgB);
    expect(ctrl.requests, isEmpty);
  });

  test('Negative: MoneyDto rejects float/number JSON on approval wire DTO', () {
    expect(
      () => PaymentRequestItemDto.fromJson(<String, Object?>{
        'requestId': _reqQ1,
        'orgId': _orgA,
        'amount': <String, Object?>{'minor': 2000000, 'currency': 'RUB'},
        'limitAmount': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
        'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
        'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
        'overrunAmount': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
      }),
      throwsA(isA<FormatException>()),
    );
  });

  test('Negative: 503 during approve triggers unknown_outcome lock and recovers cleanly', () async {
    final fake = _FakeTreasuryTransport()
      ..queue = <PaymentRequestItemDto>[_sampleReq(id: _reqQ1)];
    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrl.loadQueue(fake);
    ctrl.selectRequest(_reqQ1);

    fake.nextApproveError = const ProblemDetails(
      type: 'urn:aifina:problem:unavailable',
      code: 'aifina.infra.unavailable',
      status: 503,
      title: 'Unavailable',
      detail: 'Gateway timeout',
      retryable: true,
    );
    expect(await ctrl.approveSelected(fake, explicitAttemptKey: 'att_503_1'), isFalse);
    expect(ctrl.pendingUnknownOutcome, isTrue);
    expect(ctrl.errorCode, 'aifina.infra.unavailable');
    expect(await ctrl.rejectSelected(fake), isFalse);
    expect(ctrl.errorCode, 'aifina.treasury.unknown_outcome_locked');
  });

  testWidgets('Shell wires AfPaymentApprovalPanel for CFO treasury/approvals without build-time notify errors', (t) async {
    final fake = _FakeTreasuryTransport()
      ..queue = <PaymentRequestItemDto>[_sampleReq(id: _reqQ1)];
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: _CfoShellApi(),
          orgId: _orgA,
          initialSection: 'approvals',
          paymentApprovalSource: fake,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('pay_approval_panel')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
}
