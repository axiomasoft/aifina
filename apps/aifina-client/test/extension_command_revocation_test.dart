import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/extensions/af_webview_sep1865_slot.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/extension_command_registry.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _doc184 = 'doc_01J00000000000000000000184';
const _modM = 'mod_m';
const _extV3 = 'ext_01J00000000000000000000003';
const _extV4 = 'ext_01J00000000000000000000004';
const _cmdM = 'cmd_m_report';
const _sharedLabel = 'Отчёт модуля М';
const _shortcutM = ExtensionShortcut(
  physicalKey: PhysicalKeyboardKey.keyM,
  alt: true,
  label: 'Alt+M',
);

PersonaJson _fixture() => jsonDecode(
  File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
) as PersonaJson;

PersonaJson _chiefPage() => <String, Object?>{
  'screen': Map<String, Object?>.from(_fixture()['chiefAccountant'] as PersonaJson),
  'orgId': _orgA,
  'orgTitle': 'ООО «Север»',
  'role': 'chief_accountant',
  'permissionsVersion': 'p7',
  'period': '2026-12-01 — 2026-12-31',
  'freshness': '2026-12-10T10:00:00Z',
  'drafts': <PersonaJson>[
    <String, Object?>{
      'id': _doc184,
      'orgId': _orgA,
      'cmdId': 'cmd_184',
      'revision': 1,
      'idempotencyKey': 'idem_184',
      'date': '2026-12-10',
      'number': 'УПД №184',
      'docKind': 'receipt',
      'ocrBoxes': <Object?>[],
      'lines': <PersonaJson>[
        <String, Object?>{
          'id': 'line_1',
          'lineNo': 1,
          'amount': <String, Object?>{'minor': '34050', 'currency': 'RUB'},
          'description': 'Данные модуля',
        },
      ],
      'resources': <String, Object?>{
        'line_1': <String, Object?>{
          'scopeKind': 'stock',
          'warehouseId': 'wh_main',
          'itemVariantId': 'var_1',
        },
      },
    },
  ],
  'queueCount': 1,
  'queueComplete': true,
};

PersonaJson _shellJson() {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'reports'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': _orgA,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7 · 2026-12-10',
    'permissionsVersion': 'p7',
    'active': chief,
    'destinations': <PersonaJson>[chief],
    'help': <String>['Помощь по разделу.'],
  };
}

PersonaJson _searchV1({
  required int version,
  required String extensionId,
  String role = 'chief_accountant',
}) => <String, Object?>{
  'schemaVersion': 'aifina.search/v1',
  'status': 'ok',
  'scope': <String, Object?>{
    'orgId': _orgA,
    'role': role,
    'permissionsVersion': 'p7',
    'directionScope': '*',
    'snapshotEpoch': 1,
  },
  'items': <PersonaJson>[
    <String, Object?>{
      'kind': 'command',
      'key': '$_modM@v$version:$extensionId:$_cmdM',
      'label': _sharedLabel,
      'version': version,
      'role': role,
      'routeKey': 'reports',
      'screenId': 'studio.extension_panel',
      'actionId': _cmdM,
      'moduleId': _modM,
      'moduleVersion': version,
      'shortcutLabel': 'Alt+M',
    },
  ],
  'nextCursor': null,
};

final class _FakeSlotTransport implements AfWebViewTransport {
  final List<String> jsCalls = <String>[];
  int aboutBlankCount = 0;

  @override
  Future<void> evaluateJs(String source) async => jsCalls.add(source);

  @override
  Future<void> loadAboutBlank() async => aboutBlankCount += 1;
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
  testWidgets(
    'Z245: disabling or upgrading M v3 fences late responses, kills old shortcut/panel/palette, preserves data, and requires assignment for same-named v4',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      final lateV3Search = Completer<({int statusCode, Map<String, Object?> body})>();
      final lateV3Invoke = Completer<String?>();
      final lateSlotTool = Completer<Object?>();
      final resumeShellGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResumeShell = false;
      final invokedVersions = <String>[];
      var searchCount = 0;
      var loadCalls = 0;

      final slotTransport = _FakeSlotTransport();
      final slotController = AfWebViewSlotController(
        expectedOrigin: 'aifina-ext://$_extV3',
        onResizeApplied: (_) {},
        onFocusExit: (_) {},
        onCapabilityMint: (_, _) async => <String, Object?>{},
        onToolCall: (_, _) => lateSlotTool.future,
        transport: slotTransport,
      );
      await slotController.handleIncomingRpc(
        jsonEncode(<String, Object?>{'jsonrpc': '2.0', 'method': 'ui/notifications/initialized'}),
        origin: 'aifina-ext://$_extV3',
        isMainFrame: true,
      );
      final inFlightSlotCall = slotController.handleIncomingRpc(
        jsonEncode(<String, Object?>{
          'jsonrpc': '2.0',
          'id': 42,
          'method': 'tools/call',
          'params': <String, Object?>{
            'name': 'aifina.query',
            'arguments': <String, Object?>{'q': 'v3'},
          },
        }),
        origin: 'aifina-ext://$_extV3',
        isMainFrame: true,
      );

      final cmdV3 = ExtensionCommandEntry(
        moduleId: _modM,
        moduleVersion: 3,
        extensionId: _extV3,
        commandId: _cmdM,
        label: _sharedLabel,
        routeKey: 'reports',
        role: 'chief_accountant',
        tooltip: 'Подсказка старой версии v3',
        shortcut: _shortcutM,
        onInvoke: (inv) async {
          invokedVersions.add('v${inv.moduleVersion}:${inv.extensionId}');
          return lateV3Invoke.future;
        },
      );

      final cmdV4Unassigned = ExtensionCommandEntry(
        moduleId: _modM,
        moduleVersion: 4,
        extensionId: _extV4,
        commandId: _cmdM,
        label: _sharedLabel,
        routeKey: 'reports',
        role: 'chief_accountant',
        tooltip: 'Подсказка новой версии v4',
        assigned: false,
        shortcut: _shortcutM,
        onInvoke: (inv) async {
          invokedVersions.add('v${inv.moduleVersion}:${inv.extensionId}:unassigned');
          return 'v4 unassigned';
        },
      );

      final cmdV4Assigned = ExtensionCommandEntry(
        moduleId: _modM,
        moduleVersion: 4,
        extensionId: _extV4,
        commandId: _cmdM,
        label: _sharedLabel,
        routeKey: 'reports',
        role: 'chief_accountant',
        tooltip: 'Подсказка новой версии v4',
        assigned: true,
        shortcut: _shortcutM,
        onInvoke: (inv) async {
          invokedVersions.add('v${inv.moduleVersion}:${inv.extensionId}:assigned');
          return 'Результат M v4';
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResumeShell) return resumeShellGate.future;
          return (statusCode: 200, body: _shellJson());
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          loadCalls++;
          return (statusCode: 200, body: _chiefPage());
        }
        if (uri.path == '/api/v1/ui/command-palette/search') {
          searchCount++;
          if (searchCount == 1) {
            return (statusCode: 200, body: _searchV1(version: 3, extensionId: _extV3));
          }
          if (searchCount == 2) {
            return lateV3Search.future;
          }
          return (statusCode: 200, body: _searchV1(version: 4, extensionId: _extV4));
        }
        return (statusCode: 404, body: <String, Object?>{});
      });

      // 1. Mount with M v3 active: menu, "Все доступные функции", and palette all see v3.
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          moduleEpoch: 'm_v3',
          extensionCommands: <ExtensionCommandEntry>[cmdV3],
          extensionSlotController: slotController,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УПД №184'), findsWidgets);
      expect(find.byKey(const ValueKey('shell_ext_menu_mod_m_v3_cmd_m_report')), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('all_functions_ext_mod_m_v3_cmd_m_report')), findsOneWidget);

      await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'Отчёт');
      await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
      await t.pumpAndSettle();
      expect(
        find.byKey(const ValueKey('global_palette_row_mod_m@v3:ext_01J00000000000000000000003:cmd_m_report')),
        findsOneWidget,
      );

      // Start a delayed second v3 search before switching away.
      await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
      await t.pump();

      // Open M v3 panel via All Functions (leaves handler in flight).
      await t.tap(find.byKey(const ValueKey('all_functions_ext_mod_m_v3_cmd_m_report')));
      await t.pump();
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v3')), findsOneWidget);
      expect(find.text('Подсказка старой версии v3'), findsOneWidget);
      expect(invokedVersions, <String>['v3:$_extV3']);

      // 2. Disable M completely (empty registry): panel closes, menu/palette/tooltip vanish,
      //    teardownOnKillSwitch(securityRevoked: true) runs, business data УПД №184 remains.
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          moduleEpoch: 'm_disabled',
          extensionCommands: const <ExtensionCommandEntry>[],
          extensionSlotController: slotController,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('extension_panel_mod_m_v3')), findsNothing);
      expect(find.byKey(const ValueKey('shell_ext_menu_mod_m_v3_cmd_m_report')), findsNothing);
      expect(find.text('Подсказка старой версии v3'), findsNothing);
      expect(find.textContaining('УПД №184'), findsWidgets);
      expect(find.byKey(const ValueKey('shell_notice_toast')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_help_toggle')), findsOneWidget);
      expect(slotTransport.aboutBlankCount, 1);
      expect(slotTransport.jsCalls, isEmpty);

      // Resolve late v3 search, late v3 invoke, and late slot RPC — none may resurrect v3.
      lateV3Search.complete((statusCode: 200, body: _searchV1(version: 3, extensionId: _extV3)));
      lateV3Invoke.complete('СТАРЫЙ РЕЗУЛЬТАТ v3');
      lateSlotTool.complete(<String, Object?>{'stale': true});
      await t.pumpAndSettle();
      expect(await inFlightSlotCall, isNull);
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v3')), findsNothing);
      expect(find.text('СТАРЫЙ РЕЗУЛЬТАТ v3'), findsNothing);

      // Pressing former shortcut Alt+M does nothing.
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft, physicalKey: PhysicalKeyboardKey.altLeft);
      await t.sendKeyDownEvent(LogicalKeyboardKey.keyM, physicalKey: PhysicalKeyboardKey.keyM);
      await t.sendKeyUpEvent(LogicalKeyboardKey.keyM, physicalKey: PhysicalKeyboardKey.keyM);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft, physicalKey: PhysicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(invokedVersions, <String>['v3:$_extV3']);
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v3')), findsNothing);

      // 3. Reconnect same-named v4 WITHOUT assignment: must stay closed/hidden.
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          moduleEpoch: 'm_v4_unassigned',
          extensionCommands: <ExtensionCommandEntry>[cmdV4Unassigned],
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_ext_menu_mod_m_v4_cmd_m_report')), findsNothing);
      await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('all_functions_extensions_empty')), findsOneWidget);
      await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'Отчёт');
      await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Отчёт модуля М (v4)'), findsNothing);

      // 4. Reconnect same-named v4 WITH explicit allowed assignment: works under new v4 only.
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          moduleEpoch: 'm_v4_assigned',
          extensionCommands: <ExtensionCommandEntry>[cmdV4Assigned],
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_ext_menu_mod_m_v4_cmd_m_report')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('all_functions_ext_mod_m_v4_cmd_m_report')), findsOneWidget);
      await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'Отчёт');
      await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
      await t.pumpAndSettle();
      await t.tap(
        find.byKey(const ValueKey('global_palette_row_mod_m@v4:ext_01J00000000000000000000004:cmd_m_report')),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsOneWidget);
      expect(find.text('Результат M v4'), findsOneWidget);
      // Fail-closed slot fallback rendered when Linux bwrap sandbox is unavailable.
      expect(find.byKey(const ValueKey('extension_slot_sandbox_unavailable')), findsOneWidget);
      expect(invokedVersions, <String>['v3:$_extV3', 'v4:$_extV4:assigned']);

      // 5. Verify 1365 / 1366 / 1367 px resize preserves active panel without lastDraft substitution.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsOneWidget);

      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsOneWidget);

      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsOneWidget);

      // 6. System back (Escape) closes extension panel AND clears extension recipient/result state.
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsNothing);
      expect(find.text('Результат M v4'), findsNothing);
      expect(find.byKey(const ValueKey('extension_slot_sandbox_unavailable')), findsNothing);

      // 7. Re-open v4, then collapse app (inactive -> hidden -> paused) with a held resume screen
      //    so we prove the very first frame hides pages and extension panel until re-verification.
      await t.tap(find.byKey(const ValueKey('shell_ext_menu_mod_m_v4_cmd_m_report')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsOneWidget);

      final loadsBeforePause = loadCalls;
      holdResumeShell = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('extension_panel_mod_m_v4')), findsNothing);
      expect(find.byKey(const ValueKey('shell_ext_menu_mod_m_v4_cmd_m_report')), findsNothing);
      expect(find.textContaining('УПД №184'), findsNothing);
      holdResumeShell = false;
      resumeShellGate.complete((statusCode: 200, body: _shellJson()));
      await t.pumpAndSettle();
      expect(loadCalls, greaterThan(loadsBeforePause));
      expect(find.textContaining('УПД №184'), findsWidgets);

      slotController.dispose();
    },
  );
}
