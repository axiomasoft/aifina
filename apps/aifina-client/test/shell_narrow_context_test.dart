import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _longSection = 'Оплата поставщикам и подрядчикам за текущий период';

PersonaJson _ownerScreen({String valueMinor = '-12000000', String currency = 'RUB'}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final owner = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  final bindings = Map<String, Object?>.from(owner['bindings'] as PersonaJson);
  bindings['forecast_minimum'] = <String, Object?>{
    'kind': 'AxfSignalData',
    'intent': 'danger',
    'value': <String, Object?>{'minor': valueMinor, 'currency': currency},
    'comparison': <String, Object?>{'minor': '10000000', 'currency': currency},
  };
  owner['bindings'] = bindings;
  return owner;
}

class _ContextApi implements PersonaTransport {
  _ContextApi({
    this.orgTitle = 'ООО «Северная Логистика и Снабжение»',
    this.period = '2026-12-01 — 2026-12-30',
    this.includeMeta = true,
    this.shellOrgId,
    this.screenOrgId,
    this.denyNextActivate = false,
    this.valueMinor = '-12000000',
  });

  final String orgTitle;
  final String period;
  static const String _freshness = 'Снимок s7 · 2026-12-21';
  static const String _selectedDay = '2026-12-28';
  static const List<String> _navSections = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals', _longSection];
  final bool includeMeta;
  final String? shellOrgId;
  final String? screenOrgId;
  bool denyNextActivate;
  final String valueMinor;
  int shellLoads = 0;

  List<PersonaJson> get _destinations => [
    {
      'role': 'owner',
      'screenKey': 'studio.owner_cockpit',
      'title': 'Руководитель',
      'navSections': _navSections,
    },
    {
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': ['ledger', 'primary_docs', 'edo', 'taxes', 'assets_stock', 'close', 'reports'],
    },
  ];

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      shellLoads++;
      return {
        if (shellOrgId != null) 'orgId': shellOrgId,
        if (includeMeta) ...{
          'orgTitle': orgTitle,
          'period': period,
          'freshness': _freshness,
          'selectedDay': _selectedDay,
        },
        'active': _destinations.first,
        'destinations': _destinations,
      };
    }
    if (screen == 'studio.owner_cockpit') {
      return {
        if (screenOrgId != null) 'orgId': screenOrgId,
        if (includeMeta) ...{
          'period': period,
          'freshness': _freshness,
          'selectedDay': _selectedDay,
        },
        'screen': _ownerScreen(valueMinor: valueMinor),
      };
    }
    throw ArgumentError('Unexpected screen: $screen');
  }

  @override
  Future<void> activate(String role) async {
    if (denyNextActivate) {
      denyNextActivate = false;
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: 'Access denied for role',
      );
    }
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => fail('unexpected write');
}

class _DelayedShellApi extends _ContextApi {
  _DelayedShellApi({required super.orgTitle, required super.valueMinor});
  final Completer<PersonaJson> pending = Completer<PersonaJson>();

  @override
  Future<PersonaJson> load(String screen, [String term = '']) {
    if (screen == 'studio.shell') return pending.future;
    return super.load(screen, term);
  }
}

void main() {
  testWidgets('Context bar precedes feed, breakpoints 1367→1366→1365 avoid 2-letter codes and inspector stays closed', (t) async {
    final api = _ContextApi();
    Future<void> setSize(Size size, {double textScale = 1.0}) async {
      await t.binding.setSurfaceSize(size);
      t.platformDispatcher.textScaleFactorTestValue = textScale;
      await t.pumpAndSettle();
    }

    addTearDown(() {
      t.platformDispatcher.clearTextScaleFactorTestValue();
      return t.binding.setSurfaceSize(null);
    });

    await setSize(const Size(1367, 768));
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // 1. Context bar is visible BEFORE the feed.
    final ctxRect = t.getRect(find.byKey(const ValueKey('shell_context_bar')));
    final feedRect = t.getRect(find.byKey(const ValueKey('free_cash')));
    expect(ctxRect.bottom, lessThanOrEqualTo(feedRect.top));
    expect(find.textContaining('ООО «Северная Логистика и Снабжение»'), findsOneWidget);
    expect(find.text('Роль · Руководитель'), findsOneWidget);
    expect(find.text('Период · 2026-12-01 — 2026-12-30'), findsOneWidget);
    expect(find.text('Свежесть · Снимок s7 · 2026-12-21'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);

    // 2. At 1367: full wide rail (200px), full labels, NO 2-letter codes.
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(t.getSize(find.byKey(const ValueKey('shell_wide_rail'))).width, 200);
    for (final label in ['Обзор', 'Деньги', 'Налоги', 'Прибыль', 'Согласования', _longSection]) {
      expect(find.descendant(of: find.byKey(const ValueKey('shell_wide_rail')), matching: find.text(label)), findsOneWidget);
    }
    for (final shortCode in ['Об', 'Де', 'На', 'Пр', 'Со', 'co', 'ca', 'ta', 'pn', 'ap']) {
      expect(find.text(shortCode), findsNothing);
    }

    // Select 'Деньги' -> inspector MUST NOT open automatically!
    await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
    await t.pumpAndSettle();
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
    expect(find.text('Учёт'), findsNothing);

    // 3. Resize 1367 → 1366: still full 200px rail with full labels and preserved section/day!
    await setSize(const Size(1366, 768));
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(t.getSize(find.byKey(const ValueKey('shell_wide_rail'))).width, 200);
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);
    expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);

    // Manual collapse and re-expand on 1366.
    await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsNothing);
    expect(find.text('Меню'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);

    // 4. Resize 1366 → 1365: switches cleanly to collapsible narrow Menu button (no 2-letter rail!).
    await setSize(const Size(1365, 768));
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsNothing);
    expect(find.byKey(const ValueKey('shell_menu_toggle')), findsOneWidget);
    expect(find.text('Раздел · Деньги'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);
    for (final shortCode in ['Об', 'Де', 'На', 'Пр', 'Со', 'co', 'ca', 'ta', 'pn', 'ap']) {
      expect(find.text(shortCode), findsNothing);
    }

    // Open menu on 1365, verify Escape closes menu without opening inspector.
    await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_narrow_menu')), findsOneWidget);
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_narrow_menu')), findsNothing);
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

    // Explicit Alt+I opens inspector on demand; Escape closes it.
    await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyI);
    await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

    expect(t.takeException(), isNull);
  });

  testWidgets('480 and 320 at 150% and 200% text scale preserve sign, unit, long labels, focus and restore day', (t) async {
    final api = _ContextApi();
    addTearDown(() {
      t.platformDispatcher.clearTextScaleFactorTestValue();
      return t.binding.setSurfaceSize(null);
    });

    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Verify matrix: 480 & 320 × 150% & 200%.
    for (final size in [const Size(480, 640), const Size(320, 568)]) {
      for (final scale in [1.5, 2.0]) {
        await t.binding.setSurfaceSize(size);
        t.platformDispatcher.textScaleFactorTestValue = scale;
        await t.pumpAndSettle();

        // No layout/overflow exceptions.
        expect(t.takeException(), isNull, reason: 'overflow at $size scale=$scale');

        // Context remains visible.
        expect(find.byKey(const ValueKey('shell_context_company')), findsOneWidget);
        expect(find.byKey(const ValueKey('shell_context_role')), findsOneWidget);
        expect(find.byKey(const ValueKey('shell_context_period')), findsOneWidget);
        expect(find.byKey(const ValueKey('shell_context_freshness')), findsOneWidget);

        // Sign, amount and unit are present in full and reachable by scroll.
        final amount = find.text('−120\u00a0000,00 RUB');
        expect(amount, findsOneWidget);
        await t.ensureVisible(amount);
        await t.pumpAndSettle();

        // Open narrow menu and verify full long label is present.
        final menuBtn = find.byKey(const ValueKey('shell_menu_toggle'));
        await t.ensureVisible(menuBtn);
        await t.pumpAndSettle();
        await t.tap(menuBtn);
        await t.pumpAndSettle();
        expect(t.takeException(), isNull, reason: 'menu overflow at $size scale=$scale');
        expect(find.text(_longSection), findsOneWidget);

        // Close menu cleanly with Escape.
        await t.sendKeyEvent(LogicalKeyboardKey.escape);
        await t.pumpAndSettle();
      }
    }

    // Choose long label on 320px at 200% and verify context + focus move to content.
    final menuBtn = find.byKey(const ValueKey('shell_menu_toggle'));
    await t.ensureVisible(menuBtn);
    await t.pumpAndSettle();
    await t.tap(menuBtn);
    await t.pumpAndSettle();
    final longItem = find.byKey(const ValueKey('shell_nav_$_longSection'));
    await t.ensureVisible(longItem);
    await t.pumpAndSettle();
    await t.tap(longItem);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_narrow_menu')), findsNothing);
    expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
    expect(find.text('Раздел · $_longSection'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);
    expect(FocusManager.instance.primaryFocus, isNotNull);
    final ctxBottom = t.getRect(find.byKey(const ValueKey('shell_context_bar'))).bottom;
    final focusContext = FocusManager.instance.primaryFocus?.context;
    expect(focusContext, isNotNull);
    final focusBox = focusContext!.findRenderObject() as RenderBox?;
    if (focusBox != null) {
      expect(focusBox.localToGlobal(Offset.zero).dy, greaterThanOrEqualTo(ctxBottom - 1));
    }

    // Return to 1366 at 100%: selected section, day, company, period and freshness are restored.
    await t.binding.setSurfaceSize(const Size(1366, 768));
    t.platformDispatcher.textScaleFactorTestValue = 1.0;
    await t.pumpAndSettle();
    expect(find.text('Раздел · $_longSection'), findsOneWidget);
    expect(find.text('День · 2026-12-28'), findsOneWidget);
    expect(find.text('Период · 2026-12-01 — 2026-12-30'), findsOneWidget);
    expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Context switch, org mismatch, denied role and missing metadata clear stale data and re-resolve', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // 1. Denied role switch clears old screen data and shows problem code + Retry.
    final api = _ContextApi(denyNextActivate: true);
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);

    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();
    expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.text('−120\u00a0000,00 RUB'), findsNothing);
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);

    // Retry re-resolves the initial route cleanly.
    final loadsBeforeRetry = api.shellLoads;
    await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
    await t.pumpAndSettle();
    expect(api.shellLoads, loadsBeforeRetry + 1);
    expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
    expect(find.text('aifina.auth.permission_denied'), findsNothing);

    // 2. Org switch clears previous org data and stale response cannot overwrite new org.
    final staleApi = _DelayedShellApi(orgTitle: 'Старая компания', valueMinor: '-9990000');
    await t.pumpWidget(AfDualPersonaShell(api: staleApi, orgId: _orgA, account: const SizedBox()));
    await t.pump();
    final nextApi = _ContextApi(orgTitle: 'Новая компания', period: '2027-01', valueMinor: '-500000');
    await t.pumpWidget(AfDualPersonaShell(api: nextApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    staleApi.pending.complete({
      'orgId': _orgA,
      'orgTitle': 'Старая компания',
      'active': {'role': 'owner', 'screenKey': 'studio.owner_cockpit', 'title': 'Руководитель'},
      'destinations': [],
    });
    await t.pumpAndSettle();
    expect(find.textContaining('Новая компания'), findsOneWidget);
    expect(find.textContaining('Старая компания'), findsNothing);
    expect(find.text('−5\u00a0000,00 RUB'), findsOneWidget);

    // 3. Server orgId mismatch on shell and screen rejects payload and clears all previous data.
    final mismatchApi = _ContextApi(shellOrgId: _orgA);
    await t.pumpWidget(AfDualPersonaShell(api: mismatchApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
    expect(find.text('−5\u00a0000,00 RUB'), findsNothing);
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);

    final screenMismatchApi = _ContextApi(screenOrgId: _orgA);
    await t.pumpWidget(AfDualPersonaShell(api: screenMismatchApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);

    // 4. Missing metadata is reported honestly without fabricated values.
    final bareApi = _ContextApi(includeMeta: false);
    await t.pumpWidget(AfDualPersonaShell(api: bareApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.text('Период · не указан'), findsOneWidget);
    expect(find.text('Свежесть · не указана'), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
