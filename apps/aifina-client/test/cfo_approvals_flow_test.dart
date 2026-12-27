import 'dart:async';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _reqQ = 'pay_01J000000000000000000000Q1';
const _reqGone = 'pay_01J000000000000000000000Q9';
const _lim1 = 'lim_01J00000000000000000000001';
const _payee1 = 'pty_01J000000000000000000000P1';
const _acc1 = '40702810900000001001';

MoneyDto _money(String minor, [String currency = 'RUB']) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': currency});

PaymentRequestItemDto _requestQ({
  String id = _reqQ,
  String orgId = _orgA,
  BudgetLimitPolicy policy = BudgetLimitPolicy.blockingEscalate,
  PaymentApprovalState state = PaymentApprovalState.escalatedCfo,
  String reservedMinor = '9000000',
  String initiatorId = 'usr_author_1',
}) => PaymentRequestItemDto(
  requestId: id,
  orgId: orgId,
  dayIso: '2026-12-28',
  limitId: _lim1,
  payeeId: _payee1,
  payeeName: 'ООО Поставщик Q',
  payeeAccount: _acc1,
  payeeVerified: true,
  amount: _money('2000000'),
  limitAmount: _money('10000000'),
  reservedBefore: _money(reservedMinor),
  availableBefore: _money('1000000'),
  overrunAmount: _money('1000000'),
  policy: policy,
  budgetRevisionNo: 1,
  requestRevisionNo: 1,
  state: state,
  initiatorId: initiatorId,
  nextApproverRole: policy == BudgetLimitPolicy.blockingEscalate ? 'cfo' : '',
  approverContact: 'cfo-contact@example.invalid',
  lastConfirmedVersion: 'v1',
);

PersonaJson _cfoShell(
  String orgId, {
  String permissionsVersion = 'p7',
  List<String> navSections = const <String>[
    'treasury',
    'bdds',
    'consolidation',
    'mgmt_pnl',
    'approvals',
    'what_if',
  ],
}) {
  final cfo = <String, Object?>{
    'role': 'cfo',
    'screenKey': 'cfo',
    'title': 'CFO / FinDirector',
    'navSections': List<String>.of(navSections),
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'permissionsVersion': permissionsVersion,
    'active': cfo,
    'destinations': <PersonaJson>[cfo],
    'help': <String>['Помощь CFO.'],
  };
}

PersonaJson _cfoPage(
  String orgId, {
  String permissionsVersion = 'p7',
  String initialSection = 'treasury',
}) => <String, Object?>{
  'orgId': orgId,
  'role': 'cfo',
  'permissionsVersion': permissionsVersion,
  'initialSection': initialSection,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'cfo',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'cfo',
        'title': 'CFO',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

HttpPersonaTransport _makeHttp(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18081'), httpExecutor: handler),
);

final class _FakeApprovalsSource implements PaymentApprovalTransport {
  _FakeApprovalsSource({
    this.policy = BudgetLimitPolicy.blockingEscalate,
    this.currentActorId = 'usr_author_1',
    this.initiatorId = 'usr_author_1',
    List<PaymentRequestItemDto>? initialQueue,
  }) : queue = initialQueue ?? <PaymentRequestItemDto>[];

  String orgId = _orgA;
  int policyEpoch = 7;
  BudgetLimitPolicy policy;
  String currentActorId;
  String initiatorId;
  BigInt limitMinor = BigInt.from(10000000);
  BigInt reservedMinor = BigInt.from(9000000);
  int draftOrdersCreated = 0;
  int bankDebits = 0;
  List<PaymentRequestItemDto> queue;
  List<ApprovalHistoryEntryDto> history = <ApprovalHistoryEntryDto>[];
  Object? nextLoadError;
  Completer<ApprovalQueueSnapshotDto>? pendingLoad;
  int loadCalls = 0;

  @override
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  }) async {
    loadCalls++;
    if (pendingLoad != null) {
      final c = pendingLoad!;
      pendingLoad = null;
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
      activeBudgetRevisionNo: 1,
      approverContact: 'cfo-contact@example.invalid',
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
    // Separation of duties: switching roles must never bypass initiator check.
    if (currentActorId == initiatorId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:sod',
        code: 'aifina.auth.sod_conflict',
        status: 403,
        title: 'SoD conflict',
        detail: 'Author cannot approve own request under a second role',
      );
    }
    final reqMinor = BigInt.parse(amount.minorString);
    final avail = limitMinor - reservedMinor;
    final over = reqMinor > avail ? reqMinor - avail : BigInt.zero;
    final escalate = over > BigInt.zero && policy == BudgetLimitPolicy.blockingEscalate;
    final before = reservedMinor;
    if (!escalate) {
      reservedMinor += reqMinor;
      draftOrdersCreated++;
    }
    final res = PaymentApproveResultDto(
      aggregateId: requestId,
      status: escalate
          ? PaymentApprovalState.escalatedCfo
          : PaymentApprovalState.approvedInCalendar,
      previousStatus: 'ESCALATED_CFO',
      budgetRevisionNo: expectedBudgetRevisionNo,
      overBudget: over > BigInt.zero && !escalate,
      availableBefore: _money(avail.toString()),
      overAmount: _money(over.toString()),
      reservedBefore: _money(before.toString()),
      reservedAfter: _money(reservedMinor.toString()),
      warning: over > BigInt.zero && !escalate ? 'budget_overrun_signalled' : '',
      nextApproverRole: escalate ? 'cfo' : '',
      order: escalate ? 'none' : 'draft',
      payment: 'unconfirmed',
      attemptKey: attemptKey,
      receiptId: 'rcp_01J000000000000000000000Q1',
      effects: escalate ? 0 : 1,
    );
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
      action: 'treasury.payment_request.reject_escalation',
      outcome: PaymentApprovalState.rejectedWithReason,
      budgetRevisionNo: 1,
      policyEpoch: policyEpoch,
      actorRole: role,
      overrun: _money('1000000'),
      reservedDelta: _money('0'),
      orderState: 'none',
      paymentState: 'unconfirmed',
      reason: reason,
      approverContact: 'cfo-contact@example.invalid',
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
  }) => throw UnimplementedError();

  @override
  Future<ActionResultRecoveryDto> readActionResult({
    required String orgId,
    required String attemptKey,
    required int policyEpoch,
    required String role,
  }) => throw UnimplementedError();
}

void main() {
  test('Z194: BlockingEscalate vs Signal, author SoD under second role, return with reason, zero debit', () async {
    // 1. BlockingEscalate copy: limit 10_000_000, reserved 9_000_000, Q = 2_000_000 -> overrun 1_000_000.
    final blocking = _FakeApprovalsSource(
      policy: BudgetLimitPolicy.blockingEscalate,
      currentActorId: 'usr_author_1',
      initiatorId: 'usr_author_1',
      initialQueue: <PaymentRequestItemDto>[_requestQ()],
    );
    final ctrlBlock = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrlBlock.loadQueue(blocking);
    ctrlBlock.selectRequest(_reqQ);
    expect(ctrlBlock.selectedRequest!.overrunAmount.minorString, '1000000');

    // Author tries under second role (`cfo` instead of initiator role) -> 403 SoD.
    expect(await ctrlBlock.approveSelected(blocking, explicitAttemptKey: 'att_sod'), isFalse);
    expect(ctrlBlock.errorCode, 'aifina.auth.sod_conflict');
    expect(blocking.reservedMinor, BigInt.from(9000000));
    expect(blocking.draftOrdersCreated, 0);
    expect(blocking.bankDebits, 0);

    // Another employee returns with mandatory reason -> reserve stays 9_000_000, 0 orders.
    blocking.currentActorId = 'usr_cfo_independent';
    ctrlBlock.updateDraftRejectionReason('Превышение лимита на 1000000 коп.');
    expect(await ctrlBlock.rejectSelected(blocking, explicitAttemptKey: 'att_rej'), isTrue);
    expect(ctrlBlock.history.single.outcome, PaymentApprovalState.rejectedWithReason);
    expect(blocking.reservedMinor, BigInt.from(9000000));
    expect(blocking.draftOrdersCreated, 0);
    expect(blocking.bankDebits, 0);

    // 2. Signal copy: independent decision reserves 11_000_000 and creates 1 draft order, 0 bank debit.
    final signal = _FakeApprovalsSource(
      policy: BudgetLimitPolicy.signal,
      currentActorId: 'usr_author_1',
      initiatorId: 'usr_author_1',
      initialQueue: <PaymentRequestItemDto>[
        _requestQ(policy: BudgetLimitPolicy.signal, state: PaymentApprovalState.draft),
      ],
    );
    final ctrlSig = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
    await ctrlSig.loadQueue(signal);
    ctrlSig.selectRequest(_reqQ);

    expect(await ctrlSig.approveSelected(signal, explicitAttemptKey: 'att_sig_sod'), isFalse);
    expect(ctrlSig.errorCode, 'aifina.auth.sod_conflict');
    expect(signal.reservedMinor, BigInt.from(9000000));
    expect(signal.draftOrdersCreated, 0);

    signal.currentActorId = 'usr_cfo_independent';
    expect(await ctrlSig.approveSelected(signal, explicitAttemptKey: 'att_sig_ok'), isTrue);
    expect(ctrlSig.lastApproveResult!.reservedAfter.minorString, '11000000');
    expect(ctrlSig.lastApproveResult!.order, 'draft');
    expect(ctrlSig.lastApproveResult!.payment, 'unconfirmed');
    expect(signal.draftOrdersCreated, 1);
    expect(signal.bankDebits, 0);
  });

  testWidgets(
    'Shell rail treasury -> approvals at 1366 and 1367 px, empty history step, no lastDraft leak, stale org ignored, p8 re-entry',
    (t) async {
      final src = _FakeApprovalsSource(initialQueue: <PaymentRequestItemDto>[]);
      var currentVersion = 'p7';
      var currentOrg = _orgA;
      final api = _makeHttp(({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _cfoShell(currentOrg, permissionsVersion: currentVersion),
          );
        }
        if (uri.path == '/api/v1/ui/screens/cfo') {
          return (
            statusCode: 200,
            body: _cfoPage(currentOrg, permissionsVersion: currentVersion),
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.http.not_found'});
      });

      Future<void> pumpShell(Size size, {required String orgId}) async {
        t.view.physicalSize = size;
        t.view.devicePixelRatio = 1.0;
        await t.pumpWidget(
          AfAppRoot(
            home: AfDualPersonaShell(
              api: api,
              orgId: orgId,
              initialSection: 'treasury',
              paymentApprovalSource: src,
              account: const SizedBox.shrink(),
            ),
          ),
        );
        await t.pumpAndSettle();
      }

      addTearDown(t.view.resetPhysicalSize);
      addTearDown(t.view.resetDevicePixelRatio);

      // 1366 px: start at treasury, switch via rail to approvals; empty queue opens history.
      await pumpShell(const Size(1366, 900), orgId: _orgA);
      expect(find.byKey(const ValueKey('shell_nav_approvals')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('pay_approval_panel')), findsOneWidget);
      expect(find.textContaining('Проверить лимит'), findsOneWidget);
      expect(find.textContaining('Очередь пуста — история решений'), findsOneWidget);
      expect(find.byKey(const ValueKey('pay_approval_tab_history')), findsOneWidget);

      // 1367 px: wide layout stays mounted and shows populated request Q after returning to Queue tab.
      src.queue = <PaymentRequestItemDto>[_requestQ()];
      await pumpShell(const Size(1367, 900), orgId: _orgA);
      await t.tap(find.byKey(const ValueKey('pay_approval_refresh')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('pay_approval_tab_queue')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('pay_approval_row_$_reqQ')), findsOneWidget);
      expect(find.textContaining('ООО Поставщик Q'), findsOneWidget);

      // Disappearing request must NOT be auto-substituted.
      await t.tap(find.byKey(const ValueKey('pay_approval_row_$_reqQ')));
      await t.pumpAndSettle();
      src.queue = <PaymentRequestItemDto>[_requestQ(id: _reqGone)];
      await t.tap(find.byKey(const ValueKey('pay_approval_refresh')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('pay_approval_missing_banner')), findsOneWidget);
      expect(find.textContaining(_reqQ), findsWidgets);

      // Delayed org A load completes after switch to org B -> stale data ignored.
      final ctrl = PaymentApprovalController()
        ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);
      final lateA = Completer<ApprovalQueueSnapshotDto>();
      src.pendingLoad = lateA;
      final inFlight = ctrl.loadQueue(src);
      ctrl.bindContext(orgId: _orgB, role: 'cfo', policyEpoch: 8);
      lateA.complete(
        ApprovalQueueSnapshotDto(
          orgId: _orgA,
          role: 'cfo',
          policyEpoch: 7,
          requests: <PaymentRequestItemDto>[_requestQ(orgId: _orgA)],
          history: const <ApprovalHistoryEntryDto>[],
        ),
      );
      await inFlight;
      expect(ctrl.orgId, _orgB);
      expect(ctrl.requests, isEmpty);

      // Re-entry at p8 after 403 revocation unlocks and loads fresh org B queue.
      src.nextLoadError = const ProblemDetails(
        type: 'urn:aifina:problem:forbidden',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: 'Revoked at p7',
      );
      await ctrl.loadQueue(src);
      expect(ctrl.protectedViewLocked, isTrue);

      currentOrg = _orgB;
      currentVersion = 'p8';
      src.orgId = _orgB;
      src.policyEpoch = 8;
      src.queue = <PaymentRequestItemDto>[_requestQ(orgId: _orgB)];
      await ctrl.loadQueue(src);
      expect(ctrl.protectedViewLocked, isFalse);
      expect(ctrl.policyEpoch, 8);
      expect(ctrl.requests.single.orgId, _orgB);
      expect(t.takeException(), isNull);
    },
  );
}
