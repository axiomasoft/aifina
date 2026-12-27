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

PersonaJson _fixture() =>
    jsonDecode(File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync())
        as PersonaJson;

PersonaJson _ownerScreen({String valueMinor = '-12000000', String currency = 'RUB'}) {
  final owner = Map<String, Object?>.from(_fixture()['owner'] as PersonaJson);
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

PersonaJson _chiefDraft(int i, {String? orgId}) => <String, Object?>{
  'id': 'doc-$i',
  if (orgId != null) 'orgId': orgId,
  'revision': 1,
  'date': '2026-12-15',
  'number': 'Paper $i',
  'cmdId': 'cmd_01J00000000000000000000$i',
  'idempotencyKey': 'idem_doc_$i',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[
    <String, Object?>{'field': 'doc_number', 'label': 'OCR number'},
  ],
  'lines': <Object?>[
    <String, Object?>{
      'id': 'line-$i',
      'amount': <String, Object?>{'minor': '125000', 'currency': 'RUB'},
    },
  ],
};

HttpPersonaTransport _httpApi(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  })
  handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

class _ContextApi implements PersonaTransport {
  _ContextApi({
    this.orgTitle = 'ООО «Северная Логистика и Снабжение»',
    this.period = '2026-12-01 — 2026-12-30',
    this.includeMeta = true,
    this.shellOrgId,
    this.screenOrgId,
    this.denyNextActivate = false,
    this.initialRole = 'owner',
    this.valueMinor = '-12000000',
    this.failNextChiefLoad = false,
    this.destinationsAfterDenial,
  });

  final String orgTitle;
  final String period;
  static const String _freshness = 'Снимок s7 · 2026-12-21';
  static const String _selectedDay = '2026-12-28';
  static const List<String> _navSections = [
    'cockpit',
    'cash',
    'taxes',
    'pnl',
    'approvals',
    _longSection,
  ];
  final bool includeMeta;
  final String? shellOrgId;
  final String? screenOrgId;
  bool denyNextActivate;
  final String initialRole;
  final String valueMinor;
  bool failNextChiefLoad;
  List<PersonaJson>? destinationsAfterDenial;
  bool useDeniedDestinations = false;
  int shellLoads = 0;
  final List<String> posts = <String>[];
  final List<Completer<PersonaJson>> acks = <Completer<PersonaJson>>[];

  List<PersonaJson> get _baseDestinations => [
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

  List<PersonaJson> get _currentDestinations =>
      useDeniedDestinations && destinationsAfterDenial != null
          ? destinationsAfterDenial!
          : _baseDestinations;

  PersonaJson get _initialDest =>
      _currentDestinations.firstWhere(
        (d) => d['role'] == initialRole,
        orElse: () => _currentDestinations.first,
      );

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
        'active': _initialDest,
        'destinations': _currentDestinations,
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
    if (screen == 'studio.chief_workbench') {
      if (failNextChiefLoad) {
        failNextChiefLoad = false;
        throw const ProblemDetails(
          type: 'urn:aifina:problem:server:error',
          code: 'aifina.server.unavailable',
          status: 500,
          title: 'Server Error',
          detail: 'Transient backend failure',
        );
      }
      final drafts = term.isNotEmpty && !term.startsWith('=')
          ? <Object?>[]
          : List<Object?>.generate(3, (i) => _chiefDraft(i, orgId: screenOrgId ?? shellOrgId));
      return {
        if (screenOrgId != null) 'orgId': screenOrgId,
        if (includeMeta) ...{
          'orgTitle': orgTitle,
          'period': period,
          'freshness': _freshness,
        },
        'screen': _fixture()['chiefAccountant'],
        'drafts': drafts,
      };
    }
    throw ArgumentError('Unexpected screen: $screen');
  }

  @override
  Future<void> activate(String role) async {
    if (denyNextActivate) {
      denyNextActivate = false;
      if (destinationsAfterDenial != null) useDeniedDestinations = true;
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
  Future<PersonaJson> postDraft(PersonaJson draft) {
    posts.add(draft['id'] as String);
    final c = Completer<PersonaJson>();
    acks.add(c);
    return c.future;
  }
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
  testWidgets(
    'Context bar precedes feed, breakpoints 1367→1366→1365 avoid 2-letter codes and inspector stays closed',
    (t) async {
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
        expect(
          find.descendant(
            of: find.byKey(const ValueKey('shell_wide_rail')),
            matching: find.text(label),
          ),
          findsOneWidget,
        );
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
    },
  );

  testWidgets(
    '480 and 320 at 150% and 200% text scale preserve sign, unit, long labels, visible focus and restore day',
    (t) async {
      final api = _ContextApi();
      addTearDown(() {
        t.platformDispatcher.clearTextScaleFactorTestValue();
        return t.binding.setSurfaceSize(null);
      });

      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Verify full matrix: 480 & 320 × 150% & 200%.
      for (final size in [const Size(480, 640), const Size(320, 568)]) {
        for (final scale in [1.5, 2.0]) {
          await t.binding.setSurfaceSize(size);
          t.platformDispatcher.textScaleFactorTestValue = scale;
          await t.pumpAndSettle();

          // No layout/overflow exceptions.
          expect(t.takeException(), isNull, reason: 'overflow at $size scale=$scale');

          // Context remains reachable.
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

          // Escape closes menu and restores keyboard focus to a visible focus target inside viewport.
          await t.sendKeyEvent(LogicalKeyboardKey.escape);
          await t.pumpAndSettle();
          expect(find.byKey(const ValueKey('shell_narrow_menu')), findsNothing);
          final escapeFocusCtx = FocusManager.instance.primaryFocus?.context;
          expect(escapeFocusCtx, isNotNull, reason: 'focus lost after Escape at $size scale=$scale');
          final menuBtnElement = t.element(menuBtn);
          final menuBtnFocused = escapeFocusCtx == menuBtnElement ||
              find
                  .descendant(of: menuBtn, matching: find.byElementPredicate((e) => e == escapeFocusCtx))
                  .evaluate()
                  .isNotEmpty;
          final headingFinder = find.byKey(const ValueKey('owner_heading'));
          final headingFocused = headingFinder.evaluate().isNotEmpty &&
              find
                  .descendant(
                    of: find.byKey(const ValueKey('owner_heading_focus_ring')),
                    matching: find.byElementPredicate((e) => e == escapeFocusCtx),
                  )
                  .evaluate()
                  .isNotEmpty;
          expect(
            menuBtnFocused || headingFocused,
            isTrue,
            reason: 'Escape must return focus to menu toggle or previous heading at $size scale=$scale',
          );
          final targetRect = t.getRect(menuBtnFocused ? menuBtn : headingFinder);
          expect(targetRect.top, greaterThanOrEqualTo(-0.5), reason: 'Escape focus target above viewport at $size scale=$scale');
          expect(targetRect.bottom, lessThanOrEqualTo(size.height + 0.5), reason: 'Escape focus target below viewport at $size scale=$scale');

          // Re-open menu and select long label: focus MUST land on owner_heading with visible AfFocusRing inside viewport.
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
          // L03B-03: unregistered menu item must keep last allowed section in header, menu and workspace.
          expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
          expect(
            find.descendant(
              of: find.byKey(const ValueKey('owner_route_error')),
              matching: find.textContaining(_longSection),
            ),
            findsOneWidget,
          );
          expect(find.text('Раздел · Обзор'), findsOneWidget);
          expect(find.text('День · 2026-12-28'), findsOneWidget);

          final ringFinder = find.byKey(const ValueKey('owner_heading_focus_ring'));
          expect(ringFinder, findsOneWidget, reason: 'missing owner_heading_focus_ring at $size scale=$scale');
          final ring = t.widget<AfFocusRing>(ringFinder);
          expect(ring.focused, isTrue, reason: 'owner_heading AfFocusRing must be visible at $size scale=$scale');

          final headingRect = t.getRect(find.byKey(const ValueKey('owner_heading')));
          final ctxRect = t.getRect(find.byKey(const ValueKey('shell_context_bar')));
          expect(headingRect.left, greaterThanOrEqualTo(-0.5), reason: 'heading clipped left at $size scale=$scale');
          expect(headingRect.right, lessThanOrEqualTo(size.width + 0.5), reason: 'heading clipped right at $size scale=$scale');
          expect(headingRect.top, greaterThanOrEqualTo(-0.5), reason: 'heading above viewport at $size scale=$scale');
          expect(headingRect.bottom, lessThanOrEqualTo(size.height + 0.5), reason: 'heading below viewport at $size scale=$scale');
          if (ctxRect.bottom > 0) {
            expect(headingRect.top, greaterThanOrEqualTo(ctxRect.bottom - 1), reason: 'heading obscured by context bar at $size scale=$scale');
          }
          expect(t.takeException(), isNull, reason: 'post-select overflow at $size scale=$scale');
        }
      }

      // Return to 1366 at 100%: last allowed section, day, company, period and freshness are restored.
      await t.binding.setSurfaceSize(const Size(1366, 768));
      t.platformDispatcher.textScaleFactorTestValue = 1.0;
      await t.pumpAndSettle();
      expect(find.text('Раздел · Обзор'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(find.text('Период · 2026-12-01 — 2026-12-30'), findsOneWidget);
      expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Non-owner narrow menu selection displays visible content focus ring inside viewport',
    (t) async {
      final api = _ContextApi(initialRole: 'chief_accountant');
      addTearDown(() => t.binding.setSurfaceSize(null));
      await t.binding.setSurfaceSize(const Size(320, 568));
      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
      await t.pumpAndSettle();
      final reports = find.byKey(const ValueKey('shell_nav_reports'));
      await t.ensureVisible(reports);
      await t.pumpAndSettle();
      await t.tap(reports);
      await t.pumpAndSettle();

      final ring = t.widget<AfFocusRing>(find.byKey(const ValueKey('shell_content_focus_ring')));
      expect(ring.focused, isTrue);
      expect(find.text('Раздел · Отчёты'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'In-flight command, draft identity, ack and rejection survive 1366→1365→320→1366 resize',
    (t) async {
      final api = _ContextApi(initialRole: 'chief_accountant');
      addTearDown(() => t.binding.setSurfaceSize(null));

      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Open document 0 and edit its number field so we confirm unsaved draft edits survive resize.
      expect(find.text('Paper 0'), findsOneWidget);
      await t.tap(find.text('OCR number'));
      await t.pump();
      final activeEditor = find.byWidgetPredicate(
        (w) => w is EditableText && w.focusNode.hasFocus,
      );
      expect(activeEditor, findsOneWidget);
      await t.enterText(activeEditor, 'Paper 0 Edited');
      await t.pump();
      // Exit text input so Ctrl+Enter shortcut triggers post().
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pump();

      // Send document 0 -> PENDING_SERVER_ACK (single postDraft call).
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pump();
      expect(api.posts, ['doc-0']);
      expect(find.text('doc-0 PENDING_SERVER_ACK'), findsOneWidget);

      // Resize across 1366 → 1365 → 320 → 1366 while postDraft is still in-flight!
      for (final size in [const Size(1365, 768), const Size(320, 568), const Size(1366, 768)]) {
        await t.binding.setSurfaceSize(size);
        await t.pumpAndSettle();
        expect(find.text('doc-0 PENDING_SERVER_ACK'), findsOneWidget, reason: 'lost pending state at $size');
        expect(api.posts, ['doc-0'], reason: 'duplicate send at $size');
      }

      // Move back to 320 and complete the delayed server ack.
      await t.binding.setSurfaceSize(const Size(320, 568));
      await t.pumpAndSettle();
      api.acks[0].complete({
        'aggregateId': 'doc-0',
        'cmdReceiptId': 'cmd_01J00000000000000000000099',
      });
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_attempt_posted_doc-0')), findsOneWidget);
      expect(find.textContaining('cmd_01J00000000000000000000099'), findsOneWidget);

      // Return to 1366 -> receipt and single send remain intact.
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_attempt_posted_doc-0')), findsOneWidget);
      expect(find.textContaining('cmd_01J00000000000000000000099'), findsOneWidget);
      expect(api.posts, ['doc-0']);

      // Submit doc-1, resize 1366 → 1365 → 320, then fail with delayed 503 uncertain outcome.
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pump();
      expect(api.posts, ['doc-0', 'doc-1']);
      expect(find.text('doc-1 PENDING_SERVER_ACK'), findsOneWidget);

      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(320, 568));
      await t.pumpAndSettle();
      api.acks[1].completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:network:unavailable',
          code: 'aifina.service.unavailable',
          status: 503,
          title: 'Service Unavailable',
          detail: 'Server temporarily unavailable',
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc-1')), findsOneWidget);
      expect(find.textContaining('Проверяем результат · doc-1'), findsOneWidget);

      // Return to 1366 -> uncertain outcome for doc-1 is preserved and no duplicate post was made.
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc-1')), findsOneWidget);
      expect(api.posts, ['doc-0', 'doc-1']);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Context switch, org mismatch, denied role (403) and missing metadata clear stale data and re-resolve',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      // 1. Denied role switch / revocation with an uncertain correction attempt preserves
      //    only the attempt receipt separately while clearing ALL closed metadata.
      var denyNextResumeShell = false;
      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (denyNextResumeShell) {
            denyNextResumeShell = false;
            return (
              statusCode: 403,
              body: {'code': 'aifina.auth.permission_denied', 'traceId': 'req-403-resume'},
            );
          }
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'orgTitle': 'ООО «Северная Логистика и Снабжение»',
              'period': '2026-12-01 — 2026-12-30',
              'freshness': 'Снимок s7 · 2026-12-21',
              'selectedDay': '2026-12-28',
              'active': {
                'role': 'owner',
                'screenKey': 'studio.owner_cockpit',
                'title': 'Руководитель',
                'navSections': ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
              },
              'destinations': [
                {
                  'role': 'owner',
                  'screenKey': 'studio.owner_cockpit',
                  'title': 'Руководитель',
                  'navSections': ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
                },
                {
                  'role': 'chief_accountant',
                  'screenKey': 'studio.chief_workbench',
                  'title': 'Главный бухгалтер',
                  'navSections': ['ledger', 'primary_docs'],
                },
              ],
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'period': '2026-12-01 — 2026-12-30',
              'freshness': 'Снимок s7 · 2026-12-21',
              'selectedDay': '2026-12-28',
              'screen': _ownerScreen(),
            },
          );
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'Gateway timeout',
            retryable: true,
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('http_403'), api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);

      // Create an uncertain correction attempt before 403 to verify it survives separately from closed data.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final corrFields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(corrFields.at(0), 'jrn_01J000000000000000000020');
      await t.enterText(corrFields.at(1), '2026-12-28');
      await t.enterText(corrFields.at(2), 'Сбой связи');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // Revocation (403) during resume clears closed metadata while preserving uncertain attempt receipt separately.
      denyNextResumeShell = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await t.pump();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pumpAndSettle();
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_error_last_action')), findsOneWidget);
      expect(find.text('Компания · не указана'), findsOneWidget);
      expect(find.text('Период · не указан'), findsOneWidget);
      expect(find.text('Свежесть · не указана'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      expect(find.textContaining('jrn_01J000000000000000000020'), findsNothing);
      expect(find.textContaining('ООО «Северная Логистика и Снабжение»'), findsNothing);

      // Fresh owner shell without uncertain correction for immediate 403 activation denial.
      final api403 = _ContextApi(
        denyNextActivate: true,
        destinationsAfterDenial: [
          {
            'role': 'owner',
            'screenKey': 'studio.owner_cockpit',
            'title': 'Руководитель',
            'navSections': ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
          },
        ],
      );
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('owner_403'), api: api403, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(find.text('Раздел · Обзор'), findsOneWidget);

      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.text('−120\u00a0000,00 RUB'), findsNothing);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      // All stale context metadata MUST be cleared!
      expect(find.text('Компания · не указана'), findsOneWidget);
      expect(find.text('Роль · не назначена'), findsOneWidget);
      expect(find.text('Период · не указан'), findsOneWidget);
      expect(find.text('Свежесть · не указана'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(find.byKey(const ValueKey('shell_context_section')), findsNothing);
      expect(find.textContaining('ООО «Северная Логистика и Снабжение»'), findsNothing);
      // Changed role set from studio.shell: chief_accountant is no longer offered!
      expect(find.byKey(const ValueKey('shell_allowed_workspace_owner')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_chief_accountant')), findsNothing);

      // Alt+I MUST NOT open inspector after 403.
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyI);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

      // Retry re-resolves the initial route cleanly.
      final loadsBeforeRetry = api403.shellLoads;
      await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
      await t.pumpAndSettle();
      expect(api403.shellLoads, loadsBeforeRetry + 1);
      expect(find.text('−120\u00a0000,00 RUB'), findsOneWidget);
      expect(find.text('aifina.auth.permission_denied'), findsNothing);

      // 2. Denied role switch from filled chief document clears document & metadata, blocks Alt+I.
      final chief403 = _ContextApi(initialRole: 'chief_accountant', denyNextActivate: true);
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('chief_403'), api: chief403, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.text('Paper 0'), findsOneWidget);
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.text('Paper 0'), findsNothing);
      expect(find.text('Компания · не указана'), findsOneWidget);
      expect(find.text('Период · не указан'), findsOneWidget);
      expect(find.text('Свежесть · не указана'), findsOneWidget);
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyI);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

      // 3. Non-auth 500 failure after activate clears stale metadata cleanly too.
      final chief500 = _ContextApi(failNextChiefLoad: true);
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('owner_to_500'), api: chief500, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('aifina.server.unavailable'), findsOneWidget);
      expect(find.text('Компания · не указана'), findsOneWidget);
      expect(find.text('Период · не указан'), findsOneWidget);
      expect(find.text('Свежесть · не указана'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(find.byKey(const ValueKey('shell_context_section')), findsNothing);

      // 4. Org switch clears previous org data and stale response cannot overwrite new org.
      final staleApi = _DelayedShellApi(orgTitle: 'Старая компания', valueMinor: '-9990000');
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('org_switch'), api: staleApi, orgId: _orgA, account: const SizedBox()));
      await t.pump();
      final nextApi = _ContextApi(orgTitle: 'Новая компания', period: '2027-01', valueMinor: '-500000');
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('org_switch'), api: nextApi, orgId: _orgB, account: const SizedBox()));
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

      // 5. Server orgId mismatch on shell and screen rejects payload and clears all previous data.
      final mismatchApi = _ContextApi(shellOrgId: _orgA);
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('mismatch_shell'), api: mismatchApi, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
      expect(find.text('−5\u00a0000,00 RUB'), findsNothing);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);

      final screenMismatchApi = _ContextApi(screenOrgId: _orgA);
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('mismatch_screen'), api: screenMismatchApi, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);

      // 6. Missing metadata is reported honestly without fabricated values.
      final bareApi = _ContextApi(includeMeta: false);
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('bare'), api: bareApi, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.text('Период · не указан'), findsOneWidget);
      expect(find.text('Свежесть · не указана'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(t.takeException(), isNull);
    },
  );
}
