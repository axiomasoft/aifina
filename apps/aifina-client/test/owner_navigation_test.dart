import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const _approvalId = 'doc_01J00000000000000000000077';
const _unregisteredSection = 'unknown_custom_panel';

UiSchemaV2 _minimalSchema() => UiSchemaV2.fromValidatedJson(<String, Object?>{
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': 'ledger.manual_memo',
  'title': 'Manual Memo',
  'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': <Object?>[]},
});

PersonaJson _fixtureOwnerScreen({bool empty = false}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  if (empty) {
    screen['bindings'] = <String, Object?>{};
  }
  return screen;
}

PersonaJson _sampleApproval() => <String, Object?>{
  'requestState': 'pending',
  'arguments': <String, Object?>{'cost_account': 'services'},
  'bucket': 'urgent',
  'proposal': <String, Object?>{
    'targetId': _approvalId,
    'preview': <String, Object?>{
      'before': <String, Object?>{'minor': '100000', 'currency': 'RUB'},
      'after': <String, Object?>{'minor': '250000', 'currency': 'RUB'},
    },
  },
};

/// Mirrors the real HTTP backend wire shapes:
/// - `GET /api/v1/ui/shell` -> `UiShellResponseDto { active, destinations }`
/// - `GET /api/v1/ui/screens/studio.owner_cockpit` -> `{ "screen": ... }` (no `approvals`!)
/// - `GET /api/v1/personas/approvals` -> `SuccessEnvelope { data: { approvals: [...] }, meta: ... }`
final class _LiveContractServer {
  _LiveContractServer({
    this.navSections = _ownerSections,
    this.omitNavSections = false,
    this.includeShellContext = false,
    this.emptyBindings = false,
    this.approvalsStatus = 200,
    List<PersonaJson>? approvals,
    this.selectedDay,
    this.failShellOnceStatus,
    this.failWriteStatus,
  }) : approvals = approvals ?? <PersonaJson>[_sampleApproval()];

  List<String> navSections;
  bool omitNavSections;
  bool includeShellContext;
  bool emptyBindings;
  int approvalsStatus;
  List<PersonaJson> approvals;
  String? selectedDay;
  int? failShellOnceStatus;
  int? failWriteStatus;
  int writes = 0;
  int shellReads = 0;
  int approvalsReads = 0;
  final List<String> requests = <String>[];

  PersonaJson get _destination => <String, Object?>{
    'role': 'owner',
    'title': 'Руководитель',
    'screenKey': 'studio.owner_cockpit',
    'rowHeightPx': 44,
    if (!omitNavSections) 'navSections': navSections,
  };

  HttpWsTransport buildTransport() => HttpWsTransport(
    baseUri: Uri.parse('http://127.0.0.1:18080'),
    httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
      requests.add('$method ${uri.path}');
      if (method != 'GET' &&
          !uri.path.endsWith('/activate') &&
          !uri.path.endsWith('/logistics-variance')) {
        writes++;
        final fw = failWriteStatus;
        if (fw != null) {
          return (
            statusCode: fw,
            body: <String, Object?>{
              'code': 'aifina.service.unavailable',
              'traceId': 'tr-write-$fw',
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'data': <String, Object?>{'aggregateId': 'jrn_01J00000000000000000000099'},
            'meta': <String, Object?>{'cmdReceiptId': 'cmd_01J00000000000000000000099'},
          },
        );
      }
      if (uri.path == '/api/v1/ui/shell') {
        shellReads++;
        final fail = failShellOnceStatus;
        if (fail != null) {
          failShellOnceStatus = null;
          return (
            statusCode: fail,
            body: <String, Object?>{
              'code': fail == 503 ? 'aifina.service.unavailable' : 'aifina.auth.permission_denied',
              'traceId': 'tr-shell-$fail',
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            if (includeShellContext) ...<String, Object?>{
              'orgId': _orgA,
              'orgTitle': 'ООО «Альфа»',
              'period': '2026-12-01 — 2026-12-31',
              'freshness': '2026-12-21T10:00:00Z',
            },
            if (selectedDay != null) 'selectedDay': selectedDay,
            'active': _destination,
            'destinations': <PersonaJson>[_destination],
          },
        );
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'screen': _fixtureOwnerScreen(empty: emptyBindings),
          },
        );
      }
      if (uri.path == '/api/v1/personas/approvals') {
        approvalsReads++;
        if (approvalsStatus != 200) {
          return (
            statusCode: approvalsStatus,
            body: <String, Object?>{
              'code': approvalsStatus == 403
                  ? 'aifina.auth.permission_denied'
                  : 'aifina.service.unavailable',
              'traceId': 'tr-appr-$approvalsStatus',
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'data': <String, Object?>{'approvals': approvals},
            'meta': <String, Object?>{'requestId': 'req-appr-1', 'policyEpoch': 1},
          },
        );
      }
      return (
        statusCode: 404,
        body: <String, Object?>{'code': 'aifina.resource.not_found', 'traceId': 'tr-404'},
      );
    },
  );
}

BootstrappedAifinaClient _sessionFor(_LiveContractServer server, {String orgId = _orgA}) {
  final http = server.buildTransport();
  return BootstrappedAifinaClient(
    orgId: orgId,
    transport: http,
    formTransport: http,
    initialSchema: _minimalSchema(),
    personaTransport: HttpPersonaTransport(http),
    writeMode: 'CLOUD',
  );
}

void main() {
  testWidgets('AifinaApp launches with real HTTP contract across all 5 sections and separate approvals endpoint', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final server = _LiveContractServer(selectedDay: '2026-12-28');
    await t.pumpWidget(AifinaApp(session: _sessionFor(server)));
    await t.pumpAndSettle();

    // Separate backend endpoint was called (not fabricated inside studio.owner_cockpit).
    expect(server.approvalsReads, 1);
    expect(server.requests, contains('GET /api/v1/ui/shell'));
    expect(server.requests, contains('GET /api/v1/ui/screens/studio.owner_cockpit'));
    expect(server.requests, contains('GET /api/v1/personas/approvals'));

    // Absent optional metadata from live UiShellResponseDto degrades cleanly without fake values.
    expect(find.text('Период · не указан'), findsOneWidget);
    expect(find.text('Свежесть · не указана'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);

    for (final expected in kOwnerNavItems) {
      await t.tap(find.byKey(ValueKey('shell_nav_${expected.routeKey.key}')));
      await t.pumpAndSettle();

      expect(find.byKey(ValueKey('owner_section_${expected.routeKey.key}')), findsOneWidget);
      expect(t.widget<Text>(find.byKey(const ValueKey('owner_heading'))).data, expected.label);
      expect(find.text('Экран: ${expected.screenId}'), findsOneWidget);
      expect(find.text('Источник: ${expected.sourceLabel}'), findsOneWidget);
      final primaryBtn = find.byKey(ValueKey('owner_primary_${expected.primary.actionId}'));
      expect(primaryBtn, findsOneWidget);
      expect(
        find.descendant(
          of: primaryBtn,
          matching: find.text(ownerPrimaryLabel(expected, '2026-12-28')),
        ),
        findsOneWidget,
      );
    }
    // Without a confirmed selected day, open_due must never show a hardcoded example date.
    expect(
      ownerPrimaryLabel(ownerNavByKey(OwnerRouteKey.cash), ''),
      'Показать платежи (дата не выбрана)',
    );

    // Section content strictly changes (not just focus).
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsNothing);
    expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsNothing);

    await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsOneWidget);
    expect(find.textContaining('5 / 25 / 28'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_nav_pnl')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_approval_$_approvalId')), findsOneWidget);
    expect(find.textContaining('Было: 1\u00a0000,00 RUB · Станет: 2\u00a0500,00 RUB'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('owner_primary_review')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_review_panel')), findsOneWidget);
    expect(server.writes, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('L03B-01: AifinaLaunchConfig & AifinaApp forward legacy route, deny restricted role, and retry the exact same link', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final cliConfig = AifinaLaunchConfig.fromArgsAndEnv(<String>['--initial-route=?section=debts']);
    expect(cliConfig.initialOwnerRoute, '?section=debts');
    final deepLinkConfig = AifinaLaunchConfig.fromArgsAndEnv(<String>['aifina://open?section=debts']);
    expect(deepLinkConfig.initialOwnerRoute, '?section=debts');

    // Allowed legacy alias through real AifinaApp entrypoint.
    final server = _LiveContractServer(selectedDay: '2026-12-28');
    await t.pumpWidget(AifinaApp(session: _sessionFor(server), initialOwnerRoute: cliConfig.initialOwnerRoute));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Фильтр: Долги'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_overdue_receivables')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsNothing);

    // Restricted owner opening ?section=taxes via AifinaApp is refused and stays on cockpit.
    final restricted = _LiveContractServer(navSections: const <String>['cockpit', 'cash']);
    await t.pumpWidget(
      AifinaApp(
        key: const ValueKey('restricted_app'),
        session: _sessionFor(restricted),
        initialOwnerRoute: '?section=taxes',
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(find.textContaining('taxes'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsNothing);
    expect(find.byKey(const ValueKey('owner_route_retry')), findsOneWidget);

    // Expand server permissions and retry THE EXACT SAME refused link (?section=taxes).
    restricted.navSections = const <String>['cockpit', 'cash', 'taxes'];
    await t.tap(find.byKey(const ValueKey('owner_route_retry')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsOneWidget);

    // Back returns to previously allowed cockpit.
    await t.tap(find.byKey(const ValueKey('owner_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('L03B-02: empty or unknown navSections keep owner content closed while omitted field stays legacy-compatible', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // Explicit empty list -> closed denial state, NO cockpit rendered!
    final emptyServer = _LiveContractServer(navSections: const <String>[]);
    await t.pumpWidget(AifinaApp(key: const ValueKey('empty_nav'), session: _sessionFor(emptyServer)));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_no_allowed_sections')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsNothing);
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);

    // Only unknown keys -> closed denial state, NO cockpit rendered!
    final unknownServer = _LiveContractServer(navSections: const <String>['unknown_a', 'unknown_b']);
    await t.pumpWidget(
      AifinaApp(
        key: const ValueKey('unknown_nav'),
        session: _sessionFor(unknownServer),
        initialOwnerRoute: '?section=taxes',
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_no_allowed_sections')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsNothing);
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);

    // Recovery works once permissions are restored.
    unknownServer.navSections = const <String>['cockpit', 'taxes'];
    await t.tap(find.byKey(const ValueKey('owner_route_retry')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_no_allowed_sections')), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsOneWidget);

    // Omitted navSections field (legacy server) falls back strictly to cockpit.
    final legacyServer = _LiveContractServer(omitNavSections: true);
    await t.pumpWidget(AifinaApp(key: const ValueKey('legacy_nav'), session: _sessionFor(legacyServer)));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('L03B-03: unregistered menu item preserves last allowed section and filter across header, rail and workspace', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final server = _LiveContractServer(
      navSections: const <String>['cockpit', 'cash', 'taxes', _unregisteredSection],
      selectedDay: '2026-12-28',
    );
    await t.pumpWidget(AifinaApp(session: _sessionFor(server)));
    await t.pumpAndSettle();

    // Navigate to cash with filter "Долги" via search.
    final field = find.descendant(
      of: find.byKey(const ValueKey('owner_search_field')),
      matching: find.byType(EditableText),
    );
    await t.enterText(field, 'Долги');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_search_pick_search_debts')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.text('Фильтр: Долги'), findsOneWidget);

    // Tap unregistered menu item: header, menu selection AND workspace MUST stay on Деньги + Долги.
    await t.tap(find.byKey(const ValueKey('shell_nav_$_unregisteredSection')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.text('Раздел · $_unregisteredSection'), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Фильтр: Долги'), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('shell_nav_cash'))).primary, isTrue);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('shell_nav_$_unregisteredSection'))).primary, isFalse);

    // Dismiss warning keeps Деньги + Долги.
    await t.tap(find.byKey(const ValueKey('owner_route_recover')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsNothing);
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.text('Фильтр: Долги'), findsOneWidget);

    // Valid transition after refusal succeeds.
    await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
    await t.pumpAndSettle();
    expect(find.text('Раздел · Налоги'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('L03B-04: missing recipients, absent date, second date, and Sales/Balance filters fail honestly without fake tabs', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // Absent date: button must NOT fabricate "28 декабря".
    final noDateServer = _LiveContractServer(selectedDay: null);
    await t.pumpWidget(AifinaApp(key: const ValueKey('no_date'), session: _sessionFor(noDateServer)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    expect(find.text('Показать платежи (дата не выбрана)'), findsOneWidget);
    expect(find.textContaining('28 декабря'), findsNothing);

    // open_due without selected date shows explicit unavailable card, NOT document tabs.
    await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_action_unavailable')), findsOneWidget);
    expect(find.text('Учёт'), findsNothing);
    expect(find.text('Документ не выбран'), findsNothing);
    await t.tap(find.byKey(const ValueKey('owner_action_unavailable_back')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

    // open_deadline (taxes) and explain_change (pnl) route to their live panels and surface
    // explicit error/fallback cards with return when the backend endpoints return 404.
    for (final tc in <({String nav, String action, String panelKey, String backKey})>[
      (
        nav: 'taxes',
        action: 'open_deadline',
        panelKey: 'tax_deadline_error',
        backKey: 'tax_deadline_back',
      ),
      (
        nav: 'pnl',
        action: 'explain_change',
        panelKey: 'logistics_variance_error',
        backKey: 'logistics_variance_back',
      ),
    ]) {
      await t.tap(find.byKey(ValueKey('shell_nav_${tc.nav}')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(ValueKey('owner_primary_${tc.action}')));
      await t.pumpAndSettle();
      expect(find.byKey(ValueKey(tc.panelKey)), findsOneWidget);
      expect(find.text('Документ не выбран'), findsNothing);
      await t.tap(find.byKey(ValueKey(tc.backKey)));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
    }

    // E3 search terms: Продажи and Баланс must NOT display profit_mtd as substitute data!
    for (final tc in <({String q, String pick})>[
      (q: 'Продажи', pick: 'search_sales'),
      (q: 'Баланс', pick: 'search_balance'),
    ]) {
      final field = find.descendant(
        of: find.byKey(const ValueKey('owner_search_field')),
        matching: find.byType(EditableText),
      );
      await t.enterText(field, tc.q);
      await t.pumpAndSettle();
      await t.tap(find.byKey(ValueKey('owner_search_pick_${tc.pick}')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_pnl')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_filter_unavailable')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsNothing);
      await t.tap(find.byKey(const ValueKey('owner_filter_unavailable_clear')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsOneWidget);
    }

    // Second date (2026-11-25) renders exact date label without reverting to 28 декабря.
    final secondDateServer = _LiveContractServer(selectedDay: '2026-11-25');
    await t.pumpWidget(AifinaApp(key: const ValueKey('second_date'), session: _sessionFor(secondDateServer)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    expect(find.text('Показать платежи на 25 ноября'), findsOneWidget);
    expect(find.textContaining('28 декабря'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('L03B-05: approvals unavailable vs denied vs empty, 503 recovery, draft preservation, E3 Back, Shift+R guard and 320px', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() {
      t.platformDispatcher.clearTextScaleFactorTestValue();
      return t.binding.setSurfaceSize(null);
    });

    // 1. Approvals 503 (unavailable) is DISTINCT from empty queue; retry loads real queue.
    final appr503 = _LiveContractServer(approvalsStatus: 503);
    await t.pumpWidget(AifinaApp(key: const ValueKey('appr_503'), session: _sessionFor(appr503)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_approvals_unavailable')), findsOneWidget);
    expect(find.text('Открыть историю'), findsNothing);
    await t.tap(find.byKey(const ValueKey('owner_primary_review')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_review_unavailable')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('owner_review_back')));
    await t.pumpAndSettle();

    // Retry when endpoint recovers with genuinely empty queue -> now shows whenEmpty!
    appr503.approvalsStatus = 200;
    appr503.approvals = const <PersonaJson>[];
    await t.tap(find.byKey(const ValueKey('owner_approvals_retry')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_approvals_unavailable')), findsNothing);
    expect(find.text('Открыть историю'), findsOneWidget);

    // 2. Approvals 403 (denied) stays distinct from empty queue.
    final appr403 = _LiveContractServer(approvalsStatus: 403);
    await t.pumpWidget(AifinaApp(key: const ValueKey('appr_403'), session: _sessionFor(appr403)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_approvals_denied')), findsOneWidget);
    expect(find.text('Открыть историю'), findsNothing);

    // 3. Recovery from 503 on studio.shell + draft retention inside correction panel across navigation/help.
    final flaky = _LiveContractServer(failShellOnceStatus: 503, selectedDay: '2026-12-28');
    await t.pumpWidget(AifinaApp(key: const ValueKey('flaky_503'), session: _sessionFor(flaky)));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);

    // Open correction panel, type a draft, navigate to cash, reopen correction panel -> draft persists!
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final corrFields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(corrFields.at(0), 'jrn_01J000000000000000000088');
    await t.enterText(corrFields.at(1), '2026-12-28');
    await t.enterText(corrFields.at(2), 'Черновик проверки');
    await t.pump();
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final reopened = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    expect(t.widget<EditableText>(reopened.at(0)).controller.text, 'jrn_01J000000000000000000088');
    expect(t.widget<EditableText>(reopened.at(2)).controller.text, 'Черновик проверки');
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();

    // Typing Cyrillic К / Shift+R inside search never opens correction panel.
    final searchField = find.descendant(
      of: find.byKey(const ValueKey('owner_search_field')),
      matching: find.byType(EditableText),
    );
    await t.tap(searchField);
    await t.pump();
    await t.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyR);
    await t.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await t.pump();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

    // E3 search terms "Календарь" -> "Платежи к согласованию" -> Back restores "Календарь".
    await t.enterText(searchField, 'Календарь');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_search_pick_search_calendar')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_calendar_note')), findsOneWidget);
    await t.enterText(searchField, 'Платежи к согласованию');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_search_pick_search_pending_payments')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_approvals')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('owner_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Фильтр: Календарь'), findsOneWidget);

    // Org switch clears owner stack/filter.
    await t.pumpWidget(
      AifinaApp(key: const ValueKey('org_b'), session: _sessionFor(_LiveContractServer(), orgId: _orgB)),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_filter_bar')), findsNothing);
    expect(find.byKey(const ValueKey('owner_back_btn')), findsNothing);

    // Narrow 320x568 @ 200% overflow check.
    await t.binding.setSurfaceSize(const Size(320, 568));
    t.platformDispatcher.textScaleFactorTestValue = 2.0;
    await t.pumpWidget(AifinaApp(key: const ValueKey('narrow_200'), session: _sessionFor(_LiveContractServer())));
    await t.pumpAndSettle();
    expect(t.takeException(), isNull);

    // Malformed percent-encoding and unsafe route token do not crash.
    expect(parseOwnerRouteInput('?section=%E0%A4%A'), (section: '', filter: ''));
    expect(parseOwnerRouteInput('?section=<script>&navFilter=bad!'), (section: '', filter: ''));
    expect(resolveOwnerRoute('aifina.owner.pnl')?.routeKey, OwnerRouteKey.pnl);
    expect(resolveOwnerRoute('pending_payments')?.filter, 'pending_payments');
  });

  testWidgets('L03B-05: preserves whenEmpty on empty bindings, shell context on new response, and uncertain command outcome across navigation', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final emptyDataServer = _LiveContractServer(
      includeShellContext: true,
      emptyBindings: true,
      approvals: const <PersonaJson>[],
      selectedDay: '2026-12-28',
      failWriteStatus: 503,
    );
    await t.pumpWidget(AifinaApp(session: _sessionFor(emptyDataServer)));
    await t.pumpAndSettle();

    expect(find.text('Компания · ООО «Альфа»'), findsOneWidget);
    expect(find.text('Период · 2026-12-01 — 2026-12-31'), findsOneWidget);
    for (final expected in kOwnerNavItems) {
      await t.tap(find.byKey(ValueKey('shell_nav_${expected.routeKey.key}')));
      await t.pumpAndSettle();
      expect(find.text(expected.whenEmpty), findsOneWidget);
    }

    // L21A-03 / L22A-03: taxes and pnl empty cues are interactive buttons, not static text.
    final beforeTaxesTap = emptyDataServer.requests.length;
    await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_empty_check_calendar')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('owner_empty_check_calendar')));
    await t.pumpAndSettle();
    expect(emptyDataServer.requests.length, greaterThan(beforeTaxesTap));

    final beforePnlTap = emptyDataServer.requests.length;
    await t.tap(find.byKey(const ValueKey('shell_nav_pnl')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_empty_change_period')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('owner_empty_change_period')));
    await t.pumpAndSettle();
    expect(emptyDataServer.requests.length, greaterThan(beforePnlTap));

    // Send a correction command that fails with 503 (uncertain outcome).
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000055');
    await t.enterText(fields.at(1), '2026-12-28');
    await t.enterText(fields.at(2), 'Проверка сохранения исхода');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();
    expect(emptyDataServer.writes, 1);
    expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

    // Close panel, navigate across owner sections, verify uncertain status remains visible with NO duplicate POST.
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
    expect(find.textContaining('Проверяем результат'), findsOneWidget);
    expect(emptyDataServer.writes, 1);
    expect(t.takeException(), isNull);
  });
}
