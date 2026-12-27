import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/bank/bank_payment_requests_view.dart';
import 'package:aifina_client/src/bank/payment_order_handoff_controller.dart';
import 'package:aifina_client/src/bank/treasury_calendar_day_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _reqQ = 'pay_01J000000000000000000000Q1';
const _lim1 = 'lim_01J00000000000000000000001';
const _payee1 = 'pty_01J000000000000000000000P1';
const _acc1 = '40702810900000001001';
const _rentId = 'pay_01J0000000000000000000RENT';
const _supplyId = 'pay_01J00000000000000000SUPPLY';

MoneyDto _rub(String minor) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

PaymentRequestItemDto _reqItem({String orgId = _orgA}) => PaymentRequestItemDto(
  requestId: _reqQ,
  orgId: orgId,
  dayIso: '2026-12-28',
  limitId: _lim1,
  payeeId: _payee1,
  payeeName: 'ООО Поставщик Q',
  payeeAccount: _acc1,
  payeeVerified: true,
  amount: _rub('2000000'),
  limitAmount: _rub('10000000'),
  reservedBefore: _rub('9000000'),
  availableBefore: _rub('1000000'),
  overrunAmount: _rub('1000000'),
  policy: BudgetLimitPolicy.blockingEscalate,
  budgetRevisionNo: 1,
  requestRevisionNo: 1,
  state: PaymentApprovalState.escalatedCfo,
  initiatorId: 'usr_author_1',
  nextApproverRole: 'cfo',
  holdReason: 'BUDGET_LIMIT_EXCEEDED',
  approverContact: 'cfo@example.invalid',
  lastConfirmedVersion: 'v1',
);

PersonaJson _shellFor(
  String role,
  String orgId, {
  required List<String> navSections,
  String permissionsVersion = 'p7',
}) {
  final dest = <String, Object?>{
    'role': role,
    'screenKey': role,
    'title': role,
    'navSections': navSections,
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'permissionsVersion': permissionsVersion,
    'active': dest,
    'destinations': <PersonaJson>[dest],
    'help': <String>['Помощь'],
  };
}

PersonaJson _pageFor(String role, String orgId, {String permissionsVersion = 'p7'}) =>
    <String, Object?>{
      'orgId': orgId,
      'role': role,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': role,
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': role,
            'title': role,
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': <Object?>[],
            },
          },
        },
      },
    };

HttpPersonaTransport _makeHttp(String role, List<String> navSections, {String orgId = _orgA}) =>
    HttpPersonaTransport(
      HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18082'),
        httpExecutor: ({
          required String method,
          required Uri uri,
          required Map<String, String> headers,
          String? bodyJson,
        }) async {
          if (uri.path == '/api/v1/ui/shell') {
            return (
              statusCode: 200,
              body: _shellFor(role, orgId, navSections: navSections),
            );
          }
          if (uri.path == '/api/v1/ui/screens/$role') {
            return (statusCode: 200, body: _pageFor(role, orgId));
          }
          return (statusCode: 404, body: <String, Object?>{'code': 'aifina.http.not_found'});
        },
      ),
    );

final class _FakeQueueSource implements PaymentApprovalTransport {
  List<PaymentRequestItemDto> queue = <PaymentRequestItemDto>[];
  String orgId = _orgA;

  @override
  Future<ApprovalQueueSnapshotDto> loadQueue({
    required String orgId,
    required String role,
    required int expectedPolicyEpoch,
  }) async => ApprovalQueueSnapshotDto(
    orgId: this.orgId,
    role: role,
    policyEpoch: 7,
    activeBudgetRevisionNo: 1,
    approverContact: 'cfo@example.invalid',
    requests: List<PaymentRequestItemDto>.from(queue),
    history: const <ApprovalHistoryEntryDto>[],
  );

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
  }) => throw UnimplementedError();

  @override
  Future<ApprovalHistoryEntryDto> rejectRequest({
    required String orgId,
    required String requestId,
    required String attemptKey,
    required String reason,
    required int policyEpoch,
    required String role,
  }) => throw UnimplementedError();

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
  }) => throw UnimplementedError();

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

final class _EmptyHandoffSource implements PaymentOrderHandoffDataSource {
  @override
  Future<List<PaymentOrderHandoffSummary>> listOrders({required String orgId}) async =>
      const <PaymentOrderHandoffSummary>[];

  @override
  Future<PaymentOrderDetail> getOrder({required String orgId, required String orderId}) =>
      throw UnimplementedError();

  @override
  Future<PaymentOrderPushAck> pushUnsignedDraft({
    required String orgId,
    required String orderId,
    required int orderVersion,
    required String humanProofToken,
    required String attemptKey,
  }) => throw UnimplementedError();

  @override
  Future<PaymentOrderReconcileOutcome> reconcileStatus({
    required String orgId,
    required String orderId,
    required String jobId,
    required String attemptKey,
    required int orderVersion,
    required PersonaJson poll,
    required String idempotencyKey,
  }) => throw UnimplementedError();
}

OwnerCashDaySnapshot _z210Snapshot() => OwnerCashDaySnapshot(
  id: 'snap_z210_v1',
  asOfDay: '2026-12-21',
  horizonDays: 30,
  currency: 'RUB',
  freeCashB0: _rub('28000000'),
  ensUpcomingReserve: _rub('0'),
  minBalanceP50: _rub('-19000000'),
  firstGapP50Day: '2026-12-28',
  dailySeries: <OwnerDayPoint>[
    OwnerDayPoint(day: '2026-12-21', p50: _rub('28000000')),
    OwnerDayPoint(day: '2026-12-28', p50: _rub('-19000000')),
  ],
  drilldownTrace: <OwnerDayFlowLine>[
    OwnerDayFlowLine(day: '2026-12-28', reason: 'rent', amount: _rub('-11000000'), sourceId: _rentId),
    OwnerDayFlowLine(
      day: '2026-12-28',
      reason: 'supplier_payment',
      amount: _rub('-36000000'),
      sourceId: _supplyId,
    ),
  ],
  narrativeSummaryRu: 'Минимум 28 декабря (−19 000 000 коп.).',
  orgId: _orgA,
  permissionsVersion: 'p7',
);

void main() {
  testWidgets(
    'L45a: bank_treasury_operator requests shows new_request, empty step, Z211 detail, draft retention on resize',
    (t) async {
      final src = _FakeQueueSource();
      const nav = <String>['statements', 'payment_drafts', 'calendar', 'requests'];
      final api = _makeHttp('bank_treasury_operator', nav);
      t.view.physicalSize = const Size(1366, 900);
      t.view.devicePixelRatio = 1.0;
      addTearDown(t.view.resetPhysicalSize);
      addTearDown(t.view.resetDevicePixelRatio);

      await t.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgA,
            initialSection: 'statements',
            paymentApprovalSource: src,
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();

      // Switch via rail from statements -> requests at 1366 px.
      await t.tap(find.byKey(const ValueKey('shell_nav_requests')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('bank_requests_view')), findsOneWidget);
      expect(find.textContaining(kBankRequestsScreenId), findsOneWidget);
      expect(find.textContaining(kBankRequestsActionId), findsOneWidget);
      expect(find.textContaining(kBankRequestsEmptyStep), findsOneWidget);

      // Open draft card and enter article & amount; resize to narrow preserves draft.
      await t.tap(find.byKey(const ValueKey('bank_requests_empty_step_btn')));
      await t.pumpAndSettle();
      await t.enterText(find.byKey(const ValueKey('bank_requests_article_input')), 'Аренда');
      await t.enterText(find.byKey(const ValueKey('bank_requests_amount_input')), '2000000');
      await t.pump();
      expect(find.byKey(const ValueKey('bank_requests_draft_next_approver')), findsOneWidget);

      t.view.physicalSize = const Size(420, 840);
      await t.pumpAndSettle();
      expect(find.text('Аренда'), findsOneWidget);
      expect(find.text('2000000'), findsOneWidget);

      // Load Z211 escalated request -> visible at 1367 px with next approver, version, hold reason.
      t.view.physicalSize = const Size(1367, 900);
      src.queue = <PaymentRequestItemDto>[_reqItem()];
      await t.tap(find.byKey(const ValueKey('bank_requests_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('bank_requests_row_$_reqQ')));
      await t.pumpAndSettle();
      expect(find.textContaining('BUDGET_LIMIT_EXCEEDED'), findsOneWidget);
      expect(find.textContaining('Следующий исполнитель: cfo'), findsOneWidget);
      expect(find.textContaining('v1'), findsWidgets);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L43a: bank_treasury_operator payment_drafts exposes screen/action metadata and empty basis step',
    (t) async {
      const nav = <String>['statements', 'payment_drafts', 'calendar', 'requests'];
      final api = _makeHttp('bank_treasury_operator', nav);
      t.view.physicalSize = const Size(1366, 900);
      t.view.devicePixelRatio = 1.0;
      addTearDown(t.view.resetPhysicalSize);
      addTearDown(t.view.resetDevicePixelRatio);

      await t.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgA,
            initialSection: 'statements',
            paymentOrderHandoffSource: _EmptyHandoffSource(),
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_payment_drafts')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('payment_handoff_root')), findsOneWidget);
      expect(find.byKey(const ValueKey('payment_handoff_screen_meta')), findsOneWidget);
      expect(find.textContaining('aifina.bank_treasury_operator.payment_drafts'), findsOneWidget);
      expect(find.textContaining('new_payment'), findsOneWidget);
      expect(find.byKey(const ValueKey('payment_handoff_empty_basis_btn')), findsOneWidget);
      expect(find.text('Выбрать основание'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L44a & L24a: TreasuryCalendarDayView renders Z210 day composition, incomplete guard, empty steps, and 403',
    (t) async {
      final snap = _z210Snapshot();
      await t.pumpWidget(
        AfAppRoot(
          home: SingleChildScrollView(
            child: TreasuryCalendarDayView(
              screenId: kBankCalendarScreenId,
              heading: 'Календарь',
              actionLabel: 'Открыть день',
              emptyStepLabel: 'Изменить диапазон',
              abilityLabel: 'treasury.calendar.read',
              selectedDay: '2026-12-28',
              snapshot: snap,
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining(kBankCalendarScreenId), findsOneWidget);
      expect(find.textContaining(kOpenDayActionId), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_supplyId')), findsOneWidget);
      expect(find.textContaining('11\u00A0000\u00A0000'), findsNothing); // formatted rubles, not raw kopecks
      expect(find.textContaining('−190\u00A0000,00'), findsWidgets);

      // Incomplete snapshot refuses sufficiency conclusion.
      await t.pumpWidget(
        const AfAppRoot(
          home: TreasuryCalendarDayView(
            screenId: kCfoTreasuryScreenId,
            heading: 'Казначейство',
            actionLabel: 'Разобрать день',
            emptyStepLabel: 'Выбрать дату',
            abilityLabel: 'treasury.calendar.read',
            selectedDay: '2026-12-28',
            incompleteSnapshot: true,
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('treasury_calendar_incomplete')), findsOneWidget);

      // Empty state exposes explicit step label.
      await t.pumpWidget(
        const AfAppRoot(
          home: TreasuryCalendarDayView(
            screenId: kCfoTreasuryScreenId,
            heading: 'Казначейство',
            actionLabel: 'Разобрать день',
            emptyStepLabel: 'Выбрать дату',
            abilityLabel: 'treasury.calendar.read',
            selectedDay: '',
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('treasury_calendar_empty_step_$kCfoTreasuryScreenId')), findsOneWidget);
      expect(find.text('Выбрать дату'), findsOneWidget);

      // Access denied hides figures.
      await t.pumpWidget(
        AfAppRoot(
          home: TreasuryCalendarDayView(
            screenId: kBankCalendarScreenId,
            heading: 'Календарь',
            actionLabel: 'Открыть день',
            emptyStepLabel: 'Изменить диапазон',
            abilityLabel: 'treasury.calendar.read',
            selectedDay: '2026-12-28',
            snapshot: snap,
            accessDenied: true,
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('treasury_calendar_denied')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);
    },
  );

  testWidgets(
    'Shell mounts L44a (bank_treasury_operator/calendar) and L24a (cfo/treasury) open_day views',
    (t) async {
      t.view.physicalSize = const Size(1366, 900);
      t.view.devicePixelRatio = 1.0;
      addTearDown(t.view.resetPhysicalSize);
      addTearDown(t.view.resetDevicePixelRatio);

      // L44a: bank_treasury_operator starts on statements -> rail calendar.
      final bankApi = _makeHttp(
        'bank_treasury_operator',
        const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
      );
      await t.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: bankApi,
            orgId: _orgA,
            initialSection: 'statements',
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_calendar')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('treasury_calendar_view_$kBankCalendarScreenId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_empty_step_$kBankCalendarScreenId')), findsOneWidget);
      expect(find.text('Изменить диапазон'), findsOneWidget);

      // L24a: cfo starts on treasury -> renders open_day view alongside handoff.
      final cfoApi = _makeHttp(
        'cfo',
        const <String>['treasury', 'bdds', 'consolidation', 'mgmt_pnl', 'approvals', 'what_if'],
      );
      await t.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: cfoApi,
            orgId: _orgA,
            initialSection: 'treasury',
            paymentOrderHandoffSource: _EmptyHandoffSource(),
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('treasury_calendar_view_$kCfoTreasuryScreenId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_empty_step_$kCfoTreasuryScreenId')), findsOneWidget);
      expect(find.text('Выбрать дату'), findsOneWidget);
      expect(find.byKey(const ValueKey('payment_handoff_root')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );
}
