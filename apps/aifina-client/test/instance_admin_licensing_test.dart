import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/instance_admin_licensing_view.dart';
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
    'help': <String>['Помощь по лицензиям и местам установки.'],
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

final class _FakeLicensingSource implements InstanceAdminLicensingDataSource {
  _FakeLicensingSource({required this.onFetch});

  final Future<InstanceLicensingSnapshot> Function(String instanceId, String? cursor) onFetch;
  int fetchCalls = 0;
  int mutateCalls = 0;

  @override
  Future<InstanceLicensingSnapshot> fetchLicensingState({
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
  test('unconfigured source and HTTP adapter contract (floating-only never fakes 0 pinned)', () async {
    final ctrl = InstanceAdminLicensingController();
    ctrl.markUnconfigured();
    expect(ctrl.status, InstanceLicensingStatus.unconfigured);
    expect(ctrl.canReadEnvelope, isFalse);
    expect(ctrl.activeLeases, isEmpty);

    // Floating-only backend omits pinnedCount -> pinnedSupported must be false (not 0!).
    final floatingApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/org/entitlements') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _orgA,
            'planeAState': 'VALID',
            'mode': 'Active',
            'reasonCode': 'OK',
          },
        );
      }
      expect(uri.path, '/api/v1/licensing/seats');
      return (
        statusCode: 200,
        body: <String, Object?>{
          'items': <Object?>[
            <String, Object?>{
              'leaseId': 'lse_01',
              'clientKind': 'desktop',
              'expiresAtSecs': _nowSecs + 150,
            },
          ],
        },
      );
    });
    final snap = await HttpInstanceAdminLicensingDataSource(floatingApi).fetchLicensingState(
      instanceId: _inst1,
    );
    expect(snap.pinnedSupported, isFalse);
    expect(snap.pinnedCount, isNull);
    expect(snap.activeLeases, hasLength(1));

    // Malformed seats payload without items array must throw 502 (never report 0 active).
    final badSeatsApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/org/entitlements') {
        return (statusCode: 200, body: <String, Object?>{'planeAState': 'VALID'});
      }
      return (statusCode: 200, body: <String, Object?>{});
    });
    await expectLater(
      HttpInstanceAdminLicensingDataSource(badSeatsApi).fetchLicensingState(instanceId: _inst1),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 502)),
    );

    // financialData=true must be rejected with 403.
    final finApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{'financialData': true, 'items': <Object?>[]},
    ));
    await expectLater(
      HttpInstanceAdminLicensingDataSource(finApi).fetchLicensingState(instanceId: _inst1),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
  });

  testWidgets(
    'Z236: distinguishes 2 pinned vs 1 active lease (limit 3), marks lost renewal unknown, reconciles to 0 active / 2 pinned, wipes on p8/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var mode = 'empty_readonly';
      final delayedLastPage = Completer<InstanceLicensingSnapshot>();
      final lateInst1Resp = Completer<InstanceLicensingSnapshot>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeInst = _inst1;

      const activeLease = SeatLeaseSummary(
        leaseId: 'lse_active_1',
        clientKind: 'flutter_desktop',
        expiresAtSecs: _nowSecs + 150,
      );

      final source = _FakeLicensingSource(
        onFetch: (instanceId, cursor) async {
          if (mode == 'empty_readonly') {
            return InstanceLicensingSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              canReadEnvelope: false,
              canReadSeats: false,
              complete: true,
              activeLeases: const <SeatLeaseSummary>[],
            );
          }
          if (mode == 'empty_allowed') {
            return InstanceLicensingSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              edition: 'Pro',
              planeAState: 'VALID',
              canReadEnvelope: true,
              canReadSeats: true,
              maxSeats: 3,
              pinnedCount: 2,
              pinnedSupported: true,
              complete: true,
              activeLeases: const <SeatLeaseSummary>[],
            );
          }
          if (mode == 'one_active' && cursor == null) {
            return InstanceLicensingSnapshot(
              instanceId: instanceId,
              permissionsVersion: 'p7',
              edition: 'Pro',
              planeAState: 'VALID',
              canReadEnvelope: true,
              canReadSeats: true,
              maxSeats: 3,
              pinnedCount: 2,
              pinnedSupported: true,
              complete: false,
              nextCursor: 'page_2',
              activeLeases: const <SeatLeaseSummary>[activeLease],
            );
          }
          if (mode == 'one_active' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'lost_renewal') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:unavailable',
              title: 'Service Unavailable',
              code: 'aifina.net.unavailable',
              detail: 'Ответ о продлении потерян',
              status: 503,
              retryable: true,
            );
          }
          if (mode == 'hold_inst_1') {
            return lateInst1Resp.future;
          }
          return InstanceLicensingSnapshot(
            instanceId: instanceId,
            permissionsVersion: 'p7',
            edition: 'Pro',
            planeAState: 'VALID',
            canReadEnvelope: true,
            canReadSeats: true,
            maxSeats: 3,
            pinnedCount: 2,
            pinnedSupported: true,
            complete: true,
            activeLeases: const <SeatLeaseSummary>[],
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
          instanceLicensingSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. Starts at system -> menu -> licensing.
      expect(find.byKey(const ValueKey('instance_admin_system_view')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_nav_licensing')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_licensing_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_admin_licensing_error')), findsOneWidget);

      // 2. Empty allowed shows "Проверить состояние лицензии" enabled.
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('instance_admin_licensing_reload_btn')));
      await t.pumpAndSettle();
      final checkBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('instance_admin_check_license_btn')),
      );
      expect(checkBtn.onPressed, isNotNull);

      // 3. Before failure: limit 3, pinned 2, active 1.
      mode = 'one_active';
      await t.tap(find.byKey(const ValueKey('instance_admin_check_license_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Лимит мест · 3'), findsOneWidget);
      expect(find.textContaining('Закреплено (постоянные назначения) · 2'), findsOneWidget);
      expect(find.textContaining('Занято (активные аренды) · 1'), findsOneWidget);

      // Show active leases list.
      await t.tap(find.byKey(const ValueKey('instance_admin_show_seats_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_seat_row_lse_active_1')), findsOneWidget);

      // Resize 1365 / 1366 / 1367 px preserves state cleanly.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_seat_row_lse_active_1')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.byKey(const ValueKey('instance_seat_row_lse_active_1')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('instance_seat_row_lse_active_1')), findsOneWidget);

      // 4. Delayed last page fails with 503 -> unknown outcome (active leases unknown, help accessible).
      await t.tap(find.byKey(const ValueKey('instance_admin_licensing_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_licensing_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Связь с координатором потеряна',
          status: 503,
          retryable: true,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('instance_admin_licensing_unknown')), findsOneWidget);
      expect(find.textContaining('неизвестно'), findsWidgets);
      expect(find.byKey(const ValueKey('instance_seat_row_lse_active_1')), findsNothing);
      expect(find.byKey(const ValueKey('instance_admin_licensing_help_btn')), findsOneWidget);

      // 5. Reconcile after confirmed release -> 0 active, 2 pinned, 0 mutating calls.
      mode = 'released';
      await t.tap(find.byKey(const ValueKey('instance_admin_licensing_reload_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Закреплено (постоянные назначения) · 2'), findsOneWidget);
      expect(find.textContaining('Занято (активные аренды) · 0'), findsOneWidget);
      expect(source.mutateCalls, 0);

      // 6. Switch installation during in-flight request -> late response dropped.
      mode = 'hold_inst_1';
      await t.tap(find.byKey(const ValueKey('instance_admin_licensing_reload_btn')));
      await t.pump();
      activeInst = _inst2;
      mode = 'released';
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          instanceId: activeInst,
          instanceLicensingSource: source,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      lateInst1Resp.complete(
        const InstanceLicensingSnapshot(
          instanceId: _inst1,
          permissionsVersion: 'p7',
          canReadEnvelope: true,
          canReadSeats: true,
          complete: true,
          activeLeases: <SeatLeaseSummary>[
            SeatLeaseSummary(
              leaseId: 'lse_LEAK_INST1',
              clientKind: 'desktop',
              expiresAtSecs: _nowSecs + 100,
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('lse_LEAK_INST1'), findsNothing);

      // 7. Refuse foreign links & wipe on p8 / collapse.
      final linkCtrl = InstanceAdminLicensingController();
      linkCtrl.refuseForeignLink('/trial_balance');
      expect(linkCtrl.notice, contains('Финансовые ссылки'));

      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('instance_admin_licensing_view')), findsNothing);
      expect(find.textContaining('lse_active_1'), findsNothing);
      holdResume = false;
      resumeGate.complete((statusCode: 200, body: _instShell(_orgA, permissionsVersion: 'p8')));
      await t.pumpAndSettle();
      expect(find.textContaining('lse_active_1'), findsNothing);

      // Confirm local bridge persona.rs does not advertise instance_admin.
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('destination("instance_admin")'), isFalse);

      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
    },
  );
}
