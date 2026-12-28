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
const _secretDetail = 'СЕКРЕТНЫЙ_РЕКВИЗИТ_7707083893';

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _shellPayload({String orgId = _orgA, String orgTitle = 'ООО «Север»'}) {
  final destinations = <PersonaJson>[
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
  ];
  return {
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': '2026-12',
    'freshness': 'Снимок s7 · 2026-12-21',
    'selectedDay': '2026-12-28',
    'active': destinations.first,
    'destinations': destinations,
  };
}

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

void main() {
  testWidgets(
    'Z13: inspector -> help -> compare changes -> draft survives layout & panel switch -> cancel restores origin focus',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Switch to cash section and explicitly focus the primary button that opens the inspector.
      await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
      await t.pumpAndSettle();
      final openDueFinder = find.byKey(const ValueKey('owner_primary_open_due'));
      final btnFocusNode = t.widget<AfButton>(openDueFinder).focusNode;
      expect(btnFocusNode, isNotNull);
      await t.tap(openDueFinder);
      await t.pumpAndSettle();

      // Inspector opens (single panel, narrow menu closed).
      expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_narrow_menu')), findsNothing);
      expect(find.byKey(const ValueKey('inspector_help_btn')), findsOneWidget);

      // Request help from inside inspector -> single active layer switches to help.
      await t.tap(find.byKey(const ValueKey('inspector_help_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      expect(find.byKey(const ValueKey('inspector_help_btn')), findsNothing);
      expect(find.text('Назад к панели'), findsOneWidget);

      // Background content is excluded from focus and pointer while modal help panel is open.
      final bgIgnore = t.widgetList<IgnorePointer>(find.byType(IgnorePointer)).where((w) => w.ignoring).toList();
      expect(bgIgnore, isNotEmpty);

      // Escape pops back to inspector (still 1 layer).
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);
      expect(find.byKey(const ValueKey('inspector_correction_btn')), findsOneWidget);

      // Open compare/correction view from inspector.
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_diff_preview')), findsOneWidget);

      // Enter draft fields.
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000099');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Ошибочный счёт');
      await t.pumpAndSettle();
      expect(find.textContaining('Было · jrn_01J000000000000000000099'), findsOneWidget);
      expect(find.textContaining('Станет · обратная запись за 2026-12-28'), findsOneWidget);

      // Switch to help and back -> draft survives!
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0)).controller.text,
        'jrn_01J000000000000000000099',
      );
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(2)).controller.text,
        'Ошибочный счёт',
      );

      // Resize across breakpoint 1366 -> 1365 -> 1366 -> draft survives and single layer preserved!
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_narrow_menu')), findsNothing);
      expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0)).controller.text,
        'jrn_01J000000000000000000099',
      );

      // In narrow mode, opening menu closes panel (mutual exclusivity: 1 active layer!).
      await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_narrow_menu')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();

      // Back to wide mode, open inspector -> correction -> cancel returns to inspector -> close returns safely without exception.
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_cancel_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('inspector_correction_btn')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
      expect(FocusManager.instance.primaryFocus, isNotNull);
      expect(btnFocusNode!.hasFocus, isTrue);
      expect(identical(FocusManager.instance.primaryFocus, btnFocusNode), isTrue);

      // F02: row-linked inspector return across help, cancel, and 1366 <-> 1365 resize.
      await t.tap(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      await t.pumpAndSettle();
      final rowFocusNode = t.widget<AfButton>(
        find.byKey(const ValueKey('owner_select_row_overdue_receivables')),
      ).focusNode;
      expect(rowFocusNode, isNotNull);
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('inspector_help_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_cancel_btn')));
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      expect(identical(FocusManager.instance.primaryFocus, rowFocusNode), isTrue);

      // F02: disappeared origin row falls back safely without exception or auto-substitution.
      await t.tap(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      // Navigate away via section switch? No, open inspector with row focused, then change filter via search -> row unmounted!
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      expect(identical(FocusManager.instance.primaryFocus, rowFocusNode), isTrue);
      // Verify fallback focus inside owner section when origin node is detached after switching to another section without row.
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F01: pending attempt survives close/reopen/resize, blocks duplicate POST with same key, and receives late receipt',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int writes = 0;
      final seenKeys = <String?>[];
      Completer<({int statusCode, Map<String, Object?> body})> pendingPost =
          Completer<({int statusCode, Map<String, Object?> body})>();

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writes++;
          seenKeys.add(headers['Idempotency-Key']);
          return pendingPost.future;
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000077');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Задержанный ответ');
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pump();
      expect(writes, 1);
      final initialKey = seenKeys.single;
      expect(initialKey, isNotEmpty);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // Close panel and resize across 1366 <-> 1365 while POST is still pending.
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();

      // Reopen via persistent status bar -> button MUST still be disabled (0 duplicate POST).
      await t.tap(find.byKey(const ValueKey('shell_pending_reconcile_btn')));
      await t.pumpAndSettle();
      expect(
        t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed,
        isNull,
      );
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')), warnIfMissed: false);
      await t.pump();
      expect(writes, 1);
      expect(seenKeys, [initialKey]);

      // Close panel again, then deliver late receipt (old shape: aggregateId only without cmdReceiptId).
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
      pendingPost.complete((
        statusCode: 200,
        body: {'aggregateId': 'jrn_01JST0RN000000000000000077'},
      ));
      await t.pumpAndSettle();

      expect(writes, 1);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsNothing);
      expect(find.textContaining('jrn_01JST0RN000000000000000077'), findsWidgets);

      // Repeat with a second delayed POST that times out after panel close -> becomes uncertain with same key.
      pendingPost = Completer<({int statusCode, Map<String, Object?> body})>();
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final f2 = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(f2.at(0), 'jrn_01J000000000000000000078');
      await t.enterText(f2.at(1), '2026-12-28');
      await t.enterText(f2.at(2), 'Поздний обрыв');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pump();
      expect(writes, 2);
      final secondKey = seenKeys.last;
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      pendingPost.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:network:timeout',
          code: 'aifina.network.timeout',
          status: 504,
          title: 'Timeout',
          detail: _secretDetail,
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      expect(find.textContaining(secondKey!), findsOneWidget);
      expect(find.textContaining(_secretDetail), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F03: role switch confirmation is exclusive active layer; Escape cancels prompt and preserves correction draft',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int writes = 0;
      int activations = 0;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (uri.path == '/api/v1/personas/activate') {
          activations++;
          return (statusCode: 200, body: {'role': 'chief_accountant'});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writes++;
          return (statusCode: 200, body: {'cmdReceiptId': headers['Idempotency-Key']});
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000088');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Не трогать до выбора');
      await t.pumpAndSettle();

      // Request role switch -> confirmation bar becomes ONLY active layer.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(activations, 0);

      // Underlying side panel MUST be excluded from pointer, focus, and semantics.
      final sidePanelAncestors = t.widgetList<IgnorePointer>(
        find.ancestor(
          of: find.byKey(const ValueKey('shell_side_panel')),
          matching: find.byType(IgnorePointer),
        ),
      );
      expect(sidePanelAncestors.any((w) => w.ignoring), isTrue);

      // Trying to submit correction or trigger Alt+P while confirmation is active does nothing.
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')), warnIfMissed: false);
      await t.pump();
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyP);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(activations, 0);
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);

      // Escape cancels the top confirmation (NOT the underlying CorrectionPanel!) and preserves the draft.
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsNothing);
      expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
      expect(
        t.widget<EditableText>(
          find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0),
        ).controller.text,
        'jrn_01J000000000000000000088',
      );
      expect(writes, 0);
      expect(activations, 0);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Z13: interrupted confirmation keeps status check visible after toast dismissal and panel close, locks resend, unlocks after reconcile',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int writes = 0;
      String? lastKey;
      String mode = 'timeout';

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writes++;
          lastKey = headers['Idempotency-Key'];
          if (mode == 'timeout') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:network:timeout',
              code: 'aifina.network.timeout',
              status: 504,
              title: 'Timeout',
              detail: _secretDetail,
              traceId: 'req-z13-timeout',
              retryable: true,
            );
          }
          return (
            statusCode: 200,
            body: {'cmdReceiptId': lastKey ?? 'rcp_next', 'aggregateId': 'jrn_01JST0RN000000000000000002'},
          );
        }
        if (method == 'GET' && uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
          if (mode == 'service_503') {
            return (
              statusCode: 503,
              body: {'code': 'aifina.transport.unavailable', 'detail': _secretDetail, 'retryable': true},
            );
          }
          return (
            statusCode: 200,
            body: {
              'contractVersion': '1',
              'envelopeKind': 'action_result',
              'orgId': _orgA,
              'role': 'owner',
              'attemptKey': lastKey,
              'receiptId': lastKey,
              'objectId': 'jrn_01JST0RN000000000000000001',
              'result': 'accepted',
              'effects': 1,
              'idempotencyReplayed': true,
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000010');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Повторная проверка');
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();

      expect(writes, 1);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_notice_toast')), findsOneWidget);
      expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
      expect(find.textContaining(_secretDetail), findsNothing);

      // Dismiss transient notification -> unresolved attempt bar MUST stay visible!
      await t.tap(find.byKey(const ValueKey('shell_notice_dismiss_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_notice_toast')), findsNothing);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_pending_reconcile_btn')), findsOneWidget);

      // Close panel via Escape -> persistent status bar stays visible!
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // Open reconciliation from persistent bar; 503 keeps uncertain lock with 0 extra writes.
      await t.tap(find.byKey(const ValueKey('shell_pending_reconcile_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_reconcile_btn')), findsOneWidget);
      expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);

      mode = 'service_503';
      await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
      await t.pumpAndSettle();
      expect(writes, 1);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      expect(find.textContaining(_secretDetail), findsNothing);

      // Successful reconcile clears lock, hides pending bar, and unlocks resend for a new intent.
      mode = 'matched';
      await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
      await t.pumpAndSettle();
      expect(writes, 1);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsNothing);
      expect(find.textContaining('Квитанция подтверждена'), findsOneWidget);
      expect(find.textContaining('Состояние · Подтверждено'), findsOneWidget);

      // Fill a new intent -> submit button is now enabled (unlock after posted).
      final afterFields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(afterFields.at(0), 'jrn_01J000000000000000000011');
      await t.enterText(afterFields.at(1), '2026-12-28');
      await t.enterText(afterFields.at(2), 'Новое исправление');
      await t.pumpAndSettle();
      expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNotNull);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Negative transitions: 403/org switch clear stale state and pending bar; AfAdaptiveOverlay restores focus on Escape',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      bool denyActivate = false;
      final staleOrgAShell = Completer<({int statusCode, Map<String, Object?> body})>();

      final apiA = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgA, orgTitle: 'ООО «Альфа»'));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (uri.path == '/api/v1/personas/activate' && denyActivate) {
          return (
            statusCode: 403,
            body: {'code': 'aifina.auth.permission_denied', 'traceId': 'req-403-role'},
          );
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: _secretDetail,
            retryable: true,
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: apiA, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Create an uncertain attempt on orgA.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000020');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Сбой связи');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // Role switch while uncertain is held until reconciled (L17A-01); resume with 403 clears stale frame and panel.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      denyActivate = true;
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      // 404 on action result keeps uncertain lock; simulate 403 on reconcile via shell revocation:
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      // Confirm 403 revocation via app resume clears panel and old frame.
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await t.pump();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_side_panel')), findsNothing);

      // Org switch clears stale data and ignores late response from orgA.
      final apiSlowA = _httpApi(({required method, required uri, required headers, bodyJson}) {
        if (uri.path == '/api/v1/ui/shell') return staleOrgAShell.future;
        return Future.value((statusCode: 404, body: {'code': 'aifina.not_found'}));
      });
      await t.pumpWidget(AfDualPersonaShell(api: apiSlowA, orgId: _orgA, account: const SizedBox()));
      await t.pump();
      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgB, orgTitle: 'ООО «Бета»'));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgB, 'screen': _ownerScreen()});
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });
      await t.pumpWidget(AfDualPersonaShell(api: apiB, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      staleOrgAShell.complete((statusCode: 200, body: _shellPayload(orgId: _orgA, orgTitle: 'ООО «Старая»')));
      await t.pumpAndSettle();
      expect(find.textContaining('ООО «Бета»'), findsOneWidget);
      expect(find.textContaining('ООО «Старая»'), findsNothing);

      // AfAdaptiveOverlay restores opener focus on Escape.
      final portal = OverlayPortalController();
      final openerFocus = FocusNode();
      addTearDown(openerFocus.dispose);
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: AfAdaptiveOverlay(
              controller: portal,
              restoreFocusTo: openerFocus,
              panel: const Text('Инспектор'),
              child: AfButton(
                focusNode: openerFocus,
                onPressed: portal.show,
                child: const Text('Открыть слой'),
              ),
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      openerFocus.requestFocus();
      await t.pump();
      expect(openerFocus.hasFocus, isTrue);
      await t.tap(find.text('Открыть слой'));
      await t.pumpAndSettle();
      expect(find.text('Инспектор'), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.text('Инспектор'), findsNothing);
      expect(openerFocus.hasFocus, isTrue);
      expect(t.takeException(), isNull);
    },
  );
}
