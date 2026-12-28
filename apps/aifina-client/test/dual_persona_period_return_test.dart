import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _doc1 = 'doc_01J000000000000000000000D1';
const _entry1 = 'jrn_01J000000000000000000000E1';
const _revertedEntry = 'jrn_01J000000000000000000000R1';
const _receipt1 = 'cmd_01J00000000000000000000RCP';
const _postingGroup1 = 'jrn_01J00000000000000000000GRP';
const _secretLeak = 'СЕКРЕТ_ДРУГОЙ_ОБЛАСТИ_9911';

PersonaJson _fixture() => jsonDecode(
  File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
) as PersonaJson;

PersonaJson _money(String minor, [String currency = 'RUB']) => <String, Object?>{
  'minor': minor,
  'currency': currency,
};

PersonaJson _ownerScreenWithDay({
  String snapshotId = 's7',
  String asOfDay = '2026-12-21',
  String period = '2026-12',
  String minMinor = '-12000000',
  String minDay = '2026-12-28',
}) {
  final screen = Map<String, Object?>.from(_fixture()['owner'] as PersonaJson);
  final rawBindings = Map<String, Object?>.from(screen['bindings'] as PersonaJson);
  rawBindings['forecast_minimum'] = <String, Object?>{
    'kind': 'AxfSignalData',
    'value': _money(minMinor),
    'intent': 'danger',
    'comparison': _money('10000000'),
    'asOfDay': asOfDay,
    'snapshotId': snapshotId,
    'currency': 'RUB',
    'horizonDays': 30,
    'permissionsVersion': 'p7',
    'minimum': <String, Object?>{
      'day': minDay,
      'balance': _money(minMinor),
    },
  };
  screen['bindings'] = rawBindings;
  screen['operationContext'] = <String, Object?>{
    'snapshotId': snapshotId,
    'asOfDay': asOfDay,
    'permissionsVersion': 'p7',
  };
  screen['currency'] = 'RUB';
  screen['horizonDays'] = 30;
  screen['period'] = period;
  return screen;
}

PersonaJson _chiefScreen() => Map<String, Object?>.from(_fixture()['chiefAccountant'] as PersonaJson);

PersonaJson _destination(String role) => switch (role) {
  'owner' => <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    'rowHeightPx': 44,
  },
  'chief_accountant' => <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['ledger', 'primary_docs'],
    'rowHeightPx': 28,
  },
  _ => throw ArgumentError(role),
};

PersonaJson _shellPayload({
  required String orgId,
  required String orgTitle,
  required List<String> roles,
  String? activeRole,
  String period = '2026-12',
  String freshness = 'Снимок s7 · 2026-12-21',
}) {
  final dests = roles.map(_destination).toList(growable: false);
  final active = activeRole == null ? null : dests.where((d) => d['role'] == activeRole).firstOrNull;
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': period,
    'freshness': freshness,
    'active': active,
    'destinations': dests,
  };
}

PersonaJson _draft({required String id, required String orgId, String number = 'УПД №184'}) => <String, Object?>{
  'id': id,
  'orgId': orgId,
  'date': '2026-12-20',
  'number': number,
  'revision': 1,
  'cmdId': 'cmd_post_$id',
  'idempotencyKey': 'post-$id',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[],
  'lines': <PersonaJson>[
    <String, Object?>{
      'id': 'line-1',
      'lineNo': 1,
      'amount': _money('1500000'),
    },
  ],
};

PersonaJson _redStornoEnvelope({
  required String entryId,
  required String stornoEntryId,
  required String cmdReceiptId,
  bool replayed = false,
}) => <String, Object?>{
  'data': <String, Object?>{
    'entryId': entryId,
    'stornoEntryId': stornoEntryId,
    'postingGroupId': _postingGroup1,
  },
  'meta': <String, Object?>{
    'cmdReceiptId': cmdReceiptId,
    'requestId': cmdReceiptId,
    'idempotencyReplayed': replayed,
    'policyEpoch': 1,
    'nextCursor': null,
  },
};

PersonaJson _actionResultEnvelope({
  required String orgId,
  required String role,
  required String attemptKey,
  required String result,
  required int effects,
  String? receiptId,
  String? objectId,
}) => <String, Object?>{
  'contractVersion': '1',
  'envelopeKind': 'action_result',
  'orgId': orgId,
  'placement': 'local_sqlite3mc',
  'role': role,
  'actorKind': 'human',
  'policyEpoch': 1,
  'subjectId': 'act_01J00000000000000000000001',
  'action': 'read_by_key',
  if (objectId != null) 'objectId': objectId,
  'attemptKey': attemptKey,
  'intentDigest': 'sha256:0000000000000000000000000000000000000000000000000000000000000000',
  'clientVersion': '1.0',
  'coreVersion': '1.0',
  'receiptId': receiptId,
  'result': result,
  'effects': effects,
  'idempotencyReplayed': effects == 1,
};

HttpPersonaTransport _httpApi(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  })
  handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

Future<void> _tapVisible(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pumpAndSettle();
  await t.tap(finder);
  await t.pumpAndSettle();
}

Future<void> _sendAltP(WidgetTester t) async {
  await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
  await t.sendKeyEvent(LogicalKeyboardKey.keyP);
  await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
  await t.pumpAndSettle();
}

Future<void> _pauseAndResume(WidgetTester t) async {
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
  await t.pump();
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
  await t.pumpAndSettle();
}

Future<void> _fillCorrectionDraft(
  WidgetTester t, {
  String entry = _entry1,
  String date = '2026-12-21',
  String reason = 'Уточнение суммы',
}) async {
  await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
  await t.pumpAndSettle();
  final fields = find.descendant(
    of: find.byType(CorrectionPanel),
    matching: find.byType(EditableText),
  );
  await t.enterText(fields.at(0), entry);
  await t.enterText(fields.at(1), date);
  await t.enterText(fields.at(2), reason);
  await t.pumpAndSettle();
  await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
  await t.pumpAndSettle();
}

void main() {
  testWidgets(
    'E18 + L17A-03 + L17A-04: real red-storno & B38 action_result contract, restore period/day/back, allow repeat switch',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      final activateTargets = <String>[];
      final writePaths = <String>[];
      final writeBodies = <PersonaJson>[];
      final seenWriteKeys = <String>[];
      final actionReads = <String>[];
      final chiefQueries = <String>[];

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: const ['owner', 'chief_accountant'],
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          final decoded = jsonDecode(bodyJson!) as PersonaJson;
          expect(decoded.containsKey('targetPersona'), isTrue);
          final target = decoded['targetPersona'] as String;
          activateTargets.add(target);
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _ownerScreenWithDay(period: '2026-12'),
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          chiefQueries.add(uri.queryParameters['after'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
              'queueCount': 1,
              'queueComplete': true,
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/ledger/entries/$_entry1/red-storno') {
          writePaths.add(uri.path);
          seenWriteKeys.add(headers['Idempotency-Key'] ?? '');
          writeBodies.add(Map<String, Object?>.from(jsonDecode(bodyJson!) as Map));
          return (
            statusCode: 201,
            body: _redStornoEnvelope(
              entryId: _entry1,
              stornoEntryId: _revertedEntry,
              cmdReceiptId: _receipt1,
            ),
          );
        }
        if (method == 'GET' && uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
          actionReads.add('${uri.path}?${uri.query}');
          final key = uri.pathSegments[uri.pathSegments.length - 2];
          return (
            statusCode: 200,
            body: _actionResultEnvelope(
              orgId: _orgA,
              role: activeRole,
              attemptKey: key,
              receiptId: _receipt1,
              objectId: _revertedEntry,
              result: 'accepted',
              effects: 1,
            ),
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // 1. From owner cockpit open Cash Day (L09) -> selectedDay = 2026-12-28.
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(find.text('Период · 2026-12'), findsOneWidget);

      // 2. Voluntary switch without draft performs 0 primary writes.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(activateTargets, ['chief_accountant']);
      expect(writePaths, isEmpty);
      expect(chiefQueries, ['']);

      // 3. Start correction draft -> Alt+P prompts instead of bypassing -> Cancel keeps input.
      await _fillCorrectionDraft(t);
      await _sendAltP(t);
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(activateTargets, ['chief_accountant']);
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(writePaths, isEmpty);

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(
          find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0),
        ).controller.text,
        _entry1,
      );
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();

      // 4. Save via real ReverseCommand route + verify via B38 action_result -> return to owner.
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
      await t.pumpAndSettle();

      expect(writePaths, ['/api/v1/ledger/entries/$_entry1/red-storno']);
      // Strictly match ReverseCommand (deny_unknown_fields on Rust backend).
      expect(writeBodies.single.keys.toSet(), {'entryId', 'occurredOn', 'reason'});
      expect(seenWriteKeys.single, startsWith('cmd_'));
      expect(actionReads, ['/api/v1/actions/${seenWriteKeys.single}/result?commandKey=ledger.red_storno']);
      expect(activateTargets, ['chief_accountant', 'owner']);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Период · 2026-12'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_back_btn')), findsOneWidget);

      // 5. L17A-04: switching roles AGAIN on the same shell instance MUST work (button & Alt+P)!
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(activateTargets, ['chief_accountant', 'owner', 'chief_accountant']);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);

      await _sendAltP(t);
      expect(activateTargets, ['chief_accountant', 'owner', 'chief_accountant', 'owner']);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L17A-01 + L17A-03 + L17A-04: 504 blocks Alt+P/button switch and draft leak, B38 unknown_outcome fails closed, accepted unlocks repeat switch',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      final activateTargets = <String>[];
      int writeCalls = 0;
      int actionReadCalls = 0;
      String actionMode = 'unknown'; // unknown -> accepted
      final writeKeys = <String>[];

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: const ['owner', 'chief_accountant'],
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          final target = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          activateTargets.add(target);
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreenWithDay(period: '2026-12')},
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/ledger/entries/$_entry1/red-storno') {
          writeCalls++;
          writeKeys.add(headers['Idempotency-Key'] ?? '');
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'lost response',
            traceId: 'req-lost-save',
            retryable: true,
          );
        }
        if (method == 'GET' && uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
          actionReadCalls++;
          final key = uri.pathSegments[uri.pathSegments.length - 2];
          if (actionMode == 'unknown') {
            return (
              statusCode: 200,
              body: _actionResultEnvelope(
                orgId: _orgA,
                role: activeRole,
                attemptKey: key,
                receiptId: null,
                result: 'unknown_outcome',
                effects: 0,
              ),
            );
          }
          return (
            statusCode: 200,
            body: _actionResultEnvelope(
              orgId: _orgA,
              role: activeRole,
              attemptKey: key,
              receiptId: _receipt1,
              objectId: _revertedEntry,
              result: 'accepted',
              effects: 1,
            ),
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      await _fillCorrectionDraft(t);
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
      await t.pumpAndSettle();

      // L17A-01: After 504, BOTH Alt+P and role button MUST hold switch (no bypass, no discard).
      expect(writeCalls, 1);
      expect(activateTargets, ['chief_accountant']);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
      await _sendAltP(t);
      expect(activateTargets, ['chief_accountant']);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      await t.tap(find.text('Руководитель'), warnIfMissed: false);
      await t.pumpAndSettle();
      expect(activateTargets, ['chief_accountant']);

      // Reopen CorrectionPanel -> draft still belongs to chief accountant.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(
          find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0),
        ).controller.text,
        _entry1,
      );
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();

      // B38 unknown_outcome fails closed: stays uncertain, 0 extra writes, no switch.
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      expect(actionReadCalls, 1);
      expect(writeCalls, 1);
      expect(activateTargets, ['chief_accountant']);
      expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);

      // B38 accepted (effects=1) confirms read-only and returns to owner.
      actionMode = 'accepted';
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      expect(actionReadCalls, 2);
      expect(writeCalls, 1);
      expect(activateTargets, ['chief_accountant', 'owner']);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);

      // L17A-04: switching roles AGAIN after successful reconcile MUST work!
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(activateTargets, ['chief_accountant', 'owner', 'chief_accountant']);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L17A-02: re-read 422/400/404/503 after accepted POST keeps attemptKey uncertain and sends strictly 1 POST',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      for (final status in <int>[422, 400, 404, 503]) {
        int writeCalls = 0;
        final writeKeys = <String>[];
        const String activeRole = 'chief_accountant';

        final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
          if (uri.path == '/api/v1/ui/shell') {
            return (
              statusCode: 200,
              body: _shellPayload(
                orgId: _orgA,
                orgTitle: 'ООО «Север»',
                roles: const ['owner', 'chief_accountant'],
                activeRole: activeRole,
              ),
            );
          }
          if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
            return (
              statusCode: 200,
              body: <String, Object?>{
                'orgId': _orgA,
                'screen': _chiefScreen(),
                'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
              },
            );
          }
          if (method == 'POST' && uri.path == '/api/v1/ledger/entries/$_entry1/red-storno') {
            writeCalls++;
            writeKeys.add(headers['Idempotency-Key'] ?? '');
            return (
              statusCode: 201,
              body: _redStornoEnvelope(
                entryId: _entry1,
                stornoEntryId: _revertedEntry,
                cmdReceiptId: _receipt1,
              ),
            );
          }
          if (method == 'GET' && uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
            return (
              statusCode: status,
              body: <String, Object?>{'code': 'aifina.test.read_error_$status'},
            );
          }
          return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
        });

        await t.pumpWidget(
          AfDualPersonaShell(key: ValueKey('reread_$status'), api: api, orgId: _orgA, account: const SizedBox()),
        );
        await t.pumpAndSettle();
        await _fillCorrectionDraft(t);
        await t.tap(find.text('Руководитель'));
        await t.pumpAndSettle();
        await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
        await t.pumpAndSettle();

        expect(writeCalls, 1, reason: 'POST must run only once when re-read fails with $status');
        expect(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')), findsNothing);
        expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
        expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);
        expect(find.textContaining(writeKeys.single), findsWidgets);

        // Clicking reconcile again performs read-only check, ZERO duplicate POST.
        await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
        await t.pumpAndSettle();
        expect(writeCalls, 1, reason: 'Reconcile must never issue a second POST on $status');
        expect(t.takeException(), isNull);
      }
    },
  );

  testWidgets(
    'L17A-05: returning to owner with changed period 2027-01 does NOT restore stale day 2026-12-28',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      String ownerPeriod = '2026-12';
      String ownerSnap = 's7';
      String ownerAsOf = '2026-12-21';
      String ownerMinDay = '2026-12-28';

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: const ['owner', 'chief_accountant'],
              activeRole: activeRole,
              period: ownerPeriod,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          activeRole = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': activeRole}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'period': ownerPeriod,
              'screen': _ownerScreenWithDay(
                period: ownerPeriod,
                snapshotId: ownerSnap,
                asOfDay: ownerAsOf,
                minDay: ownerMinDay,
              ),
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Open cash day 2026-12-28, switch to chief.
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();

      // Server advances owner period to 2027-01 before return.
      ownerPeriod = '2027-01';
      ownerSnap = 's8';
      ownerAsOf = '2027-01-05';
      ownerMinDay = '2027-01-15';
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();

      expect(find.text('Период · 2027-01'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L17A-06 + L17A-07 + L17A-10: activate 503->active:null clears old frame; load 503 has no ChatSession double-dispose; single role & doc access',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String? activeRole = 'owner';
      List<String> roles = const ['owner', 'chief_accountant'];
      bool failActivate503 = false;
      bool failChiefLoad503 = false;
      bool denyChiefDoc = false;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: roles,
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          if (failActivate503) {
            return (
              statusCode: 503,
              body: <String, Object?>{'code': 'aifina.infra.unavailable', 'retryable': true},
            );
          }
          final target = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreenWithDay()},
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          if (failChiefLoad503) {
            return (
              statusCode: 503,
              body: <String, Object?>{'code': 'aifina.infra.unavailable', 'retryable': true},
            );
          }
          if (denyChiefDoc) {
            return (
              statusCode: 403,
              body: <String, Object?>{'code': 'aifina.auth.permission_denied', 'traceId': 'req-doc-403'},
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
              'queueCount': 1,
              'queueComplete': true,
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      expect(find.text('День · 2026-12-28'), findsOneWidget);

      // L17A-06: activate 503 -> Retry -> active:null, destinations:[] MUST clear old owner frame!
      failActivate503 = true;
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      failActivate503 = false;
      activeRole = null;
      roles = const [];
      await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_section_cash')), findsNothing);
      expect(find.text('День · 2026-12-28'), findsNothing);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces_empty')), findsOneWidget);
      expect(t.takeException(), isNull);

      // L17A-07: activate 200 -> load 503 MUST NOT throw ChatSession double-dispose!
      activeRole = 'owner';
      roles = const ['owner', 'chief_accountant'];
      failChiefLoad503 = true;
      await _pauseAndResume(t);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(t.takeException(), isNull);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);

      // L17A-10: Single-assignment login (chief_accountant) opens doc when allowed, clears on 403.
      failChiefLoad503 = false;
      activeRole = 'chief_accountant';
      roles = const ['chief_accountant'];
      await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.text('УПД №184'), findsWidgets);

      denyChiefDoc = true;
      await _pauseAndResume(t);
      expect(find.text('УПД №184'), findsNothing);
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L17A-10: same-instance A -> B -> A competing generation discards stale response and revocation during return opens allowed list',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      int ownerLoadCount = 0;
      bool delaySecondOwner = false;
      bool ownerRevokedOnReturn = false;
      List<String> serverRoles = const ['owner', 'chief_accountant'];
      final staleOwnerCompleter = Completer<({int statusCode, Map<String, Object?> body})>();

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: serverRoles,
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          final target = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          ownerLoadCount++;
          if (ownerRevokedOnReturn) {
            return (
              statusCode: 403,
              body: <String, Object?>{'code': 'aifina.auth.permission_denied', 'traceId': 'req-ret-403'},
            );
          }
          if (delaySecondOwner && ownerLoadCount == 2) {
            return staleOwnerCompleter.future;
          }
          return (
            statusCode: 200,
            body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreenWithDay(period: '2026-12')},
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Switch owner (A) -> chief (B).
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);

      // Start return to owner (gen 1 slow load) -> SAME instance triggers refresh via app resume (gen 2).
      delaySecondOwner = true;
      await t.tap(find.text('Руководитель'));
      await t.pump();
      await t.pump();
      expect(ownerLoadCount, 2);

      // Trigger fresh generation on the SAME shell instance via lifecycle resume.
      await _pauseAndResume(t);
      expect(ownerLoadCount, 3);
      expect(find.text('Период · 2026-12'), findsOneWidget);

      // Deliver stale gen 1 response with secret -> MUST be discarded!
      staleOwnerCompleter.complete((
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'orgTitle': _secretLeak,
          'period': '2025-01',
          'screen': _ownerScreenWithDay(period: '2025-01'),
        },
      ));
      await t.pumpAndSettle();
      expect(find.text('Период · 2026-12'), findsOneWidget);
      expect(find.textContaining(_secretLeak), findsNothing);

      // Revocation during actual return on the SAME instance opens allowed list.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      ownerRevokedOnReturn = true;
      serverRoles = const ['chief_accountant'];
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_chief_accountant')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_owner')), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'L17A-08 + L17A-09: unsaved receipt draft blocks voluntary switch & survives cancel/return; postDraft uncertain attempt persists across role switch',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'chief_accountant';
      bool emptyQueue = true;
      int postCalls = 0;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: const ['owner', 'chief_accountant'],
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          activeRole = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': activeRole}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreenWithDay()},
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': emptyQueue ? <Object?>[] : <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
              'queueCount': emptyQueue ? 0 : 1,
              'queueComplete': true,
              'queueEmptyConfirmed': emptyQueue,
              'canCreateDraft': true,
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/docs/primary/$_doc1/post') {
          postCalls++;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'lost post response',
            traceId: 'req-post-504',
            retryable: true,
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      // L17A-08: Empty queue -> open "Создать поступление" -> type draft -> voluntary switch held!
      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      await _tapVisible(t, find.byKey(const ValueKey('chief_create_receipt_btn')));
      await t.enterText(find.byKey(const ValueKey('chief_unsaved_number')), 'УПД-777');
      await t.pumpAndSettle();

      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(postCalls, 0);

      // Cancel keeps input intact.
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.text('УПД-777'), findsWidgets);

      // Explicit discard clears draft and leaves cleanly.
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_discard_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);

      // L17A-09: Post attempt 504 (uncertain) persists in shell session across role switch!
      emptyQueue = false;
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      await _tapVisible(t, find.text('Post document'));
      expect(postCalls, 1);
      expect(find.byKey(const ValueKey('chief_reconcile_btn_$_doc1')), findsOneWidget);

      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);

      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      // Uncertain attempt card and original reconcile button MUST still be visible!
      expect(find.byKey(const ValueKey('chief_reconcile_btn_$_doc1')), findsOneWidget);
      expect(find.textContaining('post-$_doc1'), findsWidgets);
      expect(postCalls, 1);
      expect(t.takeException(), isNull);
    },
  );
}
