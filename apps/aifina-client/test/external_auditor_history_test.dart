import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/external_auditor_history_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _tMs = 1798383600000;

PersonaJson _auditorShell(
  String orgId, {
  String permissionsVersion = 'p7',
  int serverTimeSecs = 1798380000,
  int validToSecs = 1798383600,
}) {
  const aud = <String, Object?>{
    'role': 'external_auditor',
    'screenKey': 'external_auditor',
    'title': 'External Auditor',
    'navSections': <String>['trial_balance', 'primary_docs', 'tax_registers', 'audit_trail'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Альфа»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'serverTimeSecs': serverTimeSecs,
    'validToSecs': validToSecs,
    'active': aud,
    'destinations': <PersonaJson>[aud],
    'help': <String>['Помощь по истории изменений.'],
  };
}

PersonaJson _auditorPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'ООО «Альфа»',
  'role': 'external_auditor',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'external_auditor',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'external_auditor',
        'title': 'External Auditor',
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

final class _FakeAuditorHistorySource implements ExternalAuditorHistoryDataSource {
  _FakeAuditorHistorySource({required this.onLoad});

  final Future<AuditorHistoryResponse> Function(String orgId, String filter, String? cursor) onLoad;
  int loadCalls = 0;
  int stornoCalls = 0;

  @override
  Future<AuditorHistoryResponse> loadHistory({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 20,
  }) {
    loadCalls++;
    return onLoad(orgId, filter, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('computeMinorDelta exact integer math, unconfigured source, and HTTP /audit contract', () async {
    expect(computeMinorDelta('34050', '33550'), '-500');
    expect(computeMinorDelta('100.5', '200'), isNull);

    final ctrl = ExternalAuditorHistoryController();
    ctrl.markUnconfigured();
    expect(ctrl.status, AuditorHistoryStatus.unconfigured);
    expect(ctrl.canReadHistory, isFalse);

    final foreignApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      expect(uri.path, '/api/v1/audit');
      return (statusCode: 200, body: <String, Object?>{'orgId': _orgB});
    });
    await expectLater(
      HttpExternalAuditorHistoryDataSource(foreignApi).loadHistory(orgId: _orgA),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
  });

  testWidgets(
    'Z230: compares v1 (34050) vs v2 (33550) showing -500 delta, strips personal field on both sides, hides diff/participant/export at T even on p7, wipes on p8/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var nowMs = _tMs - 5000;
      var mode = 'empty_readonly';
      final delayedLastPage = Completer<AuditorHistoryResponse>();
      final lateOrgAResp = Completer<AuditorHistoryResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var activeOrg = _orgA;

      const ev12 = AuditorHistoryEvent(
        eventId: 'ev_184_v1_v2',
        objectId: 'doc_184',
        orgId: _orgA,
        sliceLabel: 'УПД №184 (замена 34050 → 33550)',
        fromVersion: 'v1',
        toVersion: 'v2',
        participantLabel: 'Бухгалтер И.',
        fromMinor: '34050',
        toMinor: '33550',
        currency: 'RUB',
        fromFields: <String, String>{
          'docNumber': '184',
          'personal': 'СЕКРЕТ_СТАРОЕ_ЛИЧНОЕ',
          'личное': 'СЕКРЕТ_V1_ЛИЧНОЕ',
        },
        toFields: <String, String>{
          'docNumber': '184',
          'personal': 'СЕКРЕТ_НОВОЕ_ЛИЧНОЕ',
          'личное': 'СЕКРЕТ_V2_ЛИЧНОЕ',
        },
        canExport: true,
      );

      final source = _FakeAuditorHistorySource(
        onLoad: (orgId, filter, cursor) async {
          if (mode == 'empty_readonly') {
            return AuditorHistoryResponse(
              orgId: orgId,
              permissionsVersion: 'p7',
              expiresAtUtcMs: _tMs,
              canReadHistory: false,
              canReadBothVersions: false,
              complete: true,
              events: const <AuditorHistoryEvent>[],
            );
          }
          if (mode == 'empty_allowed') {
            return AuditorHistoryResponse(
              orgId: orgId,
              permissionsVersion: 'p7',
              expiresAtUtcMs: _tMs,
              canReadHistory: true,
              canReadBothVersions: true,
              complete: true,
              events: const <AuditorHistoryEvent>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return AuditorHistoryResponse(
              orgId: orgId,
              permissionsVersion: 'p7',
              expiresAtUtcMs: _tMs,
              canReadHistory: true,
              canReadBothVersions: true,
              complete: false,
              nextCursor: 'page_2',
              events: const <AuditorHistoryEvent>[ev12],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_org_a') {
            return lateOrgAResp.future;
          }
          return const AuditorHistoryResponse(
            orgId: _orgB,
            permissionsVersion: 'p7',
            expiresAtUtcMs: _tMs,
            canReadHistory: true,
            canReadBothVersions: true,
            complete: true,
            events: <AuditorHistoryEvent>[],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (
            statusCode: 200,
            body: _auditorShell(activeOrg, serverTimeSecs: nowMs ~/ 1000),
          );
        }
        return (statusCode: 200, body: _auditorPage(activeOrg));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          auditorHistorySource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. From trial_balance -> menu -> audit_trail (empty readonly -> forbidden).
      await t.tap(find.byKey(const ValueKey('shell_nav_audit_trail')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_history_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_history_error')), findsOneWidget);

      // 2. Empty allowed enables "Уточнить фильтр".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('auditor_history_reload_btn')));
      await t.pumpAndSettle();
      final filterBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('auditor_history_refine_btn')),
      );
      expect(filterBtn.onPressed, isNotNull);

      // 3. Load & compare v1 -> v2: -500 delta, personal field & old value absent on BOTH sides.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('auditor_history_refine_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('auditor_hist_compare_ev_184_v1_v2')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_hist_diff_ev_184_v1_v2')), findsOneWidget);
      expect(find.textContaining('разница -500 коп.'), findsOneWidget);
      expect(find.textContaining('СЕКРЕТ_СТАРОЕ_ЛИЧНОЕ'), findsNothing);
      expect(find.textContaining('СЕКРЕТ_НОВОЕ_ЛИЧНОЕ'), findsNothing);
      expect(find.textContaining('СЕКРЕТ_V1_ЛИЧНОЕ'), findsNothing);
      expect(find.textContaining('СЕКРЕТ_V2_ЛИЧНОЕ'), findsNothing);
      expect(source.stornoCalls, 0);

      // Resize 1365 / 1366 / 1367 preserves comparison before T.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('auditor_hist_diff_ev_184_v1_v2')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('auditor_hist_diff_ev_184_v1_v2')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('auditor_hist_diff_ev_184_v1_v2')), findsOneWidget);

      // Delayed last page -> 503 failure keeps safe help path.
      await t.tap(find.byKey(const ValueKey('auditor_history_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_history_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник истории недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_history_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_history_help_btn')), findsOneWidget);

      // 4. Advance clock to T (still p7!) -> diff, participant, and export ALL closed!
      nowMs = _tMs;
      await t.tap(find.byKey(const ValueKey('auditor_history_reload_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_hist_diff_ev_184_v1_v2')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_hist_diff_participant')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_hist_export_btn')), findsNothing);
      expect(find.textContaining('Бухгалтер И.'), findsNothing);
      expect(source.stornoCalls, 0);

      // 5. Switch org A -> B mid-flight drops late org A payload.
      nowMs = _tMs - 5000;
      mode = 'hold_org_a';
      await t.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('org_b_hist_shell'),
          api: api,
          orgId: _orgB,
          auditorHistorySource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      activeOrg = _orgB;
      await t.pumpAndSettle();
      lateOrgAResp.complete(
        const AuditorHistoryResponse(
          orgId: _orgA,
          permissionsVersion: 'p7',
          expiresAtUtcMs: _tMs,
          canReadHistory: true,
          canReadBothVersions: true,
          complete: true,
          events: <AuditorHistoryEvent>[ev12],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('Бухгалтер И.'), findsNothing);

      // 6. Collapse + p8 wipes closed state immediately on wake frame.
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_history_view')), findsNothing);
      holdResume = false;
      resumeGate.complete((
        statusCode: 200,
        body: _auditorShell(_orgB, permissionsVersion: 'p8', serverTimeSecs: nowMs ~/ 1000),
      ));
      await t.pumpAndSettle();

      // Confirm local bridge persona.rs does not advertise external_auditor.
      final bridgeSrc = File('../../crates/aifina-client-bridge/src/core/persona.rs').readAsStringSync();
      expect(bridgeSrc.contains('destination("external_auditor")'), isFalse);

      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyDownEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.sendKeyUpEvent(LogicalKeyboardKey.escape, physicalKey: PhysicalKeyboardKey.escape);
      await t.pumpAndSettle();
    },
  );
}
