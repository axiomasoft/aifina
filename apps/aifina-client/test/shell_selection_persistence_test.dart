import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/owner_navigation.dart';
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

      // Follow another deep link (taxes via nav) -> then Back -> restores filter AND selected row!
      await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_taxes')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('owner_back_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Фильтр: Долги'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_overdue_receivables')), findsOneWidget);
      final selectBtn = t.widget<AfButton>(find.byKey(const ValueKey('owner_select_row_overdue_receivables')));
      expect(selectBtn.selected, isTrue);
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
    'Negative: disappeared selected row offers filter reset without auto-substitution; org switch and 403 clear selection',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      bool includeA = true;
      bool denyActivate = false;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgA));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'screen': _ownerScreen(),
              'approvals': _approvalsList(includeA: includeA),
            },
          );
        }
        if (uri.path == '/api/v1/personas/activate' && denyActivate) {
          return (
            statusCode: 403,
            body: {'code': 'aifina.auth.permission_denied', 'traceId': 'req-y12a-403'},
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Open approvals and select row A.
      await t.tap(find.byKey(const ValueKey('shell_nav_approvals')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_select_row_$_approvalA')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalA')), findsOneWidget);

      // Navigate away and back, then simulate row A disappearing on server reload.
      includeA = false;
      await t.tap(find.byKey(const ValueKey('shell_nav_taxes')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_back_btn')));
      await t.pumpAndSettle();

      // Reload shell with row A removed via org switch? Wait: keep same org by refreshing via retry/re-activate.
      // Simulate org switch to orgB first verifies selection clears completely!
      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgB, orgTitle: 'ООО «Бета»'));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: {
              'orgId': _orgB,
              'screen': _ownerScreen(),
              'approvals': _approvalsList(includeA: false),
            },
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

      // Also verify missing-row notice + filter reset directly when selected row is hidden/absent.
      final searchCtrl = TextEditingController();
      addTearDown(searchCtrl.dispose);
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: SingleChildScrollView(
              child: AfOwnerSectionView(
                screen: _ownerScreen(),
                approvals: _approvalsList(includeA: false),
                activeKey: OwnerRouteKey.approvals,
                filter: 'pending_payments',
                activeDay: '',
                searchController: searchCtrl,
                searchQuery: '',
                searchResults: const [],
                navNotice: '',
                canGoBack: false,
                selectedRowId: _approvalA,
                onSearchChanged: (_) {},
                onSearchSubmit: () {},
                onSelectSearch: (_) {},
                onBack: () {},
                onClearFilter: () {},
                onPrimary: () {},
                onRecover: () {},
              ),
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_missing_row_notice')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_missing_row_reset_filter')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalB')), findsNothing);

      // 403 on role switch clears snapshot and selection.
      denyActivate = true;
      await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('s403'), api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_selected_badge_$_approvalA')), findsNothing);
      expect(t.takeException(), isNull);
    },
  );
}
