import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _serverOrigin = 'https://team.aifina.example';
const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docB17 = 'doc_01J00000000000000000000B17';
const _inviteCode = 'inv-secret-clean-machine-17';

Map<String, Object?> _minimalSchema(String schemaId) => <String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': schemaId,
      'revisionId': 'rev_1',
      'title': 'Документ',
      'entityRef': 'docs.primary',
      'root': <String, Object?>{
        'id': 'root_page',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{'id': 'sec_main', 'component': 'AfSection'},
        ],
      },
    };

Map<String, Object?> _shellBody({
  required String orgId,
  required String orgTitle,
  required String role,
  List<Map<String, Object?>>? memberships,
}) =>
    <String, Object?>{
      if (memberships != null) 'memberships': memberships,
      'orgId': orgId,
      'orgTitle': orgTitle,
      'active': <String, Object?>{
        'role': role,
        'screenKey': 'studio.chief_workbench',
        'title': 'Главный бухгалтер',
        'navSections': const <String>['ledger', 'primary_docs'],
        'rowHeightPx': 36,
      },
      'destinations': <Object?>[
        <String, Object?>{
          'role': 'owner',
          'screenKey': 'studio.owner_cockpit',
          'title': 'Руководитель',
          'navSections': const <String>['cockpit'],
          'rowHeightPx': 40,
        },
        <String, Object?>{
          'role': 'chief_accountant',
          'screenKey': 'studio.chief_workbench',
          'title': 'Главный бухгалтер',
          'navSections': const <String>['ledger', 'primary_docs'],
          'rowHeightPx': 36,
        },
      ],
    };

final class _FakeTeamGateway implements TeamInviteGateway {
  _FakeTeamGateway({
    this.inviteInfo,
    this.memberships = const <TeamMembershipOption>[],
    this.membershipError,
  });

  TeamInvitationInfo? inviteInfo;
  List<TeamMembershipOption> memberships;
  Future<TeamInvitationInfo> Function(Uri serverUri, String code)? onInspect;
  ProblemDetails? docError;
  ProblemDetails? membershipError;
  ProblemDetails? requestError;

  int inspectCalls = 0;
  int acceptCalls = 0;
  int listMembershipsCalls = 0;
  int activateCalls = 0;
  int verifyDocCalls = 0;
  int requestInviteCalls = 0;
  String? lastActivatedOrg;
  String? lastActivatedRole;
  String? lastVerifiedDocId;
  String? lastRequestNote;

  @override
  Future<TeamInvitationInfo> inspectInvite({required Uri serverUri, required String inviteCode}) async {
    inspectCalls++;
    if (onInspect != null) return onInspect!(serverUri, inviteCode);
    final info = inviteInfo;
    if (info == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:onboarding:invite_not_found',
        code: 'aifina.onboarding.invite_not_found',
        status: 404,
        title: 'Invite not found',
        detail: 'Invitation does not exist.',
      );
    }
    return info;
  }

  @override
  Future<List<TeamMembershipOption>> acceptInvite({required Uri serverUri, required String inviteCode}) async {
    acceptCalls++;
    final info = inviteInfo;
    if (info == null || !info.isUsable) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:onboarding:invite_expired',
        code: 'aifina.onboarding.invite_expired',
        status: 410,
        title: 'Invite expired',
        detail: 'Invitation expired.',
      );
    }
    return memberships;
  }

  @override
  Future<List<TeamMembershipOption>> listMemberships({
    required HttpWsTransport transport,
    required Uri serverUri,
  }) async {
    listMembershipsCalls++;
    if (membershipError != null) throw membershipError!;
    return memberships;
  }

  @override
  Future<void> requestInvite({required Uri serverUri, required String contactNote}) async {
    requestInviteCalls++;
    lastRequestNote = contactNote;
    if (requestError != null) throw requestError!;
  }

  @override
  Future<void> activateContext({
    required HttpWsTransport transport,
    required String orgId,
    required String role,
  }) async {
    activateCalls++;
    lastActivatedOrg = orgId;
    lastActivatedRole = role;
  }

  @override
  Future<PersonaJson> verifyTargetDoc({
    required HttpWsTransport transport,
    required String orgId,
    required String targetDocId,
  }) async {
    verifyDocCalls++;
    lastVerifiedDocId = targetDocId;
    if (docError != null) throw docError!;
    return <String, Object?>{
      'header': <String, Object?>{'id': targetDocId, 'number': '17'},
      'lines': const <Object?>[],
    };
  }
}

HttpJsonExecutor _mockHttp({
  required String orgId,
  required String role,
  List<Map<String, Object?>>? memberships,
  int docStatus = 200,
  List<String>? requestLog,
}) {
  return ({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) async {
    requestLog?.add('$method ${uri.path}');
    if (uri.path == '/api/v1/ui/shell') {
      return (statusCode: 200, body: _shellBody(orgId: orgId, orgTitle: 'ООО «Бета»', role: role, memberships: memberships));
    }
    if (uri.path == '/api/v1/org/current') {
      return (
        statusCode: 200,
        body: <String, Object?>{
          'data': <String, Object?>{'orgId': orgId, 'name': 'ООО «Бета»', 'taxId': '7702000002'},
          'meta': const <String, Object?>{'requestId': 'req_1', 'policyEpoch': 1},
        },
      );
    }
    if (uri.path == '/api/v1/org/switch') {
      return (
        statusCode: 200,
        body: <String, Object?>{
          'data': <String, Object?>{'switched': true, 'targetOrgId': orgId},
          'meta': const <String, Object?>{'requestId': 'req_2', 'policyEpoch': 1},
        },
      );
    }
    if (uri.path == '/api/v1/personas/activate') {
      return (
        statusCode: 200,
        body: <String, Object?>{
          'data': <String, Object?>{'activePersona': role, 'readSensitive': false},
          'meta': const <String, Object?>{'requestId': 'req_3', 'cmdReceiptId': 'cmd_1', 'policyEpoch': 1},
        },
      );
    }
    if (uri.path == '/api/v1/docs/primary/$_docB17') {
      if (docStatus != 200) {
        return (
          statusCode: docStatus,
          body: const <String, Object?>{
            'code': 'aifina.auth.permission_denied',
            'title': 'Forbidden',
            'detail': 'No access to document.',
          },
        );
      }
      return (
        statusCode: 200,
        body: <String, Object?>{
          'data': <String, Object?>{
            'header': <String, Object?>{'id': _docB17, 'number': '17'},
            'lines': const <Object?>[],
          },
          'meta': const <String, Object?>{'requestId': 'req_4', 'policyEpoch': 1},
        },
      );
    }
    if (uri.path.startsWith('/api/v1/ui/screens/ledger.manual_memo')) {
      return (statusCode: 200, body: _minimalSchema('ledger.manual_memo'));
    }
    if (uri.path.startsWith('/api/v1/ui/screens/studio.')) {
      return (
        statusCode: 200,
        body: <String, Object?>{
          'orgId': orgId,
          'screen': <String, Object?>{'title': 'Рабочее место'},
          'drafts': const <Object?>[],
        },
      );
    }
    return (statusCode: 404, body: const <String, Object?>{'code': 'aifina.not_found'});
  };
}

void main() {
  testWidgets(
    'F6: cancel invite, re-open & accept, explicitly select org B & role, verify B #17, restart re-verifies access with zero secrets on disk',
    (t) async {
      final root = Directory.systemTemp.createTempSync('team_invite_f6');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/data';
      Directory(appDir).createSync(recursive: true);

      final gateway = _FakeTeamGateway(
        inviteInfo: const TeamInvitationInfo(
          inviteId: 'inv_17',
          serverOrigin: _serverOrigin,
          orgId: _orgB,
          orgLabel: 'ООО «Бета»',
          taxId: '7702000002',
          roleHint: 'chief_accountant',
          targetDocId: _docB17,
          targetDocLabel: 'B №17',
          expiresAt: '2027-01-10T12:00:00Z',
        ),
        memberships: const <TeamMembershipOption>[
          TeamMembershipOption(
            orgId: _orgA,
            orgLabel: 'ООО «Альфа»',
            taxId: '7701000001',
            roles: <String>['owner'],
          ),
          TeamMembershipOption(
            orgId: _orgB,
            orgLabel: 'ООО «Бета»',
            taxId: '7702000002',
            roles: <String>['owner', 'chief_accountant'],
          ),
        ],
      );
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');
      final httpLog = <String>[];
      final executor = _mockHttp(orgId: _orgB, role: 'chief_accountant', requestLog: httpLog);

      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(config: config, teamGateway: gateway, httpExecutor: executor),
        ),
      );
      await t.pumpAndSettle();

      // Step 1: Enter team branch, enter HTTPS server and invite code, inspect invite.
      await t.tap(find.text('Подключиться к команде'));
      await t.pumpAndSettle();
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_server_field')), matching: find.byType(EditableText)),
        _serverOrigin,
      );
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_invite_field')), matching: find.byType(EditableText)),
        _inviteCode,
      );
      await t.tap(find.byKey(const ValueKey('team_inspect_invite_btn')));
      await t.pumpAndSettle();
      expect(gateway.inspectCalls, 1);
      expect(find.textContaining('ООО «Бета»'), findsOneWidget);
      expect(find.textContaining('B №17'), findsOneWidget);

      // Step 2: Cancel invite -> nothing accepted or persisted, local DB untouched.
      await t.tap(find.byKey(const ValueKey('team_invite_cancel_btn')));
      await t.pumpAndSettle();
      expect(gateway.acceptCalls, 0);
      expect(File('$appDir/team-binding.json').existsSync(), isFalse);
      expect(File('$appDir/active-org').existsSync(), isFalse);

      // Step 3: Re-open invite and accept it.
      await t.tap(find.byKey(const ValueKey('team_inspect_invite_btn')));
      await t.pumpAndSettle();
      expect(gateway.inspectCalls, 2);
      await t.tap(find.byKey(const ValueKey('team_invite_accept_btn')));
      await t.pumpAndSettle();
      expect(gateway.acceptCalls, 1);

      // Step 4: Pick org A + owner, then switch to org B -> role must reset (no leak from A!).
      await t.tap(find.byKey(const ValueKey('team_org_$_orgA')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('team_role_owner')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('team_confirm_open_btn')), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('team_org_$_orgB')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('team_confirm_open_btn')), findsNothing);

      await t.tap(find.byKey(const ValueKey('team_role_chief_accountant')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('team_confirm_open_btn')));
      await t.pumpAndSettle();

      expect(gateway.lastActivatedOrg, _orgB);
      expect(gateway.lastActivatedRole, 'chief_accountant');
      expect(gateway.lastVerifiedDocId, _docB17);
      expect(find.byType(AifinaApp), findsOneWidget);
      final app = t.widget<AifinaApp>(find.byType(AifinaApp));
      expect(app.session.orgId, _orgB);
      expect(app.session.activeRole, 'chief_accountant');
      expect(app.session.targetDocId, _docB17);
      expect(find.byKey(const ValueKey('team_active_banner')), findsOneWidget);
      expect(find.textContaining('B №17'), findsOneWidget);

      // Verify persisted binding contains ZERO secrets and active-org was never created.
      final bindingRaw = File('$appDir/team-binding.json').readAsStringSync();
      expect(bindingRaw.contains(_inviteCode), isFalse);
      expect(bindingRaw.toLowerCase().contains('token'), isFalse);
      expect(bindingRaw.toLowerCase().contains('password'), isFalse);
      expect(File('$appDir/active-org').existsSync(), isFalse);
      final parsedBinding = jsonDecode(bindingRaw) as Map<String, Object?>;
      expect(parsedBinding['serverOrigin'], _serverOrigin);
      expect(parsedBinding['orgId'], _orgB);
      expect(parsedBinding['role'], 'chief_accountant');
      expect(parsedBinding['targetDocId'], _docB17);

      // Step 5: Simulate app restart -> opens in team_resume and re-verifies server access!
      await t.pumpWidget(const SizedBox.shrink());
      await t.pumpAndSettle();
      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(
            key: const ValueKey('restarted_gate'),
            config: config,
            teamGateway: gateway,
            httpExecutor: executor,
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.text('Доступ будет проверен заново на сервере.'), findsOneWidget);
      expect(find.textContaining('B №17'), findsOneWidget);
      expect(find.byType(AifinaApp), findsNothing);

      final beforeResumeMemberships = gateway.listMembershipsCalls;
      final beforeResumeDoc = gateway.verifyDocCalls;
      await t.tap(find.byKey(const ValueKey('team_resume_btn')));
      await t.pumpAndSettle();
      expect(gateway.listMembershipsCalls, beforeResumeMemberships + 1);
      expect(gateway.verifyDocCalls, beforeResumeDoc + 1);
      expect(gateway.lastVerifiedDocId, _docB17);
      expect(find.byType(AifinaApp), findsOneWidget);
      expect(t.widget<AifinaApp>(find.byType(AifinaApp)).session.targetDocId, _docB17);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F6 negative: expired invite clears secret, offers request invite, rejects unsafe URLs, and leaves local DB pointer unchanged',
    (t) async {
      final root = Directory.systemTemp.createTempSync('team_invite_expired');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/data';
      Directory(appDir).createSync(recursive: true);
      const localSentinelOrg = 'org_01J00000000000000000000999';
      final localPointer = File('$appDir/active-org');
      localPointer.writeAsStringSync(localSentinelOrg, flush: true);
      File('$appDir/standalone.aifina').writeAsStringSync('stub-db', flush: true);
      File('$appDir/standalone.aifina.keystore').writeAsStringSync('stub-ks', flush: true);

      final gateway = _FakeTeamGateway(
        inviteInfo: const TeamInvitationInfo(
          inviteId: 'inv_old',
          serverOrigin: _serverOrigin,
          orgId: _orgB,
          orgLabel: 'ООО «Бета»',
          expired: true,
          status: 'expired',
        ),
      );
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(
            config: config,
            teamGateway: gateway,
            httpExecutor: _mockHttp(orgId: _orgB, role: 'owner'),
          ),
        ),
      );
      await t.pumpAndSettle();

      // Local pointer starts in unlock; navigate back to launcher and choose team.
      await t.tap(find.text('Назад'));
      await t.pumpAndSettle();
      await t.tap(find.text('Подключиться к команде'));
      await t.pumpAndSettle();

      // Reject cleartext HTTP, userInfo, and query secrets.
      for (final badUrl in const [
        'http://remote.aifina.example',
        'https://user:pass@team.aifina.example',
        'https://team.aifina.example?token=secret',
      ]) {
        await t.enterText(
          find.descendant(of: find.byKey(const ValueKey('team_server_field')), matching: find.byType(EditableText)),
          badUrl,
        );
        await t.tap(find.byKey(const ValueKey('team_login_membership_btn')));
        await t.pumpAndSettle();
        expect(find.textContaining('HTTPS'), findsWidgets);
        expect(gateway.listMembershipsCalls, 0);
      }

      // Expired invite -> secret cleared, request invite available.
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_server_field')), matching: find.byType(EditableText)),
        _serverOrigin,
      );
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_invite_field')), matching: find.byType(EditableText)),
        'expired-code-999',
      );
      await t.tap(find.byKey(const ValueKey('team_inspect_invite_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('истекло'), findsOneWidget);
      final inviteInput = t.widget<EditableText>(
        find.descendant(of: find.byKey(const ValueKey('team_invite_field')), matching: find.byType(EditableText)),
      );
      expect(inviteInput.controller.text, isEmpty);

      await t.tap(find.byKey(const ValueKey('team_request_invite_btn')));
      await t.pumpAndSettle();
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_request_contact_field')), matching: find.byType(EditableText)),
        'new.employee@example.invalid',
      );
      await t.tap(find.byKey(const ValueKey('team_request_submit_btn')));
      await t.pumpAndSettle();
      expect(gateway.requestInviteCalls, 1);
      expect(gateway.lastRequestNote, 'new.employee@example.invalid');
      expect(find.textContaining('отправлен'), findsOneWidget);

      // Local DB pointer MUST remain completely unchanged, no team binding written.
      expect(localPointer.readAsStringSync(), localSentinelOrg);
      expect(File('$appDir/team-binding.json').existsSync(), isFalse);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F6 negative restart: 403 target doc, 503 outage retry, revoked org B (no auto-pick A), and revoked role',
    (t) async {
      final root = Directory.systemTemp.createTempSync('team_invite_restart_neg');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/data';
      Directory(appDir).createSync(recursive: true);
      File('$appDir/team-binding.json').writeAsStringSync(
        jsonEncode(
          const TeamTargetRef(
            serverOrigin: _serverOrigin,
            orgId: _orgB,
            orgLabel: 'ООО «Бета»',
            role: 'chief_accountant',
            screenKey: 'ledger.manual_memo',
            targetDocId: _docB17,
            targetDocLabel: 'B №17',
          ).toJson(),
        ),
        flush: true,
      );

      final gateway = _FakeTeamGateway(
        memberships: const <TeamMembershipOption>[
          TeamMembershipOption(orgId: _orgB, orgLabel: 'ООО «Бета»', roles: <String>['chief_accountant']),
        ],
        membershipError: const ProblemDetails(
          type: 'urn:aifina:problem:infra:unavailable',
          code: 'aifina.infra.upstream_unavailable',
          status: 503,
          title: 'Unavailable',
          detail: 'Server temporarily unavailable.',
          retryable: true,
        ),
      );
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(
            config: config,
            teamGateway: gateway,
            httpExecutor: _mockHttp(orgId: _orgB, role: 'chief_accountant'),
          ),
        ),
      );
      await t.pumpAndSettle();

      // 1. 503 outage keeps resume screen open and surfaces code.
      await t.tap(find.byKey(const ValueKey('team_resume_btn')));
      await t.pumpAndSettle();
      expect(find.byType(AifinaApp), findsNothing);
      expect(find.textContaining('aifina.infra.upstream_unavailable'), findsOneWidget);

      // 2. Recover from 503, then hit 403 on B #17 -> must NOT open workspace or substitute doc.
      gateway.membershipError = null;
      gateway.docError = const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: 'Document access revoked.',
      );
      await t.tap(find.byKey(const ValueKey('team_resume_btn')));
      await t.pumpAndSettle();
      expect(find.byType(AifinaApp), findsNothing);
      expect(find.textContaining('aifina.auth.permission_denied'), findsOneWidget);

      // 3. Revoked role on B (only owner remains) -> clears role, requires explicit pick!
      gateway.docError = null;
      gateway.memberships = const <TeamMembershipOption>[
        TeamMembershipOption(orgId: _orgB, orgLabel: 'ООО «Бета»', roles: <String>['owner']),
      ];
      await t.tap(find.byKey(const ValueKey('team_resume_btn')));
      await t.pumpAndSettle();
      expect(find.byType(AifinaApp), findsNothing);
      expect(find.byKey(const ValueKey('team_confirm_open_btn')), findsNothing);
      expect(find.textContaining('Прежняя роль больше не доступна'), findsOneWidget);

      // 4. Revoked membership in B on resume (only A remains) -> must NOT auto-select A!
      gateway.memberships = const <TeamMembershipOption>[
        TeamMembershipOption(orgId: _orgA, orgLabel: 'ООО «Альфа»', roles: <String>['owner']),
      ];
      await t.pumpWidget(const SizedBox.shrink());
      await t.pumpAndSettle();
      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(
            key: const ValueKey('revoked_org_gate'),
            config: config,
            teamGateway: gateway,
            httpExecutor: _mockHttp(orgId: _orgA, role: 'owner'),
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('team_resume_btn')));
      await t.pumpAndSettle();
      expect(find.byType(AifinaApp), findsNothing);
      expect(find.byKey(const ValueKey('team_confirm_open_btn')), findsNothing);
      expect(find.byKey(const ValueKey('team_request_invite_btn')), findsOneWidget);
      expect(find.textContaining('не подтверждён'), findsOneWidget);

      // 5. Stale in-flight inspectInvite after cancelling is ignored.
      final pending = Completer<TeamInvitationInfo>();
      gateway.onInspect = (_, _) => pending.future;
      await t.tap(find.byKey(const ValueKey('team_switch_server_btn')));
      await t.pumpAndSettle();
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('team_invite_field')), matching: find.byType(EditableText)),
        'late-invite',
      );
      await t.tap(find.byKey(const ValueKey('team_inspect_invite_btn')));
      await t.pump();
      // Cancel/back while inspect is in flight.
      await t.tap(find.byKey(const ValueKey('team_back_btn')));
      await t.pumpAndSettle();
      pending.complete(
        const TeamInvitationInfo(
          inviteId: 'late',
          serverOrigin: _serverOrigin,
          orgId: _orgA,
          orgLabel: 'STALE_ORG',
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('STALE_ORG'), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  test('TeamTargetRef rejects secrets/cleartext and DefaultHttpTeamInviteGateway supports legacy & new shell shapes', () async {
    expect(
      TeamTargetRef.tryParse(
        jsonEncode(<String, Object?>{
          'schemaVersion': 1,
          'serverOrigin': _serverOrigin,
          'orgId': _orgB,
          'role': 'owner',
          'screenKey': 'ledger.manual_memo',
          'bearerToken': 'must-reject',
        }),
      ),
      isNull,
    );
    expect(
      TeamTargetRef.tryParse(
        jsonEncode(<String, Object?>{
          'schemaVersion': 1,
          'serverOrigin': 'http://team.aifina.example',
          'orgId': _orgB,
          'role': 'owner',
          'screenKey': 'ledger.manual_memo',
        }),
      ),
      isNull,
    );

    const gw = DefaultHttpTeamInviteGateway();
    final legacyLog = <String>[];
    final legacyTransport = HttpWsTransport(
      baseUri: Uri.parse(_serverOrigin),
      httpExecutor: _mockHttp(orgId: _orgB, role: 'chief_accountant', requestLog: legacyLog),
    );
    addTearDown(legacyTransport.dispose);

    final legacyMemberships = await gw.listMemberships(transport: legacyTransport, serverUri: Uri.parse(_serverOrigin));
    expect(legacyMemberships.length, 1);
    expect(legacyMemberships.single.orgId, _orgB);
    expect(legacyMemberships.single.roles, containsAll(<String>['owner', 'chief_accountant']));
    await gw.activateContext(transport: legacyTransport, orgId: _orgB, role: 'chief_accountant');
    final doc = await gw.verifyTargetDoc(transport: legacyTransport, orgId: _orgB, targetDocId: _docB17);
    expect((doc['header']! as Map<String, Object?>)['id'], _docB17);
    expect(legacyLog, <String>[
      'GET /api/v1/ui/shell',
      'GET /api/v1/org/current',
      'POST /api/v1/org/switch',
      'POST /api/v1/personas/activate',
      'GET /api/v1/docs/primary/$_docB17',
    ]);

    final newTransport = HttpWsTransport(
      baseUri: Uri.parse(_serverOrigin),
      httpExecutor: _mockHttp(
        orgId: _orgB,
        role: 'chief_accountant',
        memberships: const <Map<String, Object?>>[
          <String, Object?>{
            'orgId': _orgA,
            'orgTitle': 'ООО «Альфа»',
            'taxId': '7701000001',
            'roles': <String>['owner'],
          },
          <String, Object?>{
            'orgId': _orgB,
            'orgTitle': 'ООО «Бета»',
            'taxId': '7702000002',
            'roles': <String>['chief_accountant'],
          },
        ],
      ),
    );
    addTearDown(newTransport.dispose);
    final newMemberships = await gw.listMemberships(transport: newTransport, serverUri: Uri.parse(_serverOrigin));
    expect(newMemberships.map((m) => m.orgId), <String>[_orgA, _orgB]);

    // Missing invite endpoints fail closed with HTTP 501.
    await expectLater(
      gw.inspectInvite(serverUri: Uri.parse(_serverOrigin), inviteCode: 'any'),
      throwsA(
        isA<ProblemDetails>()
            .having((e) => e.status, 'status', 501)
            .having((e) => e.code, 'code', 'aifina.onboarding.invite_endpoint_unavailable'),
      ),
    );
  });
}
