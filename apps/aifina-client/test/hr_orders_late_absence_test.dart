import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/hr_orders_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _piiLeakMarker = 'SECRET_ORDER_NOTE_H1_9988';

PersonaJson _hrShell(
  String orgId, {
  String permissionsVersion = 'p7',
  String lastDraft = '',
  List<String> navSections = const <String>[
    'hr_orders',
    'timesheets',
    'payroll_runs',
    'pii_cards',
  ],
}) {
  final hr = <String, Object?>{
    'role': 'hr_payroll',
    'screenKey': 'hr_payroll',
    'title': 'Payroll Specialist',
    'navSections': navSections,
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-04',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    if (lastDraft.isNotEmpty) 'lastDraft': lastDraft,
    'active': hr,
    'destinations': <PersonaJson>[hr],
    'help': <String>['Помощь по кадровым документам.'],
  };
}

PersonaJson _hrPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'hr_payroll',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'hr_payroll',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'hr_payroll',
        'title': 'Payroll Specialist',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

HttpPersonaTransport _makeTransport(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

final class _FakeHrOrdersSource implements HrOrdersDataSource {
  _FakeHrOrdersSource({
    required this.onLoad,
    required this.onPrepare,
    required this.onReread,
  });

  final Future<HrOrdersResponse> Function({
    required String orgId,
    required String period,
    String employeeId,
    String contractId,
    String? cursor,
  }) onLoad;

  final Future<HrPrepareOrderResult> Function({
    required String orgId,
    required String employeeId,
    required String contractId,
    required String effectiveDate,
    required String postingPeriod,
    required String attemptKey,
    String orderKind,
    String durationDaysMilli,
  }) onPrepare;

  final Future<HrPrepareOrderResult?> Function({
    required String orgId,
    required String orderId,
    required String attemptKey,
  }) onReread;

  @override
  Future<HrOrdersResponse> loadOrders({
    required String orgId,
    required String period,
    String employeeId = '',
    String contractId = '',
    String? cursor,
    int limit = 50,
  }) => onLoad(
    orgId: orgId,
    period: period,
    employeeId: employeeId,
    contractId: contractId,
    cursor: cursor,
  );

  @override
  Future<HrPrepareOrderResult> prepareOrder({
    required String orgId,
    required String employeeId,
    required String contractId,
    required String effectiveDate,
    required String postingPeriod,
    required String attemptKey,
    String orderKind = 'absence',
    String durationDaysMilli = '1000',
  }) => onPrepare(
    orgId: orgId,
    employeeId: employeeId,
    contractId: contractId,
    effectiveDate: effectiveDate,
    postingPeriod: postingPeriod,
    attemptKey: attemptKey,
    orderKind: orderKind,
    durationDaysMilli: durationDaysMilli,
  );

  @override
  Future<HrPrepareOrderResult?> rereadOrder({
    required String orgId,
    required String orderId,
    required String attemptKey,
  }) => onReread(orgId: orgId, orderId: orderId, attemptKey: attemptKey);
}

const _contractT = HrContractRef(
  employeeId: 'emp_E',
  employeeLabel: 'Сотрудник Е',
  contractId: 'cnt_T',
  contractLabel: 'Договор Т',
  orgId: _orgA,
);

const _contractT2 = HrContractRef(
  employeeId: 'emp_E',
  employeeLabel: 'Сотрудник Е',
  contractId: 'cnt_T2',
  contractLabel: 'Договор Т2',
  orgId: _orgA,
);

HrPrepareOrderResult _savedH1(String attemptKey, {String permissionsVersion = 'p7'}) =>
    HrPrepareOrderResult(
      orderId: 'H1',
      orgId: _orgA,
      employeeId: 'emp_E',
      employeeLabel: 'Сотрудник Е',
      contractId: 'cnt_T',
      contractLabel: 'Договор Т',
      orderKind: 'Отсутствие',
      effectiveDate: '2026-03-18',
      postingPeriod: '2026-04',
      durationDaysMilli: '1000',
      version: 'v1',
      status: 'draft',
      attemptKey: attemptKey,
      consequenceSummary: 'Апрель 2026: вытеснение 1000 тыс. дн. марта; март остаётся закрытым',
      closedPeriodLabel: '2026-03',
      closedPeriodReopened: false,
      permissionsVersion: permissionsVersion,
      receiptRef: 'rcp_H1_v1',
    );

Future<void> _setSize(WidgetTester t, double width, [double height = 900]) async {
  t.view.physicalSize = Size(width, height);
  t.view.devicePixelRatio = 1.0;
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
}

Future<void> _pumpShell(
  WidgetTester t, {
  Key? key,
  required PersonaTransport api,
  required String orgId,
  HrOrdersDataSource? source,
  String? initialSection,
}) async {
  await t.pumpWidget(
    AfDualPersonaShell(
      key: key,
      api: api,
      orgId: orgId,
      hrOrdersSource: source,
      initialSection: initialSection,
      account: const Text('Account Card'),
    ),
  );
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured hr_orders fails closed without owner or lastDraft leak', (t) async {
    await _setSize(t, 1366);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA, lastDraft: 'doc_STALE_HR_DRAFT'));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await _pumpShell(t, api: api, orgId: _orgA, initialSection: 'payroll_runs');
    expect(find.textContaining('doc_STALE_HR_DRAFT'), findsNothing);
    expect(find.textContaining('Owner Cockpit'), findsNothing);
    expect(find.text('Раздел · Расчёт зарплаты'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('hr_go_orders_btn')));
    await t.pumpAndSettle();
    expect(find.text('Раздел · Кадровые документы'), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_unconfigured')), findsOneWidget);
    expect(find.text(kHrOrdersUnconfiguredMsg), findsOneWidget);
    expect(
      t.widget<AfButton>(find.byKey(const ValueKey('hr_new_order_btn'))).onPressed,
      isNull,
    );
  });

  testWidgets('Z212: payroll_runs -> hr_orders -> prepare H1, lost response survives 1366/1367 resize, isolated from T2, single reread', (t) async {
    await _setSize(t, 1366);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA, lastDraft: 'doc_STALE_DRAFT'));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    var prepareCalls = 0;
    var rereadCalls = 0;
    HrPrepareOrderResult? storedH1;

    final source = _FakeHrOrdersSource(
      onLoad: ({
        required orgId,
        required period,
        employeeId = '',
        contractId = '',
        cursor,
      }) async => HrOrdersResponse(
        orgId: orgId,
        period: period,
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: false,
        periodResponsible: 'Главбух закрытия периода',
        complete: true,
        permissionsVersion: 'p7',
        snapshotLabel: 'Апрель 2026 (март закрыт)',
        availableContracts: const <HrContractRef>[_contractT, _contractT2],
        items: storedH1 == null
            ? const <HrOrderSummary>[]
            : <HrOrderSummary>[storedH1!.toSummary()],
      ),
      onPrepare: ({
        required orgId,
        required employeeId,
        required contractId,
        required effectiveDate,
        required postingPeriod,
        required attemptKey,
        orderKind = 'absence',
        durationDaysMilli = '1000',
      }) async {
        prepareCalls++;
        expect(employeeId, 'emp_E');
        expect(contractId, 'cnt_T');
        expect(effectiveDate, '2026-03-18');
        expect(postingPeriod, '2026-04');
        expect(durationDaysMilli, '1000');
        storedH1 = _savedH1(attemptKey);
        throw const ProblemDetails(
          type: 'urn:aifina:problem:network',
          title: 'Connection reset',
          status: 503,
          detail: 'timeout after commit $_piiLeakMarker',
          code: 'aifina.infra.upstream_unavailable',
          retryable: true,
          traceId: 'trc_h1_lost',
        );
      },
      onReread: ({
        required orgId,
        required orderId,
        required attemptKey,
      }) async {
        rereadCalls++;
        if (storedH1 != null && storedH1!.attemptKey == attemptKey) {
          return storedH1;
        }
        return null;
      },
    );

    await _pumpShell(
      t,
      key: const ValueKey('hr_orders_shell'),
      api: api,
      orgId: _orgA,
      source: source,
      initialSection: 'payroll_runs',
    );
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.textContaining('doc_STALE_DRAFT'), findsNothing);

    // Navigate via rail to hr_orders at 1366 px.
    await t.tap(find.byKey(const ValueKey('shell_nav_hr_orders')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_orders_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_select_employee_btn')), findsOneWidget);
    expect(find.textContaining('дата применения — отдельно/нет'), findsOneWidget);

    // Select employee E and contract T, open prepare panel via empty-state step.
    await t.tap(find.byKey(const ValueKey('hr_contract_btn_cnt_T')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('hr_orders_select_employee_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_orders_prepare_panel')), findsOneWidget);

    // Enter March date inside April posting period and 1000 milli-days.
    await t.enterText(
      find.byKey(const ValueKey('hr_orders_effective_date_field')),
      '2026-03-18',
    );
    await t.pumpAndSettle();
    await t.enterText(
      find.byKey(const ValueKey('hr_orders_duration_field')),
      '1000',
    );
    await t.pumpAndSettle();

    // Save draft H1 -> lost response after server commit.
    await t.tap(find.byKey(const ValueKey('hr_orders_submit_btn')));
    await t.pumpAndSettle();

    expect(prepareCalls, 1);
    expect(find.byKey(const ValueKey('hr_orders_unknown_outcome')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_attempt_key')), findsOneWidget);
    expect(find.textContaining('trc_h1_lost'), findsOneWidget);
    expect(find.textContaining(_piiLeakMarker), findsNothing);
    expect(
      t.widget<AfButton>(find.byKey(const ValueKey('hr_orders_submit_btn'))).onPressed,
      isNull,
    );

    // Resize 1366 -> 1367 px: unknownOutcome and attemptKey survive outside destroyed widget.
    await _setSize(t, 1367);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_unknown_outcome')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_attempt_key')), findsOneWidget);

    // Re-read H1 (read-only reconciliation): finds single version H1 (v1), 0 extra writes.
    await t.tap(find.byKey(const ValueKey('hr_orders_reread_btn')));
    await t.pumpAndSettle();
    expect(prepareCalls, 1);
    expect(rereadCalls, 1);
    final h1Row = find.byKey(const ValueKey('hr_order_row_H1'));
    expect(h1Row, findsOneWidget);
    expect(
      find.descendant(
        of: h1Row,
        matching: find.textContaining('Дата действия: 2026-03-18'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: h1Row,
        matching: find.textContaining('Отражение: 2026-04'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: h1Row,
        matching: find.textContaining('Версия: v1'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: h1Row,
        matching: find.textContaining('Период 2026-03: не переоткрыт'),
      ),
      findsOneWidget,
    );

    // Switch to neighboring contract T2: H1 MUST NOT appear under T2!
    await t.tap(find.byKey(const ValueKey('hr_contract_btn_cnt_T2')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_order_row_H1')), findsNothing);

    // Return to contract T: H1 is back and opening it + system back restores row focus.
    await t.tap(find.byKey(const ValueKey('hr_contract_btn_cnt_T')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_order_row_H1')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('hr_open_order_H1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_order_detail_H1')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_order_detail_effective_date')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_order_detail_posting_period')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_order_detail_period_guard')), findsOneWidget);

    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_order_detail_H1')), findsNothing);
    final openBtnCtx = t.element(find.byKey(const ValueKey('hr_open_order_H1')));
    expect(Focus.of(openBtnCtx).hasFocus, isTrue);
  });

  testWidgets('delayed last page, basis denial with responsible, 403/503, p7->p8 revocation, org switch, collapse', (t) async {
    await _setSize(t, 1366);
    var shellStatus = 200;
    var activeOrg = _orgA;
    var activePerms = 'p7';
    Completer<Map<String, Object?>>? pendingResumeShell;
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        if (pendingResumeShell != null) {
          return (statusCode: 200, body: await pendingResumeShell.future);
        }
        if (shellStatus == 403) {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:forbidden',
              'title': 'Forbidden',
              'status': 403,
              'detail': 'Доступ запрещён',
              'code': 'aifina.auth.permission_denied',
              'category': 'auth',
              'retryable': false,
              'traceId': 'trc_shell_403',
            },
          );
        }
        return (statusCode: 200, body: _hrShell(activeOrg, permissionsVersion: activePerms));
      }
      return (statusCode: 200, body: _hrPage(activeOrg, permissionsVersion: activePerms));
    });

    // Pre-login 403 renders no orders.
    shellStatus = 403;
    await _pumpShell(t, api: api, orgId: _orgA);
    expect(find.byKey(const ValueKey('hr_orders_items')), findsNothing);
    shellStatus = 200;

    var mode = 'incomplete';
    Completer<HrOrdersResponse>? delayedPage;
    final source = _FakeHrOrdersSource(
      onLoad: ({
        required orgId,
        required period,
        employeeId = '',
        contractId = '',
        cursor,
      }) async {
        if (mode == '503') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:unavailable',
            title: 'Service Unavailable',
            status: 503,
            detail: 'backend error $_piiLeakMarker',
            code: 'aifina.infra.upstream_unavailable',
            retryable: true,
            traceId: 'trc_ord_503',
          );
        }
        if (mode == 'p8') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:forbidden',
            title: 'Forbidden',
            status: 403,
            detail: 'revoked $_piiLeakMarker',
            code: 'aifina.auth.permission_denied',
            retryable: false,
            traceId: 'trc_ord_p8',
          );
        }
        if (orgId == _orgA && cursor == 'page_2' && delayedPage != null) {
          return delayedPage.future;
        }
        if (orgId == _orgB) {
          return const HrOrdersResponse(
            orgId: _orgB,
            period: '2026-04',
            canReadEmployee: true,
            canManageOrder: true,
            canAccessDate: true,
            complete: true,
            permissionsVersion: 'p7',
            items: <HrOrderSummary>[
              HrOrderSummary(
                orderId: 'H_ORG_B',
                orgId: _orgB,
                employeeId: 'emp_B',
                employeeLabel: 'Сотрудник Б',
                contractId: 'cnt_B',
                contractLabel: 'Договор Б',
                orderKind: 'Приём',
                effectiveDate: '2026-04-02',
                postingPeriod: '2026-04',
                durationDaysMilli: '1000',
                version: 'v1',
                status: 'draft',
                consequenceSummary: 'Отражение в апреле 2026 (Б)',
              ),
            ],
          );
        }
        if (mode == 'basis_denied') {
          return const HrOrdersResponse(
            orgId: _orgA,
            period: '2026-04',
            canReadEmployee: true,
            canManageOrder: false,
            canAccessDate: false,
            periodResponsible: 'Бухгалтер расчёта (период 2026-03)',
            complete: true,
            permissionsVersion: 'p7',
            items: <HrOrderSummary>[
              HrOrderSummary(
                orderId: 'H1_DENIED',
                orgId: _orgA,
                employeeId: 'emp_E',
                employeeLabel: _piiLeakMarker,
                contractId: 'cnt_T',
                contractLabel: _piiLeakMarker,
                orderKind: _piiLeakMarker,
                effectiveDate: '2026-03-18',
                postingPeriod: '2026-04',
                durationDaysMilli: '1000',
                version: 'v1',
                status: 'restricted',
                consequenceSummary: _piiLeakMarker,
                basisAllowed: false,
                dateAllowed: false,
                periodResponsible: 'Бухгалтер расчёта (период 2026-03)',
              ),
            ],
          );
        }
        return const HrOrdersResponse(
          orgId: _orgA,
          period: '2026-04',
          canReadEmployee: true,
          canManageOrder: true,
          canAccessDate: true,
          complete: false,
          nextCursor: 'page_2',
          permissionsVersion: 'p7',
          items: <HrOrderSummary>[],
        );
      },
      onPrepare: ({
        required orgId,
        required employeeId,
        required contractId,
        required effectiveDate,
        required postingPeriod,
        required attemptKey,
        orderKind = 'absence',
        durationDaysMilli = '1000',
      }) async => throw UnimplementedError(),
      onReread: ({
        required orgId,
        required orderId,
        required attemptKey,
      }) async => null,
    );

    await _pumpShell(
      t,
      key: const ValueKey('hr_ord_neg'),
      api: api,
      orgId: _orgA,
      source: source,
      initialSection: 'hr_orders',
    );

    // Delayed/incomplete last page: NOT treated as empty.
    expect(find.byKey(const ValueKey('hr_orders_empty')), findsNothing);
    expect(find.byKey(const ValueKey('hr_orders_incomplete_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_load_more_btn')), findsOneWidget);

    // Start delayed page_2 fetch, then switch org A -> B mid-flight.
    delayedPage = Completer<HrOrdersResponse>();
    await t.tap(find.byKey(const ValueKey('hr_orders_load_more_btn')));
    await t.pump();
    activeOrg = _orgB;
    await _pumpShell(
      t,
      key: const ValueKey('hr_ord_neg'),
      api: api,
      orgId: _orgB,
      source: source,
      initialSection: 'hr_orders',
    );
    expect(find.byKey(const ValueKey('hr_order_row_H_ORG_B')), findsOneWidget);

    delayedPage.complete(
      const HrOrdersResponse(
        orgId: _orgA,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        permissionsVersion: 'p7',
        items: <HrOrderSummary>[
          HrOrderSummary(
            orderId: 'H_LATE_A',
            orgId: _orgA,
            employeeId: 'emp_E',
            employeeLabel: 'Сотрудник Е',
            contractId: 'cnt_T',
            contractLabel: 'Договор Т',
            orderKind: 'Отсутствие',
            effectiveDate: '2026-03-18',
            postingPeriod: '2026-04',
            durationDaysMilli: '1000',
            version: 'v1',
            status: 'draft',
            consequenceSummary: 'Поздний ответ А',
          ),
        ],
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_order_row_H_LATE_A')), findsNothing);
    expect(find.byKey(const ValueKey('hr_order_row_H_ORG_B')), findsOneWidget);

    // Switch back to orgA and test basis denial + responsible contact without leaking marker.
    activeOrg = _orgA;
    mode = 'basis_denied';
    await _pumpShell(
      t,
      key: const ValueKey('hr_ord_neg'),
      api: api,
      orgId: _orgA,
      source: source,
      initialSection: 'hr_orders',
    );
    expect(find.byKey(const ValueKey('hr_order_row_H1_DENIED')), findsOneWidget);
    expect(find.textContaining('основание скрыто'), findsOneWidget);
    expect(find.textContaining('Бухгалтер расчёта (период 2026-03)'), findsOneWidget);
    expect(find.textContaining(_piiLeakMarker), findsNothing);
    expect(
      t.widget<AfButton>(find.byKey(const ValueKey('hr_new_order_btn'))).onPressed,
      isNull,
    );

    // 503 error hides marker and shows safe code/ref.
    mode = '503';
    await t.tap(find.byKey(const ValueKey('hr_orders_reload_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_orders_error')), findsOneWidget);
    expect(find.textContaining('trc_ord_503'), findsOneWidget);
    expect(find.textContaining(_piiLeakMarker), findsNothing);

    // p7 -> p8 revocation clears all rows and surfaces only safe code/ref.
    mode = 'p8';
    await t.tap(find.byKey(const ValueKey('hr_orders_reload_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_orders_error')), findsOneWidget);
    expect(find.textContaining('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.textContaining('trc_ord_p8'), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_orders_items')), findsNothing);
    expect(find.textContaining(_piiLeakMarker), findsNothing);

    // Collapse wipes protected view on the very first wake frame while re-verification is pending.
    pendingResumeShell = Completer<Map<String, Object?>>();
    activePerms = 'p8';
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pump();
    expect(find.byKey(const ValueKey('hr_orders_view')), findsNothing);
    expect(find.byKey(const ValueKey('hr_orders_items')), findsNothing);
    pendingResumeShell.complete(_hrShell(activeOrg, permissionsVersion: 'p8'));
    pendingResumeShell = null;
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_orders_items')), findsNothing);
    expect(find.byKey(const ValueKey('hr_orders_error')), findsOneWidget);
    expect(find.textContaining('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.textContaining(_piiLeakMarker), findsNothing);
  });

  testWidgets(
      'disabling only hr_orders blocks old link, hides hr_go_orders_btn, keeps allowed sections and accepted H1',
      (t) async {
    await _setSize(t, 1366);
    var navSections = <String>[
      'hr_orders',
      'timesheets',
      'payroll_runs',
      'pii_cards',
    ];
    final storedH1 = _savedH1('hr_order_accepted_h1');
    var loadCalls = 0;

    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA, navSections: navSections));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    final source = _FakeHrOrdersSource(
      onLoad: ({
        required orgId,
        required period,
        employeeId = '',
        contractId = '',
        cursor,
      }) async {
        loadCalls++;
        return HrOrdersResponse(
          orgId: orgId,
          period: period,
          canReadEmployee: true,
          canManageOrder: true,
          canAccessDate: false,
          periodResponsible: 'Главбух закрытия периода',
          complete: true,
          permissionsVersion: 'p7',
          snapshotLabel: 'Апрель 2026 (март закрыт)',
          availableContracts: const <HrContractRef>[_contractT, _contractT2],
          items: <HrOrderSummary>[storedH1.toSummary()],
        );
      },
      onPrepare: ({
        required orgId,
        required employeeId,
        required contractId,
        required effectiveDate,
        required postingPeriod,
        required attemptKey,
        orderKind = 'absence',
        durationDaysMilli = '1000',
      }) async => throw UnimplementedError(),
      onReread: ({
        required orgId,
        required orderId,
        required attemptKey,
      }) async => storedH1,
    );

    // 1. Cold start with only hr_orders disabled and old deep link initialSection: 'hr_orders'.
    navSections = <String>['timesheets', 'payroll_runs', 'pii_cards'];
    await _pumpShell(
      t,
      key: const ValueKey('hr_orders_disabled_cold'),
      api: api,
      orgId: _orgA,
      source: source,
      initialSection: 'hr_orders',
    );
    expect(loadCalls, 0);
    expect(find.byKey(const ValueKey('hr_orders_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_hr_orders')), findsNothing);
    expect(find.byKey(const ValueKey('hr_go_orders_btn')), findsNothing);
    expect(find.byKey(const ValueKey('hr_section_timesheets')), findsOneWidget);

    // Navigate to payroll_runs: hr_go_orders_btn must NOT appear (no bypass).
    await t.tap(find.byKey(const ValueKey('shell_nav_payroll_runs')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_section_payroll_runs')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_go_orders_btn')), findsNothing);
    expect(find.byKey(const ValueKey('hr_orders_view')), findsNothing);
    expect(loadCalls, 0);

    // 2. Enable hr_orders on the same shell: accepted H1 is visible.
    navSections = <String>[
      'hr_orders',
      'timesheets',
      'payroll_runs',
      'pii_cards',
    ];
    await _pumpShell(
      t,
      key: const ValueKey('hr_orders_enabled_reload'),
      api: api,
      orgId: _orgA,
      source: source,
      initialSection: 'hr_orders',
    );
    expect(loadCalls, 1);
    expect(find.byKey(const ValueKey('hr_orders_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_order_row_H1')), findsOneWidget);

    // 3. Disable only hr_orders again and replay the old link via lifecycle resume / fresh pump.
    navSections = <String>['timesheets', 'payroll_runs', 'pii_cards'];
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(loadCalls, 1);
    expect(find.byKey(const ValueKey('hr_orders_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_hr_orders')), findsNothing);
    expect(find.byKey(const ValueKey('hr_go_orders_btn')), findsNothing);
    expect(find.byKey(const ValueKey('hr_section_timesheets')), findsOneWidget);

    // Check payroll_runs and pii_cards remain accessible after revocation of hr_orders.
    await t.tap(find.byKey(const ValueKey('shell_nav_payroll_runs')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_section_payroll_runs')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_go_orders_btn')), findsNothing);
    await t.tap(find.byKey(const ValueKey('shell_nav_pii_cards')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_pii_cards_view')), findsOneWidget);

    // 4. Empty navSections fallback with stale old link never renders hr_orders_view.
    navSections = <String>[];
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(loadCalls, 1);
    expect(find.byKey(const ValueKey('hr_orders_view')), findsNothing);
    expect(find.byKey(const ValueKey('hr_section_hr_orders')), findsNothing);
    expect(find.byKey(const ValueKey('hr_go_orders_btn')), findsNothing);
  });

  test('hr_orders_view has no Material import', () {
    expect(
      File('lib/src/shell/hr_orders_view.dart')
          .readAsStringSync()
          .contains('package:flutter/material.dart'),
      isFalse,
    );
  });
}
