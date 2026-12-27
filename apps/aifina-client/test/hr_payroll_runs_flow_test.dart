import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/hr_payroll_runs_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _basisSecret = 'PAYROLL_BASIS_SECRET_H1';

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
    'help': <String>['Помощь по расчёту зарплаты.'],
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

final class _FakePayrollRunsSource implements HrPayrollRunsDataSource {
  _FakePayrollRunsSource({
    required this.onList,
    required this.onPreview,
    required this.onReread,
  });

  final Future<HrPayrollRunsResponse> Function({
    required String orgId,
    required String period,
    String? cursor,
  }) onList;

  final Future<HrPayrollPreviewResult> Function({
    required String orgId,
    required String period,
    required String rowId,
    required String attemptKey,
  }) onPreview;

  final Future<HrPayrollPreviewResult?> Function({
    required String orgId,
    required String attemptKey,
    String rowId,
  }) onReread;

  @override
  Future<HrPayrollRunsResponse> listRuns({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 25,
  }) => onList(orgId: orgId, period: period, cursor: cursor);

  @override
  Future<HrPayrollPreviewResult> previewPayroll({
    required String orgId,
    required String period,
    required String rowId,
    required String attemptKey,
  }) => onPreview(orgId: orgId, period: period, rowId: rowId, attemptKey: attemptKey);

  @override
  Future<HrPayrollPreviewResult?> rereadPreview({
    required String orgId,
    required String attemptKey,
    String rowId = '',
  }) => onReread(orgId: orgId, attemptKey: attemptKey, rowId: rowId);
}

void main() {
  testWidgets('unconfigured payroll_runs fails closed without owner or lastDraft leak', (tester) async {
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
        return (statusCode: 200, body: _hrShell(_orgA, lastDraft: 'STALE_PAYROLL_DRAFT'));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        initialSection: 'payroll_runs',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_payroll_runs_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_payroll_runs_unconfigured')), findsOneWidget);
    expect(find.textContaining('standalone_owner'), findsNothing);
    expect(find.textContaining('STALE_PAYROLL_DRAFT'), findsNothing);
    final btn = tester.widget<AfButton>(find.byKey(const ValueKey('hr_preview_payroll_btn')));
    expect(btn.onPressed, isNull);
  });

  testWidgets('Z214 April diff for March, basis H1 drilldown, unknown outcome recovery, resize, and back', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var previewCalls = 0;
    var rereadCalls = 0;
    var capturedAttemptKey = '';

    final source = _FakePayrollRunsSource(
      onList: ({required orgId, required period, cursor}) async => HrPayrollRunsResponse(
        orgId: orgId,
        period: '2026-04',
        canReadSummary: true,
        canReadSensitive: true,
        canCalculate: true,
        complete: true,
        permissionsVersion: 'p7',
        items: const <HrPayrollRunRow>[
          HrPayrollRunRow(
            rowId: 'pr_e_t',
            orgId: _orgA,
            postingPeriod: '2026-04',
            sourcePeriod: '2026-03',
            runVersion: 'v2',
            employeeId: 'emp_e',
            employeeLabel: 'Сотрудник Е',
            contractId: 'ctr_t',
            contractLabel: 'Т',
            previousAmountMinor: '2000000',
            newAmountMinor: '1900000',
            deltaAmountMinor: '-100000',
            previousDaysMilli: '20000',
            newDaysMilli: '19000',
            basisOrderId: 'H1',
            basisAllowed: true,
            awaitingDecision: true,
            autoWithholdCount: '0',
            repeatAccrualCount: '0',
            signatureCount: '0',
          ),
        ],
      ),
      onPreview: ({required orgId, required period, required rowId, required attemptKey}) async {
        previewCalls++;
        capturedAttemptKey = attemptKey;
        throw const ProblemDetails(
          status: 503,
          type: 'urn:aifina:problem:unavailable',
          code: 'aifina.net.unavailable',
          title: 'Unavailable',
          detail: 'connection dropped',
          retryable: true,
        );
      },
      onReread: ({required orgId, required attemptKey, rowId = ''}) async {
        rereadCalls++;
        expect(attemptKey, capturedAttemptKey);
        return const HrPayrollPreviewResult(
          orgId: _orgA,
          rowId: 'pr_e_t',
          attemptKey: 'pr_prev_1_pr_e_t',
          receiptRef: 'rcpt_pr_001',
          runVersion: 'v2',
          basisOrderId: 'H1',
          basisAllowed: true,
          previousAmountMinor: '2000000',
          newAmountMinor: '1900000',
          deltaAmountMinor: '-100000',
          previousDaysMilli: '20000',
          newDaysMilli: '19000',
          awaitingDecision: true,
          autoWithholdCount: '0',
          repeatAccrualCount: '0',
          signatureCount: '0',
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

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        hrPayrollRunsSource: source,
        initialSection: 'payroll_runs',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_payroll_row_pr_e_t')), findsOneWidget);
    expect(find.textContaining('2000000 коп.'), findsOneWidget);
    expect(find.textContaining('1900000 коп.'), findsOneWidget);
    expect(find.textContaining('-100000 коп.'), findsOneWidget);
    expect(find.textContaining('20000 тыс. дн.'), findsOneWidget);
    expect(find.textContaining('19000 тыс. дн.'), findsOneWidget);
    expect(find.textContaining('Ожидает решения'), findsOneWidget);
    expect(find.textContaining('Удержаний: 0'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('hr_open_payroll_pr_e_t')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('hr_payroll_open_basis_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_payroll_basis_pr_e_t')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('hr_preview_payroll_btn')));
    await tester.pumpAndSettle();
    expect(previewCalls, 1);
    expect(find.byKey(const ValueKey('hr_payroll_runs_unknown_outcome')), findsOneWidget);

    // Resize 1366 -> 1367 px keeps attemptKey intact and primary button locked.
    tester.view.physicalSize = const Size(1367, 900);
    await tester.pumpAndSettle();
    expect(find.textContaining(capturedAttemptKey), findsOneWidget);
    expect(
      tester.widget<AfButton>(find.byKey(const ValueKey('hr_preview_payroll_btn'))).onPressed,
      isNull,
    );

    await tester.tap(find.byKey(const ValueKey('hr_payroll_runs_reread_btn')));
    await tester.pumpAndSettle();
    expect(rereadCalls, 1);
    expect(find.byKey(const ValueKey('hr_payroll_runs_preview_status')), findsOneWidget);

    // System back closes basis first, then detail panel.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_payroll_basis_pr_e_t')), findsNothing);
    expect(find.byKey(const ValueKey('hr_payroll_detail_pr_e_t')), findsOneWidget);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_payroll_detail_pr_e_t')), findsNothing);
  });

  test('empty gate, incomplete snapshot, basis denial, stale org response, and p8 revocation', () async {
    final controller = HrPayrollRunsController();
    final staleCompleter = Completer<HrPayrollRunsResponse>();
    var phase = 'empty_ok';

    final source = _FakePayrollRunsSource(
      onList: ({required orgId, required period, cursor}) {
        if (phase == 'empty_ok') {
          return Future.value(
            HrPayrollRunsResponse(
              orgId: orgId,
              period: period,
              canReadSummary: true,
              canReadSensitive: false,
              canCalculate: false,
              complete: true,
              permissionsVersion: 'p7',
              items: const <HrPayrollRunRow>[],
            ),
          );
        }
        if (phase == 'empty_denied') {
          return Future.value(
            HrPayrollRunsResponse(
              orgId: orgId,
              period: period,
              canReadSummary: false,
              canReadSensitive: false,
              canCalculate: false,
              complete: true,
              permissionsVersion: 'p7',
              items: const <HrPayrollRunRow>[],
            ),
          );
        }
        if (phase == 'incomplete') {
          return Future.value(
            HrPayrollRunsResponse(
              orgId: orgId,
              period: period,
              canReadSummary: true,
              canReadSensitive: true,
              canCalculate: true,
              complete: false,
              nextCursor: 'cur_2',
              permissionsVersion: 'p7',
              items: const <HrPayrollRunRow>[
                HrPayrollRunRow(
                  rowId: 'pr_1',
                  orgId: _orgA,
                  postingPeriod: '2026-04',
                  sourcePeriod: '2026-03',
                  runVersion: 'v1',
                  employeeId: 'e',
                  employeeLabel: 'Е',
                  contractId: 't',
                  contractLabel: 'Т',
                  previousAmountMinor: '2000000',
                  newAmountMinor: '1900000',
                  deltaAmountMinor: '-100000',
                  previousDaysMilli: '20000',
                  newDaysMilli: '19000',
                  basisOrderId: _basisSecret,
                  basisAllowed: false,
                ),
              ],
            ),
          );
        }
        return staleCompleter.future;
      },
      onPreview: ({required orgId, required period, required rowId, required attemptKey}) async =>
          const HrPayrollPreviewResult(
            orgId: _orgA,
            rowId: 'pr_1',
            attemptKey: 'k',
            basisAllowed: false,
          ),
      onReread: ({required orgId, required attemptKey, rowId = ''}) async => null,
    );

    await controller.loadRuns(
      source,
      orgId: _orgA,
      period: '2026-04',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, HrPayrollRunsStatus.empty);
    expect(controller.canReadSummary, isTrue);

    phase = 'empty_denied';
    await controller.loadRuns(
      source,
      orgId: _orgA,
      period: '2026-04',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, HrPayrollRunsStatus.forbidden);

    phase = 'incomplete';
    await controller.loadRuns(
      source,
      orgId: _orgA,
      period: '2026-04',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.isIncompleteSnapshot, isTrue);
    await controller.previewPayroll(
      source,
      orgId: _orgA,
      row: controller.visibleItems.first,
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.previewStatus, HrPayrollPreviewStatus.basisDenied);
    expect(controller.visibleItems.first.basisOrderId, isNull);

    phase = 'stale';
    final inflight = controller.loadRuns(
      source,
      orgId: _orgA,
      period: '2026-04',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    controller.clearOnContextChange(orgId: _orgB, period: '2026-04', permissionsVersion: 'p8');
    staleCompleter.complete(
      const HrPayrollRunsResponse(
        orgId: _orgA,
        period: '2026-04',
        canReadSummary: true,
        canReadSensitive: true,
        canCalculate: true,
        complete: true,
        permissionsVersion: 'p7',
        items: <HrPayrollRunRow>[
          HrPayrollRunRow(
            rowId: 'stale',
            orgId: _orgA,
            postingPeriod: '2026-04',
            sourcePeriod: '2026-03',
            runVersion: 'v1',
            employeeId: 'e',
            employeeLabel: 'Е',
            contractId: 't',
            contractLabel: 'Т',
            previousAmountMinor: '2000000',
            newAmountMinor: '1900000',
            deltaAmountMinor: '-100000',
            previousDaysMilli: '20000',
            newDaysMilli: '19000',
          ),
        ],
      ),
    );
    await inflight;
    expect(controller.boundOrgId, _orgB);
    expect(controller.visibleItems, isEmpty);

    controller.clearOnRevocation();
    expect(controller.status, HrPayrollRunsStatus.forbidden);
    expect(controller.items, isEmpty);
    expect(controller.pendingAttemptKey, isEmpty);
  });

  testWidgets('disabling only payroll_runs blocks old link and hides payroll view', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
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
        return (
          statusCode: 200,
          body: _hrShell(_orgA, navSections: const <String>['hr_orders', 'timesheets', 'pii_cards']),
        );
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        initialSection: 'payroll_runs',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_payroll_runs_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_payroll_runs')), findsNothing);
  });
}
