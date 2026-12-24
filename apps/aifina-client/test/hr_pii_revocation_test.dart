import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/hr_pii_cards_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _piiMarker = 'PASSPORT_SECRET_778899';

PersonaJson _hrShell(
  String orgId, {
  String permissionsVersion = 'p7',
  String lastDraft = '',
}) {
  const hr = <String, Object?>{
    'role': 'hr_payroll',
    'screenKey': 'hr_payroll',
    'title': 'Payroll Specialist',
    'navSections': <String>['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'],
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
    'help': <String>['Помощь по маскированию персональных данных.'],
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

final class _FakeHrPiiSource implements HrPiiCardsDataSource {
  _FakeHrPiiSource({required this.onList, required this.onOpen});

  final Future<HrEmployeesResponse> Function(String orgId, String filter, String? cursor) onList;
  final Future<HrEmployeeCardResponse> Function(
    String orgId,
    String employeeId,
    String? revealPurpose,
  ) onOpen;

  @override
  Future<HrEmployeesResponse> loadEmployees({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 50,
  }) => onList(orgId, filter, cursor);

  @override
  Future<HrEmployeeCardResponse> openEmployeeCard({
    required String orgId,
    required String employeeId,
    String? revealPurpose,
  }) => onOpen(orgId, employeeId, revealPurpose);
}

HrEmployeeSummary _empE({String orgId = _orgA}) => HrEmployeeSummary(
  employeeId: 'emp_E',
  orgId: orgId,
  maskedLabel: 'Сотрудник Е***',
  departmentLabel: 'Отдел расчёта',
  maskedIdentifier: '****-**89',
);

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.physicalSize = Size(width, 900);
  t.view.devicePixelRatio = 1.0;
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
}

Future<void> _pumpShell(
  WidgetTester t, {
  Key? key,
  required PersonaTransport api,
  required String orgId,
  HrPiiCardsDataSource? source,
}) async {
  await t.pumpWidget(
    AfDualPersonaShell(
      key: key,
      api: api,
      orgId: orgId,
      hrPiiSource: source,
      account: const Text('Account Card'),
    ),
  );
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured HR PII source stays fail-closed without owner or lastDraft leak', (t) async {
    await _setWidth(t, 1366);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _hrShell(_orgA, lastDraft: 'doc_OLD_DRAFT_HR'));
      }
      return (statusCode: 200, body: _hrPage(_orgA));
    });

    await _pumpShell(t, api: api, orgId: _orgA);
    expect(find.textContaining('doc_OLD_DRAFT_HR'), findsNothing);
    expect(find.textContaining('Owner Cockpit'), findsNothing);

    await t.tap(find.byKey(const ValueKey('shell_nav_pii_cards')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_pii_unconfigured')), findsOneWidget);
    expect(find.text(kHrPiiUnconfiguredMsg), findsOneWidget);
  });

  testWidgets('Z215: p7->p8 revocation before reveal wipes card, history, hints, preview and exposes only safe ref', (t) async {
    await _setWidth(t, 1367);
    final api = _makeTransport(({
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

    var revokedToP8 = false;
    Completer<HrEmployeeCardResponse>? pendingReveal;
    final source = _FakeHrPiiSource(
      onList: (orgId, filter, cursor) async {
        if (revokedToP8) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:forbidden',
            title: 'Forbidden',
            status: 403,
            detail: 'contains $_piiMarker must never render',
            code: 'aifina.auth.permission_denied',
            retryable: false,
            traceId: 'trc_hr_p8',
          );
        }
        return HrEmployeesResponse(
          orgId: orgId,
          canReadEmployee: true,
          canReadPii: true,
          complete: true,
          permissionsVersion: 'p7',
          items: <HrEmployeeSummary>[_empE(orgId: orgId)],
        );
      },
      onOpen: (orgId, employeeId, revealPurpose) async {
        if (revealPurpose != null && pendingReveal != null) {
          return pendingReveal.future;
        }
        return HrEmployeeCardResponse(
          employeeId: employeeId,
          orgId: orgId,
          canReadEmployee: true,
          canReadPii: true,
          permissionsVersion: revokedToP8 ? 'p8' : 'p7',
          maskedName: 'Сотрудник Е***',
          maskedIdentifier: '****-**89',
          revealAllowed: !revokedToP8 && revealPurpose != null,
          revealedFieldLabel: 'Паспорт',
          revealedFieldValue: !revokedToP8 && revealPurpose != null ? _piiMarker : '',
          historyEntries: !revokedToP8 && revealPurpose != null ? const <String>[_piiMarker] : const <String>[],
          searchHints: !revokedToP8 && revealPurpose != null ? const <String>[_piiMarker] : const <String>[],
          previewText: !revokedToP8 && revealPurpose != null ? _piiMarker : '',
        );
      },
    );

    await _pumpShell(t, api: api, orgId: _orgA, source: source);
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_nav_pii_cards')));
    await t.pumpAndSettle();
    expect(find.text('Раздел · Сотрудники'), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_employee_row_emp_E')), findsOneWidget);
    expect(find.textContaining(_piiMarker), findsNothing);

    await t.tap(find.byKey(const ValueKey('hr_open_employee_emp_E')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_card_masked_name')), findsOneWidget);
    expect(find.textContaining(_piiMarker), findsNothing);

    // Request reveal, then revoke p7 -> p8 before response arrives.
    pendingReveal = Completer<HrEmployeeCardResponse>();
    await t.tap(find.byKey(const ValueKey('hr_reveal_field_btn')));
    await t.pump();

    revokedToP8 = true;
    pendingReveal.completeError(
      const ProblemDetails(
        type: 'urn:aifina:problem:forbidden',
        title: 'Forbidden',
        status: 403,
        detail: 'contains $_piiMarker must never render',
        code: 'aifina.auth.permission_denied',
        retryable: false,
        traceId: 'trc_hr_p8',
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('hr_pii_error')), findsOneWidget);
    expect(find.textContaining('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.textContaining('trc_hr_p8'), findsOneWidget);
    expect(find.textContaining(_piiMarker), findsNothing);
    expect(find.byKey(const ValueKey('hr_card_panel_emp_E')), findsNothing);
    expect(find.byKey(const ValueKey('hr_pii_items')), findsNothing);

    // Repeat request under p8 never restores old revealed value.
    await t.tap(find.byKey(const ValueKey('hr_pii_reload_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining(_piiMarker), findsNothing);
    expect(find.byKey(const ValueKey('hr_pii_error')), findsOneWidget);
  });

  testWidgets('empty filter step, denied reveal, system back focus return, 403/503, org switch, collapse', (t) async {
    await _setWidth(t, 1366);
    var shellStatus = 200;
    var activeServerOrgId = _orgA;
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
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
              'traceId': 'trc_pre_hr_403',
            },
          );
        }
        return (statusCode: 200, body: _hrShell(activeServerOrgId));
      }
      return (statusCode: 200, body: _hrPage(activeServerOrgId));
    });

    shellStatus = 403;
    await _pumpShell(t, api: api, orgId: _orgA);
    expect(find.byKey(const ValueKey('hr_pii_items')), findsNothing);
    shellStatus = 200;

    var mode = 'empty';
    Completer<HrEmployeesResponse>? delayedOrgA;
    final source = _FakeHrPiiSource(
      onList: (orgId, filter, cursor) async {
        if (mode == '503') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:unavailable',
            title: 'Service Unavailable',
            status: 503,
            detail: 'secret $_piiMarker suppressed',
            code: 'aifina.infra.upstream_unavailable',
            retryable: true,
            traceId: 'trc_hr_503',
          );
        }
        if (orgId == _orgA && delayedOrgA != null) return delayedOrgA.future;
        if (orgId == _orgB) {
          return const HrEmployeesResponse(
            orgId: _orgB,
            canReadEmployee: true,
            canReadPii: true,
            complete: true,
            permissionsVersion: 'p7',
            items: <HrEmployeeSummary>[
              HrEmployeeSummary(
                employeeId: 'emp_B1',
                orgId: _orgB,
                maskedLabel: 'Сотрудник Б***',
                departmentLabel: 'Финансы Б',
                maskedIdentifier: '****-**01',
              ),
            ],
          );
        }
        return HrEmployeesResponse(
          orgId: _orgA,
          canReadEmployee: true,
          canReadPii: true,
          complete: true,
          permissionsVersion: 'p7',
          items: mode == 'empty' ? const <HrEmployeeSummary>[] : <HrEmployeeSummary>[_empE()],
        );
      },
      onOpen: (orgId, employeeId, revealPurpose) async => HrEmployeeCardResponse(
        employeeId: employeeId,
        orgId: orgId,
        canReadEmployee: true,
        canReadPii: true,
        permissionsVersion: 'p7',
        maskedName: 'Сотрудник Е***',
        maskedIdentifier: '****-**89',
        revealAllowed: false,
        revealedFieldLabel: 'Паспорт',
        revealedFieldValue: _piiMarker,
        historyEntries: const <String>[_piiMarker],
        searchHints: const <String>[_piiMarker],
        previewText: _piiMarker,
      ),
    );

    await _pumpShell(t, key: const ValueKey('hr_shell_live'), api: api, orgId: _orgA, source: source);
    await t.tap(find.byKey(const ValueKey('shell_nav_pii_cards')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_pii_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('hr_change_filter_btn')), findsOneWidget);

    mode = '503';
    await t.tap(find.byKey(const ValueKey('hr_change_filter_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_pii_error')), findsOneWidget);
    expect(find.textContaining('trc_hr_503'), findsOneWidget);
    expect(find.textContaining(_piiMarker), findsNothing);

    mode = 'ok';
    await t.tap(find.byKey(const ValueKey('hr_pii_reload_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('hr_open_employee_emp_E')));
    await t.pumpAndSettle();

    // Denied reveal never shows plaintext in card, history, hints, or preview.
    await t.tap(find.byKey(const ValueKey('hr_reveal_field_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_card_reveal_denied')), findsOneWidget);
    expect(find.textContaining(_piiMarker), findsNothing);

    // System back closes card and restores focus to originating row button.
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_card_panel_emp_E')), findsNothing);
    final btnCtx = t.element(find.byKey(const ValueKey('hr_open_employee_emp_E')));
    expect(Focus.of(btnCtx).hasFocus, isTrue);

    // Late orgA response after switching to orgB is dropped.
    delayedOrgA = Completer<HrEmployeesResponse>();
    await t.tap(find.byKey(const ValueKey('hr_pii_reload_btn')));
    await t.pump();
    activeServerOrgId = _orgB;
    await _pumpShell(t, key: const ValueKey('hr_shell_live'), api: api, orgId: _orgB, source: source);
    await t.tap(find.byKey(const ValueKey('shell_nav_pii_cards')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_employee_row_emp_B1')), findsOneWidget);

    delayedOrgA.complete(
      HrEmployeesResponse(
        orgId: _orgA,
        canReadEmployee: true,
        canReadPii: true,
        complete: true,
        permissionsVersion: 'p7',
        items: <HrEmployeeSummary>[_empE()],
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('hr_employee_row_emp_E')), findsNothing);
    expect(find.byKey(const ValueKey('hr_employee_row_emp_B1')), findsOneWidget);

    // Collapse clears protected view on the very first wake frame before re-verification.
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pump();
    expect(find.byKey(const ValueKey('hr_pii_cards_view')), findsNothing);
    expect(find.byKey(const ValueKey('hr_pii_items')), findsNothing);
    expect(find.byKey(const ValueKey('hr_card_panel_emp_E')), findsNothing);
  });

  test('hr_pii_cards_view has no Material import', () {
    expect(
      File('lib/src/shell/hr_pii_cards_view.dart').readAsStringSync().contains('package:flutter/material.dart'),
      isFalse,
    );
  });
}
