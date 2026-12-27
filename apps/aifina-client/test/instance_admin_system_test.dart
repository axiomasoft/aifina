import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/instance_admin_system_view.dart';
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
    'help': <String>['Помощь по восстановлению узла.'],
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

final class _FakeSystemSource implements InstanceAdminSystemDataSource {
  _FakeSystemSource({required this.onFetch});

  final Future<InstanceSystemSnapshot> Function(String instanceId, String? cursor) onFetch;
  int fetchCalls = 0;
  int restoreCalls = 0;

  @override
  Future<InstanceSystemSnapshot> fetchStatus({
    required String instanceId,
    String? cursor,
    int limit = 20,
  }) {
    fetchCalls++;
    return onFetch(instanceId, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('unconfigured source and HTTP /healthz+/readyz adapter contract checks', () async {
    final ctrl = InstanceAdminSystemController();
    ctrl.markUnconfigured();
    expect(ctrl.status, InstanceSystemStatus.unconfigured);
    expect(ctrl.canReadNodeStatus, isFalse);

    // Live probes return minimal fields -> missing version/lag/backup remain empty (not fabricated!).
    final probeApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/healthz') {
        return (statusCode: 200, body: <String, Object?>{'status': 'ok', 'service': 'aifina-server'});
      }
      expect(uri.path, '/readyz');
      return (
        statusCode: 200,
        body: <String, Object?>{'ready': true, 'enableMigrations': false, 'wasmReady': true},
      );
    });
    final snap = await HttpInstanceAdminSystemDataSource(
      probeApi,
      clock: () => DateTime.utc(2026, 12, 27, 9, 0),
    ).fetchStatus(instanceId: _inst1);
    expect(snap.nodeVersion, isEmpty);
    expect(snap.lagSecs, isNull);
    expect(snap.lastBackupUtc, isEmpty);
    expect(snap.services, hasLength(3));
    expect(snap.backupContentIncluded, isFalse);

    // Rejects backupContent or financialData leakage.
    final leakApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{'backupContent': 'SECRET', 'financialData': true},
    ));
    await expectLater(
      HttpInstanceAdminSystemDataSource(leakApi).fetchStatus(instanceId: _inst1),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
  });

  testWidgets(
    'Z238: shows v5, 40s lag, 08:00 UTC backup date & checked time; marks connection loss unknown with dated backup only; no backup contents/sums/restore; wipes on p8/pause; checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<InstanceSystemSnapshot>();
      final lateInst1Resp = Completer<InstanceSystemSnapshot>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeInst = _inst1;

      final source = _FakeSystemSource(
        onFetch: (instanceId, cursor) async {
          if (mode == 'empty_readonly') {
            return InstanceSystemSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              canReadNodeStatus: false,
              complete: true,
              services: const <NodeServiceStatusItem>[],
            );
          }
          if (mode == 'empty_allowed') {
            return InstanceSystemSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              canReadNodeStatus: true,
              complete: true,
              services: const <NodeServiceStatusItem>[],
            );
          }
          if (mode == 'ok_v5' && cursor == null) {
            return InstanceSystemSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              canReadNodeStatus: true,
              nodeVersion: 'v5',
              lagSecs: 40,
              lastBackupUtc: '2026-12-27 08:00 UTC',
              checkedAtUtc: '2026-12-27 09:15 UTC',
              complete: false,
              nextCursor: 'page_2',
              services: const <NodeServiceStatusItem>[
                NodeServiceStatusItem(serviceId: 'api', label: 'Служба API', state: 'ok'),
              ],
            );
          }
          if (mode == 'ok_v5' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_inst_1') {
            return lateInst1Resp.future;
          }
          return InstanceSystemSnapshot(
            instanceId: instanceId,
            permissionsVersion: 'p7',
            canReadNodeStatus: true,
            nodeVersion: 'v5',
            lagSecs: 10,
            lastBackupUtc: '2026-12-27 09:00 UTC',
            checkedAtUtc: '2026-12-27 09:20 UTC',
            complete: true,
            services: const <NodeServiceStatusItem>[
              NodeServiceStatusItem(serviceId: 'api', label: 'Служба API', state: 'ok'),
            ],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (statusCode: 200, body: _instShell(_orgA));
        }
        return (statusCode: 200, body: _instPage(_orgA));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          instanceId: _inst1,
          instanceSystemSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. Starts at system; empty readonly returns forbidden error.
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_system_error')), findsOneWidget);

      // 2. Empty allowed enables "Уточнить подключение узла".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('instance_admin_system_reload_btn')));
      await t.pumpAndSettle();
      final connBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('instance_admin_check_connection_btn')),
      );
      expect(connBtn.onPressed, isNotNull);

      // 3. Load v5, 40s lag, 08:00 UTC backup date & checked time.
      mode = 'ok_v5';
      await t.tap(find.byKey(const ValueKey('instance_admin_check_connection_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Версия узла · v5'), findsOneWidget);
      expect(find.textContaining('Задержка · 40 с'), findsOneWidget);
      expect(find.textContaining('2026-12-27 08:00 UTC'), findsOneWidget);
      expect(find.textContaining('2026-12-27 09:15 UTC'), findsOneWidget);
      expect(find.textContaining('Восстановить копию'), findsNothing);

      // Expand details & verify 1365 / 1366 / 1367 px.
      await t.tap(find.byKey(const ValueKey('instance_admin_show_status_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_system_details')), findsOneWidget);
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_system_details')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_system_details')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('instance_admin_system_details')), findsOneWidget);

      // 4. Delayed last page fails with 503 -> unknown state, previous backup kept as date label ONLY.
      await t.tap(find.byKey(const ValueKey('instance_admin_system_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_system_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Связь с узлом потеряна',
          status: 503,
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_system_unknown')), findsOneWidget);
      expect(find.textContaining('Состояние связи · неизвестно'), findsOneWidget);
      expect(find.textContaining('Прежняя копия (помечена датой) · 2026-12-27 08:00 UTC'), findsOneWidget);
      expect(find.textContaining('Версия узла · v5'), findsNothing);
      expect(find.byKey(const ValueKey('instance_admin_system_help_btn')), findsOneWidget);
      expect(source.restoreCalls, 0);

      // Open recovery help and return.
      await t.tap(find.byKey(const ValueKey('instance_admin_system_help_btn')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);

      // 5. Switch installation during in-flight request -> late response dropped.
      mode = 'hold_inst_1';
      await t.tap(find.byKey(const ValueKey('instance_admin_system_reload_btn')));
      await t.pump();
      activeInst = _inst2;
      mode = 'ok_v5_recovered';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          instanceId: activeInst,
          instanceSystemSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateInst1Resp.complete(
        const InstanceSystemSnapshot(
          instanceId: _inst1,
          permissionsVersion: 'p7',
          canReadNodeStatus: true,
          nodeVersion: 'vLEAK',
          complete: true,
          services: <NodeServiceStatusItem>[
            NodeServiceStatusItem(serviceId: 'leak', label: 'УТЕЧКА_УЗЛА_1', state: 'ok'),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_УЗЛА_1'), findsNothing);
      expect(find.textContaining('vLEAK'), findsNothing);

      // 6. Collapse + p8 wipes closed text immediately on wake frame.
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsNothing);
      expect(find.textContaining('2026-12-27 09:00 UTC'), findsNothing);
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _instShell(_orgA, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      expect(find.textContaining('2026-12-27 09:00 UTC'), findsNothing);

      // Confirm local bridge persona.rs does not advertise instance_admin.
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('destination("instance_admin")'), isFalse);
    },
  );
}
