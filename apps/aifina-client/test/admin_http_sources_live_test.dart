import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/extension_command_registry.dart';
import 'package:aifina_client/src/shell/org_admin_http_sources.dart';
import 'package:aifina_client/src/shell/org_admin_plugins_view.dart';
import 'package:aifina_client/src/shell/org_admin_studio_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _sbOrg = 'sbx_01J00000000000000000000099';

PersonaJson _adminShell(String orgId) {
  const admin = <String, Object?>{
    'role': 'org_admin',
    'screenKey': 'org_admin',
    'title': 'Администратор организации',
    'navSections': <String>['roles', 'plugins', 'studio', 'audit'],
    'rowHeightPx': 32,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': admin,
    'destinations': <PersonaJson>[admin],
    'help': <String>['Помощь'],
  };
}

UiSchemaV2 _minimalSchema() => const UiSchemaV2(
  schemaVersion: '2.0',
  schemaId: 'ledger.manual_memo',
  revisionId: 'rev_1',
  title: 'Memo',
  entityRef: 'ledger.manual_memo',
  rawJson: <String, Object?>{
    'schemaVersion': '2.0',
    'schemaId': 'ledger.manual_memo',
    'revisionId': 'rev_1',
    'title': 'Memo',
    'component': 'AfPage',
    'children': <Object?>[],
  },
);

void main() {
  testWidgets('AifinaApp wires HTTP orgPluginsSource, orgStudioSource, extensionCommands, and slotController into AfDualPersonaShell', (t) async {
    final http = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18080'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        final p = uri.path;
        if (p == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _adminShell(_orgA));
        }
        if (p == '/api/v1/plugins') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'canReadCatalog': true,
              'canEnableOrg': true,
              'complete': true,
              'nextCursor': null,
              'items': <Object?>[],
            },
          );
        }
        if (p == '/api/v1/studio/sandboxes') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'canReadStudio': true,
              'canEditSandbox': true,
              'canPublishProd': false,
              'canChooseSample': true,
              'complete': true,
              'nextCursor': null,
              'items': <Object?>[],
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'not_found', 'detail': 'not found'});
      },
    );
    final persona = HttpPersonaTransport(http);
    const cmd = ExtensionCommandEntry(
      moduleId: 'mod_m',
      moduleVersion: 3,
      extensionId: 'ext_mod_m_g3',
      commandId: 'cmd_m_report',
      label: 'Отчёт модуля М',
      routeKey: 'plugins',
      role: 'org_admin',
    );
    final slot = buildHttpExtensionSlotController(persona, activeModuleId: 'mod_m');

    await t.pumpWidget(
      AifinaApp(
        session: BootstrappedAifinaClient(
          orgId: _orgA,
          transport: http,
          initialSchema: _minimalSchema(),
          personaTransport: persona,
          writeMode: 'CLOUD',
        ),
        extensionCommands: const <ExtensionCommandEntry>[cmd],
        extensionSlotController: slot,
      ),
    );
    await t.pumpAndSettle();

    final shell = t.widget<AfDualPersonaShell>(find.byType(AfDualPersonaShell));
    expect(shell.orgPluginsSource, isA<HttpOrgAdminPluginsDataSource>());
    expect(shell.orgStudioSource, isA<HttpOrgAdminStudioDataSource>());
    expect(shell.extensionCommands, hasLength(1));
    expect(shell.extensionCommands.single.moduleId, 'mod_m');
    expect(shell.extensionSlotController, same(slot));
    expect(shell.linuxBwrapSandboxAvailable, isFalse);
  });

  test('HttpOrgAdminPluginsDataSource and HttpOrgAdminStudioDataSource enforce live contract and org isolation over loopback TCP', () async {
    final prevOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
    addTearDown(() => HttpOverrides.global = prevOverrides);

    var modMode = 'ACTIVE';
    var returnForeignOrg = false;
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(server.close);
    server.listen((req) async {
      final path = req.uri.path;
      req.response.headers.contentType = ContentType.json;
      if (path == '/api/v1/plugins') {
        expect(req.uri.queryParameters['scope'], 'org');
        req.response.statusCode = 200;
        req.response.write(jsonEncode(<String, Object?>{
          'orgId': returnForeignOrg ? _orgB : _orgA,
          'permissionsVersion': 'p7',
          'canReadCatalog': true,
          'canEnableOrg': true,
          'complete': true,
          'nextCursor': null,
          'items': <Object?>[
            <String, Object?>{
              'moduleId': 'mod_m',
              'version': 'v3',
              'generation': 3,
              'title': 'Модуль М',
              'origin': 'Каталог RegHub · vnd_1 · rel_1',
              'mode': modMode,
              'requiredAbilities': <String>['doc.primary.read', 'plugin.org.enable'],
              'compatible': true,
              'compatibilityNote': '',
              'unavailableReason': modMode == 'DISABLED' ? 'Модуль отключён или отозван' : '',
              'orgId': _orgA,
              'links': <Object?>[],
              'sourceConfirmed': true,
            },
          ],
        }));
      } else if (path == '/api/v1/plugins/mod_m') {
        req.response.statusCode = 200;
        req.response.write(jsonEncode(<String, Object?>{
          'orgId': _orgA,
          'permissionsVersion': 'p7',
          'module': <String, Object?>{
            'moduleId': 'mod_m',
            'version': 'v3',
            'generation': 4,
            'title': 'Модуль М',
            'origin': 'Каталог RegHub · vnd_1 · rel_1',
            'mode': modMode,
            'requiredAbilities': <String>['doc.primary.read', 'plugin.org.enable'],
            'compatible': true,
            'compatibilityNote': '',
            'unavailableReason': modMode == 'DISABLED' ? 'Модуль отключён или отозван' : '',
            'orgId': _orgA,
            'links': <Object?>[],
            'sourceConfirmed': true,
          },
        }));
      } else if (path == '/api/v1/studio/sandboxes') {
        req.response.statusCode = 200;
        req.response.write(jsonEncode(<String, Object?>{
          'orgId': _orgA,
          'permissionsVersion': 'p7',
          'canReadStudio': true,
          'canEditSandbox': true,
          'canPublishProd': false,
          'canChooseSample': true,
          'complete': true,
          'nextCursor': null,
          'items': <Object?>[
            <String, Object?>{
              'projectId': 'proj_p',
              'title': 'Проект П',
              'version': 'v4',
              'sandboxOrgId': _sbOrg,
              'isSandbox': true,
              'mode': 'ACTIVE',
              'published': false,
              'unavailableReason': '',
              'orgId': _orgA,
              'sourceConfirmed': true,
            },
          ],
        }));
      } else if (path == '/api/v1/studio/sandboxes/proj_p') {
        req.response.statusCode = 403;
        req.response.headers.contentType = ContentType('application', 'problem+json', charset: 'utf-8');
        req.response.write(jsonEncode(<String, Object?>{
          'code': 'aifina.auth.permission_denied',
          'detail': 'revoked',
          'status': 403,
        }));
      } else {
        req.response.statusCode = 404;
        req.response.write(jsonEncode(<String, Object?>{'code': 'not_found'}));
      }
      await req.response.close();
    });

    final http = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
    final persona = HttpPersonaTransport(http);
    final plugins = HttpOrgAdminPluginsDataSource(persona);
    final studio = HttpOrgAdminStudioDataSource(persona);

    final list = await plugins.listPlugins(orgId: _orgA);
    expect(list.items.single.moduleId, 'mod_m');
    expect(list.items.single.mode, OrgPluginMode.active);

    final commands = buildExtensionCommandsFromPlugins(
      api: persona,
      orgId: _orgA,
      catalog: list,
      role: 'org_admin',
      routeKey: 'plugins',
      commandId: 'review_module',
      extensionIdPrefix: 'ext_',
    );
    expect(commands, hasLength(1));
    expect(
      await commands.single.onInvoke!(
        const ExtensionCommandInvocation(
          moduleId: 'mod_m',
          moduleVersion: 3,
          extensionId: 'ext_mod_m_g3',
          commandId: 'review_module',
          epoch: 1,
        ),
      ),
      contains('Модуль М'),
    );

    // Revoke module -> live onInvoke re-checks backend and throws 403 without writing.
    modMode = 'DISABLED';
    await expectLater(
      commands.single.onInvoke!(
        const ExtensionCommandInvocation(
          moduleId: 'mod_m',
          moduleVersion: 3,
          extensionId: 'ext_mod_m_g3',
          commandId: 'review_module',
          epoch: 2,
        ),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Foreign org response rejected fail-closed.
    returnForeignOrg = true;
    await expectLater(
      plugins.listPlugins(orgId: _orgA),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Studio controller wipes _items on 403 openSandbox while keeping sample fallback right.
    final studioCtrl = OrgAdminStudioController();
    await studioCtrl.load(
      studio,
      orgId: _orgA,
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(studioCtrl.items, hasLength(1));
    await studioCtrl.openSandbox(
      studio,
      orgId: _orgA,
      permissionsVersion: 'p7',
      item: studioCtrl.items.single,
      onChanged: () {},
    );
    expect(studioCtrl.opened, isNull);
    expect(studioCtrl.items, isEmpty);
    expect(studioCtrl.status, OrgStudioStatus.forbidden);
    expect(studioCtrl.canChooseSample, isTrue);
  });

  test('Live loopback aifina-api E2E (Z232/Z233/Z245 over real SQLite3MC HTTP)', () async {
    final liveUrl = Platform.environment['AIFINA_LIVE_ADMIN_URL'];
    final phase = Platform.environment['AIFINA_LIVE_PHASE'] ?? 'active';
    final bearer = Platform.environment['AIFINA_BEARER_TOKEN'];
    if (liveUrl == null || bearer == null) return;

    final prevOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
    addTearDown(() => HttpOverrides.global = prevOverrides);

    final http = HttpWsTransport(baseUri: Uri.parse(liveUrl));
    final persona = HttpPersonaTransport(http);
    final plugins = HttpOrgAdminPluginsDataSource(persona);
    final studio = HttpOrgAdminStudioDataSource(persona);

    if (phase == 'active') {
      final plgList = await plugins.listPlugins(orgId: _orgA);
      expect(plgList.orgId, _orgA);
      expect(plgList.canReadCatalog, isTrue);
      expect(plgList.canEnableOrg, isTrue);
      expect(plgList.items.single.moduleId, 'mod_m');
      expect(plgList.items.single.mode, OrgPluginMode.active);

      final cmds = buildExtensionCommandsFromPlugins(
        api: persona,
        orgId: _orgA,
        catalog: plgList,
        role: 'org_admin',
        routeKey: 'plugins',
        commandId: 'review_module',
        extensionIdPrefix: 'ext_',
      );
      expect(cmds, hasLength(1));
      final invoked = await cmds.single.onInvoke!(
        const ExtensionCommandInvocation(
          moduleId: 'mod_m',
          moduleVersion: 3,
          extensionId: 'ext_mod_m_g3',
          commandId: 'review_module',
          epoch: 1,
        ),
      );
      expect(invoked, contains('Модуль М'));

      final sbList = await studio.listSandboxes(orgId: _orgA);
      expect(sbList.canReadStudio, isTrue);
      expect(sbList.items, hasLength(2));
      final sbOpen = await studio.openSandbox(
        orgId: _orgA,
        projectId: 'proj_p',
        version: 'v4',
        sandboxOrgId: _sbOrg,
      );
      expect(sbOpen.sandbox.isSandbox, isTrue);
      expect(sbOpen.sandbox.sandboxOrgId, _sbOrg);
      expect(sbOpen.sandbox.sandboxOrgId, isNot(_orgA));

      // Production target refused with 403 and controller wipes _items.
      final studioCtrl = OrgAdminStudioController();
      await studioCtrl.load(
        studio,
        orgId: _orgA,
        permissionsVersion: sbList.permissionsVersion,
        onChanged: () {},
      );
      expect(studioCtrl.items, hasLength(2));
      await expectLater(
        studio.openSandbox(
          orgId: _orgA,
          projectId: 'prod_only',
          version: 'v1',
          sandboxOrgId: '',
        ),
        throwsA(
          isA<ProblemDetails>()
              .having((p) => p.status, 'status', 403)
              .having((p) => p.code, 'code', 'aifina.studio.production_target_refused'),
        ),
      );

      // Versioned aifina.search/v1 endpoint returns scoped org_admin command target on live aifina-api.
      final searchResp = await persona.searchPaletteV1(
        query: 'roles',
        kinds: const <String>['command'],
      );
      expect(searchResp['schemaVersion'], 'aifina.search/v1');
      final searchItems = (searchResp['items'] as List<Object?>).cast<Map<Object?, Object?>>();
      expect(searchItems, isNotEmpty);
      expect(searchItems.first['screenId'], 'aifina.org_admin.roles');
    } else if (phase == 'revoked') {
      final rev = await plugins.reviewModule(orgId: _orgA, moduleId: 'mod_m', generation: 3);
      expect(rev.module.mode, OrgPluginMode.disabled);
      expect(rev.module.unavailableReason, isNotEmpty);
      expect(rev.module.canReview, isFalse);
      final cmds = buildExtensionCommandsFromPlugins(
        api: persona,
        orgId: _orgA,
        catalog: OrgPluginListResponse(
          orgId: _orgA,
          canReadCatalog: true,
          canEnableOrg: true,
          complete: true,
          items: <OrgPluginItem>[rev.module],
        ),
        role: 'org_admin',
        routeKey: 'plugins',
        commandId: 'review_module',
        extensionIdPrefix: 'ext_',
      );
      expect(cmds.single.enabled, isFalse);
      await expectLater(
        cmds.single.onInvoke!(
          const ExtensionCommandInvocation(
            moduleId: 'mod_m',
            moduleVersion: 3,
            extensionId: 'ext_mod_m_g4',
            commandId: 'review_module',
            epoch: 2,
          ),
        ),
        throwsA(
          isA<ProblemDetails>()
              .having((p) => p.status, 'status', 403)
              .having((p) => p.code, 'code', 'aifina.reghub.module_revoked'),
        ),
      );
    } else if (phase == 'org_b') {
      final plgB = await plugins.listPlugins(orgId: _orgB);
      expect(plgB.items, isEmpty);
    } else if (phase == 'expired') {
      await expectLater(
        plugins.listPlugins(orgId: _orgA),
        throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
      );
      await expectLater(
        studio.listSandboxes(orgId: _orgA),
        throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
      );
    }
  });
}
