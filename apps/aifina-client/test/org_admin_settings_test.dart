import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/org_admin_settings_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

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
    'orgTitle': orgId == _orgA ? 'ООО «Север»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': admin,
    'destinations': <PersonaJson>[admin],
    'help': <String>['Помощь по разделу реквизитов компании.'],
  };
}

PersonaJson _adminPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Север»' : 'ООО «Бета»',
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

final class _FakeSettingsSource implements OrgAdminSettingsDataSource {
  _FakeSettingsSource({required this.onLoad});

  final Future<OrgSettingsResponse> Function(String orgId, String? cursor) onLoad;
  int loadCalls = 0;
  int saveCalls = 0;

  @override
  Future<OrgSettingsResponse> loadSettings({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) {
    loadCalls++;
    return onLoad(orgId, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured source keeps edit_profile closed without fake data', (t) async {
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

    await t.tap(find.byKey(const ValueKey('shell_nav_org_settings')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_admin_settings_unconfigured')), findsOneWidget);
    final editBtn = t.widget<AfButton>(find.byKey(const ValueKey('org_admin_edit_profile_btn')));
    expect(editBtn.onPressed, isNull);
    expect(find.byKey(const ValueKey('org_settings_compare_card')), findsNothing);
  });

  testWidgets(
    'Z234: compares v4 Север->Маяк against concurrent v5 Порт, fences empty/late-page/error, wipes on p8/org-switch/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<OrgSettingsResponse>();
      final lateOrgAResp = Completer<OrgSettingsResponse>();
      var serverName = 'Север';
      var serverVersion = 4;
      var otherEmployeeWrites = 0;
      var activeOrg = _orgA;
      var activePerm = 'p7';

      final source = _FakeSettingsSource(
        onLoad: (orgId, cursor) async {
          if (mode == 'empty_readonly') {
            return OrgSettingsResponse(
              orgId: orgId,
              permissionsVersion: activePerm,
              canReadProfile: true,
              canUpdateProfile: false,
              complete: true,
              rows: const <OrgSettingsRow>[],
            );
          }
          if (mode == 'empty_allowed') {
            return OrgSettingsResponse(
              orgId: orgId,
              permissionsVersion: activePerm,
              canReadProfile: true,
              canUpdateProfile: true,
              complete: true,
              rows: const <OrgSettingsRow>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return OrgSettingsResponse(
              orgId: orgId,
              permissionsVersion: activePerm,
              canReadProfile: true,
              canUpdateProfile: true,
              complete: false,
              nextCursor: 'page_2',
              profile: OrgProfileSnapshot(
                profileId: 'org_a_profile',
                orgId: _orgA,
                name: serverName,
                version: serverVersion,
                inn: '7701000001',
              ),
              rows: const <OrgSettingsRow>[
                OrgSettingsRow(
                  rowId: 'dir_1',
                  category: 'direction',
                  label: 'Основное направление',
                  value: 'Логистика',
                  orgId: _orgA,
                ),
                OrgSettingsRow(
                  rowId: 'dir_secret_b',
                  category: 'direction',
                  label: 'СЕКРЕТ_ОРГ_Б',
                  value: 'Закрыто',
                  orgId: _orgB,
                ),
              ],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          if (mode == 'org_b') {
            return OrgSettingsResponse(
              orgId: _orgB,
              permissionsVersion: activePerm,
              canReadProfile: true,
              canUpdateProfile: true,
              complete: true,
              profile: const OrgProfileSnapshot(
                profileId: 'org_b_profile',
                orgId: _orgB,
                name: 'Бета',
                version: 1,
              ),
              rows: const <OrgSettingsRow>[],
            );
          }
          return OrgSettingsResponse(
            orgId: orgId,
            permissionsVersion: activePerm,
            canReadProfile: true,
            canUpdateProfile: true,
            complete: true,
            profile: OrgProfileSnapshot(
              profileId: 'org_a_profile',
              orgId: _orgA,
              name: serverName,
              version: serverVersion,
              inn: '7701000001',
            ),
            rows: const <OrgSettingsRow>[
              OrgSettingsRow(
                rowId: 'set_1',
                category: 'setting',
                label: 'Режим учёта',
                value: 'Основной',
                orgId: _orgA,
              ),
            ],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _adminShell(activeOrg, permissionsVersion: activePerm));
        }
        return (statusCode: 200, body: _adminPage(activeOrg, permissionsVersion: activePerm));
      });

      Widget buildShell(String orgId) => AfDualPersonaShell(
        key: ValueKey('shell_$orgId'),
        api: api,
        orgId: orgId,
        orgSettingsSource: source,
        account: const Text('account'),
      );

      await t.pumpWidget(buildShell(_orgA));
      await t.pumpAndSettle();

      // 1. Open org_settings from roles menu; empty complete response without update right.
      await t.tap(find.byKey(const ValueKey('shell_nav_org_settings')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_settings_empty')), findsOneWidget);
      final fillReadonly = t.widget<AfButton>(find.byKey(const ValueKey('org_admin_fill_profile_btn')));
      expect(fillReadonly.onPressed, isNull);

      // 2. Empty complete response WITH update right unlocks fill button.
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('org_admin_settings_reload_btn')));
      await t.pumpAndSettle();
      final fillAllowed = t.widget<AfButton>(find.byKey(const ValueKey('org_admin_fill_profile_btn')));
      expect(fillAllowed.onPressed, isNotNull);

      // 3. Paged load: foreign org B row filtered out; delayed last page fails cleanly & keeps focus.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('org_admin_settings_reload_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Север (v4)'), findsOneWidget);
      expect(find.textContaining('Логистика'), findsOneWidget);
      expect(find.textContaining('СЕКРЕТ_ОРГ_Б'), findsNothing);

      await t.tap(find.byKey(const ValueKey('org_admin_settings_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('org_admin_settings_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:net',
          code: 'aifina.transport.unavailable',
          status: 503,
          title: 'Service unavailable',
          detail: 'Источник временно недоступен.',
          traceId: 'req-z234-503',
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_settings_error')), findsOneWidget);
      expect(find.textContaining('req-z234-503'), findsOneWidget);

      // 4. Z234 core flow: prepare Север -> Маяк at v4; another employee saves Порт at v5.
      mode = 'steady';
      await t.tap(find.byKey(const ValueKey('org_admin_settings_reload_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('org_admin_edit_profile_btn')));
      await t.pumpAndSettle();
      await t.enterText(find.byKey(const ValueKey('org_settings_proposed_name_input')), 'Маяк');
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_settings_compare_old')), findsOneWidget);
      expect(find.textContaining('Исходное имя (v4) · Север'), findsOneWidget);
      expect(find.textContaining('Предложено · Маяк'), findsOneWidget);
      expect(find.byKey(const ValueKey('org_settings_stale_badge')), findsNothing);

      // Check persistence across 1365 / 1366 / 1367 px resizes.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        expect(find.byKey(const ValueKey('org_settings_compare_card')), findsOneWidget);
        expect(find.textContaining('Предложено · Маяк'), findsOneWidget);
      }

      // Concurrent write by another employee -> v5 «Порт».
      serverName = 'Порт';
      serverVersion = 5;
      otherEmployeeWrites = 1;
      await t.tap(find.byKey(const ValueKey('org_settings_recheck_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_settings_stale_badge')), findsOneWidget);
      expect(find.textContaining('Устарело: текущая версия v5 (Порт), подготовлено на v4'), findsOneWidget);
      expect(find.textContaining('Исходное имя (v4) · Север'), findsOneWidget);
      expect(find.textContaining('Предложено · Маяк'), findsOneWidget);
      expect(source.saveCalls, 0);
      expect(otherEmployeeWrites, 1);

      // Cancel comparison & re-read -> shows «Порт» v5 cleanly.
      await t.tap(find.byKey(const ValueKey('org_settings_cancel_compare_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_settings_compare_card')), findsNothing);
      expect(find.textContaining('Порт (v5)'), findsOneWidget);

      // Open help & return via system back (Escape/PopScope).
      await t.tap(find.byKey(const ValueKey('org_admin_settings_help_btn')));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_settings_view')), findsOneWidget);

      // 5. Switch org A -> B while request in flight drops stale org A response.
      await t.tap(find.byKey(const ValueKey('org_admin_edit_profile_btn')));
      await t.pumpAndSettle();
      await t.enterText(find.byKey(const ValueKey('org_settings_proposed_name_input')), 'СЕКРЕТ_ЧЕРНОВИК_А');
      await t.pumpAndSettle();
      mode = 'hold_org_a';
      await t.tap(find.byKey(const ValueKey('org_settings_recheck_btn')));
      await t.pump();

      activeOrg = _orgB;
      mode = 'org_b';
      await t.pumpWidget(buildShell(_orgB));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_org_settings')));
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const OrgSettingsResponse(
          orgId: _orgA,
          permissionsVersion: 'p7',
          canReadProfile: true,
          canUpdateProfile: true,
          complete: true,
          profile: OrgProfileSnapshot(
            profileId: 'org_a_profile',
            orgId: _orgA,
            name: 'УТЕЧКА_ОРГ_А',
            version: 6,
          ),
          rows: <OrgSettingsRow>[],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('Бета (v1)'), findsOneWidget);
      expect(find.textContaining('УТЕЧКА_ОРГ_А'), findsNothing);
      expect(find.textContaining('СЕКРЕТ_ЧЕРНОВИК_А'), findsNothing);

      // 6. Revocation (p8) wipes closed text even inside compare draft.
      await t.tap(find.byKey(const ValueKey('org_admin_edit_profile_btn')));
      await t.pumpAndSettle();
      await t.enterText(find.byKey(const ValueKey('org_settings_proposed_name_input')), 'ЗАКРЫТЫЙ_ТЕКСТ_П8');
      await t.pumpAndSettle();
      activePerm = 'p8';
      await t.tap(find.byKey(const ValueKey('org_settings_recheck_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('org_admin_settings_error')), findsOneWidget);
      expect(find.textContaining('ЗАКРЫТЫЙ_ТЕКСТ_П8'), findsNothing);
      expect(find.byKey(const ValueKey('org_settings_compare_card')), findsNothing);
      expect(find.byKey(const ValueKey('org_admin_settings_help_btn')), findsOneWidget);

      // 7. App collapse locks workspace & wipes protected text on first wake frame.
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.textContaining('ЗАКРЫТЫЙ_ТЕКСТ_П8'), findsNothing);
      expect(find.textContaining('Бета (v1)'), findsNothing);
      expect(find.byKey(const ValueKey('org_admin_settings_view')), findsNothing);
      expect(source.saveCalls, 0);
      await t.pumpAndSettle();
    },
  );
}
