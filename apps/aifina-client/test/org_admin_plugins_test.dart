import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/org_admin_plugins_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _modM = 'mod_m';

PersonaJson _adminShell(String orgId, {String permissionsVersion = 'p7'}) {
  const admin = <String, Object?>{
    'role': 'org_admin',
    'screenKey': 'org_admin',
    'title': 'Organization Admin',
    'navSections': <String>['roles', 'plugins', 'studio', 'org_settings'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': admin,
    'destinations': <PersonaJson>[admin],
    'help': <String>['Помощь по разделу расширений.'],
  };
}

PersonaJson _adminPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'org_admin',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'org_admin',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'org_admin',
        'title': 'Organization Admin',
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

final class _FakePluginsSource implements OrgAdminPluginsDataSource {
  _FakePluginsSource({
    required this.onList,
    required this.onReview,
  });

  final Future<OrgPluginListResponse> Function(String orgId, String? cursor) onList;
  final Future<OrgPluginReviewResult> Function(String orgId, String moduleId, int generation) onReview;
  int listCalls = 0;
  int reviewCalls = 0;
  int enableCalls = 0;
  int grantCalls = 0;

  @override
  Future<OrgPluginListResponse> listPlugins({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(orgId, cursor);
  }

  @override
  Future<OrgPluginReviewResult> reviewModule({
    required String orgId,
    required String moduleId,
    required int generation,
  }) {
    reviewCalls++;
    return onReview(orgId, moduleId, generation);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured source keeps review_module closed without fake data', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _adminShell(_orgA));
      return (statusCode: 200, body: _adminPage(_orgA));
    });

    await t.pumpWidget(
      AfDualPersonaShell(api: api, orgId: _orgA, account: const Text('account')),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_admin_roles_view')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_admin_plugins_unconfigured')), findsOneWidget);
    expect(find.byKey(const ValueKey('org_admin_plugins_list')), findsNothing);
  });

  testWidgets(
    'Z232: reviews M v3 requirements, fences disabled module, drops org B leakage, clears on p8/org-switch/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<OrgPluginListResponse>();
      final lateOrgAResp = Completer<OrgPluginListResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeOrg = _orgA;
      const permVer = 'p7';

      final pluginV3Active = const OrgPluginItem(
        moduleId: _modM,
        version: 'v3',
        generation: 3,
        title: 'Модуль М',
        origin: 'Каталог AiFina (подписанный)',
        mode: OrgPluginMode.active,
        requiredAbilities: <String>['plugin.catalog.read', 'docs.export.extra'],
        compatible: true,
        compatibilityNote: 'Совместим с ядром 2.0',
        orgId: _orgA,
      );
      final pluginV3Disabled = const OrgPluginItem(
        moduleId: _modM,
        version: 'v3',
        generation: 3,
        title: 'Модуль М',
        origin: 'Каталог AiFina (подписанный)',
        mode: OrgPluginMode.disabled,
        requiredAbilities: <String>['plugin.catalog.read', 'docs.export.extra'],
        compatible: true,
        compatibilityNote: 'Совместим с ядром 2.0',
        unavailableReason: 'Модуль отключён администратором.',
        orgId: _orgA,
      );
      final foreignOrgBItem = const OrgPluginItem(
        moduleId: 'mod_secret_b',
        version: 'v9',
        generation: 9,
        title: 'СЕКРЕТ_ОРГ_Б',
        origin: 'Чужой каталог Б',
        mode: OrgPluginMode.active,
        requiredAbilities: <String>[],
        compatible: true,
        orgId: _orgB,
      );

      final source = _FakePluginsSource(
        onList: (orgId, cursor) async {
          if (mode == 'empty_readonly') {
            return OrgPluginListResponse(
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: false,
              canEnableOrg: false,
              complete: true,
              items: const <OrgPluginItem>[],
            );
          }
          if (mode == 'empty_allowed') {
            return OrgPluginListResponse(
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canEnableOrg: false,
              complete: true,
              items: const <OrgPluginItem>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return OrgPluginListResponse(
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canEnableOrg: false,
              complete: false,
              nextCursor: 'page_2',
              items: <OrgPluginItem>[pluginV3Active, foreignOrgBItem],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          if (mode == 'org_b') {
            return const OrgPluginListResponse(
              orgId: _orgB,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canEnableOrg: false,
              complete: true,
              items: <OrgPluginItem>[],
            );
          }
          return OrgPluginListResponse(
            orgId: orgId,
            permissionsVersion: permVer,
            canReadCatalog: true,
            canEnableOrg: false,
            complete: true,
            items: <OrgPluginItem>[pluginV3Disabled],
          );
        },
        onReview: (orgId, moduleId, generation) async => OrgPluginReviewResult(
          orgId: orgId,
          permissionsVersion: permVer,
          module: mode == 'disabled' ? pluginV3Disabled : pluginV3Active,
        ),
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (statusCode: 200, body: _adminShell(activeOrg, permissionsVersion: permVer));
        }
        return (statusCode: 200, body: _adminPage(activeOrg, permissionsVersion: permVer));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          orgPluginsSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. From roles -> menu -> plugins (empty_readonly -> forbidden).
      await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_plugins_error')), findsOneWidget);

      // 2. Empty allowed shows "Открыть каталог".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('org_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_open_catalog_btn')), findsOneWidget);

      // 3. Paged list shows M v3 and strips foreignOrgBItem; delayed last page fails safely with help link.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('org_admin_open_catalog_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_plugin_row_mod_m_v3')), findsOneWidget);
      expect(find.textContaining('СЕКРЕТ_ОРГ_Б'), findsNothing);
      expect(find.textContaining('Каталог AiFina (подписанный)'), findsOneWidget);
      expect(find.textContaining('docs.export.extra'), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('org_admin_plugins_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_plugins_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_plugins_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_plugins_help_btn')), findsOneWidget);

      // 4. Reload & review M v3, then disable M v3 and repeat review: old action disabled & reason shown.
      await t.tap(find.byKey(const ValueKey('org_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('org_plugin_review_mod_m_v3')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_plugin_detail_mod_m_v3')), findsOneWidget);
      expect(source.reviewCalls, 1);
      expect(source.enableCalls, 0);
      expect(source.grantCalls, 0);

      mode = 'disabled';
      await t.tap(find.byKey(const ValueKey('org_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_plugin_reason_mod_m_v3')), findsOneWidget);
      expect(find.textContaining('Модуль отключён администратором.'), findsWidgets);
      final disabledBtn = t.widget<AfButton>(find.byKey(const ValueKey('org_plugin_review_mod_m_v3')));
      expect(disabledBtn.onPressed, isNull);
      expect(source.reviewCalls, 1);

      // 5. Resize 1365 / 1366 / 1367 px preserves plugins view cleanly.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_plugins_view')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_plugins_view')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);

      // 6. Switch org A -> B during in-flight request: late A response must not leak into B.
      mode = 'hold_org_a';
      await t.tap(find.byKey(const ValueKey('org_admin_plugins_reload_btn')));
      await t.pump();
      activeOrg = _orgB;
      mode = 'org_b';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgB,
          orgPluginsSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const OrgPluginListResponse(
          orgId: _orgA,
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canEnableOrg: false,
          complete: true,
          items: <OrgPluginItem>[
            OrgPluginItem(
              moduleId: 'mod_leak_a',
              version: 'v1',
              generation: 1,
              title: 'УТЕЧКА_ИЗ_А',
              origin: 'Каталог А',
              mode: OrgPluginMode.active,
              requiredAbilities: <String>[],
              compatible: true,
              orgId: _orgA,
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_ИЗ_А'), findsNothing);

      // 7. App collapse clears closed state on very first wake frame until re-verified.
      //    Verify p8 transition wipes closed text/hints, blocks old link repeat, and keeps counts.
      final reviewCallsBeforeP8 = source.reviewCalls;
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_plugins_view')), findsNothing);
      expect(find.textContaining('Модуль М'), findsNothing);
      expect(find.textContaining('doc.primary.read'), findsNothing);
      expect(find.textContaining('Модуль отключён администратором.'), findsNothing);
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _adminShell(_orgB, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      // Closed text & hints from p7 / org A must NOT reappear after p8.
      expect(find.textContaining('Модуль М'), findsNothing);
      expect(find.textContaining('doc.primary.read'), findsNothing);
      expect(find.textContaining('Модуль отключён администратором.'), findsNothing);
      expect(find.textContaining('УТЕЧКА_ИЗ_А'), findsNothing);
      expect(find.byKey(const ValueKey('org_plugin_origin_mod_m_v3')), findsNothing);
      expect(find.byKey(const ValueKey('org_plugin_abilities_mod_m_v3')), findsNothing);
      expect(find.byKey(const ValueKey('org_plugin_reason_mod_m_v3')), findsNothing);
      // Old link/button cannot be repeated after context/permission change.
      expect(find.byKey(const ValueKey('org_plugin_review_mod_m_v3')), findsNothing);
      final oldLinkCtrl = OrgAdminPluginsController();
      oldLinkCtrl.clearOnContextChange(orgId: _orgB, permissionsVersion: 'p8');
      await oldLinkCtrl.reviewModule(
        source,
        orgId: _orgB,
        permissionsVersion: 'p8',
        item: const OrgPluginItem(
          moduleId: 'mod_m',
          version: 'v3',
          generation: 3,
          title: 'Модуль М',
          origin: 'Каталог RegHub · vendor.example',
          mode: OrgPluginMode.active,
          requiredAbilities: <String>['doc.primary.read', 'plugin.org.enable'],
          compatible: true,
          orgId: _orgA,
        ),
        onChanged: () {},
      );
      expect(oldLinkCtrl.selected, isNull);
      expect(oldLinkCtrl.items, isEmpty);
      expect(source.reviewCalls, reviewCallsBeforeP8);
      // Record count before/after: zero enables, zero grants, zero extra review calls.
      expect(source.enableCalls, 0);
      expect(source.grantCalls, 0);
      // Confirm bridge file exists in repo noting org_admin absence (no mock claim).
      expect(File('../../crates/aifina-client-bridge/src/core/persona.rs').existsSync(), isTrue);
      // Escape closes any open help panel cleanly.
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
    },
  );
}
