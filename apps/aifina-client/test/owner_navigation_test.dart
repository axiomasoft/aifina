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

PersonaJson _makeOwnerPage({
  String orgId = _orgA,
  String orgTitle = 'ООО «Альфа»',
  String selectedDay = '2026-12-28',
  bool empty = false,
  bool withApproval = true,
}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  if (empty) {
    screen['bindings'] = <String, Object?>{};
  }
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': '2026-12-01 — 2026-12-31',
    'freshness': '2026-12-21T10:00:00Z',
    'selectedDay': selectedDay,
    'screen': screen,
    if (withApproval)
      'approvals': <PersonaJson>[
        <String, Object?>{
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
        },
      ],
  };
}

class _OwnerApi implements PersonaTransport {
  _OwnerApi({
    this.orgId = _orgA,
    this.orgTitle = 'ООО «Альфа»',
    this.navSections = _ownerSections,
    this.omitNavSections = false,
    this.empty = false,
    this.withApproval = true,
  });

  final String orgId;
  final String orgTitle;
  final List<String> navSections;
  final bool omitNavSections;
  final bool empty;
  final bool withApproval;
  static const String _selectedDay = '2026-12-28';
  int writes = 0;

  PersonaJson get _destination => <String, Object?>{
    'role': 'owner',
    'title': 'Руководитель',
    'screenKey': 'studio.owner_cockpit',
    if (!omitNavSections) 'navSections': navSections,
  };

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async => switch (screen) {
    'studio.shell' => <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgTitle,
      'period': '2026-12-01 — 2026-12-31',
      'freshness': '2026-12-21T10:00:00Z',
      'selectedDay': _selectedDay,
      'active': _destination,
      'destinations': <PersonaJson>[_destination],
    },
    'studio.owner_cockpit' => _makeOwnerPage(
      orgId: orgId,
      orgTitle: orgTitle,
      selectedDay: _selectedDay,
      empty: empty,
      withApproval: withApproval,
    ),
    _ => throw ArgumentError('Unexpected screen: $screen'),
  };

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes++;
    fail('unexpected write');
  }
}

void main() {
  testWidgets('Switches heading, screenId, source, primary action and body across all 5 owner sections', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _OwnerApi();
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    for (final expected in kOwnerNavItems) {
      await t.tap(find.byKey(ValueKey('shell_nav_${expected.routeKey.key}')));
      await t.pumpAndSettle();

      expect(find.byKey(ValueKey('owner_section_${expected.routeKey.key}')), findsOneWidget);
      expect(
        t.widget<Text>(find.byKey(const ValueKey('owner_heading'))).data,
        expected.label,
      );
      expect(find.text(expected.label), findsWidgets);
      expect(find.text('Экран: ${expected.screenId}'), findsOneWidget);
      expect(find.text('Источник: ${expected.sourceLabel}'), findsOneWidget);
      final primaryBtn = find.byKey(ValueKey('owner_primary_${expected.primary.actionId}'));
      expect(primaryBtn, findsOneWidget);
      expect(find.descendant(of: primaryBtn, matching: find.text(expected.primary.label)), findsOneWidget);

      // Context remains preserved across every section transition.
      expect(find.text('Компания · ООО «Альфа»'), findsOneWidget);
      expect(find.text('Период · 2026-12-01 — 2026-12-31'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
    }

    // Verify actual content changes (not only focus transfer).
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_forecast_minimum')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_overdue_receivables')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsNothing);
    expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsNothing);

    // Primary action in cash opens inspector with selected day without writing.
    await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_inspector_day')), findsOneWidget);
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsOneWidget);
    expect(find.textContaining('5 / 25 / 28'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsNothing);

    await t.tap(find.byKey(const ValueKey('shell_nav_pnl')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_profit_mtd')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_tax_reserve')), findsNothing);

    await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_approval_$_approvalId')), findsOneWidget);
    expect(find.textContaining('Было: 1\u00a0000,00 RUB · Станет: 2\u00a0500,00 RUB'), findsOneWidget);

    // Primary action opens read-only approval review drawer.
    await t.tap(find.byKey(const ValueKey('owner_primary_review')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_review_panel')), findsOneWidget);
    expect(api.writes, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('E3 search terms open exact sections with filters and Back restores previous section and filter', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _OwnerApi();
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    final cases = <({String q, String pick, String section, String filterLabel})>[
      (q: 'Продажи', pick: 'search_sales', section: 'pnl', filterLabel: 'Продажи'),
      (q: 'Долги', pick: 'search_debts', section: 'cash', filterLabel: 'Долги'),
      (q: 'Баланс', pick: 'search_balance', section: 'pnl', filterLabel: 'Баланс'),
      (q: 'Календарь', pick: 'search_calendar', section: 'cash', filterLabel: 'Календарь'),
      (q: 'Платежи к согласованию', pick: 'search_pending_payments', section: 'approvals', filterLabel: 'Платежи к согласованию'),
    ];

    for (final tc in cases) {
      final field = find.descendant(
        of: find.byKey(const ValueKey('owner_search_field')),
        matching: find.byType(EditableText),
      );
      await t.enterText(field, tc.q);
      await t.pumpAndSettle();
      final pickBtn = find.byKey(ValueKey('owner_search_pick_${tc.pick}'));
      expect(pickBtn, findsOneWidget);
      await t.tap(pickBtn);
      await t.pumpAndSettle();

      expect(find.byKey(ValueKey('owner_section_${tc.section}')), findsOneWidget);
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('owner_filter_bar')),
          matching: find.text('Фильтр: ${tc.filterLabel}'),
        ),
        findsOneWidget,
      );
      if (tc.pick == 'search_debts') {
        expect(find.byKey(const ValueKey('owner_signal_overdue_receivables')), findsOneWidget);
        expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsNothing);
      }
      if (tc.pick == 'search_calendar') {
        expect(find.byKey(const ValueKey('owner_calendar_note')), findsOneWidget);
      }
      if (tc.pick == 'search_sales' || tc.pick == 'search_balance') {
        expect(find.byKey(const ValueKey('owner_pnl_note')), findsOneWidget);
      }
    }

    // Back restores previous section AND filter ("Календарь" -> cash + calendar).
    await t.tap(find.byKey(const ValueKey('owner_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_calendar_note')), findsOneWidget);
    expect(find.text('Фильтр: Календарь'), findsOneWidget);

    // Clear filter removes filter bar.
    await t.tap(find.byKey(const ValueKey('owner_filter_clear')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_filter_bar')), findsNothing);

    // Navigate to cockpit and trigger primary "Показать причину" -> cash + forecast_minimum; Back returns to cockpit.
    await t.tap(find.byKey(const ValueKey('shell_nav_cockpit')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_primary_open_risk')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Фильтр: Причина минимума прогноза'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_forecast_minimum')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_overdue_receivables')), findsNothing);
    await t.tap(find.byKey(const ValueKey('owner_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);

    // Typing Cyrillic К in search never opens correction panel.
    final field = find.descendant(
      of: find.byKey(const ValueKey('owner_search_field')),
      matching: find.byType(EditableText),
    );
    await t.tap(field);
    await t.pump();
    await t.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyR);
    await t.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await t.pump();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

    expect(api.writes, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('Legacy aliases resolve and deny_unresolved refuses unauthorized or unknown routes with recovery and retry', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // Legacy URL alias resolves to canonical section and filter.
    final fullApi = _OwnerApi();
    await t.pumpWidget(
      AfDualPersonaShell(api: fullApi, orgId: _orgA, initialOwnerRoute: '?section=debts', account: const SizedBox()),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Фильтр: Долги'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_overdue_receivables')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_free_cash')), findsNothing);

    // Switch org clears back stack, filter and search state.
    await t.pumpWidget(
      AfDualPersonaShell(api: _OwnerApi(orgId: _orgB, orgTitle: 'ООО «Бета»'), orgId: _orgB, account: const SizedBox()),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_filter_bar')), findsNothing);
    expect(find.byKey(const ValueKey('owner_back_btn')), findsNothing);
    expect(find.text('Компания · ООО «Бета»'), findsOneWidget);

    // Restricted owner (only cockpit & cash) opening taxes is denied and stays on cockpit.
    final restrictedApi = _OwnerApi(navSections: const <String>['cockpit', 'cash']);
    await t.pumpWidget(
      AfDualPersonaShell(
        api: restrictedApi,
        orgId: _orgA,
        initialOwnerRoute: '?section=taxes',
        account: const SizedBox(),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(find.textContaining('taxes'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_taxes')), findsNothing);

    // Recover dismisses error and keeps allowed cockpit page.
    await t.tap(find.byKey(const ValueKey('owner_route_recover')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);

    // Unknown search term marks unavailability without leaving cockpit.
    final field = find.descendant(
      of: find.byKey(const ValueKey('owner_search_field')),
      matching: find.byType(EditableText),
    );
    await t.enterText(field, 'НесуществующийРаздел');
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_search_empty')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('owner_search_submit')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('owner_route_error')),
        matching: find.textContaining('НесуществующийРаздел'),
      ),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);

    // Repeated valid alias after refusal succeeds cleanly.
    await t.pumpWidget(
      AfDualPersonaShell(
        api: restrictedApi,
        orgId: _orgA,
        initialOwnerRoute: 'calendar',
        account: const SizedBox(),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_route_error')), findsNothing);
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_calendar_note')), findsOneWidget);

    // Malformed percent-encoding and unsafe route token do not crash.
    expect(parseOwnerRouteInput('?section=%E0%A4%A'), (section: '', filter: ''));
    expect(parseOwnerRouteInput('?section=<script>&navFilter=bad!'), (section: '', filter: ''));
    expect(resolveOwnerRoute('aifina.owner.pnl')?.routeKey, OwnerRouteKey.pnl);
    expect(resolveOwnerRoute('pending_payments')?.filter, 'pending_payments');
    expect(t.takeException(), isNull);
  });

  testWidgets('Shows contract whenEmpty hints on empty bindings, old server responses and narrow 320px at 200%', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() {
      t.platformDispatcher.clearTextScaleFactorTestValue();
      return t.binding.setSurfaceSize(null);
    });

    final emptyApi = _OwnerApi(empty: true, withApproval: false);
    await t.pumpWidget(AfDualPersonaShell(api: emptyApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    for (final expected in kOwnerNavItems) {
      await t.tap(find.byKey(ValueKey('shell_nav_${expected.routeKey.key}')));
      await t.pumpAndSettle();
      expect(find.text(expected.whenEmpty), findsOneWidget);
    }

    // Old server response without navSections falls back to cockpit safely.
    final oldApi = _OwnerApi(omitNavSections: true);
    await t.pumpWidget(AfDualPersonaShell(api: oldApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);

    // Narrow 320x568 at 200% text scale renders owner sections with zero overflow.
    await t.binding.setSurfaceSize(const Size(320, 568));
    t.platformDispatcher.textScaleFactorTestValue = 2.0;
    await t.pumpWidget(AfDualPersonaShell(api: _OwnerApi(), orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(t.takeException(), isNull);
  });
}
