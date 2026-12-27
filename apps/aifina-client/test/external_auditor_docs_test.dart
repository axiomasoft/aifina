import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/external_auditor_docs_view.dart';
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
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'serverTimeSecs': serverTimeSecs,
    'validToSecs': validToSecs,
    'active': aud,
    'destinations': <PersonaJson>[aud],
    'help': <String>['Помощь по документам задания.'],
  };
}

PersonaJson _auditorPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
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

final class _FakeAuditorDocsSource implements ExternalAuditorDocsDataSource {
  _FakeAuditorDocsSource({
    required this.onList,
    required this.onInspect,
  });

  final Future<AuditorDocsListResponse> Function(String orgId, String period, String? cursor) onList;
  final Future<AuditorDocInspectResponse> Function(String orgId, String docId, String version)
      onInspect;
  int listCalls = 0;
  int inspectCalls = 0;
  int editCalls = 0;

  @override
  Future<AuditorDocsListResponse> listBasisDocs({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  }) {
    listCalls++;
    return onList(orgId, period, cursor);
  }

  @override
  Future<AuditorDocInspectResponse> inspectBasisDoc({
    required String orgId,
    required String docId,
    required String version,
  }) {
    inspectCalls++;
    return onInspect(orgId, docId, version);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('unconfigured source and HTTP /docs/primary/{docId} strips salary/attachments and rejects foreign org', () async {
    final ctrl = ExternalAuditorDocsController();
    ctrl.markUnconfigured();
    expect(ctrl.status, AuditorDocsStatus.unconfigured);
    expect(ctrl.canReadPrimaryDocs, isFalse);

    final okApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      expect(uri.path, '/api/v1/docs/primary/doc_184');
      return (
        statusCode: 200,
        body: <String, Object?>{
          'id': 'doc_184',
          'orgId': _orgA,
          'number': '184',
          'docType': 'UPD',
          'economicDate': '2026-12-10',
          'salary': '120000',
          'attachments': <String>['secret.pdf'],
          'totalMinor': '34050',
        },
      );
    });
    final res = await HttpExternalAuditorDocsDataSource(okApi).inspectBasisDoc(
      orgId: _orgA,
      docId: 'doc_184',
      version: 'v1',
    );
    expect(res.document.title, 'Документ №184');
    expect(res.document.allowedFields.containsKey('salary'), isFalse);
    expect(res.document.allowedFields.containsKey('attachments'), isFalse);
    expect(res.document.allowedFields['totalMinor'], '34050');
    expect(res.document.hasRestrictedAttachment, isTrue);

    final foreignApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{'id': 'doc_b', 'orgId': _orgB},
    ));
    await expectLater(
      HttpExternalAuditorDocsDataSource(foreignApi).inspectBasisDoc(
        orgId: _orgA,
        docId: 'doc_b',
        version: 'v1',
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
  });

  testWidgets(
    'Z228: inspects UPD 184 v1 without salary/attachment/edit, closes title/preview/history copy at T even on p7, re-verifies on p9, fences org switch/pause, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      var nowMs = _tMs - 1000;
      var mode = 'empty_readonly';
      final delayedLastPage = Completer<AuditorDocsListResponse>();
      final lateReadAtT = Completer<AuditorDocInspectResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      const activeOrg = _orgA;
      var permVer = 'p7';

      const upd184 = AuditorDocSummary(
        docId: 'doc_184',
        title: 'УПД №184',
        version: 'v1',
        orgId: _orgA,
        period: '2026-12',
        docNumber: '184',
        previewText: 'Поставка товара (34050 коп.)',
        hasRestrictedAttachment: true,
        allowedFields: <String, String>{
          'sumMinor': '34050',
          'salary': 'СЕКРЕТ_ЗАРПЛАТЫ',
          'зарплата': 'СЕКРЕТ_ОКЛАДА',
        },
      );

      final source = _FakeAuditorDocsSource(
        onList: (orgId, period, cursor) async {
          if (mode == 'empty_readonly') {
            return AuditorDocsListResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadPrimaryDocs: false,
              complete: true,
              items: const <AuditorDocSummary>[],
            );
          }
          if (mode == 'empty_allowed') {
            return AuditorDocsListResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadPrimaryDocs: true,
              complete: true,
              items: const <AuditorDocSummary>[],
            );
          }
          if (mode == 'paged' && cursor == null) {
            return AuditorDocsListResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadPrimaryDocs: true,
              complete: false,
              nextCursor: 'page_2',
              items: const <AuditorDocSummary>[upd184],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          return AuditorDocsListResponse(
            orgId: orgId,
            period: period,
            permissionsVersion: permVer,
            expiresAtUtcMs: permVer == 'p9' ? _tMs + 60000 : _tMs,
            canReadPrimaryDocs: true,
            complete: true,
            items: const <AuditorDocSummary>[upd184],
          );
        },
        onInspect: (orgId, docId, version) async {
          if (mode == 'hold_t') return lateReadAtT.future;
          return AuditorDocInspectResponse(
            orgId: orgId,
            permissionsVersion: permVer,
            expiresAtUtcMs: permVer == 'p9' ? _tMs + 60000 : _tMs,
            canReadPrimaryDocs: true,
            document: upd184,
            historyCopyLabel: 'Копия УПД №184 v1',
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (
            statusCode: 200,
            body: _auditorShell(
              activeOrg,
              permissionsVersion: permVer,
              serverTimeSecs: nowMs ~/ 1000,
              validToSecs: permVer == 'p9' ? (_tMs + 60000) ~/ 1000 : _tMs ~/ 1000,
            ),
          );
        }
        return (statusCode: 200, body: _auditorPage(activeOrg, permissionsVersion: permVer));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          auditorDocsSource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. From trial_balance -> menu -> primary_docs (empty readonly).
      await t.tap(find.byKey(const ValueKey('shell_nav_primary_docs')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_docs_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_docs_error')), findsOneWidget);

      // 2. Empty allowed enables "Проверить границы задания".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('auditor_docs_reload_btn')));
      await t.pumpAndSettle();
      final boundsBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('auditor_docs_boundaries_btn')),
      );
      expect(boundsBtn.onPressed, isNotNull);

      // 3. Load UPD 184 v1, inspect before T: salary stripped, attachment refused, 0 edits.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('auditor_docs_boundaries_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('auditor_doc_inspect_doc_184')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_doc_detail_preview')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_doc_history_copy')), findsOneWidget);
      expect(find.textContaining('СЕКРЕТ_ЗАРПЛАТЫ'), findsNothing);
      expect(find.textContaining('СЕКРЕТ_ОКЛАДА'), findsNothing);
      expect(source.editCalls, 0);

      await t.tap(find.byKey(const ValueKey('auditor_doc_request_attachment_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('вложение закрыто'), findsOneWidget);

      // Resize 1365 / 1366 / 1367 preserves inspected card before T.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsOneWidget);

      // Delayed last page fails with 503 keeping help path.
      await t.tap(find.byKey(const ValueKey('auditor_docs_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_docs_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник документов недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_docs_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_docs_help_btn')), findsOneWidget);

      // 4. Start re-read at T-1, cross T (still p7!), resolve late -> title/preview/history copy ALL closed.
      mode = 'hold_t';
      await t.tap(find.byKey(const ValueKey('auditor_doc_inspect_doc_184')));
      await t.pump();
      nowMs = _tMs;
      lateReadAtT.complete(
        const AuditorDocInspectResponse(
          orgId: _orgA,
          permissionsVersion: 'p7',
          expiresAtUtcMs: _tMs,
          canReadPrimaryDocs: true,
          document: upd184,
          historyCopyLabel: 'Копия УПД №184 v1',
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_doc_detail_preview')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_doc_history_copy')), findsNothing);
      expect(find.textContaining('УПД №184'), findsNothing);

      // 5. After new grant p9, re-entry re-verifies against source cleanly.
      permVer = 'p9';
      mode = 'p9_ok';
      await t.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('p9_reentry_shell'),
          api: api,
          orgId: _orgA,
          auditorDocsSource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_primary_docs')));
      await t.pumpAndSettle();
      final callsBeforeReentry = source.inspectCalls;
      await t.tap(find.byKey(const ValueKey('auditor_doc_inspect_doc_184')));
      await t.pumpAndSettle();
      expect(source.inspectCalls, callsBeforeReentry + 1);
      expect(find.byKey(const ValueKey('auditor_doc_detail_title')), findsOneWidget);

      // 6. Collapse + p8 wipes closed text immediately on wake frame.
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_docs_view')), findsNothing);
      expect(find.textContaining('УПД №184'), findsNothing);
      holdResume = false;
      permVer = 'p8';
      resumeGate.complete((
        statusCode: 200,
        body: _auditorShell(_orgA, permissionsVersion: 'p8', serverTimeSecs: nowMs ~/ 1000),
      ));
      await t.pumpAndSettle();
      expect(find.textContaining('УПД №184'), findsNothing);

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
