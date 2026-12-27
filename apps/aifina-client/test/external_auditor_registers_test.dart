import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/external_auditor_registers_view.dart';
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
    'help': <String>['Помощь по налоговым регистрам.'],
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

final class _FakeAuditorRegistersSource implements ExternalAuditorRegistersDataSource {
  _FakeAuditorRegistersSource({required this.onLoad});

  final Future<AuditorTaxRegistersResponse> Function(String orgId, String period, String? cursor)
      onLoad;
  int loadCalls = 0;
  int recalcCalls = 0;

  @override
  Future<AuditorTaxRegistersResponse> loadRegister({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  }) {
    loadCalls++;
    return onLoad(orgId, period, cursor);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  test('unconfigured source and HTTP /tax/vat/books strips closed source links and rejects foreign org', () async {
    final ctrl = ExternalAuditorRegistersController();
    ctrl.markUnconfigured();
    expect(ctrl.status, AuditorRegistersStatus.unconfigured);
    expect(ctrl.canReadTaxRegisters, isFalse);

    final okApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      expect(uri.path, '/api/v1/tax/vat/books');
      return (
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'period': '2026-12',
          'canReadPrimaryDocs': true,
          'items': <Object?>[
            <String, Object?>{
              'id': 'reg_r',
              'label': 'Строка Р',
              'period': '2026-12',
              'version': 'v1',
              'amountMinor': '34050',
              'currency': 'RUB',
              'sourceAllowed': true,
              'basisDocId': 'doc_184',
              'basisLabel': 'УПД №184',
              'basisVersion': 'v1',
              'basisPeriod': '2026-12',
            },
            <String, Object?>{
              'id': 'reg_closed',
              'label': 'Строка с закрытым источником',
              'period': '2026-12',
              'version': 'v1',
              'amountMinor': '99900',
              'currency': 'RUB',
              'sourceAllowed': false,
              'basisDocId': 'doc_SECRET',
              'basisLabel': 'СЕКРЕТ_ИСТОЧНИК',
            },
          ],
        },
      );
    });
    final res = await HttpExternalAuditorRegistersDataSource(okApi).loadRegister(
      orgId: _orgA,
      period: '2026-12',
    );
    expect(res.rows[0].basisDocId, 'doc_184');
    expect(res.rows[1].basisDocId, isEmpty);
    expect(res.rows[1].basisLabel, isEmpty);

    final foreignApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async => (
      statusCode: 200,
      body: <String, Object?>{'orgId': _orgB, 'items': <Object?>[]},
    ));
    await expectLater(
      HttpExternalAuditorRegistersDataSource(foreignApi).loadRegister(orgId: _orgA, period: '2026-12'),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
  });

  testWidgets(
    'Z229: row R matches basis UPD 184 v1/2026-12, closed neighbor hides link & fields, period switch cancels late response, p8 clears rows even on Dec return, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      const nowMs = _tMs - 5000;
      var mode = 'empty_readonly';
      final delayedLastPage = Completer<AuditorTaxRegistersResponse>();
      final lateNovResp = Completer<AuditorTaxRegistersResponse>();
      final resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
      var holdResume = false;
      var permVer = 'p7';

      const rowR = AuditorTaxRegisterRow(
        rowId: 'reg_r',
        label: 'Строка Р',
        orgId: _orgA,
        period: '2026-12',
        version: 'v1',
        amountMinor: '34050',
        currency: 'RUB',
        basisDocId: 'doc_184',
        basisLabel: 'УПД №184',
        basisVersion: 'v1',
        basisPeriod: '2026-12',
        sourceAllowed: true,
      );
      const rowClosed = AuditorTaxRegisterRow(
        rowId: 'reg_closed',
        label: 'Соседняя строка',
        orgId: _orgA,
        period: '2026-12',
        version: 'v1',
        amountMinor: '12000',
        currency: 'RUB',
        basisDocId: 'doc_SECRET',
        basisLabel: 'СЕКРЕТ_ОСНОВАНИЕ',
        sourceAllowed: false,
        extraFields: <String, String>{'secret': 'ЗАКРЫТОЕ_ПОЛЕ'},
      );

      final source = _FakeAuditorRegistersSource(
        onLoad: (orgId, period, cursor) async {
          if (mode == 'empty_readonly') {
            return AuditorTaxRegistersResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadTaxRegisters: false,
              canReadPrimaryDocs: false,
              complete: true,
              rows: const <AuditorTaxRegisterRow>[],
            );
          }
          if (mode == 'empty_allowed') {
            return AuditorTaxRegistersResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadTaxRegisters: true,
              canReadPrimaryDocs: true,
              complete: true,
              rows: const <AuditorTaxRegisterRow>[],
            );
          }
          if (mode == 'paged' && cursor == null && period == '2026-12') {
            return AuditorTaxRegistersResponse(
              orgId: orgId,
              period: period,
              permissionsVersion: permVer,
              expiresAtUtcMs: _tMs,
              canReadTaxRegisters: true,
              canReadPrimaryDocs: true,
              complete: false,
              nextCursor: 'page_2',
              rows: const <AuditorTaxRegisterRow>[rowR, rowClosed],
            );
          }
          if (mode == 'paged' && cursor == 'page_2') {
            return delayedLastPage.future;
          }
          if (mode == 'hold_nov' && period == '2026-11') {
            return lateNovResp.future;
          }
          return AuditorTaxRegistersResponse(
            orgId: orgId,
            period: period,
            permissionsVersion: permVer,
            expiresAtUtcMs: _tMs,
            canReadTaxRegisters: true,
            canReadPrimaryDocs: true,
            complete: true,
            rows: const <AuditorTaxRegisterRow>[rowR, rowClosed],
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResume) return resumeGate.future;
          return (
            statusCode: 200,
            body: _auditorShell(_orgA, permissionsVersion: permVer, serverTimeSecs: nowMs ~/ 1000),
          );
        }
        return (statusCode: 200, body: _auditorPage(_orgA, permissionsVersion: permVer));
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          auditorRegistersSource: source,
          clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // 1. From trial_balance -> menu -> tax_registers (empty readonly -> forbidden).
      await t.tap(find.byKey(const ValueKey('shell_nav_tax_registers')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_registers_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_registers_error')), findsOneWidget);

      // 2. Empty allowed enables "Сменить период".
      mode = 'empty_allowed';
      await t.tap(find.byKey(const ValueKey('auditor_registers_reload_btn')));
      await t.pumpAndSettle();
      final periodBtn = t.widget<AfButton>(
        find.byKey(const ValueKey('auditor_registers_change_period_btn')),
      );
      expect(periodBtn.onPressed, isNotNull);

      // 3. Load Dec register: row R opens basis UPD 184 v1/2026-12; closed neighbor has NO link/fields.
      mode = 'paged';
      await t.tap(find.byKey(const ValueKey('auditor_registers_change_period_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_reg_basis_reg_r')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_reg_basis_reg_closed')), findsNothing);
      expect(find.byKey(const ValueKey('auditor_reg_closed_reg_closed')), findsOneWidget);
      expect(find.textContaining('СЕКРЕТ_ОСНОВАНИЕ'), findsNothing);
      expect(find.textContaining('ЗАКРЫТОЕ_ПОЛЕ'), findsNothing);

      await t.tap(find.byKey(const ValueKey('auditor_reg_basis_reg_r')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_reg_detail_reg_r')), findsOneWidget);
      expect(find.textContaining('v1 · 2026-12'), findsOneWidget);
      expect(source.recalcCalls, 0);

      // Resize 1365 / 1366 / 1367 preserves selected detail.
      await _setWidth(t, 1365);
      expect(find.byKey(const ValueKey('auditor_reg_detail_reg_r')), findsOneWidget);
      await _setWidth(t, 1366);
      expect(find.byKey(const ValueKey('auditor_reg_detail_reg_r')), findsOneWidget);
      await _setWidth(t, 1367);
      expect(find.byKey(const ValueKey('auditor_reg_detail_reg_r')), findsOneWidget);

      // Delayed last page -> 503 failure keeps safe help path.
      await t.tap(find.byKey(const ValueKey('auditor_registers_load_more_btn')));
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_registers_loading')), findsOneWidget);
      delayedLastPage.completeError(
        const ProblemDetails(
          type: 'urn:aifina:problem:unavailable',
          title: 'Service Unavailable',
          code: 'aifina.net.unavailable',
          detail: 'Источник регистров недоступен',
          status: 503,
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_registers_error')), findsOneWidget);
      expect(find.byKey(const ValueKey('auditor_registers_help_btn')), findsOneWidget);

      // 4. Switch period mid-flight (Nov held -> back to Dec) -> late Nov response ignored.
      mode = 'hold_nov';
      await t.tap(find.byKey(const ValueKey('auditor_registers_nov_btn')));
      await t.pump();
      mode = 'dec_ok';
      await t.tap(find.byKey(const ValueKey('auditor_registers_dec_btn')));
      await t.pumpAndSettle();
      lateNovResp.complete(
        const AuditorTaxRegistersResponse(
          orgId: _orgA,
          period: '2026-11',
          permissionsVersion: 'p7',
          canReadTaxRegisters: true,
          canReadPrimaryDocs: true,
          complete: true,
          rows: <AuditorTaxRegisterRow>[
            AuditorTaxRegisterRow(
              rowId: 'reg_nov_leak',
              label: 'УТЕЧКА_НОЯБРЬ',
              orgId: _orgA,
              period: '2026-11',
              version: 'v1',
              amountMinor: '100',
              currency: 'RUB',
            ),
          ],
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('УТЕЧКА_НОЯБРЬ'), findsNothing);
      expect(find.byKey(const ValueKey('auditor_reg_row_reg_r')), findsOneWidget);

      // 5. Revoke to p8 -> NO rows even when returning to December!
      holdResume = true;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('auditor_registers_view')), findsNothing);
      expect(find.textContaining('Строка Р'), findsNothing);
      holdResume = false;
      permVer = 'p8';
      resumeGate.complete((
        statusCode: 200,
        body: _auditorShell(_orgA, permissionsVersion: 'p8', serverTimeSecs: nowMs ~/ 1000),
      ));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_nav_tax_registers')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('auditor_registers_dec_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('auditor_registers_rows')), findsNothing);
      expect(find.textContaining('Строка Р'), findsNothing);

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
