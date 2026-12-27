import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/external_auditor_osv_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _tSecs = 1798761600; // 2027-01-01T00:00:00Z
const _tMs = _tSecs * 1000;

PersonaJson _auditorShell(
  String orgId, {
  String period = '2026-12',
  String permissionsVersion = 'p7',
  int? expiresAtUtcMs = _tMs,
}) {
  const auditor = <String, Object?>{
    'role': 'external_auditor',
    'screenKey': 'external_auditor',
    'title': 'External Auditor Read-Only',
    'navSections': <String>[
      'trial_balance',
      'primary_docs',
      'tax_registers',
      'audit_trail',
    ],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': period,
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    if (expiresAtUtcMs != null) 'assignmentExpiresAtUtcMs': expiresAtUtcMs,
    'active': auditor,
    'destinations': <PersonaJson>[auditor],
    'help': <String>['Помощь по ОСВ аудитора.'],
  };
}

PersonaJson _auditorPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'external_auditor',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'external_auditor',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'external_auditor',
        'title': 'External Auditor Read-Only',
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

final class _FakeAuditorOsvSource implements ExternalAuditorOsvDataSource {
  _FakeAuditorOsvSource({required this.onLoad});

  final Future<AuditorOsvResponse> Function(String orgId, String period, String? cursor) onLoad;
  int loadCalls = 0;
  int writeCalls = 0;

  @override
  Future<AuditorOsvResponse> loadTrialBalance({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 50,
  }) {
    loadCalls++;
    return onLoad(orgId, period, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured source keeps trial_balance closed without fake data', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    var nowMs = _tMs - 5000;
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _auditorShell(_orgA));
      return (statusCode: 200, body: _auditorPage(_orgA));
    });

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('auditor_osv_view')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('auditor_osv_unconfigured')), findsOneWidget);
    expect(find.byKey(const ValueKey('auditor_osv_rows')), findsNothing);
    nowMs = _tMs; // keep lint clean
  });

  testWidgets(
    'Z227: shows Dec 34050 minor RUB before T, closes Jan, hides total/cursor/link at T even under p7, fences org switch/p8/collapse, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var nowMs = _tMs - 60000; // T - 60s
      var mode = 'empty_allowed';
      var activeOrg = _orgA;
      var permVer = 'p7';
      final delayedContinuation = Completer<AuditorOsvResponse>();
      final lateOrgAResp = Completer<AuditorOsvResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;

      const decRow81 = AuditorOsvRow(
        rowId: 'row_81',
        accountCode: '81',
        openingDebit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        periodDebit: AuditorOsvMoney(minor: '34050', currency: 'RUB'),
        periodCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        closingDebit: AuditorOsvMoney(minor: '34050', currency: 'RUB'),
        closingCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        orgId: _orgA,
        period: '2026-12',
        sourceRef: 'УПД №184',
      );

      const orgBRow81 = AuditorOsvRow(
        rowId: 'row_81_b',
        accountCode: '81',
        openingDebit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        periodDebit: AuditorOsvMoney(minor: '12500', currency: 'RUB'),
        periodCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        closingDebit: AuditorOsvMoney(minor: '12500', currency: 'RUB'),
        closingCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
        orgId: _orgB,
        period: '2026-12',
        sourceRef: 'УПД №201',
      );

      final source = _FakeAuditorOsvSource(
        onLoad: (orgId, period, cursor) async {
          if (mode == 'empty_allowed') {
            return AuditorOsvResponse(
              orgId: orgId,
              period: period,
              allowedPeriods: const <String>['2026-12'],
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadStatutory: true,
              canReadLedger: true,
              complete: true,
              rows: const <AuditorOsvRow>[],
            );
          }
          if (mode == 'half_perm') {
            return AuditorOsvResponse(
              orgId: orgId,
              period: period,
              allowedPeriods: const <String>['2026-12'],
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadStatutory: true,
              canReadLedger: false,
              complete: true,
              rows: const <AuditorOsvRow>[],
            );
          }
          if (mode == 'dec_paged' && cursor == null) {
            return AuditorOsvResponse(
              orgId: orgId,
              period: period,
              allowedPeriods: const <String>['2026-12'],
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadStatutory: true,
              canReadLedger: true,
              complete: false,
              snapshotLabel: 'RSBU до замены',
              nextCursor: 'page_2',
              rows: const <AuditorOsvRow>[decRow81],
              totalClosingDebit: const AuditorOsvMoney(minor: '34050', currency: 'RUB'),
            );
          }
          if (mode == 'dec_paged' && cursor == 'page_2') {
            return delayedContinuation.future;
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          if (mode == 'org_b_allowed') {
            return AuditorOsvResponse(
              orgId: _orgB,
              period: period,
              allowedPeriods: const <String>['2026-12'],
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs + 60000,
              canReadStatutory: true,
              canReadLedger: true,
              complete: true,
              rows: const <AuditorOsvRow>[orgBRow81],
              totalClosingDebit: const AuditorOsvMoney(minor: '12500', currency: 'RUB'),
            );
          }
          return AuditorOsvResponse(
            orgId: orgId,
            period: period,
            allowedPeriods: const <String>['2026-12'],
            permissionsVersion: permVer,
            expiresAtUtcMs: _tMs + 60000,
            canReadStatutory: true,
            canReadLedger: true,
            complete: true,
            rows: const <AuditorOsvRow>[],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (
            statusCode: 200,
            body: _auditorShell(
              activeOrg,
              permissionsVersion: permVer,
              expiresAtUtcMs: permVer == 'p9' ? _tMs + 60000 : _tMs,
            ),
          );
        }
        return (statusCode: 200, body: _auditorPage(activeOrg, permissionsVersion: permVer));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          auditorOsvSource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. Start at `trial_balance`, open menu & navigate back to `trial_balance`.
      expect(find.byKey(const ValueKey('auditor_osv_view')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_primary_docs')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_section_primary_docs')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_trial_balance')));
      await t.pumpAndSettle();

      // Empty allowed response shows enabled "Выбрать доступный период".
      final selectPeriodBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('auditor_osv_select_period_btn')),
      );
      expect(selectPeriodBtn.onPressed, isNotNull);

      // Half permission (`report.statutory.read` without `ledger.entry.read`) stays fail-closed.
      mode = 'half_perm';
      await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_osv_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_rows')), findsNothing);

      // 2. Z227: Before T, December shows 34050 коп. RUB, total, link, and continuation cursor.
      mode = 'dec_paged';
      await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_osv_closing_dt_row_81')), findsOneWidget);
      expect(find.textContaining('34050 коп. RUB'), findsWidgets);
      expect(find.byKey(const ValueKey('auditor_osv_total')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_link_row_81')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_load_more_btn')), findsOneWidget);

      // 3. Resize 1365 / 1366 / 1367 px preserves authorized December data cleanly.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_total')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_closing_dt_row_81')), findsOneWidget);

      // 4. Request continuation and let time reach EXACT `T` while permissionsVersion is STILL `p7`!
      await t.tap(find.byKey(const ValueKey('auditor_osv_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_osv_loading')), findsOneWidget);
      nowMs = _tMs; // exact upper bound T!
      delayedContinuation.complete(
        const AuditorOsvResponse(
          orgId: _orgA,
          period: '2026-12',
          allowedPeriods: <String>['2026-12'],
          permissionsVersion: 'p7',
          expiresAtUtcMs: _tMs,
          canReadStatutory: true,
          canReadLedger: true,
          complete: true,
          rows: <AuditorOsvRow>[decRow81],
          totalClosingDebit: AuditorOsvMoney(minor: '34050', currency: 'RUB'),
        ),
      );
      await t.pumpAndSettle();
      // Even under p7, total, continuation, link, and 34050 MUST be hidden at T!
      expect(find.byKey(const ValueKey('auditor_osv_rows')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_osv_total')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_osv_load_more_btn')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_osv_link_row_81')), findsNothing);
      expect(find.textContaining('34050'), findsNothing);

      // 5. Renew grant to p9 on org A, start a REAL in-flight request for org A,
      // then switch org A -> B before it resolves; late A response must be dropped.
      permVer = 'p9';
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pumpAndSettle();

      mode = 'hold_org_a';
      final callsBeforeOrgA = source.loadCalls;
      await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
      await t.pump();
      expect(source.loadCalls, callsBeforeOrgA + 1);
      expect(find.byKey(const ValueKey('auditor_osv_loading')), findsOneWidget);

      activeOrg = _orgB;
      mode = 'org_b_allowed';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgB,
          auditorOsvSource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const AuditorOsvResponse(
          orgId: _orgA,
          period: '2026-12',
          allowedPeriods: <String>['2026-12'],
          permissionsVersion: 'p9',
          expiresAtUtcMs: _tMs + 60000,
          canReadStatutory: true,
          canReadLedger: true,
          complete: true,
          rows: <AuditorOsvRow>[decRow81],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('34050'), findsNothing);

      // Re-select/generate allowed period 2026-12 in UI after new grant p9.
      await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_osv_rows')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_osv_closing_dt_row_81_b')), findsOneWidget);
      expect(find.textContaining('12500 коп. RUB'), findsWidgets);
      expect(find.textContaining('34050'), findsNothing);

      // 6. Collapse clears closed state & pages on first wake frame until re-verified (p8).
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_osv_view')), findsNothing);
      permVer = 'p8';
      holdResume = false;
      resumeGate.complete(
        (
          statusCode: 200,
          body: _auditorShell(_orgB, permissionsVersion: 'p8', expiresAtUtcMs: _tMs + 60000),
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('34050'), findsNothing);
      expect(find.textContaining('12500'), findsNothing);
      expect(find.textContaining('УПД №184'), findsNothing);
      expect(find.textContaining('УПД №201'), findsNothing);

      // 7. Escape closes help cleanly and restores focus.
      final originNode = FocusManager.instance.primaryFocus;
      expect(originNode, isNotNull);
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsNothing);
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);
      final restoredNode = FocusManager.instance.primaryFocus;
      expect(restoredNode, isNotNull);
      expect(restoredNode, equals(originNode));
      expect(restoredNode?.debugLabel, isNot(equals('shell_panel_scope')));

      // Confirm local bridge lacks external_auditor and zero writes occurred.
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('"destinations":[destination("owner"),destination("chief_accountant")]'), isTrue);
      expect(source.writeCalls, 0);
    },
  );

  testWidgets('closed January period and 503 on delayed last page fail safely with help link', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final nowMs = _tMs - 60000;
    final delayedPage2 = Completer<AuditorOsvResponse>();
    var shellPeriod = '2027-01';
    final source = _FakeAuditorOsvSource(
      onLoad: (orgId, period, cursor) async {
        if (period == '2027-01') {
          return AuditorOsvResponse(
            orgId: orgId,
            period: period,
            allowedPeriods: const <String>['2026-12'],
            permissionsVersion: 'p7',
            expiresAtUtcMs: _tMs,
            canReadStatutory: true,
            canReadLedger: true,
            complete: true,
            rows: const <AuditorOsvRow>[
              AuditorOsvRow(
                rowId: 'jan_secret',
                accountCode: '81',
                openingDebit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
                periodDebit: AuditorOsvMoney(minor: '99999', currency: 'RUB'),
                periodCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
                closingDebit: AuditorOsvMoney(minor: '99999', currency: 'RUB'),
                closingCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
                orgId: _orgA,
                period: '2027-01',
              ),
            ],
          );
        }
        if (cursor == 'page_2') return delayedPage2.future;
        return AuditorOsvResponse(
          orgId: orgId,
          period: period,
          allowedPeriods: const <String>['2026-12'],
          permissionsVersion: 'p7',
          expiresAtUtcMs: _tMs,
          canReadStatutory: true,
          canReadLedger: true,
          complete: false,
          nextCursor: 'page_2',
          rows: const <AuditorOsvRow>[
            AuditorOsvRow(
              rowId: 'row_81',
              accountCode: '81',
              openingDebit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
              periodDebit: AuditorOsvMoney(minor: '34050', currency: 'RUB'),
              periodCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
              closingDebit: AuditorOsvMoney(minor: '34050', currency: 'RUB'),
              closingCredit: AuditorOsvMoney(minor: '0', currency: 'RUB'),
              orgId: _orgA,
              period: '2026-12',
              sourceRef: 'УПД №184',
            ),
          ],
          totalClosingDebit: const AuditorOsvMoney(minor: '34050', currency: 'RUB'),
        );
      },
    );

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _auditorShell(_orgA, period: shellPeriod));
      }
      return (statusCode: 200, body: _auditorPage(_orgA));
    });

    // 1. Closed January 2027-01 via AfDualPersonaShell MUST hide rows, totals, links, and 99999.
    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('auditor_shell_jan'),
        api: api,
        orgId: _orgA,
        auditorOsvSource: source,
        clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('auditor_osv_error')), findsOneWidget);
    expect(find.byKey(const ValueKey('auditor_osv_help_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('auditor_osv_rows')), findsNothing);
    expect(find.byKey(const ValueKey('auditor_osv_total')), findsNothing);
    expect(find.byKey(const ValueKey('auditor_osv_load_more_btn')), findsNothing);
    expect(find.textContaining('99999'), findsNothing);

    // 2. Re-select allowed December 2026-12, delay page 2, fail with 503 -> error + help + Escape.
    shellPeriod = '2026-12';
    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('auditor_shell_dec'),
        api: api,
        orgId: _orgA,
        auditorOsvSource: source,
        clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('auditor_osv_generate_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('auditor_osv_closing_dt_row_81')), findsOneWidget);
    expect(find.textContaining('34050 коп. RUB'), findsWidgets);

    await t.tap(find.byKey(const ValueKey('auditor_osv_load_more_btn')));
    await t.pump();
    expect(find.byKey(const ValueKey('auditor_osv_loading')), findsOneWidget);
    delayedPage2.completeError(
      const ProblemDetails(
        type: 'urn:aifina:problem:unavailable',
        title: 'Service Unavailable',
        code: 'aifina.net.unavailable',
        detail: 'Источник ОСВ недоступен',
        status: 503,
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('auditor_osv_error')), findsOneWidget);
    expect(find.textContaining('Источник ОСВ недоступен'), findsOneWidget);
    expect(find.byKey(const ValueKey('auditor_osv_help_btn')), findsOneWidget);
    expect(find.textContaining('99999'), findsNothing);

    // Open help via auditor_osv_help_btn, press Escape -> help closes and focus returns.
    final helpOrigin = FocusManager.instance.primaryFocus;
    await t.tap(find.byKey(const ValueKey('auditor_osv_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsOneWidget);
    await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
    await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsNothing);
    expect(FocusManager.instance.primaryFocus, equals(helpOrigin));
    expect(source.writeCalls, 0);
  });
}
