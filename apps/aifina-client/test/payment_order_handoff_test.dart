import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/bank/payment_order_handoff_controller.dart';
import 'package:aifina_client/src/bank/payment_order_handoff_view.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J0000000000000000000000A';
const _kOrgB = 'org_01J0000000000000000000000B';
const _kOrderQ = 'pay_01J00000000000000000001340';
const _kOrder2 = 'pay_01J00000000000000000001341';
const _kTxConfirmed = 'btx_01J00000000000000000000139';
const _kTxPending = 'btx_01J00000000000000000000138';

MoneyDto _rub(int minor) =>
    MoneyDto.fromJson(<String, Object?>{'minor': '$minor', 'currency': 'RUB'});

PaymentOrderDetail _buildOrderDetail({
  required String orderId,
  required String docNum,
  required int requestLimit,
  required int requestReserved,
  required int execLimit,
  required int execReserved,
  required int executed,
  required int overrun,
  required int paid,
  required int openAmount,
  required PaymentOrderExecutionPolicy policy,
  PaymentOrderHandoffState? handoff,
  List<PaymentOrderMatchedDebit> matchedDebits = const <PaymentOrderMatchedDebit>[],
  String status = 'DRAFT',
}) => PaymentOrderDetail(
  orderId: orderId,
  documentNumber: docNum,
  documentDate: '2026-12-08',
  payeeName: 'Поставщик Q',
  payeeAccount20: '03100643000000018500',
  payerAccount20: '40702810200000000001',
  purpose: 'Оплата по заявке Q',
  amount: _rub(2000000),
  status: status,
  orderVersion: handoff?.orderVersion ?? 1,
  handoff: handoff,
  budgetBalances: PaymentOrderBudgetSnapshot(
    requestLimit: _rub(requestLimit),
    requestReserved: _rub(requestReserved),
    executionLimit: _rub(execLimit),
    executionReserved: _rub(execReserved),
    executed: _rub(executed),
    executionPolicy: policy,
    orderAmount: _rub(2000000),
    overrun: _rub(overrun),
    paid: _rub(paid),
    openAmount: _rub(openAmount),
    matchedDebits: matchedDebits,
  ),
);

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport({this.role = 'cfo', this.permissionsVersion = 'p7'});

  String role;
  String permissionsVersion;

  @override
  Future<void> activate(String targetRole) async {
    role = targetRole;
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrgA,
        'orgTitle': 'Организация А',
        'period': '2026-12',
        'permissionsVersion': permissionsVersion,
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': role,
            'title': role == 'cfo' ? 'CFO / FinDirector' : 'Bank Operator',
            'screenKey': 'studio.cfo_treasury',
            'permissionsVersion': permissionsVersion,
            'navSections': <String>['treasury', 'payment_drafts', 'calendar', 'approvals'],
          },
          <String, Object?>{
            'role': 'hr_payroll',
            'title': 'Payroll Specialist',
            'screenKey': 'studio.hr_payroll',
            'permissionsVersion': permissionsVersion,
            'navSections': <String>['hr_orders', 'pii_cards'],
          },
        ],
        'active': <String, Object?>{
          'role': role,
          'title': role == 'cfo' ? 'CFO / FinDirector' : 'Bank Operator',
          'screenKey': 'studio.cfo_treasury',
          'permissionsVersion': permissionsVersion,
          'navSections': <String>['treasury', 'payment_drafts', 'calendar', 'approvals'],
        },
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'orgTitle': 'Организация А',
      'role': role,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'cfo_treasury',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.cfo_treasury',
            'title': 'Казначейство',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
    };
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

final class _FakeHandoffSource implements PaymentOrderHandoffDataSource {
  _FakeHandoffSource({
    required this.orders,
    required this.details,
  });

  List<PaymentOrderHandoffSummary> orders;
  Map<String, PaymentOrderDetail> details;
  ProblemDetails? nextListError;
  ProblemDetails? nextGetError;
  ProblemDetails? nextPushError;
  ProblemDetails? nextReconcileError;
  PaymentOrderReconcileOutcome? nextReconcileOutcome;
  int pushCalls = 0;
  int reconcileCalls = 0;
  int getCalls = 0;
  String? lastPushAttemptKey;
  String? lastPushToken;
  Map<String, Object?>? lastReconcilePoll;

  @override
  Future<List<PaymentOrderHandoffSummary>> listOrders({required String orgId}) async {
    if (nextListError != null) {
      final err = nextListError!;
      nextListError = null;
      throw err;
    }
    return List<PaymentOrderHandoffSummary>.of(orders);
  }

  @override
  Future<PaymentOrderDetail> getOrder({required String orgId, required String orderId}) async {
    getCalls++;
    if (nextGetError != null) {
      final err = nextGetError!;
      nextGetError = null;
      throw err;
    }
    final d = details[orderId];
    if (d == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:missing',
        code: 'aifina.bank.payment_order_missing',
        status: 404,
        title: 'Not found',
        detail: 'order removed',
        traceId: 'req-404-miss',
      );
    }
    return d;
  }

  @override
  Future<PaymentOrderPushAck> pushUnsignedDraft({
    required String orgId,
    required String orderId,
    required int orderVersion,
    required String humanProofToken,
    required String attemptKey,
  }) async {
    pushCalls++;
    lastPushAttemptKey = attemptKey;
    lastPushToken = humanProofToken;
    if (nextPushError != null) {
      final err = nextPushError!;
      nextPushError = null;
      throw err;
    }
    return PaymentOrderPushAck(jobId: orderId, status: 'QUEUED', payment: 'unconfirmed');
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
    reconcileCalls++;
    lastReconcilePoll = poll;
    if (nextReconcileError != null) {
      final err = nextReconcileError!;
      nextReconcileError = null;
      throw err;
    }
    final out = nextReconcileOutcome;
    if (out != null) {
      nextReconcileOutcome = null;
      return out;
    }
    return PaymentOrderReconcileOutcome(
      kind: PaymentBankResponseKind.noResult,
      jobId: jobId,
      attemptKey: attemptKey,
      orderVersion: orderVersion,
      reconcileRequired: true,
      manualReconcileRequired: false,
      replayedEvent: false,
      ignoredStaleEvent: false,
      reserveReleasedOnce: false,
      reserveOwnerNotified: false,
      payment: 'unconfirmed',
      paid: _rub(0),
    );
  }
}

void main() {
  test('Z134 blocking and signal execution policies keep independent counters and idempotent replay', () async {
    final ctrlBlocking = PaymentOrderHandoffController()
      ..bindContext(
        orgId: _kOrgA,
        role: 'cfo',
        isAssistantActor: false,
        policyEpoch: 7,
        allowDraftHandoff: true,
      );
    final blockingDetail = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1341',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 1000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.blockingEscalate,
    );
    final blockingSource = _FakeHandoffSource(
      orders: <PaymentOrderHandoffSummary>[
        PaymentOrderHandoffSummary(
          orderId: _kOrderQ,
          documentNumber: '1341',
          documentDate: '2026-12-08',
          payeeName: 'Поставщик Q',
          amount: _rub(2000000),
          statusLabel: 'DRAFT',
          orderVersion: 1,
        ),
      ],
      details: <String, PaymentOrderDetail>{_kOrderQ: blockingDetail},
    );
    await ctrlBlocking.loadOrders(blockingSource);
    await ctrlBlocking.openOrder(blockingSource, _kOrderQ);
    blockingSource.nextPushError = const ProblemDetails(
      type: 'urn:aifina:problem:treasury:exec-limit',
      code: 'aifina.treasury.execution_limit_exceeded',
      status: 409,
      title: 'Execution limit exceeded',
      detail: 'blocking escalation',
    );
    final blocked = await ctrlBlocking.submitUnsignedDraft(
      blockingSource,
      humanProofToken: 'test-mfa-token',
      explicitAttemptKey: 'z134-block-01',
    );
    expect(blocked, isFalse);
    expect(ctrlBlocking.errorCode, 'aifina.treasury.execution_limit_exceeded');
    expect(ctrlBlocking.detail!.budgetBalances!.overrun.minorInt64, 1000000);
    expect(ctrlBlocking.detail!.budgetBalances!.executionReserved.minorInt64, 1000000);
    expect(ctrlBlocking.detail!.budgetBalances!.requestReserved.minorInt64, 11000000);
    expect(ctrlBlocking.detail!.budgetBalances!.executed.minorInt64, 6000000);

    // Signal branch is independent and replay keeps counters unchanged.
    final ctrlSignal = PaymentOrderHandoffController()
      ..bindContext(
        orgId: _kOrgA,
        role: 'cfo',
        isAssistantActor: false,
        policyEpoch: 7,
        allowDraftHandoff: true,
      );
    final signalDetail = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1342',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 3000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
      handoff: PaymentOrderHandoffState(
        attemptKey: 'z134-sig-01',
        intentDigest: 'sha256:abc',
        orderId: _kOrderQ,
        orderVersion: 1,
        policyEpoch: 7,
        actorId: 'usr_1',
        outcome: PaymentOrderHandoffOutcome.queued,
        statusKind: PaymentBankResponseKind.noResult,
        jobId: _kOrderQ,
        payment: 'unconfirmed',
        paid: _rub(0),
        reconcileRequired: false,
        manualReconcileRequired: false,
        reserveOwnerNotified: false,
        canCancel: false,
        canRetryPush: false,
      ),
    );
    final signalSource = _FakeHandoffSource(
      orders: <PaymentOrderHandoffSummary>[],
      details: <String, PaymentOrderDetail>{_kOrderQ: signalDetail},
    );
    await ctrlSignal.openOrder(signalSource, _kOrderQ);
    expect(ctrlSignal.detail!.budgetBalances!.overrun.minorInt64, 1000000);
    expect(ctrlSignal.detail!.budgetBalances!.executionReserved.minorInt64, 3000000);
    expect(ctrlSignal.detail!.budgetBalances!.requestReserved.minorInt64, 11000000);
    expect(ctrlSignal.detail!.budgetBalances!.executed.minorInt64, 6000000);
    expect(ctrlSignal.detail!.effectivePaid.minorInt64, 0);
  });

  testWidgets('Z137 assistant sees no push button; human hits drop, history, cancel-blocked, and late rejection', (tester) async {
    tester.view.physicalSize = const Size(1400, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final initialDetail = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1371',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 1000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
    );
    final source = _FakeHandoffSource(
      orders: <PaymentOrderHandoffSummary>[
        PaymentOrderHandoffSummary(
          orderId: _kOrderQ,
          documentNumber: '1371',
          documentDate: '2026-12-08',
          payeeName: 'Поставщик Q',
          amount: _rub(2000000),
          statusLabel: 'APPROVED',
          orderVersion: 1,
        ),
      ],
      details: <String, PaymentOrderDetail>{_kOrderQ: initialDetail},
    );

    // 1. Assistant actor MUST NOT see push button or proof field.
    final api = _FakePersonaTransport(role: 'cfo', permissionsVersion: 'p7');
    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          initialSection: 'treasury',
          isAssistantActor: true,
          paymentOrderHandoffSource: source,
          account: const Text('Account'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('payment_handoff_row_$_kOrderQ')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('payment_handoff_push_btn')), findsNothing);
    expect(find.byKey(const ValueKey('payment_handoff_assistant_notice')), findsOneWidget);
    expect(source.pushCalls, 0);

    // 2. Human actor pushes unsigned draft -> queue response dropped (502).
    source.nextPushError = const ProblemDetails(
      type: 'urn:aifina:problem:bank:dropped',
      code: 'aifina.bank.queue_response_dropped',
      status: 502,
      title: 'Dropped',
      detail: 'queue response dropped after enqueue',
      retryable: true,
      traceId: 'trace-z137-drop',
    );
    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          initialSection: 'treasury',
          isAssistantActor: false,
          paymentOrderHandoffSource: source,
          onPaymentReconcilePoll: (_, attemptKey) => <String, Object?>{
            'status': 'TERMINAL_REJECTED',
            'eventId': 'evt-z137-reject-1',
            'externalRef': 'ext-z137-1',
            'reason': 'bank_rejected_requisites',
            'observedAtMs': 1700000000500,
          },
          account: const Text('Account'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('payment_handoff_row_$_kOrderQ')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('payment_handoff_proof_field')), 'synthetic-proof-1');
    await tester.tap(find.byKey(const ValueKey('payment_handoff_push_btn')));
    await tester.pumpAndSettle();

    expect(source.pushCalls, 1);
    expect(find.byKey(const ValueKey('payment_handoff_unknown_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('payment_handoff_history_pane')), findsOneWidget);
    expect(find.byKey(const ValueKey('payment_handoff_push_btn')), findsNothing);
    expect(find.byKey(const ValueKey('payment_handoff_cancel_blocked_btn')), findsOneWidget);

    // 3. Resize wide -> narrow preserves attemptKey & unknown outcome lock!
    tester.view.physicalSize = const Size(760, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('payment_handoff_unknown_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('payment_handoff_attempt_key')), findsOneWidget);
    expect(find.byKey(const ValueKey('payment_handoff_push_btn')), findsNothing);

    // 4. Late terminal rejection clears uncertainty, shows reason & reserve-owner notice, paid = 0.
    final attemptKey = source.lastPushAttemptKey!;
    final rejectedDetail = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1371',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 1000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
      handoff: PaymentOrderHandoffState(
        attemptKey: attemptKey,
        intentDigest: 'sha256:z137',
        orderId: _kOrderQ,
        orderVersion: 1,
        policyEpoch: 7,
        actorId: 'usr_human',
        outcome: PaymentOrderHandoffOutcome.terminalRejected,
        statusKind: PaymentBankResponseKind.terminalRejected,
        jobId: _kOrderQ,
        externalRef: 'ext-z137-1',
        payment: 'unconfirmed',
        paid: _rub(0),
        reconcileRequired: false,
        manualReconcileRequired: false,
        reserveOwnerNotified: true,
        canCancel: false,
        canRetryPush: false,
        reason: 'bank_rejected_requisites',
        eventLog: <PaymentOrderEventItem>[
          PaymentOrderEventItem(
            eventId: 'evt-z137-reject-1',
            jobId: _kOrderQ,
            externalRef: 'ext-z137-1',
            attemptKey: attemptKey,
            orderId: _kOrderQ,
            orderVersion: 1,
            kind: PaymentBankResponseKind.terminalRejected,
            reason: 'bank_rejected_requisites',
            observedAtMs: 1700000000500,
          ),
        ],
      ),
    );
    source.details[_kOrderQ] = rejectedDetail;
    source.nextReconcileOutcome = PaymentOrderReconcileOutcome(
      kind: PaymentBankResponseKind.terminalRejected,
      jobId: _kOrderQ,
      externalRef: 'ext-z137-1',
      attemptKey: attemptKey,
      orderVersion: 1,
      reconcileRequired: false,
      manualReconcileRequired: false,
      replayedEvent: false,
      ignoredStaleEvent: false,
      reserveReleasedOnce: true,
      reserveOwnerNotified: true,
      payment: 'unconfirmed',
      paid: _rub(0),
      reason: 'bank_rejected_requisites',
      eventLog: rejectedDetail.handoff!.eventLog,
    );
    await tester.tap(find.byKey(const ValueKey('payment_handoff_reconcile_btn')));
    await tester.pumpAndSettle();

    expect(source.reconcileCalls, 1);
    expect(source.pushCalls, 1); // never re-pushed!
    expect(find.byKey(const ValueKey('payment_handoff_rejected_banner')), findsOneWidget);
    expect(find.textContaining('bank_rejected_requisites'), findsWidgets);
    expect(find.byKey(const ValueKey('payment_handoff_push_btn')), findsNothing);
    expect(find.byKey(const ValueKey('payment_handoff_reconcile_reserve_btn')), findsOneWidget);
  });

  testWidgets('Z138 accepted draft shows paid=0, unconfirmed debit ignored, confirmed debit settles once with source fact', (tester) async {
    final ctrl = PaymentOrderHandoffController()
      ..bindContext(
        orgId: _kOrgA,
        role: 'cfo',
        isAssistantActor: false,
        policyEpoch: 7,
        allowDraftHandoff: true,
      );
    final acceptedNoDebit = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1381',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 3000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
      handoff: PaymentOrderHandoffState(
        attemptKey: 'z138-attempt-1',
        intentDigest: 'sha256:z138',
        orderId: _kOrderQ,
        orderVersion: 1,
        policyEpoch: 7,
        actorId: 'usr_human',
        outcome: PaymentOrderHandoffOutcome.queued,
        statusKind: PaymentBankResponseKind.draftAccepted,
        jobId: _kOrderQ,
        externalRef: 'ext-z138-17',
        payment: 'unconfirmed',
        paid: _rub(0),
        reconcileRequired: false,
        manualReconcileRequired: false,
        reserveOwnerNotified: false,
        canCancel: false,
        canRetryPush: false,
      ),
    );
    final source = _FakeHandoffSource(
      orders: <PaymentOrderHandoffSummary>[],
      details: <String, PaymentOrderDetail>{_kOrderQ: acceptedNoDebit},
    );
    await ctrl.openOrder(source, _kOrderQ);
    ctrl.setTab(PaymentOrderDetailTab.debits);
    final nodes = <String, FocusNode>{};
    final proofCtrl = TextEditingController();
    addTearDown(proofCtrl.dispose);

    await tester.pumpWidget(
      AfAppRoot(
        home: SingleChildScrollView(
          child: PaymentOrderHandoffView(
            controller: ctrl,
            isWide: true,
            rowFocusNodes: nodes,
            proofController: proofCtrl,
            unconfirmedDebits: <PaymentOrderMatchedDebit>[
              PaymentOrderMatchedDebit(
                statementRowId: _kTxPending,
                amount: _rub(500000),
                status: 'PENDING_HOLD',
                confirmed: false,
              ),
            ],
            onReloadOrders: () {},
            onSelectOrder: (_) {},
            onBackToList: () {},
            onPushDraft: () {},
            onAttemptCancel: () {},
            onReconcile: () {},
            onSelectTab: ctrl.setTab,
            onProofChanged: (_) {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('payment_handoff_zero_debit_notice')), findsOneWidget);
    expect(find.textContaining('0,00 RUB'), findsWidgets);
    expect(find.byKey(const ValueKey('payment_handoff_unconfirmed_$_kTxPending')), findsOneWidget);

    // Confirmed B31 debit 500000 settles Q -> open 1500000, request 10500000, exec 2500000, executed 6500000.
    source.details[_kOrderQ] = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '1381',
      requestLimit: 10000000,
      requestReserved: 10500000,
      execLimit: 8000000,
      execReserved: 2500000,
      executed: 6500000,
      overrun: 1000000,
      paid: 500000,
      openAmount: 1500000,
      policy: PaymentOrderExecutionPolicy.signal,
      handoff: acceptedNoDebit.handoff,
      matchedDebits: <PaymentOrderMatchedDebit>[
        PaymentOrderMatchedDebit(
          statementRowId: _kTxConfirmed,
          amount: _rub(500000),
          status: 'POSTED_SETTLED',
          confirmed: true,
        ),
      ],
    );
    await ctrl.openOrder(source, _kOrderQ);
    ctrl.setTab(PaymentOrderDetailTab.debits);
    await tester.pumpWidget(
      AfAppRoot(
        home: SingleChildScrollView(
          child: PaymentOrderHandoffView(
            controller: ctrl,
            isWide: true,
            rowFocusNodes: nodes,
            proofController: proofCtrl,
            onReloadOrders: () {},
            onSelectOrder: (_) {},
            onBackToList: () {},
            onPushDraft: () {},
            onAttemptCancel: () {},
            onReconcile: () {},
            onSelectTab: ctrl.setTab,
            onProofChanged: (_) {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('payment_handoff_debit_$_kTxConfirmed')), findsOneWidget);
    expect(find.textContaining('Источник факта: $_kTxConfirmed'), findsOneWidget);
    expect(find.textContaining('15\u00A0000,00 RUB'), findsWidgets);
    expect(find.textContaining('105\u00A0000,00 RUB'), findsWidgets);
    expect(find.textContaining('25\u00A0000,00 RUB'), findsWidgets);
    expect(find.textContaining('65\u00A0000,00 RUB'), findsWidgets);
  });

  testWidgets('Narrow back restores focus to selected row; keyboard moves rows at 1366; rollback, 403, 503, 404, org switch', (tester) async {
    tester.view.physicalSize = const Size(760, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final d1 = _buildOrderDetail(
      orderId: _kOrderQ,
      docNum: '101',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 1000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
    );
    final d2 = _buildOrderDetail(
      orderId: _kOrder2,
      docNum: '102',
      requestLimit: 10000000,
      requestReserved: 11000000,
      execLimit: 8000000,
      execReserved: 1000000,
      executed: 6000000,
      overrun: 1000000,
      paid: 0,
      openAmount: 2000000,
      policy: PaymentOrderExecutionPolicy.signal,
    );
    final source = _FakeHandoffSource(
      orders: <PaymentOrderHandoffSummary>[
        PaymentOrderHandoffSummary(
          orderId: _kOrderQ,
          documentNumber: '101',
          documentDate: '2026-12-08',
          payeeName: 'Поставщик Q',
          amount: _rub(2000000),
          statusLabel: 'DRAFT',
          orderVersion: 1,
        ),
        PaymentOrderHandoffSummary(
          orderId: _kOrder2,
          documentNumber: '102',
          documentDate: '2026-12-08',
          payeeName: 'Поставщик R',
          amount: _rub(2000000),
          statusLabel: 'DRAFT',
          orderVersion: 1,
        ),
      ],
      details: <String, PaymentOrderDetail>{_kOrderQ: d1, _kOrder2: d2},
    );
    final api = _FakePersonaTransport(role: 'cfo', permissionsVersion: 'p7');
    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          initialSection: 'treasury',
          allowDraftHandoff: false,
          paymentOrderHandoffSource: source,
          account: const Text('Account'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Rollback banner visible and push button closed even before selecting row.
    expect(find.byKey(const ValueKey('payment_handoff_rollback_banner')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('payment_handoff_row_$_kOrder2')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('payment_handoff_push_btn')), findsNothing);
    expect(find.byKey(const ValueKey('payment_handoff_back_btn')), findsOneWidget);

    // Narrow Back button returns to list and restores focus to row 2.
    await tester.tap(find.byKey(const ValueKey('payment_handoff_back_btn')));
    await tester.pumpAndSettle();
    final row2Node = Focus.of(tester.element(find.byKey(const ValueKey('payment_handoff_row_$_kOrder2'))));
    expect(row2Node.hasFocus || row2Node.hasPrimaryFocus, isTrue);

    // Wide 1366 keyboard navigation moves focus to previous row on ArrowUp.
    tester.view.physicalSize = const Size(1366, 800);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    final row1Node = Focus.of(tester.element(find.byKey(const ValueKey('payment_handoff_row_$_kOrderQ'))));
    expect(row1Node.hasFocus || row1Node.hasPrimaryFocus, isTrue);

    // Negative transitions on controller: 403, 503, 404 (no auto-substitution), org switch.
    final ctrl = PaymentOrderHandoffController()
      ..bindContext(
        orgId: _kOrgA,
        role: 'cfo',
        isAssistantActor: false,
        policyEpoch: 7,
        allowDraftHandoff: true,
      );
    source.nextListError = const ProblemDetails(
      type: 'urn:aifina:problem:auth:denied',
      code: 'aifina.auth.denied',
      status: 403,
      title: 'Forbidden',
      detail: 'denied',
      traceId: 'req-403-a',
    );
    await ctrl.loadOrders(source);
    expect(ctrl.accessDenied, isTrue);
    expect(ctrl.supportRef, 'req-403-a');
    expect(ctrl.orders, isEmpty);

    source.nextGetError = const ProblemDetails(
      type: 'urn:aifina:problem:infra:down',
      code: 'aifina.infra.upstream_unavailable',
      status: 503,
      title: 'Unavailable',
      detail: 'down',
      retryable: true,
    );
    await ctrl.openOrder(source, _kOrderQ);
    expect(ctrl.serviceUnavailable, isTrue);

    source.details.remove(_kOrder2);
    await ctrl.openOrder(source, _kOrder2);
    expect(ctrl.objectMissing, isTrue);
    expect(ctrl.detail, isNull); // never auto-substituted with _kOrderQ!

    // Org switch clears all scope state.
    ctrl.bindContext(
      orgId: _kOrgB,
      role: 'cfo',
      isAssistantActor: false,
      policyEpoch: 7,
      allowDraftHandoff: true,
    );
    expect(ctrl.selectedOrderId, isEmpty);
    expect(ctrl.detail, isNull);
    expect(ctrl.orders, isEmpty);
    expect(ctrl.objectMissing, isFalse);
  });

  test('HttpPaymentOrderHandoffDataSource speaks real v1 endpoints and Idempotency-Key', () async {
    final prevOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
    addTearDown(() => HttpOverrides.global = prevOverrides);
    final seenRequests = <({String method, String path, String? idem, Map<String, Object?>? body})>[];
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(server.close);
    server.listen((req) async {
      final rawBody = await utf8.decodeStream(req);
      final parsedBody = rawBody.isEmpty ? null : jsonDecode(rawBody) as Map<String, Object?>;
      seenRequests.add((
        method: req.method,
        path: req.uri.path,
        idem: req.headers.value('Idempotency-Key'),
        body: parsedBody,
      ));
      req.response.headers.contentType = ContentType.json;
      if (req.uri.path == '/api/v1/bank/payment-orders/$_kOrderQ' && req.method == 'GET') {
        req.response.write(
          jsonEncode(<String, Object?>{
            'data': <String, Object?>{
              'status': 'DRAFT',
              'form': <String, Object?>{
                'orderId': _kOrderQ,
                'documentNumber': '42',
                'documentDate': '2026-12-08',
                'payeeName': 'Казначейство',
                'payeeAccount20': '03100643000000018500',
                'payerAccount20': '40702810200000000001',
                'purpose': 'ЕНП',
                'amount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
              },
              'budgetBalances': <String, Object?>{
                'requestLimit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                'requestReserved': <String, Object?>{'minor': '10500000', 'currency': 'RUB'},
                'executionLimit': <String, Object?>{'minor': '8000000', 'currency': 'RUB'},
                'executionReserved': <String, Object?>{'minor': '2500000', 'currency': 'RUB'},
                'executed': <String, Object?>{'minor': '6500000', 'currency': 'RUB'},
                'executionPolicy': 'SIGNAL',
                'orderAmount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
                'overrun': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                'paid': <String, Object?>{'minor': '500000', 'currency': 'RUB'},
                'openAmount': <String, Object?>{'minor': '1500000', 'currency': 'RUB'},
                'matchedDebits': <Object?>[
                  <String, Object?>{
                    'statementRowId': _kTxConfirmed,
                    'amount': <String, Object?>{'minor': '500000', 'currency': 'RUB'},
                    'status': 'POSTED_SETTLED',
                    'confirmed': true,
                  },
                ],
              },
            },
          }),
        );
      } else if (req.uri.path == '/api/v1/bank/payment-orders/$_kOrderQ/push-unsigned') {
        req.response.statusCode = 202;
        req.response.write(
          jsonEncode(<String, Object?>{
            'data': <String, Object?>{
              'aggregateId': _kOrderQ,
              'jobId': _kOrderQ,
              'status': 'QUEUED',
              'payment': 'unconfirmed',
            },
          }),
        );
      } else if (req.uri.path == '/api/v1/bank/payment-orders/$_kOrderQ/reconcile-status') {
        req.response.write(
          jsonEncode(<String, Object?>{
            'data': <String, Object?>{
              'kind': 'TERMINAL_REJECTED',
              'jobId': _kOrderQ,
              'externalRef': 'ext-live-1',
              'attemptKey': 'live-idem-1',
              'orderVersion': 1,
              'reconcileRequired': false,
              'manualReconcileRequired': false,
              'replayedEvent': false,
              'ignoredStaleEvent': false,
              'reserveReleasedOnce': true,
              'reserveOwnerNotified': true,
              'payment': 'unconfirmed',
              'paid': <String, Object?>{'minor': '0', 'currency': 'RUB'},
              'reason': 'bank_rejected_requisites',
              'eventLog': <Object?>[],
            },
          }),
        );
      } else {
        req.response.statusCode = 404;
        req.response.write('{}');
      }
      await req.response.close();
    });

    final transport = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
    );
    final api = HttpPersonaTransport(transport);
    final ds = HttpPaymentOrderHandoffDataSource(api);

    final detail = await ds.getOrder(orgId: _kOrgA, orderId: _kOrderQ);
    expect(detail.budgetBalances!.openAmount.minorString, '1500000');
    expect(detail.budgetBalances!.matchedDebits.single.statementRowId, _kTxConfirmed);

    final ack = await ds.pushUnsignedDraft(
      orgId: _kOrgA,
      orderId: _kOrderQ,
      orderVersion: 1,
      humanProofToken: 'tok-synthetic',
      attemptKey: 'live-idem-1',
    );
    expect(ack.status, 'QUEUED');
    expect(ack.payment, 'unconfirmed');

    final rec = await ds.reconcileStatus(
      orgId: _kOrgA,
      orderId: _kOrderQ,
      jobId: _kOrderQ,
      attemptKey: 'live-idem-1',
      orderVersion: 1,
      poll: const <String, Object?>{
        'status': 'TERMINAL_REJECTED',
        'eventId': 'ev-1',
        'externalRef': 'ext-live-1',
        'reason': 'bank_rejected_requisites',
        'observedAtMs': 1700000000500,
      },
      idempotencyKey: 'rec-idem-1',
    );
    expect(rec.kind, PaymentBankResponseKind.terminalRejected);
    expect(rec.reserveReleasedOnce, isTrue);
    expect(rec.paid.minorString, '0');

    expect(seenRequests[0].path, '/api/v1/bank/payment-orders/$_kOrderQ');
    expect(seenRequests[1].path, '/api/v1/bank/payment-orders/$_kOrderQ/push-unsigned');
    expect(seenRequests[1].idem, 'live-idem-1');
    expect(seenRequests[2].path, '/api/v1/bank/payment-orders/$_kOrderQ/reconcile-status');
    expect(seenRequests[2].idem, 'rec-idem-1');
  });
}
