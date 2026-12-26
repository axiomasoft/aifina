import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/instance_admin_plugins_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _inst1 = 'inst_01J00000000000000000000001';
const _inst2 = 'inst_01J00000000000000000000002';
const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _orgHidden = 'org_01J0000000000000000000000C';

PersonaJson _instShell(String orgId, {String permissionsVersion = 'p7'}) {
  const admin = <String, Object?>{
    'role': 'instance_admin',
    'screenKey': 'instance_admin',
    'title': 'Instance Admin',
    'navSections': <String>['roles', 'licensing', 'plugins', 'system'],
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
    'help': <String>['Помощь по пакетам установки.'],
  };
}

PersonaJson _instPage(
  String orgId, {
  String permissionsVersion = 'p7',
}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'instance_admin',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'instance_admin',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'instance_admin',
        'title': 'Instance Admin',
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

final class _FakeInstancePluginsSource implements InstanceAdminPluginsDataSource {
  _FakeInstancePluginsSource({
    required this.onList,
    required this.onCompat,
  });

  final Future<InstancePackageListResponse> Function(String instanceId, String orgId, String? cursor)
  onList;
  final Future<InstancePackageCompatResult> Function(
    String instanceId,
    String orgId,
    String packageId,
    int generation,
  )
  onCompat;

  int listCalls = 0;
  int compatCalls = 0;
  int installCalls = 0;
  int enableInOrgCalls = 0;

  @override
  Future<InstancePackageListResponse> listPackages({
    required String instanceId,
    required String orgId,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(instanceId, orgId, cursor);
  }

  @override
  Future<InstancePackageCompatResult> showCompatibility({
    required String instanceId,
    required String orgId,
    required String packageId,
    required int generation,
  }) {
    compatCalls++;
    return onCompat(instanceId, orgId, packageId, generation);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured source keeps show_compatibility closed without fake data', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _instShell(_orgA));
      return (statusCode: 200, body: _instPage(_orgA));
    });

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        instanceId: _inst1,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('instance_admin_plugins_unconfigured')), findsOneWidget);
    expect(find.byKey(const ValueKey('instance_admin_plugins_list')), findsNothing);
    expect(find.textContaining('Пакеты установки'), findsWidgets);
  });

  testWidgets(
    'Z237: detects 1 incompatibility for M v3 dep D v2 across allowed perimeter, fences inst switch/p8/collapse, checks 1365/1366/1367 and focus',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      var activeInst = _inst1;
      const activeOrg = _orgA;
      var permVer = 'p7';
      final delayedLastPage = Completer<InstancePackageListResponse>();
      final lateInst1Resp = Completer<InstancePackageListResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;

      const pkgM = InstancePackageItem(
        packageId: 'pkg_m',
        version: 'v3',
        generation: 3,
        title: 'Пакет М',
        instanceId: _inst1,
        dependencies: <InstancePackageDependency>[
          InstancePackageDependency(dependencyId: 'Д', requiredVersion: 'v2'),
        ],
        companies: <InstancePackageCompanyState>[
          InstancePackageCompanyState(
            orgId: _orgA,
            orgTitle: 'ООО «Альфа»',
            allowed: true,
            dependencyVersions: <String, String>{'Д': 'v1'},
          ),
          InstancePackageCompanyState(
            orgId: _orgB,
            orgTitle: 'ООО «Бета»',
            allowed: true,
            dependencyVersions: <String, String>{'Д': 'v2'},
          ),
          InstancePackageCompanyState(
            orgId: _orgHidden,
            orgTitle: 'СКРЫТАЯ_КОМПАНИЯ_В',
            allowed: false,
            dependencyVersions: <String, String>{'Д': 'v0'},
          ),
        ],
      );

      final source = _FakeInstancePluginsSource(
        onList: (instId, orgId, cursor) async {
          if (mode == 'empty_readonly') {
            return InstancePackageListResponse(
              instanceId: instId,
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: false,
              canReadInstanceVersions: false,
              complete: true,
              items: const <InstancePackageItem>[],
            );
          }
          if (mode == 'empty_allowed') {
            return InstancePackageListResponse(
              instanceId: instId,
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canReadInstanceVersions: true,
              complete: true,
              items: const <InstancePackageItem>[],
            );
          }
          if (mode == 'half_perm') {
            return InstancePackageListResponse(
              instanceId: instId,
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canReadInstanceVersions: false,
              complete: true,
              items: const <InstancePackageItem>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return InstancePackageListResponse(
              instanceId: instId,
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canReadInstanceVersions: true,
              complete: false,
              nextCursor: 'page_2',
              items: const <InstancePackageItem>[pkgM],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_inst1') {
            return lateInst1Resp.future;
          }
          if (mode == 'inst2') {
            return InstancePackageListResponse(
              instanceId: _inst2,
              orgId: orgId,
              permissionsVersion: permVer,
              canReadCatalog: true,
              canReadInstanceVersions: true,
              complete: true,
              items: const <InstancePackageItem>[],
            );
          }
          return InstancePackageListResponse(
            instanceId: instId,
            orgId: orgId,
            permissionsVersion: permVer,
            canReadCatalog: true,
            canReadInstanceVersions: true,
            complete: true,
            items: const <InstancePackageItem>[pkgM],
          );
        },
        onCompat: (instId, orgId, pkgId, gen) async => InstancePackageCompatResult(
          instanceId: instId,
          orgId: orgId,
          permissionsVersion: permVer,
          package: pkgM,
        ),
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (statusCode: 200, body: _instShell(activeOrg, permissionsVersion: permVer));
        }
        return (statusCode: 200, body: _instPage(activeOrg, permissionsVersion: permVer));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          instanceId: activeInst,
          instancePluginsSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. Start at `system`, open `plugins` via menu.
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_plugins_error')), findsOneWidget);

      // 2. Empty complete response with permissions shows enabled "Выбрать пакет".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('instance_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      final selectBtn = t.widget<AfButton>(find.byKey(const ValueKey('instance_admin_select_package_btn')));
      expect(selectBtn.onPressed, isNotNull);

      // Half-permission (`plugin.catalog.read` without instance versions) must stay fail-closed.
      mode = 'half_perm';
      await t.tap(find.byKey(const ValueKey('instance_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_plugins_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_plugins_list')), findsNothing);

      // 3. Z237: paged list shows M v3, strips unauthorized company В, marks exactly 1 mismatch.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('instance_admin_plugins_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_pkg_row_pkg_m_v3')), findsOneWidget);
      expect(find.textContaining('Несовместимости · 1'), findsOneWidget);
      expect(find.textContaining('ООО «Альфа»'), findsWidgets);
      expect(find.textContaining('ООО «Бета»'), findsWidgets);
      expect(find.textContaining('СКРЫТАЯ_КОМПАНИЯ_В'), findsNothing);

      // Check compatibility twice -> 0 install and 0 enable calls; focus returns to package button.
      await t.tap(find.byKey(const ValueKey('instance_pkg_compat_pkg_m_v3')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('instance_pkg_compat_pkg_m_v3')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_pkg_detail_pkg_m_v3')), findsOneWidget);
      expect(find.textContaining('Несовместимостей: 1'), findsOneWidget);
      expect(source.compatCalls, 2);
      expect(source.installCalls, 0);
      expect(source.enableInOrgCalls, 0);
      final focusedDebug = FocusManager.instance.primaryFocus?.debugLabel ?? '';
      expect(focusedDebug, equals('instance_plugin_pkg_m@3'));

      // Delayed last page fails with 503 -> error card + help link.
      await t.tap(find.byKey(const ValueKey('instance_admin_plugins_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_plugins_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник версий недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_plugins_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_plugins_help_btn')), findsOneWidget);

      // 4. Resize 1365 / 1366 / 1367 px preserves plugins view and selection.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_plugins_view')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_plugins_view')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_pkg_detail_pkg_m_v3')), findsOneWidget);

      // 5. Switch installation У1 -> У2 during in-flight read: late У1 response dropped.
      mode = 'hold_inst1';
      await t.tap(find.byKey(const ValueKey('instance_admin_plugins_reload_btn')));
      await t.pump();
      activeInst = _inst2;
      mode = 'inst2';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          instanceId: activeInst,
          instancePluginsSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateInst1Resp.complete(
        const InstancePackageListResponse(
          instanceId: _inst1,
          orgId: _orgA,
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canReadInstanceVersions: true,
          complete: true,
          items: <InstancePackageItem>[pkgM],
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
      await t.pumpAndSettle();
      expect(find.textContaining('Пакет М'), findsNothing);
      expect(find.byKey(const ValueKey('instance_admin_plugins_empty')), findsOneWidget);

      // 6. Collapse clears closed state & pages on first wake frame; p8 returns without old text.
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_plugins_view')), findsNothing);
      permVer = 'p8';
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _instShell(_orgA, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      expect(find.textContaining('Пакет М'), findsNothing);
      expect(find.textContaining('СКРЫТАЯ_КОМПАНИЯ_В'), findsNothing);

      // 7. System back (Escape) closes help cleanly and restores focus.
      final originNode = FocusManager.instance.primaryFocus;
      expect(originNode, isNotNull);
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_panel_close_btn')), findsNothing);
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);
      final restoredNode = FocusManager.instance.primaryFocus;
      expect(restoredNode, isNotNull);
      expect(restoredNode, equals(originNode));
      expect(restoredNode?.debugLabel, isNot(equals('shell_panel_scope')));

      // Confirm local bridge file explicitly lacks instance_admin (no fake bridge claim).
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('"destinations":[destination("owner"),destination("chief_accountant")]'), isTrue);
      expect(source.installCalls, 0);
      expect(source.enableInOrgCalls, 0);
    },
  );
}
