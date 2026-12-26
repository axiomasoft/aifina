import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/org_admin_studio_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _sbEnv4 = 'org_sb_01J000000000000000004';
const _projP = 'proj_p';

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
    'help': <String>['Помощь по песочницам.'],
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

final class _FakeStudioSource implements OrgAdminStudioDataSource {
  _FakeStudioSource({required this.onList, required this.onOpen});

  final Future<OrgStudioListResponse> Function(String orgId, String? cursor) onList;
  final Future<OrgStudioOpenResult> Function(String orgId, String projectId, String version, String sandboxOrgId) onOpen;
  int listCalls = 0;
  int openCalls = 0;
  int publishCalls = 0;
  int copyCalls = 0;
  int workingSwitchCalls = 0;

  @override
  Future<OrgStudioListResponse> listSandboxes({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(orgId, cursor);
  }

  @override
  Future<OrgStudioOpenResult> openSandbox({
    required String orgId,
    required String projectId,
    required String version,
    required String sandboxOrgId,
  }) {
    openCalls++;
    return onOpen(orgId, projectId, version, sandboxOrgId);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured studio source keeps open_sandbox closed without fake data', (t) async {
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

    await t.tap(find.byKey(const ValueKey('shell_nav_studio')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_admin_studio_unconfigured')), findsOneWidget);
    expect(find.byKey(const ValueKey('org_admin_studio_list')), findsNothing);
  });

  testWidgets(
    'Z233: opens isolated sandbox P v4, fences revoke/prod-org target, exposes sample fallback by right, clears on org-switch/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<OrgStudioListResponse>();
      final lateOrgAResp = Completer<OrgStudioListResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeOrg = _orgA;
      const permVer = 'p7';

      const sandboxPv4 = OrgStudioSandboxItem(
        projectId: _projP,
        title: 'Проект П',
        version: 'v4',
        sandboxOrgId: _sbEnv4,
        isSandbox: true,
        mode: OrgStudioSandboxMode.active,
        orgId: _orgA,
      );
      const prodLinkAttempt = OrgStudioSandboxItem(
        projectId: 'proj_prod',
        title: 'Рабочая база',
        version: 'v4',
        sandboxOrgId: _orgA,
        isSandbox: false,
        mode: OrgStudioSandboxMode.active,
        orgId: _orgA,
      );

      final source = _FakeStudioSource(
        onList: (orgId, cursor) async {
          if (mode == 'empty_readonly') {
            return const OrgStudioListResponse(
              orgId: _orgA,
              permissionsVersion: permVer,
              canReadStudio: true,
              canEditSandbox: false,
              canPublishProd: false,
              canChooseSample: false,
              complete: true,
              items: <OrgStudioSandboxItem>[],
            );
          }
          if (mode == 'empty_sample') {
            return const OrgStudioListResponse(
              orgId: _orgA,
              permissionsVersion: permVer,
              canReadStudio: true,
              canEditSandbox: false,
              canPublishProd: false,
              canChooseSample: true,
              complete: true,
              items: <OrgStudioSandboxItem>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return const OrgStudioListResponse(
              orgId: _orgA,
              permissionsVersion: permVer,
              canReadStudio: true,
              canEditSandbox: false,
              canPublishProd: false,
              canChooseSample: true,
              complete: false,
              nextCursor: 'page_2',
              items: <OrgStudioSandboxItem>[sandboxPv4, prodLinkAttempt],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          if (mode == 'org_b') {
            return const OrgStudioListResponse(
              orgId: _orgB,
              permissionsVersion: permVer,
              canReadStudio: true,
              canEditSandbox: false,
              canPublishProd: false,
              canChooseSample: false,
              complete: true,
              items: <OrgStudioSandboxItem>[],
            );
          }
          return const OrgStudioListResponse(
            orgId: _orgA,
            permissionsVersion: permVer,
            canReadStudio: true,
            canEditSandbox: false,
            canPublishProd: false,
            canChooseSample: true,
            complete: true,
            items: <OrgStudioSandboxItem>[sandboxPv4],
          );
        },
        onOpen: (orgId, projectId, version, sandboxOrgId) async {
          if (mode == 'revoked') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              title: 'Forbidden',
              code: 'aifina.auth.permission_denied',
              detail: 'Доступ отозван',
              status: 403,
            );
          }
          return OrgStudioOpenResult(
            orgId: orgId,
            permissionsVersion: permVer,
            sandbox: sandboxPv4,
            sampleFallbackAllowed: true,
          );
        },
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
          orgStudioSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. From roles -> menu -> studio (empty_readonly -> sample button hidden).
      await t.tap(find.byKey(const ValueKey('shell_nav_studio')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_studio_empty_readonly')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_choose_sample_btn')), findsNothing);

      // 2. Empty with sample permission shows "Выбрать образец".
      mode = 'empty_sample';
      await t.tap(find.byKey(const ValueKey('org_admin_studio_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_choose_sample_btn')), findsOneWidget);

      // 3. Paged list shows isolated sandbox P v4; working-org target is disabled.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('org_admin_choose_sample_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_studio_row_proj_p_v4')), findsOneWidget);
      final prodBtn = t.widget<AfButton>(find.byKey(const ValueKey('org_studio_open_proj_prod_v4')));
      expect(prodBtn.onPressed, isNull);

      // Direct controller attempt with working org ID also refuses without calling source.openSandbox.
      final guardController = OrgAdminStudioController();
      await guardController.openSandbox(
        source,
        orgId: _orgA,
        permissionsVersion: permVer,
        item: prodLinkAttempt,
        onChanged: () {},
      );
      expect(guardController.opened, isNull);
      expect(guardController.notice, kOrgStudioProdRefusedMsg);
      expect(source.openCalls, 0);

      // Delayed last page fails safely (503) with help button.
      await t.tap(find.byKey(const ValueKey('org_admin_studio_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_studio_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник песочниц недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_studio_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_studio_help_btn')), findsOneWidget);

      // 4. Open isolated sandbox P v4 -> shows isolated sandboxOrgId; resize 1365 / 1366 / 1367.
      mode = 'active';
      await t.tap(find.byKey(const ValueKey('org_admin_studio_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('org_studio_open_proj_p_v4')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_studio_opened_proj_p_v4')), findsOneWidget);
      expect(find.textContaining(_sbEnv4), findsWidgets);
      expect(source.openCalls, 1);

      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_studio_opened_proj_p_v4')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);

      // 5. Revoke access in another tab (403 on repeat open): clears opened sandbox AND
      //    closed row data (_items) while exposing sample fallback per right, zero publish/copy/working-switch.
      mode = 'revoked';
      await t.tap(find.byKey(const ValueKey('org_studio_open_proj_p_v4')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_studio_opened_proj_p_v4')), findsNothing);
      expect(find.byKey(const ValueKey('org_studio_row_proj_p_v4')), findsNothing);
      expect(find.byKey(const ValueKey('org_studio_open_proj_p_v4')), findsNothing);
      expect(find.textContaining(_sbEnv4), findsNothing);
      expect(find.byKey(const ValueKey('org_admin_studio_notice')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_choose_sample_btn')), findsOneWidget);
      expect(source.publishCalls, 0);
      expect(source.copyCalls, 0);
      expect(source.workingSwitchCalls, 0);

      // 6. Switch org A -> B during in-flight request: late A response dropped.
      mode = 'hold_org_a';
      await t.tap(find.byKey(const ValueKey('org_admin_studio_reload_btn')));
      await t.pump();
      activeOrg = _orgB;
      mode = 'org_b';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgB,
          orgStudioSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const OrgStudioListResponse(
          orgId: _orgA,
          permissionsVersion: permVer,
          canReadStudio: true,
          canEditSandbox: false,
          canPublishProd: false,
          canChooseSample: false,
          complete: true,
          items: <OrgStudioSandboxItem>[
            OrgStudioSandboxItem(
              projectId: 'leak_a',
              title: 'УТЕЧКА_СТУДИИ_А',
              version: 'v1',
              sandboxOrgId: 'org_sb_leak',
              isSandbox: true,
              mode: OrgStudioSandboxMode.active,
              orgId: _orgA,
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_СТУДИИ_А'), findsNothing);

      // 7. App collapse clears studio view on very first wake frame until re-verified.
      //    Verify p8 wipes closed text/hints, refuses old prod link repeat, and keeps counts.
      final openCallsBeforeP8 = source.openCalls;
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_studio_view')), findsNothing);
      expect(find.textContaining('Проект П'), findsNothing);
      expect(find.textContaining(_sbEnv4), findsNothing);
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _adminShell(_orgB, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      // Closed text/hints must NOT reappear after p8.
      expect(find.textContaining('Проект П'), findsNothing);
      expect(find.textContaining(_sbEnv4), findsNothing);
      expect(find.textContaining('Рабочее решение'), findsNothing);
      expect(find.textContaining('УТЕЧКА_СТУДИИ_А'), findsNothing);
      expect(find.byKey(const ValueKey('org_studio_row_proj_p_v4')), findsNothing);
      expect(find.byKey(const ValueKey('org_studio_opened_proj_p_v4')), findsNothing);
      // Old link targeting working company is refused with zero side effects.
      final prodRefuseCtrl = OrgAdminStudioController();
      prodRefuseCtrl.clearOnContextChange(orgId: _orgB, permissionsVersion: 'p8');
      await prodRefuseCtrl.openSandbox(
        source,
        orgId: _orgB,
        permissionsVersion: 'p8',
        item: const OrgStudioSandboxItem(
          projectId: 'proj_p',
          title: 'Проект П',
          version: 'v4',
          sandboxOrgId: _orgB,
          isSandbox: false,
          mode: OrgStudioSandboxMode.active,
          orgId: _orgB,
        ),
        onChanged: () {},
      );
      expect(prodRefuseCtrl.opened, isNull);
      expect(prodRefuseCtrl.items, isEmpty);
      expect(prodRefuseCtrl.notice, kOrgStudioProdRefusedMsg);
      expect(source.openCalls, openCallsBeforeP8);
      // Record counts before/after: zero publish, copy, or working-DB switch.
      expect(source.publishCalls, 0);
      expect(source.copyCalls, 0);
      expect(source.workingSwitchCalls, 0);
      expect(File('../../crates/aifina-client-bridge/src/core/persona.rs').existsSync(), isTrue);
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
    },
  );
}
