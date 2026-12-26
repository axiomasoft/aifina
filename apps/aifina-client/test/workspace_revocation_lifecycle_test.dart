import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _doc184 = 'doc_01J00000000000000000000184';
const _doc184Title = 'УПД №184 · Поставка Кедр';
const _maskedSecret = 'МАСКА_СЕКРЕТ_4289';
const _draftReasonSecret = 'СЕКРЕТНАЯ_ПРИЧИНА_ЧЕРНОВИКА_77';
const _oldDbMarker = 'СТАРАЯ_БАЗА_МАРКЕР_9001';

PersonaJson _fixture() => jsonDecode(
  File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
) as PersonaJson;

PersonaJson _ownerScreen() => Map<String, Object?>.from(_fixture()['owner'] as PersonaJson);

PersonaJson _chiefScreen() => Map<String, Object?>.from(_fixture()['chiefAccountant'] as PersonaJson);

PersonaJson _money(String minor, [String currency = 'RUB']) => <String, Object?>{
  'minor': minor,
  'currency': currency,
};

PersonaJson _draft184({
  String id = _doc184,
  String number = _doc184Title,
  String extra = '',
}) => <String, Object?>{
  'id': id,
  'orgId': _orgA,
  'date': '2026-12-20',
  'number': extra.isEmpty ? number : '$number · $extra',
  'revision': 1,
  'cmdId': 'cmd_post_$id',
  'idempotencyKey': 'post-$id',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[],
  'lines': <PersonaJson>[
    <String, Object?>{
      'id': 'line-1',
      'lineNo': 1,
      'amount': _money('34050'),
    },
  ],
};

PersonaJson _dest(String role, {int? validToSecs}) => switch (role) {
  'owner' => <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': const <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    'rowHeightPx': 44,
    if (validToSecs != null) 'validToSecs': validToSecs,
  },
  'chief_accountant' => <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': const <String>['ledger', 'primary_docs'],
    'rowHeightPx': 28,
    if (validToSecs != null) 'validToSecs': validToSecs,
  },
  _ => throw ArgumentError(role),
};

PersonaJson _shell({
  required List<String> roles,
  required String? activeRole,
  String permissionsVersion = 'p7',
  String orgTitle = 'ООО «Север»',
  int? serverTimeSecs,
  int? validToSecs,
}) {
  final dests = roles.map((r) => _dest(r, validToSecs: validToSecs)).toList(growable: false);
  final active = activeRole == null
      ? null
      : dests.where((d) => d['role'] == activeRole).firstOrNull;
  return <String, Object?>{
    'orgId': _orgA,
    'orgTitle': orgTitle,
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion · 2026-12-21',
    'permissionsVersion': permissionsVersion,
    if (serverTimeSecs != null) 'serverTimeSecs': serverTimeSecs,
    if (validToSecs != null) 'validToSecs': validToSecs,
    'active': active,
    'destinations': dests,
  };
}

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

void _expectNoSensitiveText(WidgetTester t, List<String> forbidden) {
  for (final needle in forbidden) {
    expect(
      find.textContaining(needle),
      findsNothing,
      reason: 'Protected text leaked into widget tree: $needle',
    );
  }
}

void _pauseApp(WidgetTester t) {
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
}

void _resumeApp(WidgetTester t) {
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
  t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
}

void main() {
  testWidgets(
    'Z248: pause/background clears protected view before first frame; resume re-verifies and rejects expiry T even on unchanged p7',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      var now = DateTime.utc(2026, 12, 24, 12, 0, 0);
      final expirySecs = now.millisecondsSinceEpoch ~/ 1000 + 60;
      final chiefQueries = <String>[];
      Completer<({int statusCode, Map<String, Object?> body})>? pendingShellAfterResume;
      Completer<({int statusCode, Map<String, Object?> body})>? pendingPalette;
      var holdResumeShell = false;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (holdResumeShell) {
            pendingShellAfterResume = Completer<({int statusCode, Map<String, Object?> body})>();
            return pendingShellAfterResume!.future;
          }
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['chief_accountant', 'owner'],
              activeRole: 'chief_accountant',
              permissionsVersion: 'p7',
              serverTimeSecs: now.millisecondsSinceEpoch ~/ 1000,
              validToSecs: expirySecs,
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          chiefQueries.add(uri.queryParameters['after'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft184(extra: _maskedSecret)],
            },
          );
        }
        if (uri.path == '/api/v1/ui/command-palette/search') {
          pendingPalette = Completer<({int statusCode, Map<String, Object?> body})>();
          return pendingPalette!.future;
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          clock: () => now,
          account: const SizedBox(),
        ),
      );
      await t.pumpAndSettle();

      // Confirm initial protected document and actions are visible.
      expect(find.textContaining(_doc184Title), findsWidgets);
      expect(find.textContaining(_maskedSecret), findsWidgets);
      expect(find.byKey(const ValueKey('shell_correction_toggle')), findsOneWidget);
      expect(chiefQueries, ['']);

      // Open correction panel and type draft reason (must be wiped on sleep/expiry).
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final corrFields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(corrFields.at(2), _draftReasonSecret);
      await t.pump();

      // Start an in-flight palette search that will resolve late after resume.
      await t.tap(find.byKey(const ValueKey('shell_panel_close_btn')));
      await t.pumpAndSettle();
      await t.tap(find.text('Command palette'));
      await t.pumpAndSettle();
      final searchField = find.byType(EditableText).first;
      await t.enterText(searchField, '184');
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pump();

      // Simulate OS backgrounding/sleep: state is cleared synchronously on hidden/paused.
      // Flutter disables frame scheduling while lifecycleState == paused, so verify
      // the very first frame rendered upon wake (while studio.shell is still held).
      holdResumeShell = true;
      _pauseApp(t);
      // Advance clock to T (expiry) WITHOUT changing permissionsVersion p7.
      now = DateTime.fromMillisecondsSinceEpoch(expirySecs * 1000, isUtc: true);
      _resumeApp(t);
      await t.pump();

      // Before server responds (first frame after wakeup), ALL protected data is gone.
      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret, 'ООО «Север»']);
      expect(find.byKey(const ValueKey('shell_correction_toggle')), findsNothing);
      expect(find.byKey(const ValueKey('shell_loading_state')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_help_toggle')), findsOneWidget);
      expect(pendingShellAfterResume, isNotNull);

      // Server responds with unchanged p7 whose validToSecs == T (expired!).
      pendingShellAfterResume!.complete((
        statusCode: 200,
        body: _shell(
          roles: const ['chief_accountant', 'owner'],
          activeRole: 'chief_accountant',
          permissionsVersion: 'p7',
          serverTimeSecs: now.millisecondsSinceEpoch ~/ 1000,
          validToSecs: expirySecs,
        ),
      ));
      await t.pumpAndSettle();

      // Late palette response arrives AFTER expiry: must NOT restore №184 or mask.
      pendingPalette?.complete((
        statusCode: 200,
        body: <String, Object?>{
          'items': <PersonaJson>[
            <String, Object?>{'id': _doc184, 'label': '$_doc184Title $_maskedSecret'},
          ],
        },
      ));
      await t.pumpAndSettle();

      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret, 'ООО «Север»']);
      expect(find.textContaining('Срок назначения истёк'), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_error_help_btn')), findsOneWidget);
      // Help card works with zero leaked document data.
      await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret]);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Expiry T on an open screen closes protected view automatically without p7 version change',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      var now = DateTime.utc(2026, 12, 24, 12, 0, 0);
      final expirySecs = now.millisecondsSinceEpoch ~/ 1000 + 2;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['chief_accountant'],
              activeRole: 'chief_accountant',
              permissionsVersion: 'p7',
              serverTimeSecs: now.millisecondsSinceEpoch ~/ 1000,
              validToSecs: expirySecs,
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft184(extra: _maskedSecret)],
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          clock: () => now,
          account: const SizedBox(),
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining(_doc184Title), findsWidgets);

      // Advance clock to T and let the expiry timer fire with zero user action.
      now = DateTime.fromMillisecondsSinceEpoch(expirySecs * 1000, isUtc: true);
      await t.pump(const Duration(seconds: 2, milliseconds: 100));
      await t.pumpAndSettle();

      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, 'ООО «Север»']);
      expect(find.byKey(const ValueKey('shell_correction_toggle')), findsNothing);
      expect(find.textContaining('Срок назначения истёк'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Z248 + Z215: network loss after p8 keeps view closed; p9 opens only new area without lastDraft or late p7 leak; receipt key preserved',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      var phase = 'p7';
      final chiefQueries = <String>[];
      final writeKeys = <String>[];
      final delayedChiefP7 = Completer<({int statusCode, Map<String, Object?> body})>();

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (phase == 'p8_offline') {
            throw const SocketException('node unreachable after p8');
          }
          if (phase == 'p9_owner') {
            return (
              statusCode: 200,
              body: _shell(
                roles: const ['owner'],
                activeRole: 'owner',
                permissionsVersion: 'p9',
                orgTitle: 'ООО «Север»',
              ),
            );
          }
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['chief_accountant', 'owner'],
              activeRole: 'chief_accountant',
              permissionsVersion: 'p7',
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          chiefQueries.add(uri.queryParameters['after'] ?? '');
          if (phase == 'p7_late_pending') {
            return delayedChiefP7.future;
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[_draft184(extra: _maskedSecret)],
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p9',
              'screen': _ownerScreen(),
            },
          );
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writeKeys.add(headers['Idempotency-Key'] ?? '');
          throw const SocketException('response lost after commit');
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(
        AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()),
      );
      await t.pumpAndSettle();
      expect(find.textContaining(_doc184Title), findsWidgets);

      // Start an uncertain correction write so we verify receipt key is NOT deleted on UI wipe.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000184');
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), _draftReasonSecret);
      await t.pump();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writeKeys, hasLength(1));
      final attemptKey = writeKeys.single;

      // Sleep -> revoke (p8) + network down -> resume MUST stay closed (no offline snapshot!).
      phase = 'p8_offline';
      _pauseApp(t);
      await t.pump();
      _resumeApp(t);
      await t.pumpAndSettle();

      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret]);
      expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('shell_error_help_btn')), findsOneWidget);
      // Receipt attempt key is preserved without leaking draft reason text.
      expect(find.textContaining(attemptKey), findsWidgets);

      // Focus after system return can safely reach local help button.
      final helpBtn = t.widget<AfButton>(find.byKey(const ValueKey('shell_error_help_btn')));
      expect(helpBtn.onPressed, isNotNull);

      // New admission p9 opens only owner area (never old chief_accountant / lastDraft).
      phase = 'p9_owner';
      await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret]);

      // Deliver a delayed p7 chief response AFTER p9: must not leak or override owner view.
      delayedChiefP7.complete((
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'permissionsVersion': 'p7',
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[_draft184(extra: _maskedSecret)],
        },
      ));
      await t.pumpAndSettle();
      expect(find.text('Роль · Руководитель'), findsOneWidget);
      _expectNoSensitiveText(t, [_doc184Title, _maskedSecret, _draftReasonSecret]);
      // Confirm no `=doc_184` lastDraft substitution was ever sent.
      expect(chiefQueries, everyElement(isNot(contains(_doc184))));
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Database switch on same PC (DB-A -> DB-B -> DB-A2) clears before first frame and ignores late DB-A read',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final staleDbARead = Completer<({int statusCode, Map<String, Object?> body})>();
      final dbAQueries = <String>[];
      var dbACall = 0;

      final apiA1 = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['chief_accountant'],
              activeRole: 'chief_accountant',
              orgTitle: 'База А',
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          dbACall++;
          dbAQueries.add(uri.queryParameters['after'] ?? '');
          if (dbACall == 1) {
            return (
              statusCode: 200,
              body: <String, Object?>{
                'orgId': _orgA,
                'screen': _chiefScreen(),
                'drafts': <PersonaJson>[_draft184(extra: _oldDbMarker)],
              },
            );
          }
          return staleDbARead.future;
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['owner'],
              activeRole: 'owner',
              orgTitle: 'База Б',
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (
            statusCode: 200,
            body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreen()},
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      final apiA2 = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: _shell(
              roles: const ['chief_accountant'],
              activeRole: 'chief_accountant',
              orgTitle: 'База А (новая)',
            ),
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
          dbAQueries.add(uri.queryParameters['after'] ?? '');
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[],
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: apiA1, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.textContaining(_oldDbMarker), findsWidgets);

      // Switch database to DB-B -> clears DB-A before first frame!
      await t.pumpWidget(AfDualPersonaShell(api: apiB, orgId: _orgA, account: const SizedBox()));
      await t.pump();
      _expectNoSensitiveText(t, [_oldDbMarker, _doc184Title, 'База А']);
      await t.pumpAndSettle();
      expect(find.text('Компания · База Б'), findsOneWidget);

      // Return to DB-A2 (same org ID, fresh DB connection) and release stale DB-A1 read.
      await t.pumpWidget(AfDualPersonaShell(api: apiA2, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();
      staleDbARead.complete((
        statusCode: 200,
        body: <String, Object?>{
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[_draft184(extra: _oldDbMarker)],
        },
      ));
      await t.pumpAndSettle();

      expect(find.text('Компания · База А (новая)'), findsOneWidget);
      _expectNoSensitiveText(t, [_oldDbMarker]);
      expect(dbAQueries, everyElement(isEmpty));
      expect(t.takeException(), isNull);
    },
  );

  testWidgets('Breakpoints 1365/1366/1367 px switch narrow vs wide rail cleanly without leaks', (t) async {
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _shell(roles: const ['owner'], activeRole: 'owner'),
        );
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (
          statusCode: 200,
          body: <String, Object?>{'orgId': _orgA, 'screen': _ownerScreen()},
        );
      }
      return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
    });

    addTearDown(() => t.binding.setSurfaceSize(null));

    await t.binding.setSurfaceSize(const Size(1365, 768));
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsNothing);

    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsNothing);

    await t.binding.setSurfaceSize(const Size(1367, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
