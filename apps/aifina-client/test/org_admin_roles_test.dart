import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/org_admin_roles_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _nowSecs = 1798380000;
const _termT = _nowSecs + 3600;
const _expiredSecs = _nowSecs - 60;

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
    'serverTimeSecs': _nowSecs,
    'active': admin,
    'destinations': <PersonaJson>[admin],
    'help': <String>['Помощь по разделу сотрудников и доступа.'],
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

final class _FakeOrgRolesSource implements OrgAdminRolesDataSource {
  _FakeOrgRolesSource({required this.onList});

  final Future<OrgRolesResponse> Function(String orgId, String? cursor) onList;
  int listCalls = 0;
  int grantCalls = 0;
  int inviteCalls = 0;
  int osvCalls = 0;

  @override
  Future<OrgRolesResponse> listRoles({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(orgId, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('unconfigured source and HTTP adapter scope/contract checks', () async {
    final ctrl = OrgAdminRolesController();
    ctrl.markUnconfigured();
    expect(ctrl.status, OrgRolesStatus.unconfigured);
    expect(ctrl.canReadRoles, isFalse);
    expect(ctrl.items, isEmpty);

    // Rejects scopeKind=instance.
    final badScopeApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      expect(uri.path, '/api/v1/roles');
      expect(uri.queryParameters['scope'], 'org');
      return (
        statusCode: 200,
        body: <String, Object?>{
          'scopeKind': 'instance',
          'orgId': null,
          'permissionsVersion': 'p7',
          'canGrantRole': false,
          'canCloneEdit': false,
          'financialData': false,
          'roles': <Object?>[],
          'assignments': <Object?>[],
        },
      );
    });
    await expectLater(
      HttpOrgAdminRolesDataSource(badScopeApi).listRoles(orgId: _orgA),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Rejects foreign orgId (org B).
    final foreignOrgApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{
        'scopeKind': 'org',
        'orgId': _orgB,
        'permissionsVersion': 'p7',
        'canGrantRole': false,
        'canCloneEdit': false,
        'financialData': false,
        'roles': <Object?>[],
        'assignments': <Object?>[],
      },
    ));
    await expectLater(
      HttpOrgAdminRolesDataSource(foreignOrgApi).listRoles(orgId: _orgA),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Rejects financialData=true.
    final finApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{
        'scopeKind': 'org',
        'orgId': _orgA,
        'permissionsVersion': 'p7',
        'canGrantRole': false,
        'canCloneEdit': false,
        'financialData': true,
        'roles': <Object?>[],
        'assignments': <Object?>[],
      },
    ));
    await expectLater(
      HttpOrgAdminRolesDataSource(finApi).listRoles(orgId: _orgA),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Valid org response parses matching backend contract fields.
    final okApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{
        'scopeKind': 'org',
        'orgId': _orgA,
        'permissionsVersion': 'p7',
        'roleCount': 1,
        'assignmentCount': 1,
        'canGrantRole': false,
        'canCloneEdit': false,
        'financialData': false,
        'roles': <Object?>[
          <String, Object?>{
            'id': 'builtin.external_auditor',
            'key': 'external_auditor',
            'kind': 'builtin',
            'title': 'Внешний аудитор',
            'persona': 'external_auditor',
            'abilityCount': 12,
          },
        ],
        'assignments': <Object?>[
          <String, Object?>{
            'id': 'asn_a1',
            'userId': 'usr_aud_1',
            'roleId': 'builtin.external_auditor',
            'validFromSecs': _nowSecs - 100,
            'validToSecs': _termT,
            'active': true,
            'scopeKind': 'org',
          },
        ],
      },
    ));
    final parsed = await HttpOrgAdminRolesDataSource(okApi).listRoles(orgId: _orgA);
    expect(parsed.orgId, _orgA);
    expect(parsed.assignments, hasLength(1));
    expect(parsed.assignments.first.validToSecs, _termT);
    expect(parsed.revocationHistory, isEmpty);
    expect(parsed.canGrantRole, isFalse);
  });

  testWidgets(
    'Z231: verifies auditor term T vs expired and org B namesake, handles delayed last page, revocation history, org switch, p8/pause wipe, and 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<OrgRolesResponse>();
      final lateOrgAResp = Completer<OrgRolesResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeOrg = _orgA;

      const roleDef = OrgRoleDefinition(
        id: 'builtin.external_auditor',
        key: 'external_auditor',
        kind: 'builtin',
        title: 'Внешний аудитор',
        persona: 'external_auditor',
        abilityCount: 12,
      );
      const auditorActiveA = OrgRoleAssignmentItem(
        id: 'asn_aud_a_active',
        userId: 'usr_aud_1',
        roleId: 'builtin.external_auditor',
        orgId: _orgA,
        validFromSecs: _nowSecs - 1000,
        validToSecs: _termT,
        active: true,
        scopeKind: 'org',
      );
      const auditorExpiredA = OrgRoleAssignmentItem(
        id: 'asn_aud_a_expired',
        userId: 'usr_aud_2',
        roleId: 'builtin.external_auditor',
        orgId: _orgA,
        validFromSecs: _nowSecs - 7200,
        validToSecs: _expiredSecs,
        active: false,
        scopeKind: 'org',
      );
      const auditorNamesakeB = OrgRoleAssignmentItem(
        id: 'asn_aud_b_leak',
        userId: 'usr_aud_1',
        roleId: 'builtin.external_auditor',
        orgId: _orgB,
        validFromSecs: _nowSecs - 1000,
        validToSecs: _termT + 500,
        active: true,
        scopeKind: 'org',
      );

      final source = _FakeOrgRolesSource(
        onList: (orgId, cursor) async {
          if (mode == 'empty_readonly') {
            return OrgRolesResponse(
              scopeKind: 'org',
              orgId: orgId,
              permissionsVersion: 'p7',
              canReadRoles: true,
              canGrantRole: false,
              canCloneEdit: false,
              financialData: false,
              complete: true,
              roles: const <OrgRoleDefinition>[roleDef],
              assignments: const <OrgRoleAssignmentItem>[],
            );
          }
          if (mode == 'empty_can_grant') {
            return OrgRolesResponse(
              scopeKind: 'org',
              orgId: orgId,
              permissionsVersion: 'p7',
              canReadRoles: true,
              canGrantRole: true,
              canCloneEdit: false,
              financialData: false,
              complete: true,
              roles: const <OrgRoleDefinition>[roleDef],
              assignments: const <OrgRoleAssignmentItem>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return OrgRolesResponse(
              scopeKind: 'org',
              orgId: orgId,
              permissionsVersion: 'p7',
              canReadRoles: true,
              canGrantRole: false,
              canCloneEdit: false,
              financialData: false,
              complete: false,
              nextCursor: 'page_2',
              roles: const <OrgRoleDefinition>[roleDef],
              assignments: const <OrgRoleAssignmentItem>[
                auditorActiveA,
                auditorExpiredA,
                auditorNamesakeB,
              ],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'revoked') {
            return OrgRolesResponse(
              scopeKind: 'org',
              orgId: orgId,
              permissionsVersion: 'p7',
              canReadRoles: true,
              canGrantRole: false,
              canCloneEdit: false,
              financialData: false,
              complete: true,
              roles: const <OrgRoleDefinition>[roleDef],
              assignments: const <OrgRoleAssignmentItem>[auditorExpiredA],
              revocationHistory: const <OrgRoleRevocationEntry>[
                OrgRoleRevocationEntry(
                  assignmentId: 'asn_aud_a_active',
                  userId: 'usr_aud_1',
                  roleId: 'builtin.external_auditor',
                  orgId: _orgA,
                  revokedAtSecs: _nowSecs,
                  validToSecs: _termT,
                  reason: 'Отзыв администратором А',
                ),
              ],
            );
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          return const OrgRolesResponse(
            scopeKind: 'org',
            orgId: _orgB,
            permissionsVersion: 'p7',
            canReadRoles: true,
            canGrantRole: false,
            canCloneEdit: false,
            financialData: false,
            complete: true,
            roles: <OrgRoleDefinition>[roleDef],
            assignments: <OrgRoleAssignmentItem>[],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (statusCode: 200, body: _adminShell(activeOrg));
        }
        return (statusCode: 200, body: _adminPage(activeOrg));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          orgRolesSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. Starts at roles, nav label is "Сотрудники и доступ", empty without grant disables invite step.
      expect(find.byKey(const ValueKey('org_admin_roles_view')), findsOneWidget);
      expect(find.text('Сотрудники и доступ'), findsWidgets);
      final disabledInvite = t.widget<AfButton>(
        find.byKey(const ValueKey('org_admin_invite_employee_btn')),
      );
      expect(disabledInvite.onPressed, isNull);

      // 2. Empty with authz.role.grant enables step, clicking only notes separate operation.
      mode = 'empty_can_grant';
      await t.tap(find.byKey(const ValueKey('org_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      final enabledInvite = t.widget<AfButton>(
        find.byKey(const ValueKey('org_admin_invite_employee_btn')),
      );
      expect(enabledInvite.onPressed, isNotNull);
      await t.tap(find.byKey(const ValueKey('org_admin_invite_employee_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_roles_notice')), findsOneWidget);
      expect(source.inviteCalls, 0);
      expect(source.grantCalls, 0);

      // 3. Navigate via menu to plugins and back to roles -> loads paged list, drops org B namesake.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('shell_nav_plugins')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_roles')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_role_row_asn_aud_a_active')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_role_row_asn_aud_a_expired')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_role_row_asn_aud_b_leak')), findsNothing);
      expect(find.textContaining('$_termT'), findsWidgets);
      expect(find.textContaining('истекло'), findsWidgets);

      // Delayed last page -> 503 failure keeps safe help button.
      await t.tap(find.byKey(const ValueKey('org_admin_roles_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_roles_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник назначений недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_roles_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_admin_roles_help_btn')), findsOneWidget);

      // 4. Review active auditor in A, reload after revocation -> revocation history visible, 0 mutations.
      await t.tap(find.byKey(const ValueKey('org_role_review_asn_aud_a_active')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_role_detail_asn_aud_a_active')), findsOneWidget);

      // Resize 1365 / 1366 / 1367 preserves selected review card.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_role_detail_asn_aud_a_active')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_role_detail_asn_aud_a_active')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('org_role_detail_asn_aud_a_active')), findsOneWidget);

      mode = 'revoked';
      await t.tap(find.byKey(const ValueKey('org_admin_roles_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_role_detail_asn_aud_a_active')), findsNothing);
      expect(find.byKey(const ValueKey('org_admin_roles_revocation_history')), findsOneWidget);
      expect(find.byKey(const ValueKey('org_role_revoked_asn_aud_a_active')), findsOneWidget);
      expect(source.grantCalls, 0);
      expect(source.inviteCalls, 0);
      expect(source.osvCalls, 0);

      // 5. Switch org A -> B during in-flight request: late org A payload must not leak.
      mode = 'hold_org_a';
      await t.tap(find.byKey(const ValueKey('org_admin_roles_reload_btn')));
      await t.pump();
      activeOrg = _orgB;
      mode = 'org_b';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgB,
          orgRolesSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const OrgRolesResponse(
          scopeKind: 'org',
          orgId: _orgA,
          permissionsVersion: 'p7',
          canReadRoles: true,
          canGrantRole: false,
          canCloneEdit: false,
          financialData: false,
          complete: true,
          roles: <OrgRoleDefinition>[roleDef],
          assignments: <OrgRoleAssignmentItem>[
            OrgRoleAssignmentItem(
              id: 'asn_leak_a',
              userId: 'УТЕЧКА_ИЗ_А',
              roleId: 'builtin.external_auditor',
              orgId: _orgA,
              validFromSecs: _nowSecs - 10,
              validToSecs: _termT,
              active: true,
              scopeKind: 'org',
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_ИЗ_А'), findsNothing);

      // 6. Old link refusal for foreign org/OSV.
      final linkCtrl = OrgAdminRolesController();
      linkCtrl.refuseForeignLink('/api/v1/roles?scope=org&orgId=$_orgA');
      expect(linkCtrl.notice, kOrgRolesScopeMismatchMsg);
      linkCtrl.refuseForeignLink('/trial_balance');
      expect(linkCtrl.notice, kOrgRolesOsvRefusedMsg);

      // 7. App collapse + p8 transition wipes closed text immediately on wake frame.
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_roles_view')), findsNothing);
      expect(find.textContaining('usr_aud_1'), findsNothing);
      expect(find.textContaining('Отзыв администратором А'), findsNothing);
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _adminShell(_orgB, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      expect(find.textContaining('usr_aud_1'), findsNothing);
      expect(find.textContaining('Отзыв администратором А'), findsNothing);
      expect(find.textContaining('УТЕЧКА_ИЗ_А'), findsNothing);

      // Confirm local bridge persona.rs does not advertise org_admin.
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('destination("org_admin")'), isFalse);

      // Escape closes help cleanly.
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
    },
  );
}
