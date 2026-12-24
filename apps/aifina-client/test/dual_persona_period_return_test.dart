import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/owner_navigation.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _doc1 = 'doc_01J000000000000000000000D1';
const _entry1 = 'jrn_01J000000000000000000000E1';
const _revertedEntry = 'jrn_01J000000000000000000000R1';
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

void main() {
  testWidgets(
    'E18: owner day -> chief queue -> cancel switch (button & Alt+P) -> save with re-read -> restore period, day, and back stack',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      final activateTargets = <String>[];
      final writes = <String>[];
      final seenWriteKeys = <String>[];
      final journalReads = <String>[];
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
          // Live backend contract requires `targetPersona`, never `role`.
          expect(decoded.containsKey('targetPersona'), isTrue);
          expect(decoded.containsKey('role'), isFalse);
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
        if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
          writes.add(uri.path);
          seenWriteKeys.add(headers['Idempotency-Key'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'aggregateId': _revertedEntry,
              'cmdReceiptId': headers['Idempotency-Key'],
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.journal') {
          journalReads.add(uri.queryParameters['after'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'cmdReceiptId': seenWriteKeys.last,
              'journalEntryId': _revertedEntry,
            },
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

      // 2. Voluntary switch to chief accountant without draft performs 0 primary writes.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(activateTargets, ['chief_accountant']);
      expect(writes, isEmpty);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(chiefQueries, ['']);

      // 3. Start a correction draft in chief accountant.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), _entry1);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Уточнение суммы');
      await t.pumpAndSettle();

      // 4a. Close panel so focus is outside text input, then Alt+P MUST prompt instead of bypassing!
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      await _sendAltP(t);
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsOneWidget);
      expect(activateTargets, ['chief_accountant']);
      expect(writes, isEmpty);

      // Cancel via "Остаться" -> input preserved, 0 writes.
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_role_confirm')), findsNothing);
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0)).controller.text,
        _entry1,
      );
      expect(writes, isEmpty);

      // 4b. Close CorrectionPanel -> reopen switch prompt via role button -> "Сохранить и перейти".
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
      await t.pumpAndSettle();

      // Single write + mandatory re-read + restored owner period, day, and back stack!
      expect(writes.length, 1);
      expect(seenWriteKeys.single, startsWith('cmd_'));
      expect(journalReads, [_entry1]);
      expect(activateTargets, ['chief_accountant', 'owner']);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Период · 2026-12'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_back_btn')), findsOneWidget);
      // Focus returns inside the restored owner view (origin signal or heading).
      final returnedFocus = FocusManager.instance.primaryFocus;
      expect(returnedFocus, isNotNull);
      expect(
        returnedFocus!.debugLabel == 'owner_signal_forecast_minimum' ||
            returnedFocus.context?.findAncestorWidgetOfExactType<AfOwnerSectionView>() != null ||
            find.byKey(const ValueKey('owner_heading')).evaluate().any((e) => e.widget is Focus && (e.widget as Focus).focusNode == returnedFocus),
        isTrue,
      );

      // Owner inspector MUST NOT leak chief's lastDraft!
      await t.tap(find.byKey(const ValueKey('shell_context_bar')));
      await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyI);
      await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
      await t.pumpAndSettle();
      expect(find.text(_doc1), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Delayed load + pause/resume hides stale pages, scopes lastDraft by org/role, and guards A->B->A generations',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      Completer<({int statusCode, Map<String, Object?> body})>? delayedChiefLoad;
      Completer<({int statusCode, Map<String, Object?> body})>? delayedOwnerGen1;
      bool delayNextChief = false;
      bool delayFirstOwner = false;
      final orgBChiefTerms = <String>[];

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
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          if (delayFirstOwner) {
            delayFirstOwner = false;
            delayedOwnerGen1 = Completer<({int statusCode, Map<String, Object?> body})>();
            return delayedOwnerGen1!.future;
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _ownerScreenWithDay(period: '2026-12'),
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          if (delayNextChief) {
            delayNextChief = false;
            delayedChiefLoad = Completer<({int statusCode, Map<String, Object?> body})>();
            return delayedChiefLoad!.future;
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA, number: 'УПД №184')],
              'queueCount': 1,
              'queueComplete': true,
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Open chief once so `lastDraft` is recorded for orgA/chief_accountant.
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      expect(find.text('УПД №184'), findsWidgets);

      // Return to owner, then switch to chief with delayed `load`.
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      delayNextChief = true;
      await t.tap(find.text('Главный бухгалтер'));
      await t.pump();
      await t.pump();

      // While `load` is delayed, NO stale owner or chief page may be visible!
      expect(find.byKey(const ValueKey('shell_loading_state')), findsOneWidget);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      expect(find.text('УПД №184'), findsNothing);

      // Minimize and resume app while load is still in flight -> still no stale page!
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await t.pump();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('shell_loading_state')), findsOneWidget);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      expect(find.text('УПД №184'), findsNothing);

      // Complete delayed load -> fresh page appears.
      delayedChiefLoad!.complete((
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA, number: 'УПД №184-NEW')],
          'queueCount': 1,
          'queueComplete': true,
        },
      ));
      await t.pumpAndSettle();
      expect(find.text('УПД №184-NEW'), findsWidgets);

      // Switch to orgB: `lastDraft` from orgA MUST NOT leak into orgB chief load!
      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgB,
              orgTitle: 'ООО «Бета»',
              roles: const ['chief_accountant'],
              activeRole: 'chief_accountant',
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          orgBChiefTerms.add(uri.queryParameters['after'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgB,
              'screen': _chiefScreen(),
              'drafts': <Object?>[],
              'queueCount': 0,
              'queueComplete': true,
              'queueEmptyConfirmed': true,
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });
      await t.pumpWidget(AfDualPersonaShell(api: apiB, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(orgBChiefTerms, ['']);
      expect(find.text('УПД №184-NEW'), findsNothing);

      // A -> B -> A generation race: stale delayed owner gen 1 MUST NOT overwrite fresh owner gen 3!
      activeRole = 'owner';
      delayFirstOwner = true;
      await t.pumpWidget(
        AfDualPersonaShell(key: const ValueKey('gen_shell'), api: api, orgId: _orgA, account: const SizedBox()),
      );
      await t.pump();
      await t.pump();
      expect(delayedOwnerGen1, isNotNull);

      // Force a new generation (retry/reopen) while gen 1 owner response is still in flight.
      await t.pumpWidget(
        AfDualPersonaShell(key: const ValueKey('gen_shell_2'), api: api, orgId: _orgA, account: const SizedBox()),
      );
      await t.pumpAndSettle();
      expect(find.text('Период · 2026-12'), findsOneWidget);

      // Now deliver stale gen 1 owner response with old period '2026-01' and secret marker.
      delayedOwnerGen1!.complete((
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'period': '2026-01',
          'orgTitle': _secretLeak,
          'screen': _ownerScreenWithDay(period: '2026-01'),
        },
      ));
      await t.pumpAndSettle();
      expect(find.text('Период · 2026-12'), findsOneWidget);
      expect(find.textContaining(_secretLeak), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Lost save response keeps draft and key across pause/resume, fails closed on unkeyed journal, reconciles read-only with 1 write',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'owner';
      int writeCalls = 0;
      int journalCalls = 0;
      String journalMode = 'unkeyed'; // unkeyed -> matched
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
          activeRole = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': activeRole}});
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
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft(id: _doc1, orgId: _orgA)],
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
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
        if (uri.path == '/api/v1/ui/screens/studio.journal') {
          journalCalls++;
          if (journalMode == 'unkeyed') {
            // Mirrors live `docs.workbench.journal` response lacking `cmdReceiptId`/`idempotencyKey`.
            return (statusCode: 200, body: <String, Object?>{'journalEntryId': 'jrn_other'});
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'cmdReceiptId': writeKeys.single,
              'journalEntryId': _revertedEntry,
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Owner Cash Day -> chief -> start edit -> switch -> save (times out!).
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), _entry1);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Повтор с потерей ответа');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();

      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
      await t.pumpAndSettle();

      // Stays in chief, 1 write, discard hidden, reconcile shown.
      expect(writeCalls, 1);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);
      expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);
      expect(find.textContaining(writeKeys.single), findsWidgets);

      // Pause/resume preserves pending/uncertain state & attemptKey outside panel.
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await t.pump();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);
      expect(find.textContaining(writeKeys.single), findsWidgets);

      // Unkeyed journal read fails closed: stays uncertain, 0 extra writes, no switch!
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      expect(journalCalls, 1);
      expect(writeCalls, 1);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);

      // Matched receipt confirms read-only and completes return to owner day/period!
      journalMode = 'matched';
      await t.tap(find.byKey(const ValueKey('shell_switch_reconcile_btn')));
      await t.pumpAndSettle();
      expect(journalCalls, 2);
      expect(writeCalls, 1);
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
      expect(find.text('Период · 2026-12'), findsOneWidget);
      expect(find.text('День · 2026-12-28'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Role revocation (403) clears old frame/meta/day and opens allowed workspaces; handles single role, active:null, and 320px',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      bool chiefRevoked = false;
      List<String> serverRoles = const ['owner', 'chief_accountant'];
      String? activeRole = 'owner';

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: chiefRevoked ? 'ООО «Север»' : 'ООО «Старая»',
              roles: serverRoles,
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          final target = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          if (chiefRevoked && target == 'chief_accountant') {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'traceId': 'req-l17a-revoked',
              },
            );
          }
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
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
      expect(find.text('День · 2026-12-28'), findsOneWidget);

      // Revoke chief_accountant and try switching -> cancels return to old data, opens allowed workspaces!
      chiefRevoked = true;
      serverRoles = const ['owner'];
      await t.tap(find.text('Главный бухгалтер'));
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('owner_section_cash')), findsNothing);
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      expect(find.byKey(const ValueKey('shell_context_day')), findsNothing);
      expect(find.text('Период · 2026-12'), findsNothing);
      expect(find.text('Компания · ООО «Старая»'), findsNothing);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_owner')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_chief_accountant')), findsNothing);
      expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
      expect(find.text('Код обращения · req-l17a-revoked'), findsOneWidget);

      // Narrow 320px layout still renders allowed workspaces without overflow exceptions.
      await t.binding.setSurfaceSize(const Size(320, 640));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(t.takeException(), isNull);

      // Explicit choice enters the single allowed workspace cleanly.
      await t.tap(find.byKey(const ValueKey('shell_allowed_workspace_owner')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsNothing);

      // `active: null` with empty destinations shows empty allowed list without crashing.
      serverRoles = const [];
      activeRole = null;
      await t.pumpWidget(
        AfDualPersonaShell(key: const ValueKey('empty_roles'), api: api, orgId: _orgA, account: const SizedBox()),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces_empty')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Re-read 503 after write 200 holds switch without duplicate write; 403 on post-activate load opens allowed list',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String activeRole = 'chief_accountant';
      int writes = 0;
      bool ownerLoadRevoked = false;
      List<String> shellRoles = const ['owner', 'chief_accountant'];

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shellPayload(
              orgId: _orgA,
              orgTitle: 'ООО «Север»',
              roles: shellRoles,
              activeRole: activeRole,
            ),
          );
        }
        if (uri.path == '/api/v1/personas/activate') {
          final target = (jsonDecode(bodyJson!) as PersonaJson)['targetPersona'] as String;
          activeRole = target;
          return (statusCode: 200, body: <String, Object?>{'data': {'activePersona': target}});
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
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          if (ownerLoadRevoked) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'traceId': 'req-owner-revoked-after-activate',
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _ownerScreenWithDay(period: '2026-12'),
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
          writes++;
          return (
            statusCode: 200,
            body: <String, Object?>{
              'aggregateId': _revertedEntry,
              'cmdReceiptId': headers['Idempotency-Key'],
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.journal') {
          return (
            statusCode: 503,
            body: <String, Object?>{
              'code': 'aifina.infra.upstream_unavailable',
              'retryable': true,
              'traceId': 'req-reread-503',
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      // Start edit, attempt switch to owner, save -> write 200 then re-read 503 -> switch held, 1 write!
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), _entry1);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Сбой перечитывания');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();

      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_switch_save_and_continue_btn')));
      await t.pumpAndSettle();
      expect(writes, 1);
      expect(find.text('Роль · Главный бухгалтер'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_reconcile_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_switch_discard_btn')), findsNothing);

      // Post-activate 403 on owner load cancels return and opens allowed workspaces (chief only).
      await t.pumpWidget(
        AfDualPersonaShell(key: const ValueKey('revoked_after_activate'), api: api, orgId: _orgA, account: const SizedBox()),
      );
      await t.pumpAndSettle();
      ownerLoadRevoked = true;
      shellRoles = const ['chief_accountant'];
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('free_cash')), findsNothing);
      expect(find.byKey(const ValueKey('shell_allowed_workspaces')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_chief_accountant')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_allowed_workspace_owner')), findsNothing);
      expect(find.text('Код обращения · req-owner-revoked-after-activate'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );
}
