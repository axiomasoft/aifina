import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/hr_timesheets_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _deptA = 'dept_a';
const _deptB = 'dept_b';
const _basisSecretMarker = 'BASIS_ORDER_H1_SECRET_MARKER';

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
    'navSections': List<String>.of(navSections),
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
    'help': <String>['Помощь по табелям.'],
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

final class _FakeTimesheetsSource implements HrTimesheetsDataSource {
  _FakeTimesheetsSource({
    required this.onList,
    required this.onClarify,
    required this.onReread,
  });

  final Future<HrTimesheetsListResponse> Function({
    required String orgId,
    required String period,
    String departmentId,
    String? cursor,
  }) onList;

  final Future<HrTimesheetClarifyResult> Function({
    required String orgId,
    required String period,
    required String departmentId,
    required String rowId,
    required String attemptKey,
  }) onClarify;

  final Future<HrTimesheetClarifyResult?> Function({
    required String orgId,
    required String attemptKey,
    String rowId,
    String departmentId,
  }) onReread;

  @override
  Future<HrTimesheetsListResponse> listDeviations({
    required String orgId,
    required String period,
    String departmentId = '',
    String? cursor,
    int limit = 25,
  }) => onList(
    orgId: orgId,
    period: period,
    departmentId: departmentId,
    cursor: cursor,
  );

  @override
  Future<HrTimesheetClarifyResult> requestClarification({
    required String orgId,
    required String period,
    required String departmentId,
    required String rowId,
    required String attemptKey,
  }) => onClarify(
    orgId: orgId,
    period: period,
    departmentId: departmentId,
    rowId: rowId,
    attemptKey: attemptKey,
  );

  @override
  Future<HrTimesheetClarifyResult?> rereadClarification({
    required String orgId,
    required String attemptKey,
    String rowId = '',
    String departmentId = '',
  }) => onReread(
    orgId: orgId,
    attemptKey: attemptKey,
    rowId: rowId,
    departmentId: departmentId,
  );
}

Widget _wrapShell({
  required HttpPersonaTransport transport,
  required String orgId,
  HrTimesheetsDataSource? source,
}) => AfDualPersonaShell(
  api: transport,
  orgId: orgId,
  hrTimesheetsSource: source,
  initialSection: 'payroll_runs',
  account: const Text('Account Card'),
);

void main() {
  testWidgets('unconfigured timesheets stays fail-closed without owner fallback', (tester) async {
    tester.view.physicalSize = const Size(1367, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA, lastDraft: 'OLD_STALE_DRAFT'));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await tester.pumpWidget(_wrapShell(transport: transport, orgId: _orgA));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_go_timesheets_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('hr_go_timesheets_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_timesheets_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_timesheets_unconfigured')), findsOneWidget);
    expect(find.textContaining('standalone_owner'), findsNothing);
    expect(find.textContaining('OLD_STALE_DRAFT'), findsNothing);
    final checkBtn = tester.widget<AfButton>(find.byKey(const ValueKey('hr_check_time_btn')));
    expect(checkBtn.onPressed, isNull);
  });

  testWidgets('Z213 clarify flow, unknown outcome recovery, duplicate idempotency, and dept isolation', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var clarifyCalls = 0;
    var rereadCalls = 0;
    var capturedAttemptKey = '';

    final source = _FakeTimesheetsSource(
      onList: ({required orgId, required period, departmentId = '', cursor}) async =>
          HrTimesheetsListResponse(
            orgId: orgId,
            period: '2026-03',
            canReadEmployee: true,
            canReadDepartmentTimesheet: true,
            allowedDepartmentIds: const <String>[_deptA],
            availableDepartments: const <HrDepartmentRef>[
              HrDepartmentRef(departmentId: _deptA, departmentLabel: 'Подразделение А', orgId: _orgA),
              HrDepartmentRef(departmentId: _deptB, departmentLabel: 'Скрытое подразделение Б', orgId: _orgA),
            ],
            complete: true,
            permissionsVersion: 'p7',
            items: const <HrTimesheetDeviationRow>[
              HrTimesheetDeviationRow(
                rowId: 'ts_1',
                orgId: _orgA,
                period: '2026-03',
                departmentId: _deptA,
                departmentLabel: 'Подразделение А',
                employeeId: 'emp_e',
                employeeLabel: 'Сотрудник Е',
                contractId: 'ctr_t',
                contractLabel: 'Т',
                initialDaysMilli: '20000',
                deviationDaysMilli: '1000',
                autoAccrualCount: '0',
              ),
              HrTimesheetDeviationRow(
                rowId: 'ts_secret_b',
                orgId: _orgA,
                period: '2026-03',
                departmentId: _deptB,
                departmentLabel: 'Скрытое подразделение Б',
                employeeId: 'emp_other',
                employeeLabel: 'Сотрудник Б',
                contractId: 'ctr_b',
                contractLabel: 'Б',
                initialDaysMilli: '15000',
                deviationDaysMilli: '2000',
                autoAccrualCount: '0',
              ),
            ],
          ),
      onClarify: ({
        required orgId,
        required period,
        required departmentId,
        required rowId,
        required attemptKey,
      }) async {
        clarifyCalls++;
        capturedAttemptKey = attemptKey;
        throw const ProblemDetails(
          status: 504,
          type: 'urn:aifina:problem:gateway_timeout',
          code: 'aifina.net.timeout',
          title: 'Timeout',
          detail: 'gateway timeout',
          retryable: true,
        );
      },
      onReread: ({
        required orgId,
        required attemptKey,
        rowId = '',
        departmentId = '',
      }) async {
        rereadCalls++;
        expect(attemptKey, capturedAttemptKey);
        return const HrTimesheetClarifyResult(
          orgId: _orgA,
          rowId: 'ts_1',
          departmentId: _deptA,
          attemptKey: 'ts_clarify_1_ts_1',
          receiptRef: 'rcpt_h1_001',
          basisOrderId: 'H1',
          basisAllowed: true,
          displacedDaysMilli: '1000',
          remainingDaysMilli: '19000',
          autoAccrualCount: '0',
          status: 'linked',
          duplicateOfExisting: true,
          permissionsVersion: 'p7',
        );
      },
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await tester.pumpWidget(_wrapShell(transport: transport, orgId: _orgA, source: source));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('hr_go_timesheets_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_timesheet_row_ts_1')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_timesheet_row_ts_secret_b')), findsNothing);
    expect(find.textContaining('Скрытое подразделение Б'), findsNothing);
    expect(find.textContaining('Основание отсутствует'), findsOneWidget);
    expect(find.textContaining('Автоначислений: 0'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('hr_check_time_btn')));
    await tester.pumpAndSettle();

    expect(clarifyCalls, 1);
    expect(find.byKey(const ValueKey('hr_timesheets_unknown_outcome')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_timesheets_attempt_key')), findsOneWidget);

    // Survives 1366 -> 1367 px resize without losing attemptKey.
    tester.view.physicalSize = const Size(1367, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_timesheets_attempt_key')), findsOneWidget);
    expect(find.textContaining(capturedAttemptKey), findsOneWidget);

    // Primary clarify button is locked while unknown_outcome is active.
    final btnDuringUnknown = tester.widget<AfButton>(find.byKey(const ValueKey('hr_check_time_btn')));
    expect(btnDuringUnknown.onPressed, isNull);

    await tester.tap(find.byKey(const ValueKey('hr_timesheets_reread_btn')));
    await tester.pumpAndSettle();

    expect(rereadCalls, 1);
    expect(find.byKey(const ValueKey('hr_timesheet_linked_ts_1')), findsOneWidget);
    expect(find.textContaining('H1'), findsWidgets);
    expect(find.textContaining('1000 тыс. дн.'), findsWidgets);
    expect(find.textContaining('19000 тыс. дн.'), findsWidgets);
    expect(find.textContaining('автоначислений: 0'), findsWidgets);
  });

  testWidgets('empty access gate, incomplete pagination, basis denied, stale org response, and p8 revocation', (tester) async {
    final controller = HrTimesheetsController();
    final staleCompleter = Completer<HrTimesheetsListResponse>();
    var phase = 'empty_ok';

    final source = _FakeTimesheetsSource(
      onList: ({required orgId, required period, departmentId = '', cursor}) {
        if (phase == 'empty_ok') {
          return Future.value(
            HrTimesheetsListResponse(
              orgId: orgId,
              period: period,
              canReadEmployee: true,
              canReadDepartmentTimesheet: true,
              allowedDepartmentIds: const <String>[_deptA],
              complete: true,
              permissionsVersion: 'p7',
              items: const <HrTimesheetDeviationRow>[],
            ),
          );
        }
        if (phase == 'empty_denied') {
          return Future.value(
            HrTimesheetsListResponse(
              orgId: orgId,
              period: period,
              canReadEmployee: true,
              canReadDepartmentTimesheet: false,
              allowedDepartmentIds: const <String>[],
              complete: true,
              permissionsVersion: 'p7',
              items: const <HrTimesheetDeviationRow>[],
            ),
          );
        }
        if (phase == 'incomplete') {
          return Future.value(
            HrTimesheetsListResponse(
              orgId: orgId,
              period: period,
              canReadEmployee: true,
              canReadDepartmentTimesheet: true,
              allowedDepartmentIds: const <String>[_deptA],
              complete: false,
              nextCursor: 'cur_2',
              permissionsVersion: 'p7',
              items: const <HrTimesheetDeviationRow>[
                HrTimesheetDeviationRow(
                  rowId: 'ts_2',
                  orgId: _orgA,
                  period: '2026-03',
                  departmentId: _deptA,
                  departmentLabel: 'А',
                  employeeId: 'emp_e',
                  employeeLabel: 'Е',
                  contractId: 'ctr_t',
                  contractLabel: 'Т',
                  initialDaysMilli: '20000',
                  deviationDaysMilli: '1000',
                  basisOrderId: _basisSecretMarker,
                  basisAllowed: false,
                ),
              ],
            ),
          );
        }
        return staleCompleter.future;
      },
      onClarify: ({
        required orgId,
        required period,
        required departmentId,
        required rowId,
        required attemptKey,
      }) async => const HrTimesheetClarifyResult(
        orgId: _orgA,
        rowId: 'ts_2',
        departmentId: _deptA,
        attemptKey: 'k',
        basisAllowed: false,
        autoAccrualCount: '0',
        status: 'basis_denied',
      ),
      onReread: ({
        required orgId,
        required attemptKey,
        rowId = '',
        departmentId = '',
      }) async => null,
    );

    await controller.loadDeviations(
      source,
      orgId: _orgA,
      period: '2026-03',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, HrTimesheetsStatus.empty);
    expect(controller.canSelectMonthAndDepartment, isTrue);

    phase = 'empty_denied';
    await controller.loadDeviations(
      source,
      orgId: _orgA,
      period: '2026-03',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, HrTimesheetsStatus.forbidden);
    expect(controller.canSelectMonthAndDepartment, isFalse);

    phase = 'incomplete';
    await controller.loadDeviations(
      source,
      orgId: _orgA,
      period: '2026-03',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.isIncompleteSnapshot, isTrue);
    expect(controller.nextCursor, 'cur_2');
    await controller.requestClarification(
      source,
      orgId: _orgA,
      row: controller.visibleItems.first,
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.clarifyStatus, HrTimesheetClarifyStatus.basisDenied);
    expect(controller.visibleItems.first.basisOrderId, isNull);

    // Org switch while request is in flight discards stale response.
    phase = 'stale';
    final inflight = controller.loadDeviations(
      source,
      orgId: _orgA,
      period: '2026-03',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    controller.clearOnContextChange(orgId: _orgB, period: '2026-03', permissionsVersion: 'p8');
    staleCompleter.complete(
      const HrTimesheetsListResponse(
        orgId: _orgA,
        period: '2026-03',
        canReadEmployee: true,
        canReadDepartmentTimesheet: true,
        allowedDepartmentIds: <String>[_deptA],
        complete: true,
        permissionsVersion: 'p7',
        items: <HrTimesheetDeviationRow>[
          HrTimesheetDeviationRow(
            rowId: 'stale_row',
            orgId: _orgA,
            period: '2026-03',
            departmentId: _deptA,
            departmentLabel: 'А',
            employeeId: 'emp_e',
            employeeLabel: 'Е',
            contractId: 'ctr_t',
            contractLabel: 'Т',
            initialDaysMilli: '20000',
            deviationDaysMilli: '1000',
            basisOrderId: _basisSecretMarker,
          ),
        ],
      ),
    );
    await inflight;
    expect(controller.boundOrgId, _orgB);
    expect(controller.visibleItems, isEmpty);

    // Revocation wipes all state.
    controller.clearOnRevocation();
    expect(controller.status, HrTimesheetsStatus.forbidden);
    expect(controller.items, isEmpty);
    expect(controller.pendingAttemptKey, isEmpty);
  });

  testWidgets('system back closes detail panel and route revocation clears timesheets', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final navSections = <String>['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'];
    var rev = 'p7';
    var listCalls = 0;

    final source = _FakeTimesheetsSource(
      onList: ({required orgId, required period, departmentId = '', cursor}) async {
        listCalls++;
        return HrTimesheetsListResponse(
            orgId: orgId,
            period: '2026-03',
            canReadEmployee: true,
            canReadDepartmentTimesheet: true,
            allowedDepartmentIds: const <String>[_deptA],
            complete: true,
            permissionsVersion: rev,
            items: const <HrTimesheetDeviationRow>[
              HrTimesheetDeviationRow(
                rowId: 'ts_back',
                orgId: _orgA,
                period: '2026-03',
                departmentId: _deptA,
                departmentLabel: 'А',
                employeeId: 'emp_e',
                employeeLabel: 'Е',
                contractId: 'ctr_t',
                contractLabel: 'Т',
                initialDaysMilli: '20000',
                deviationDaysMilli: '1000',
                autoAccrualCount: '0',
              ),
            ],
          );
      },
      onClarify: ({
        required orgId,
        required period,
        required departmentId,
        required rowId,
        required attemptKey,
      }) async => const HrTimesheetClarifyResult(
        orgId: _orgA,
        rowId: 'ts_back',
        departmentId: _deptA,
        attemptKey: 'k',
        autoAccrualCount: '0',
        status: 'notified',
      ),
      onReread: ({
        required orgId,
        required attemptKey,
        rowId = '',
        departmentId = '',
      }) async => null,
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _hrShell(_orgA, permissionsVersion: rev, navSections: navSections),
        );
      }
      return (statusCode: 200, body: _hrPage(_orgA, permissionsVersion: rev));
    });

    await tester.pumpWidget(_wrapShell(transport: transport, orgId: _orgA, source: source));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('hr_go_timesheets_btn')));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('hr_open_timesheet_ts_back')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_timesheet_detail_ts_back')), findsOneWidget);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_timesheet_detail_ts_back')), findsNothing);
    expect(find.byKey(const ValueKey('hr_timesheets_view')), findsOneWidget);

    // Revocation p7 -> p8 on reload clears rows and never reveals old fields.
    rev = 'p8';
    await tester.tap(find.byKey(const ValueKey('hr_timesheets_reload_btn')));
    await tester.pumpAndSettle();
    expect(listCalls, 2);
    expect(find.byKey(const ValueKey('hr_timesheet_row_ts_back')), findsNothing);
    expect(find.byKey(const ValueKey('hr_timesheets_error')), findsOneWidget);

    // Cold start with only timesheets disabled blocks old link and hides button.
    navSections.remove('timesheets');
    await tester.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('timesheets_revoked_shell'),
        api: transport,
        orgId: _orgA,
        hrTimesheetsSource: source,
        initialSection: 'timesheets',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_timesheets_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_timesheets')), findsNothing);
    expect(find.byKey(const ValueKey('hr_go_timesheets_btn')), findsNothing);
    expect(listCalls, 2);
  });
}
