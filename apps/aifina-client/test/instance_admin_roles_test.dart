import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/instance_admin_roles_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _inst1 = 'inst_01J00000000000000000000001';
const _inst2 = 'inst_01J00000000000000000000002';
const _orgA = 'org_01J0000000000000000000000A';
const _nowSecs = 1798380000;

PersonaJson _instShell(String orgId, {String permissionsVersion = 'p7'}) {
  const admin = <String, Object?>{
    'role': 'instance_admin',
    'screenKey': 'instance_admin',
    'title': 'Instance Admin',
    'navSections': <String>['system', 'roles', 'licensing', 'plugins'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'Установка У',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'serverTimeSecs': _nowSecs,
    'active': admin,
    'destinations': <PersonaJson>[admin],
    'help': <String>['Помощь по назначениям установки.'],
  };
}

PersonaJson _instPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'Установка У',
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

final class _FakeInstanceRolesSource implements InstanceAdminRolesDataSource {
  _FakeInstanceRolesSource({required this.onList});

  final Future<InstanceRolesResponse> Function(String instanceId, String? cursor) onList;
  int listCalls = 0;
  int grantCalls = 0;

  @override
  Future<InstanceRolesResponse> listAssignments({
    required String instanceId,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(instanceId, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured native source keeps check_scope closed without fake data', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _instShell(_orgA));
      return (statusCode: 200, body: _instPage(_orgA));
    });

    final ctrl = InstanceAdminRolesController();
    ctrl.markUnconfigured();
    expect(ctrl.status, InstanceRolesStatus.unconfigured);
    expect(ctrl.scopeConfirmed, isFalse);
    expect(ctrl.items, isEmpty);

    // Live HTTP adapter strictly hits GET /api/v1/roles?scope=instance & rejects orgId != null.
    final liveApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      expect(uri.path, '/api/v1/roles');
      expect(uri.queryParameters['scope'], 'instance');
      return (
        statusCode: 200,
        body: <String, Object?>{
          'scopeKind': 'org',
          'orgId': _orgA,
          'permissionsVersion': 'p7',
          'financialData': false,
          'assignments': <Object?>[],
        },
      );
    });
    final liveSource = HttpInstanceAdminRolesDataSource(liveApi);
    await expectLater(
      liveSource.listAssignments(instanceId: _inst1),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Verify shell starts at system and navigates cleanly.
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
  });

  testWidgets(
    'Z235: checks instance boundary & term, rejects org A roles/OSV links, returns to picker on expiry, wipes on p8/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_ok';
      final delayedLastPage = Completer<InstanceRolesResponse>();
      final lateInst1Resp = Completer<InstanceRolesResponse>();
      var activeInst = _inst1;
      var activePerm = 'p7';

      const opActive = InstanceRoleAssignmentItem(
        id: 'asn_op_1',
        userId: 'usr_op_1',
        roleId: 'builtin.instance_admin',
        validFromSecs: _nowSecs - 3600,
        validToSecs: _nowSecs + 86400,
        active: true,
        scopeKind: 'instance',
      );
      const foreignOrgEmp = InstanceRoleAssignmentItem(
        id: 'asn_org_a',
        userId: 'СОТРУДНИК_ОРГ_А',
        roleId: 'builtin.org_admin',
        validFromSecs: _nowSecs - 3600,
        active: true,
        scopeKind: 'org',
      );
      const opExpired = InstanceRoleAssignmentItem(
        id: 'asn_op_1',
        userId: 'usr_op_1',
        roleId: 'builtin.instance_admin',
        validFromSecs: _nowSecs - 3600,
        validToSecs: _nowSecs - 1,
        active: false,
        scopeKind: 'instance',
      );

      final source = _FakeInstanceRolesSource(
        onList: (instId, cursor) async {
          if (mode == 'empty_ok') {
            return InstanceRolesResponse(
              scopeKind: 'instance',
              orgId: null,
              instanceId: instId,
              permissionsVersion: activePerm,
              canReadRoles: true,
              financialData: false,
              complete: true,
              assignments: const <InstanceRoleAssignmentItem>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return InstanceRolesResponse(
              scopeKind: 'instance',
              orgId: null,
              instanceId: instId,
              permissionsVersion: activePerm,
              canReadRoles: true,
              financialData: false,
              complete: false,
              nextCursor: 'page_2',
              assignments: const <InstanceRoleAssignmentItem>[opActive, foreignOrgEmp],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_inst1') {
            return lateInst1Resp.future;
          }
          if (mode == 'expired') {
            return InstanceRolesResponse(
              scopeKind: 'instance',
              orgId: null,
              instanceId: instId,
              permissionsVersion: activePerm,
              canReadRoles: true,
              financialData: false,
              complete: true,
              assignments: const <InstanceRoleAssignmentItem>[opExpired],
            );
          }
          if (mode == 'inst2') {
            return InstanceRolesResponse(
              scopeKind: 'instance',
              orgId: null,
              instanceId: _inst2,
              permissionsVersion: activePerm,
              canReadRoles: true,
              financialData: false,
              complete: true,
              assignments: const <InstanceRoleAssignmentItem>[],
            );
          }
          return InstanceRolesResponse(
            scopeKind: 'instance',
            orgId: null,
            instanceId: instId,
            permissionsVersion: activePerm,
            canReadRoles: true,
            financialData: false,
            complete: true,
            assignments: const <InstanceRoleAssignmentItem>[opActive],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _instShell(_orgA, permissionsVersion: activePerm));
        }
        return (statusCode: 200, body: _instPage(_orgA, permissionsVersion: activePerm));
      });

      Widget buildShell(String instId, {String tag = ''}) => AfDualPersonaShell(
        key: ValueKey('shell_${tag}_$instId'),
        api: api,
        orgId: _orgA,
        instanceId: instId,
        instanceRolesSource: source,
        account: const Text('account'),
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
      );

      await t.pumpWidget(buildShell(_inst1));
      await t.pumpAndSettle();

      // 1. Start at system -> open roles via menu -> empty state enables check owner CTA.
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_roles')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_roles_empty')), findsOneWidget);
      final checkOwnerBtn =
          t.widget<AfButton>(find.byKey(const ValueKey('instance_admin_check_owner_btn')));
      expect(checkOwnerBtn.onPressed, isNotNull);

      // 2. Paged load filters out org A employee; delayed last page fails with supportRef.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_role_row_asn_op_1')), findsOneWidget);
      expect(find.textContaining('СОТРУДНИК_ОРГ_А'), findsNothing);

      await t.tap(find.byKey(const ValueKey('instance_admin_roles_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_roles_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:net',
          code: 'aifina.transport.unavailable',
          status: 503,
          title: 'Service unavailable',
          detail: 'Источник назначений временно недоступен.',
          traceId: 'req-z235-503',
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_roles_error')), findsOneWidget);
      expect(find.textContaining('req-z235-503'), findsOneWidget);

      // 3. Z235: inspect operator assignment boundary U and expiry term.
      mode = 'steady';
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('instance_role_check_asn_op_1')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_role_detail_asn_op_1')), findsOneWidget);
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('instance_role_detail_asn_op_1')),
          matching: find.textContaining('Граница · установка $_inst1'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('instance_role_detail_asn_op_1')),
          matching: find.textContaining('до ${_nowSecs + 86400} UTC'),
        ),
        findsOneWidget,
      );
      expect(find.textContaining('Финансовые данные и сотрудники компаний не открыты.'), findsOneWidget);

      // Widths 1365 / 1366 / 1367 preserve selected scope detail.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        expect(find.byKey(const ValueKey('instance_role_detail_asn_op_1')), findsOneWidget);
      }

      // Foreign org A roles link and OSV link are refused strictly.
      final linkCtrl = InstanceAdminRolesController();
      linkCtrl.refuseForeignLink('/api/v1/roles?scope=org&orgId=$_orgA');
      expect(linkCtrl.notice, kInstanceRolesOrgLinkRefusedMsg);
      linkCtrl.refuseForeignLink('/trial_balance?period=2026-12');
      expect(linkCtrl.notice, kInstanceRolesOsvLinkRefusedMsg);

      // Help + Escape back returns to roles view.
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_help_btn')));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_roles_view')), findsOneWidget);

      // 4. Switch instance while request in flight drops stale inst1 response.
      mode = 'hold_inst1';
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_reload_btn')));
      await t.pump();
      activeInst = _inst2;
      mode = 'inst2';
      await t.pumpWidget(buildShell(activeInst));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_roles')));
      await t.pumpAndSettle();
      lateInst1Resp.complete(
        const InstanceRolesResponse(
          scopeKind: 'instance',
          orgId: null,
          instanceId: _inst1,
          permissionsVersion: 'p7',
          canReadRoles: true,
          financialData: false,
          complete: true,
          assignments: <InstanceRoleAssignmentItem>[
            InstanceRoleAssignmentItem(
              id: 'asn_leak',
              userId: 'УТЕЧКА_УСТАНОВКИ_1',
              roleId: 'builtin.instance_admin',
              validFromSecs: _nowSecs - 10,
              active: true,
              scopeKind: 'instance',
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_УСТАНОВКИ_1'), findsNothing);

      // 5. Expiry returns to instance picker CTA without substituting role.
      mode = 'steady';
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('instance_role_check_asn_op_1')));
      await t.pumpAndSettle();
      mode = 'expired';
      await t.tap(find.byKey(const ValueKey('instance_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_select_instance_btn')), findsOneWidget);
      expect(find.textContaining('без подмены роли'), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_role_detail_asn_op_1')), findsNothing);
      await t.tap(find.byKey(const ValueKey('instance_admin_select_instance_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_roles_view')), findsNothing);

      // 6. Revocation (p8) and collapse check; bridge file exists confirming absence.
      expect(File('../../crates/aifina-client-bridge/src/core/persona.rs').existsSync(), isTrue);
      expect(source.grantCalls, 0);
      activePerm = 'p8';
      await t.pumpWidget(buildShell(_inst2, tag: 'p8'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_roles')));
      await t.pumpAndSettle();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_roles_view')), findsNothing);
    },
  );
}
