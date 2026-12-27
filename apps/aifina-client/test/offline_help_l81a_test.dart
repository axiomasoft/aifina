import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/offline_help_catalog.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _docId = 'doc_01J00000000000000000000340';
const _line1 = 'lin_01J00000000000000000000001';
const _line2 = 'lin_01J00000000000000000000002';

PersonaJson _ownerShell() => <String, Object?>{
  'orgId': _orgA,
  'orgTitle': 'ООО «Альфа»',
  'period': '2026-12',
  'freshness': 'Локальная база · 2026-12',
  'permissionsVersion': 'p7',
  'active': const <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': <String>['cockpit', 'cash'],
    'rowHeightPx': 28,
  },
  'destinations': const <PersonaJson>[
    <String, Object?>{
      'role': 'owner',
      'screenKey': 'studio.owner_cockpit',
      'title': 'Руководитель',
      'navSections': <String>['cockpit', 'cash'],
      'rowHeightPx': 28,
    },
  ],
};

PersonaJson _ownerPage() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return <String, Object?>{
    'orgId': _orgA,
    'orgTitle': 'ООО «Альфа»',
    'role': 'owner',
    'permissionsVersion': 'p7',
    'screen': Map<String, Object?>.from(fixture['owner'] as PersonaJson),
  };
}

PersonaJson _chiefShell() => <String, Object?>{
  'orgId': _orgA,
  'orgTitle': 'ООО «Альфа»',
  'period': '2026-12',
  'freshness': 'Локальная база · 2026-12',
  'permissionsVersion': 'p7',
  'active': const <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['ledger', 'primary_docs', 'statements'],
    'rowHeightPx': 28,
  },
  'destinations': const <PersonaJson>[
    <String, Object?>{
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': <String>['ledger', 'primary_docs', 'statements'],
      'rowHeightPx': 28,
    },
  ],
};

PersonaJson _chiefPageWithLine2WarehouseError() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return <String, Object?>{
    'orgId': _orgA,
    'orgTitle': 'ООО «Альфа»',
    'role': 'chief_accountant',
    'permissionsVersion': 'p7',
    'screen': Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson),
    'drafts': <PersonaJson>[
      <String, Object?>{
        'id': _docId,
        'orgId': _orgA,
        'revision': 1,
        'docKind': 'Поступление',
        'number': 'УПД-340',
        'date': '2026-12-24',
        'cmdId': 'cmd_01J00000000000000000000099',
        'idempotencyKey': 'post-cmd_01J00000000000000000000099',
        'resources': <String, Object?>{
          _line1: <String, Object?>{
            'scopeKind': 'STOCK_SKU',
            'warehouseId': 'whs_main',
            'itemVariantId': 'sku_one',
          },
        },
        'lines': <PersonaJson>[
          <String, Object?>{
            'id': _line1,
            'lineNo': 1,
            'amount': <String, Object?>{'minor': '10000', 'currency': 'RUB'},
          },
          <String, Object?>{
            'id': _line2,
            'lineNo': 2,
            'amount': <String, Object?>{'minor': '24050', 'currency': 'RUB'},
          },
        ],
      },
    ],
    'dimensions': const <PersonaJson>[
      <String, Object?>{'warehouse': 'whs_main', 'variant': 'sku_one'},
      <String, Object?>{'warehouse': 'whs_second', 'variant': 'sku_two'},
    ],
    'queueCount': 1,
    'queueComplete': true,
  };
}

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

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('L80 catalog parser matches live packs/ru/screen_help_offline.json without drift', () {
    final raw = jsonDecode(
      File('../../packs/ru/screen_help_offline.json').readAsStringSync(),
    ) as Map<String, Object?>;
    final parsed = OfflineHelpCatalog.tryFromJson(raw);
    expect(parsed, isNotNull);
    expect(parsed!.entries.length, OfflineHelpCatalog.builtIn.entries.length);

    final ownerEmpty = parsed.resolve(role: 'owner', state: 'empty');
    expect(ownerEmpty.id, 'empty.owner.statement');
    expect(ownerEmpty.requiredRight, 'bank.statement.read');
    expect(parsed.contactFor(ownerEmpty), isNotNull);

    final line2 = parsed.resolve(
      role: 'chief_accountant',
      state: 'field_error',
      field: 'lines[1].warehouseId',
      confirmedFailure: true,
    );
    expect(line2.id, 'field_error.chief_accountant.line2_warehouse');
    expect(line2.command?.actionId, 'field.focus');

    // Without confirmed failure, confirmedFailureOnly entries are NOT emitted.
    final unconfirmed = parsed.resolve(
      role: 'chief_accountant',
      state: 'field_error',
      field: 'lines[1].warehouseId',
      confirmedFailure: false,
    );
    expect(unconfirmed.id, 'fallback.general');
  });

  testWidgets(
    'Z246 owner empty statement: L80 entry shows purpose, consequence, right, contact, missing route, and preserves checklist without role switch',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);
      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _ownerShell());
        return (statusCode: 200, body: _ownerPage());
      });
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          ownerStatementEmpty: true,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      expect(find.text('Выписка пуста'), findsOneWidget);
      expect(find.byKey(const ValueKey('help_entry_purpose')), findsOneWidget);
      expect(find.byKey(const ValueKey('help_entry_consequence')), findsOneWidget);
      expect(find.textContaining('bank.statement.read'), findsOneWidget);
      expect(find.byKey(const ValueKey('help_entry_contact')), findsOneWidget);
      expect(find.textContaining('bank.statement.import_match'), findsWidgets);
      expect(find.byKey(const ValueKey('help_command_btn_view.refresh')), findsNothing);

      // Verify widths 1365 / 1366 / 1367 px.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      }

      // Escape closes help card cleanly.
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);

      // Checklist remains unchanged (0 auto-writes / 0 auto-role-switch).
      await t.tap(find.text('Первые шаги'));
      await t.pumpAndSettle();
      expect(find.text('Роль · owner'), findsOneWidget);
      expect(find.text('○ Открыть карточку'), findsOneWidget);
      expect(find.text('○ Проверить документ'), findsOneWidget);
    },
  );

  testWidgets(
    'Z246 chief line-2 warehouse error help jumps back to line 2, typing K causes 0 writes, correction command opens preview without posting, collapse clears',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);
      var postCalls = 0;
      Completer<void>? resumeGate;
      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        final gate = resumeGate;
        if (gate != null) await gate.future;
        if (method == 'POST') {
          postCalls++;
          return (statusCode: 500, body: <String, Object?>{'detail': 'unexpected'});
        }
        if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _chiefShell());
        return (statusCode: 200, body: _chiefPageWithLine2WarehouseError());
      });
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // Open line-2 warehouse help directly from the error badge inside workbench.
      expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('chief_line_warehouse_help_$_line2')));
      await t.pumpAndSettle();

      expect(find.text('Не указан склад во второй строке'), findsOneWidget);
      expect(find.byKey(const ValueKey('help_entry_purpose')), findsOneWidget);
      expect(find.byKey(const ValueKey('help_entry_consequence')), findsOneWidget);
      expect(find.textContaining('doc.primary.post'), findsOneWidget);
      expect(find.byKey(const ValueKey('help_command_btn_field.focus')), findsOneWidget);

      // Click "Перейти к складу во второй строке" -> closes help and focuses line 2!
      await t.tap(find.byKey(const ValueKey('help_command_btn_field.focus')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);
      final line2Focus = FocusManager.instance.primaryFocus;
      expect(line2Focus, isNotNull);

      // Open general help in chief workbench -> mouse command opens correction preview with 0 writes.
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      expect(find.text('Сравнение исправления записи'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('help_command_btn_correction.preview')));
      await t.pumpAndSettle();
      expect(postCalls, 0);

      // Typing «К» in search / input fields must NOT trigger storno or writes.
      await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
      await t.pumpAndSettle();
      final searchInput = find.byType(EditableText).first;
      await t.enterText(searchInput, 'К');
      await t.pumpAndSettle();
      expect(postCalls, 0);

      // Collapse clears protected doc & help state before the first resumed frame.
      resumeGate = Completer<void>();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);
      expect(find.byKey(const ValueKey('chief_line_warehouse_error_$_line2')), findsNothing);
      final gate = resumeGate;
      resumeGate = null;
      gate.complete();
      await t.pumpAndSettle();
    },
  );
}
