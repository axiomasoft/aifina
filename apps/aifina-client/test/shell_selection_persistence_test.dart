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
const _approvalA = 'doc_01J0000000000000000000APP1';
const _approvalB = 'doc_01J0000000000000000000APP2';

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

List<PersonaJson> _approvalsList({bool includeA = true}) => [
  if (includeA)
    {
      'requestState': 'pending',
      'bucket': 'urgent',
      'proposal': {
        'targetId': _approvalA,
        'preview': {
          'before': {'minor': '100000', 'currency': 'RUB'},
          'after': {'minor': '250000', 'currency': 'RUB'},
        },
      },
    },
  {
    'requestState': 'pending',
    'bucket': 'normal',
    'proposal': {
      'targetId': _approvalB,
      'preview': {
        'before': {'minor': '50000', 'currency': 'RUB'},
        'after': {'minor': '75000', 'currency': 'RUB'},
      },
    },
  },
];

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
    'Z12: 5 owner sections, collapse menu with full labels, deep link, Back restores filter and selected row',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'screen': _ownerScreen(),
              'approvals': _approvalsList(),
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Walk all 5 owner sections and verify distinct section views.
      for (final (key, expectedHeading) in const [
        ('cockpit', 'Обзор'),
        ('cash', 'Деньги'),
        ('taxes', 'Налоги'),
        ('pnl', 'Прибыль'),
        ('approvals', 'Согласования'),
      ]) {
        await t.tap(find.byKey(ValueKey('shell_nav_$key')));
        await t.pumpAndSettle();
        expect(find.byKey(ValueKey('owner_section_$key')), findsOneWidget);
        expect(
          t.widget<Text>(find.byKey(const ValueKey('owner_heading'))).data,
          expectedHeading,
        );
      }

      // Collapse rail on 1366, then narrow to 1365 -> full labels still available via "Меню".
      await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsNothing);
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
      await t.pumpAndSettle();
      for (final label in const ['Обзор', 'Деньги', 'Налоги', 'Прибыль', 'Согласования']) {
        expect(
          find.descendant(of: find.byKey(const ValueKey('shell_narrow_menu')), matching: find.text(label)),
          findsOneWidget,
        );
      }
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_menu_toggle')));
      await t.pumpAndSettle();

      // Navigate via search ("Долги" -> cash + receivables filter), select a row.
      final searchField = find.descendant(
        of: find.byKey(const ValueKey('owner_search_field')),
        matching: find.byType(EditableText),
      );
      await t.enterText(searchField, 'Долги');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_search_pick_search_debts')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Фильтр: Долги'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsOneWidget);

      // Follow another deep link (taxes via nav) -> verify S03: NO foreign selection or false missing-row notice in taxes!
      await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_taxes')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsNothing);
      expect(find.byKey(const ValueKey('owner_missing_row_notice')), findsNothing);
      await t.tap(find.byKey(const ValueKey('owner_back_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Фильтр: Долги'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsOneWidget);
      final selectBtn = t.widget<AfButton>(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      expect(selectBtn.selected, isTrue);

      // S03: _openOwnerDay preserves selectedRowId across navigation and Back.
      await t.tap(find.byKey(const ValueKey('shell_nav_cockpit')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_missing_row_notice')), findsNothing);
      await t.tap(find.byKey(const ValueKey('owner_primary_open_risk')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('owner_back_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Z12: role switch prompts before leaving unsaved edit, stay preserves draft, discard hides old data; role filter persists',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int activations = 0;
      String activeRole = 'owner';

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          final payload = _shellPayload();
          final dests = payload['destinations'] as List<PersonaJson>;
          payload['active'] = dests.firstWhere((d) => d['role'] == activeRole);
          return (statusCode: 200, body: payload);
        }
        if (uri.path == '/api/v1/personas/activate') {
          activations++;
          final decoded = bodyJson != null ? jsonDecode(bodyJson) as PersonaJson : const <String, Object?>{};
          activeRole = decoded['role'] as String? ?? 'chief_accountant';
          return (statusCode: 200, body: {'role': activeRole});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'screen': _ownerScreen(),
              'approvals': _approvalsList(),
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <Object?>[],
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Set filter and select row in owner role.
      final searchField = find.descendant(
        of: find.byKey(const ValueKey('owner_search_field')),
        matching: find.byType(EditableText),
      );
      await t.enterText(searchField, 'Долги');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_search_pick_search_debts')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      await t.pumpAndSettle();

      // Create an unsaved draft inside CorrectionPanel.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000055');
      await t.pumpAndSettle();

      // Attempt role switch -> confirmation prompt appears BEFORE activate is called!
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(activations, 0);
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);

      // Choose "Остаться" -> keeps owner role, filter, selected row, and draft!
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(activations, 0);
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsNothing);
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Фильтр: Долги'), findsOneWidget);
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0)).controller.text,
        'jrn_01J000000000000000000055',
      );

      // Retry role switch and explicitly discard -> old owner data is hidden, chief workbench shown.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_discard_btn')));
      await t.pumpAndSettle();
      expect(activations, 1);
      expect(find.byKey(const ValueKey('owner_section_cash')), findsNothing);
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsNothing);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);

      // Return to owner -> owner's saved filter & selected row are restored per role!
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(activations, 2);
      expect(find.text('Фильтр: Долги'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'S01+S02: Alt+P prompts on dirty draft (including after committed), and role switch isolates pending/uncertain/committed attempts',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int activations = 0;
      int writes = 0;
      String activeRole = 'owner';
      String postMode = 'timeout';
      final seenKeys = <String?>[];
      Completer<({int statusCode, Map<String, Object?> body})>? delayedPost;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          final payload = _shellPayload();
          final dests = payload['destinations'] as List<PersonaJson>;
          payload['active'] = dests.firstWhere((d) => d['role'] == activeRole);
          return (statusCode: 200, body: payload);
        }
        if (uri.path == '/api/v1/personas/activate') {
          activations++;
          final decoded = bodyJson != null ? jsonDecode(bodyJson) as PersonaJson : const <String, Object?>{};
          activeRole = decoded['targetPersona'] as String? ?? decoded['role'] as String? ?? 'chief_accountant';
          return (statusCode: 200, body: {'role': activeRole});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {'orgId': _orgA, 'screen': _ownerScreen(), 'approvals': _approvalsList()},
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <Object?>[]},
          );
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writes++;
          seenKeys.add(headers['Idempotency-Key']);
          if (postMode == 'delayed') {
            delayedPost = Completer<({int statusCode, Map<String, Object?> body})>();
            return delayedPost!.future;
          }
          if (postMode == 'timeout') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:network:timeout',
              code: 'aifina.network.timeout',
              status: 504,
              title: 'Timeout',
              detail: 'Request timed out',
              retryable: true,
            );
          }
          return (
            statusCode: 200,
            body: {'cmdReceiptId': headers['Idempotency-Key'], 'aggregateId': 'jrn_01J0K0000000000000000001'},
          );
        }
        if (method == 'GET' && uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
          final key = uri.pathSegments[uri.pathSegments.length - 2];
          return (
            statusCode: 200,
            body: <String, Object?>{
              'contractVersion': '1',
              'envelopeKind': 'action_result',
              'orgId': _orgA,
              'placement': 'local_sqlite3mc',
              'role': activeRole,
              'actorKind': 'human',
              'policyEpoch': 1,
              'subjectId': 'act_01J00000000000000000000001',
              'action': 'read_by_key',
              'objectId': 'jrn_01J0K0000000000000000000',
              'attemptKey': key,
              'intentDigest': 'sha256:0000000000000000000000000000000000000000000000000000000000000000',
              'clientVersion': '1.0',
              'coreVersion': '1.0',
              'receiptId': 'cmd_01J000000000000000000RCP',
              'result': 'accepted',
              'effects': 1,
              'retryAllowed': false,
              'reconcileRequired': false,
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Enter draft, move focus out of EditableText, press Alt+P -> prompts with 0 activations!
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000060');
      await t.enterText(fields.at(1), '2026-12-28');
      await t.enterText(fields.at(2), 'Сбой с изоляцией роли');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyP);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(activations, 0);
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();

      // Submit -> uncertain in owner. Switch to chief_accountant -> chief MUST NOT see owner's pending bar or notice!
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 1);
      final ownerUncertainKey = seenKeys.single!;
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // L17A-01: uncertain attempt holds role switch (no discard, no bypass, 0 extra writes).
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.textContaining(ownerUncertainKey), findsWidgets);
      expect(writes, 1);

      // Reconcile owner's uncertain attempt via B38 read-only -> unlocks switch to chief;
      // chief MUST NOT see owner's notice or receipt.
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      expect(writes, 1);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsNothing);
      expect(find.textContaining(ownerUncertainKey), findsNothing);
      expect(find.textContaining('jrn_01J0K0000000000000000000'), findsNothing);

      // Also test committed isolation + NEW draft prompt after committed (S01).
      postMode = 'ok';
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final chiefFields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(chiefFields.at(0), 'jrn_01J000000000000000000061');
      await t.enterText(chiefFields.at(1), '2026-12-28');
      await t.enterText(chiefFields.at(2), 'Успешное сторно');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 2);
      expect(find.byKey(const ValueKey('shell_notice_toast')), findsOneWidget);

      // Enter a NEW draft while previous status is committed -> Alt+P MUST prompt!
      final newDraftFields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(newDraftFields.at(0), 'jrn_01J000000000000000000062');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      final activationsBeforePrompt = activations;
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyP);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(activations, activationsBeforePrompt);

      // Discard new draft -> switch to owner (chief's committed notice is hidden in owner).
      await t.tap(find.byKey(const ValueKey('shell_switch_discard_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.textContaining('jrn_01J0K0000000000000000001'), findsNothing);

      // Also verify delayed pending POST in chief isolates cleanly during switch.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      postMode = 'delayed';
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final pf = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
      await t.enterText(pf.at(0), 'jrn_01J000000000000000000063');
      await t.enterText(pf.at(1), '2026-12-28');
      await t.enterText(pf.at(2), 'В полёте');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pump();
      expect(writes, 3);
      // L17A-01: delayed pending POST holds role switch until completed (no leak to owner).
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.textContaining(seenKeys.last!), findsWidgets);
      delayedPost!.complete((
        statusCode: 200,
        body: {'cmdReceiptId': seenKeys.last, 'aggregateId': 'jrn_01J0K0000000000000000003'},
      ));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('jrn_01J0K0000000000000000003'), findsOneWidget);
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.textContaining('jrn_01J0K0000000000000000003'), findsNothing);
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.textContaining(seenKeys.last!), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      expect(find.textContaining('jrn_01J0K0000000000000000003'), findsOneWidget);
      expect(writes, 3);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Negative + V01: disappeared selected row offers working filter reset inside shell; 403 clears pre-existing selection; old vs new payload',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      bool includeA = true;
      bool denyActivate = false;
      bool legacyMinimalPayload = false;
      String activeRole = 'owner';

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          final payload = _shellPayload(orgId: _orgA);
          final dests = payload['destinations'] as List<PersonaJson>;
          payload['active'] = dests.firstWhere((d) => d['role'] == activeRole);
          if (legacyMinimalPayload) {
            payload.remove('period');
            payload.remove('freshness');
          }
          return (statusCode: 200, body: payload);
        }
        if (uri.path == '/api/v1/personas/activate') {
          if (denyActivate) {
            return (
              statusCode: 403,
              body: {'code': 'aifina.auth.permission_denied', 'traceId': 'req-y12a-403'},
            );
          }
          final decoded = bodyJson != null ? jsonDecode(bodyJson) as PersonaJson : const <String, Object?>{};
          activeRole = decoded['targetPersona'] as String? ?? decoded['role'] as String? ?? 'chief_accountant';
          return (statusCode: 200, body: {'role': activeRole});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'screen': _ownerScreen(),
              if (!legacyMinimalPayload) 'approvals': _approvalsList(includeA: includeA),
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <Object?>[]},
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // V01: Apply filter and select approvalA inside the live shell.
      await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_select_row_$_approvalA')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalA')), findsOneWidget);

      // Simulate server reload removing approvalA via role round-trip inside the SAME shell.
      includeA = false;
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();

      // Disappeared row notice appears, NO auto-substitution to approvalB, and reset button WORKS!
      expect(find.byKey(const ValueKey('owner_missing_row_notice')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_missing_row_reset_filter')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);
      await t.tap(find.byKey(const ValueKey('owner_missing_row_reset_filter')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_missing_row_notice')), findsNothing);
      expect(find.byKey(const ValueKey('owner_filter_bar')), findsNothing);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);

      // V01: 403 on role switch in the SAME shell with pre-existing selection clears selection immediately!
      await t.tap(find.byKey(const ValueKey('owner_select_row_$_approvalB')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsOneWidget);
      denyActivate = true;
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);
      expect(find.byKey(const ValueKey('owner_section_approvals')), findsNothing);

      // V01: Old (minimal) response shape vs new response shape.
      denyActivate = false;
      legacyMinimalPayload = true;
      await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalA')), findsNothing);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);

      // Org switch to orgB clears stale selection cleanly.
      legacyMinimalPayload = false;
      includeA = true;
      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgB, orgTitle: 'ООО «Бета»'));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {'orgId': _orgB, 'screen': _ownerScreen(), 'approvals': _approvalsList(includeA: false)},
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });
      await t.pumpWidget(AfDualPersonaShell(api: apiB, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalA')), findsNothing);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);
      expect(t.takeException(), isNull);
    },
  );
}
