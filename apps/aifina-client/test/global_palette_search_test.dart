import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/global_palette_search.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _doc181 = 'doc_01J00000000000000000000181';
const _doc182 = 'doc_01J00000000000000000000182';
const _doc183 = 'doc_01J00000000000000000000183';
const _doc184 = 'doc_01J00000000000000000000184';
const _docB184 = 'doc_01J00000000000000000000B84';

PersonaJson _fixture() => jsonDecode(
  File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
) as PersonaJson;

PersonaJson _ownerScreen() => Map<String, Object?>.from(_fixture()['owner'] as PersonaJson);
PersonaJson _chiefScreen() => Map<String, Object?>.from(_fixture()['chiefAccountant'] as PersonaJson);

PersonaJson _money(String minor, [String currency = 'RUB']) => <String, Object?>{
  'minor': minor,
  'currency': currency,
};

PersonaJson _draft({
  required String id,
  required String orgId,
  required String number,
  int revision = 1,
}) => <String, Object?>{
  'id': id,
  'orgId': orgId,
  'date': '2026-12-20',
  'number': number,
  'revision': revision,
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

PersonaJson _dest(String role, {List<String>? sections}) => switch (role) {
  'owner' => <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': sections ?? const <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    'rowHeightPx': 44,
  },
  'chief_accountant' => <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': sections ?? const <String>['ledger', 'primary_docs', 'edo', 'taxes', 'assets_stock', 'close', 'reports'],
    'rowHeightPx': 28,
  },
  _ => throw ArgumentError(role),
};

PersonaJson _shell({
  required String orgId,
  required String orgTitle,
  required List<String> roles,
  required String activeRole,
  String permissionsVersion = 'p7',
  List<String>? chiefSections,
}) {
  final dests = roles
      .map((r) => _dest(r, sections: r == 'chief_accountant' ? chiefSections : null))
      .toList(growable: false);
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion · 2026-12-21',
    'permissionsVersion': permissionsVersion,
    'active': dests.firstWhere((d) => d['role'] == activeRole),
    'destinations': dests,
  };
}

PersonaJson _searchRespV1({
  required String orgId,
  required String role,
  required List<PersonaJson> items,
  String permissionsVersion = 'p7',
  String directionScope = '*',
  String status = 'ok',
  String? nextCursor,
  int snapshotEpoch = 1,
}) => <String, Object?>{
  'schemaVersion': 'aifina.search/v1',
  'status': status,
  'items': items,
  'nextCursor': nextCursor,
  'totalCount': 99, // foreign/hidden count must never be shown in UI
  'scope': <String, Object?>{
    'orgId': orgId,
    'role': role,
    'permissionsVersion': permissionsVersion,
    'directionScope': directionScope,
    'snapshotEpoch': snapshotEpoch,
  },
};

PersonaJson _docItem(String key, String label, {String role = 'chief_accountant', int version = 1}) => <String, Object?>{
  'kind': 'document',
  'key': key,
  'label': label,
  'version': version,
  'role': role,
  'routeKey': 'primary_docs',
};

PersonaJson _cmdItem(
  String key,
  String label, {
  String role = 'chief_accountant',
  String routeKey = 'reports',
  String screenId = 'analytics.osv_rsbu',
  String actionId = 'open',
}) => <String, Object?>{
  'kind': 'command',
  'key': key,
  'label': label,
  'version': 1,
  'role': role,
  'routeKey': routeKey,
  'screenId': screenId,
  'actionId': actionId,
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

Future<void> _setSurfaceSize(WidgetTester t, double width, {double height = 900}) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, height);
  await t.pumpAndSettle();
}

Future<void> _submitGlobalSearch(WidgetTester t, String query) async {
  await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), query);
  await t.pump();
  await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
  await t.pumpAndSettle();
}

class _RecordingNativeInvoker implements NativeRustBridgeInvoker {
  final List<String> fetchedScreens = <String>[];

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String screenId) async {
    fetchedScreens.add(screenId);
    if (screenId.startsWith('studio.palette.v1?')) {
      return _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        items: <PersonaJson>[_docItem(_doc184, '184 · Поставка · Кедр')],
      );
    }
    throw UnimplementedError(screenId);
  }

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelope) async =>
      fail('unexpected native write');

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List(0);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async => fail('unused');

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async => {};

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => {};
}

void main() {
  testWidgets('Z242: v1 search by number/name/counterparty, paging to 4th row, оборотка without mutation, no lastDraft substitution, return focus', (t) async {
    addTearDown(t.view.reset);
    await _setSurfaceSize(t, 1366);

    final searchPayloads = <PersonaJson>[];
    final loadedAfter = <String>[];
    final commandsExecuted = <String>[];
    final chiefPage = _chiefScreen();
    final api = _httpApi(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      final path = uri.path;
      if (path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _shell(
            orgId: _orgA,
            orgTitle: 'ООО «Кедр-А»',
            roles: const <String>['chief_accountant', 'owner'],
            activeRole: 'chief_accountant',
          ),
        );
      }
      if (path == '/api/v1/ui/screens/studio.chief_workbench') {
        final after = uri.queryParameters['after'] ?? '';
        loadedAfter.add(after);
        if (after == '=$_doc184') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'orgTitle': 'ООО «Кедр-А»',
              'permissionsVersion': 'p7',
              'screen': chiefPage,
              'drafts': <PersonaJson>[
                _draft(id: _doc184, orgId: _orgA, number: 'УПД №184 · Поставка · Кедр'),
              ],
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _orgA,
            'orgTitle': 'ООО «Кедр-А»',
            'permissionsVersion': 'p7',
            'screen': chiefPage,
            'drafts': <PersonaJson>[
              _draft(id: _doc181, orgId: _orgA, number: 'УПД №181 · Поставка · Кедр'),
            ],
          },
        );
      }
      if (path == '/api/v1/ui/command-palette/search') {
        final req = jsonDecode(bodyJson ?? '{}') as PersonaJson;
        searchPayloads.add(req);
        expect(req['schemaVersion'], 'aifina.search/v1');
        expect(req.containsKey('role'), isFalse);
        expect(req.containsKey('orgId'), isFalse);
        final q = ((req['query'] as String?) ?? '').toLowerCase();
        final cur = req['cursor'] as String?;
        if (q == 'оборотка') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              items: <PersonaJson>[
                _cmdItem('cmd_open_osv_rsbu', 'Оборотно-сальдовая ведомость (РСБУ)'),
                _cmdItem('cmd_disallowed_admin', 'Запрещённая команда', role: 'org_admin', routeKey: 'roles'),
              ],
            ),
          );
        }
        if (q == 'кедр' && cur == null) {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              nextCursor: 'cur_page_2',
              items: <PersonaJson>[
                _docItem(_doc181, '181 · Поставка · Кедр'),
                _docItem(_doc182, '182 · Поставка · Кедр'),
                _docItem(_doc183, '183 · Поставка · Кедр'),
              ],
            ),
          );
        }
        if (q == 'кедр' && cur == 'cur_page_2') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              nextCursor: null,
              items: <PersonaJson>[
                // Duplicate of 183 must be deduplicated cleanly.
                _docItem(_doc183, '183 · Поставка · Кедр'),
                _docItem(_doc184, '184 · Поставка · Кедр'),
              ],
            ),
          );
        }
        if (q == '184' || q == 'поставка') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              items: <PersonaJson>[_docItem(_doc184, '184 · Поставка · Кедр')],
            ),
          );
        }
        return (
          statusCode: 200,
          body: _searchRespV1(
            orgId: _orgA,
            role: 'chief_accountant',
            status: 'empty',
            items: const <PersonaJson>[],
          ),
        );
      }
      if (path.contains('/commands/') || path.contains('/post')) {
        commandsExecuted.add(path);
      }
      return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found'});
    });

    await t.pumpWidget(
      AfDualPersonaShell(api: api, orgId: _orgA, account: const Text('account')),
    );
    await t.pumpAndSettle();

    // Header button exists and opens palette.
    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();

    // 1. Search by number "184"
    await _submitGlobalSearch(t, '184');
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);
    expect(find.textContaining('Документ · 184 · Поставка · Кедр'), findsOneWidget);
    expect(find.textContaining('Действие · Открыть документ'), findsOneWidget);
    expect(find.textContaining('99'), findsNothing); // no foreign/hidden totalCount

    // 2. Search by name "Поставка"
    await _submitGlobalSearch(t, 'Поставка');
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);

    // 3. Search by "оборотка" -> command descriptor; disallowed org_admin command stays closed.
    await _submitGlobalSearch(t, 'оборотка');
    expect(find.byKey(const ValueKey('global_palette_row_cmd_open_osv_rsbu')), findsOneWidget);
    expect(find.textContaining('Команда · Оборотно-сальдовая ведомость (РСБУ)'), findsOneWidget);
    expect(find.textContaining('Действие · Перейти без выполнения'), findsOneWidget);
    expect(find.textContaining('Действие · Недоступно'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('global_palette_row_cmd_disallowed_admin')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('global_palette_error')), findsOneWidget);
    expect(commandsExecuted, isEmpty);

    await t.tap(find.byKey(const ValueKey('global_palette_row_cmd_open_osv_rsbu')));
    await t.pumpAndSettle();
    expect(find.textContaining('Раздел · Отчёты'), findsOneWidget);
    expect(find.textContaining('без выполнения команды'), findsOneWidget);
    expect(commandsExecuted, isEmpty);

    // 4. Re-open palette, search "Кедр", paginate to 4th match without duplicates.
    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();
    await _submitGlobalSearch(t, 'Кедр');
    expect(find.byKey(const ValueKey('global_palette_row_$_doc181')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc182')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc183')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsNothing);
    expect(find.byKey(const ValueKey('global_palette_load_more_btn')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('global_palette_load_more_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('global_palette_row_$_doc183')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_load_more_btn')), findsNothing);

    // 5. Open 4th match by stable key (never substituting previously loaded doc_181 / lastDraft).
    await t.tap(find.byKey(const ValueKey('global_palette_row_$_doc184')));
    await t.pumpAndSettle();
    expect(loadedAfter.last, '=$_doc184');
    expect(find.textContaining('УПД №184 · Поставка · Кедр'), findsWidgets);

    // 6. System back (PopScope) restores query, all 4 rows, highlight, and focus on doc_184.
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('global_palette_panel')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc181')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);
    final queryField = t.widget<AfTextField>(find.byKey(const ValueKey('global_palette_query_field')));
    expect(queryField.controller?.text, 'Кедр');
    final row184Btn = t.widget<AfButton>(find.byKey(const ValueKey('global_palette_row_$_doc184')));
    expect(row184Btn.selected, isTrue);
    expect(row184Btn.focusNode?.hasFocus, isTrue);

    // Also verify Escape return works from the opened target.
    await t.tap(find.byKey(const ValueKey('global_palette_row_$_doc184')));
    await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('global_palette_panel')), findsOneWidget);
    expect(
      t.widget<AfButton>(find.byKey(const ValueKey('global_palette_row_$_doc184'))).focusNode?.hasFocus,
      isTrue,
    );
    expect(commandsExecuted, isEmpty);
  });

  testWidgets('Z243: late response fenced across newer typing, org A->B->A, moduleEpoch change, 409 cursor mismatch, and p8 revocation wipes text', (t) async {
    addTearDown(t.view.reset);
    await _setSurfaceSize(t, 1366);

    final delayedKedr = Completer<({int statusCode, Map<String, Object?> body})>();
    final delayedOrgA1 = Completer<({int statusCode, Map<String, Object?> body})>();
    final delayedBeforeRole = Completer<({int statusCode, Map<String, Object?> body})>();
    final delayedOwnerLoad = Completer<({int statusCode, Map<String, Object?> body})>();
    final delayedDirMain = Completer<({int statusCode, Map<String, Object?> body})>();
    final activateTargets = <String>[];
    var orgASearchCount = 0;
    var activeOrg = _orgA;
    var activeRole = 'chief_accountant';
    var activeDir = 'dir_main';
    var return409OnCursor = false;
    var revokeP8 = false;
    var holdOwnerLoad = false;
    final chiefPage = _chiefScreen();
    final ownerPage = _ownerScreen();

    final api = _httpApi(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      final path = uri.path;
      if (path == '/api/v1/ui/shell') {
        if (revokeP8) {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:auth',
              'title': 'Forbidden',
              'status': 403,
              'detail': 'revoked',
              'code': 'aifina.auth.permission_denied',
              'category': 'auth',
              'retryable': false,
            },
          );
        }
        return (
          statusCode: 200,
          body: _shell(
            orgId: activeOrg,
            orgTitle: activeOrg == _orgA ? 'Фирма А' : 'Фирма Б',
            roles: const <String>['chief_accountant', 'owner'],
            activeRole: activeRole,
          ),
        );
      }
      if (path == '/api/v1/personas/activate') {
        final target = (jsonDecode(bodyJson ?? '{}') as PersonaJson)['targetPersona'] as String;
        activateTargets.add(target);
        activeRole = target;
        return (statusCode: 200, body: <String, Object?>{'activeRole': target});
      }
      if (path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': activeOrg,
            'orgTitle': activeOrg == _orgA ? 'Фирма А' : 'Фирма Б',
            'permissionsVersion': 'p7',
            'screen': chiefPage,
            'drafts': <PersonaJson>[
              _draft(
                id: activeOrg == _orgA ? _doc184 : _docB184,
                orgId: activeOrg,
                number: activeOrg == _orgA ? 'УПД №184 А' : 'УПД №184 Б',
              ),
            ],
          },
        );
      }
      if (path == '/api/v1/ui/screens/studio.owner_cockpit') {
        if (holdOwnerLoad) {
          return delayedOwnerLoad.future;
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': activeOrg,
            'permissionsVersion': 'p7',
            'screen': ownerPage,
          },
        );
      }
      if (path == '/api/v1/ui/command-palette/search') {
        final req = jsonDecode(bodyJson ?? '{}') as PersonaJson;
        final q = ((req['query'] as String?) ?? '').toLowerCase();
        final cur = req['cursor'] as String?;
        if (revokeP8) {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:auth',
              'title': 'Forbidden',
              'status': 403,
              'detail': 'revoked',
              'code': 'aifina.auth.permission_denied',
              'category': 'auth',
              'retryable': false,
            },
          );
        }
        if (cur != null && return409OnCursor) {
          return (
            statusCode: 409,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:search',
              'title': 'Cursor mismatch',
              'status': 409,
              'detail': 'cursor scope mismatch',
              'code': 'aifina.search.cursor_scope_mismatch',
              'category': 'conflict',
              'retryable': false,
            },
          );
        }
        if (q == 'кедр') {
          return delayedKedr.future;
        }
        if (q == 'чужой_орг') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgB,
              role: activeRole,
              directionScope: activeDir,
              items: <PersonaJson>[_docItem(_docB184, 'ЧУЖОЙ_ОРГ_Б_НЕЛЬЗЯ')],
            ),
          );
        }
        if (q == 'скрытое_напр') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: activeOrg,
              role: activeRole,
              directionScope: 'dir_hidden',
              items: <PersonaJson>[_docItem(_doc183, 'СКРЫТОЕ_НАПРАВЛЕНИЕ_НЕЛЬЗЯ')],
            ),
          );
        }
        if (q == 'поздн_напр') {
          return delayedDirMain.future;
        }
        if (q == 'поздн_роль') {
          return delayedBeforeRole.future;
        }
        if (q == 'порт') {
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: activeOrg,
              role: activeRole,
              directionScope: activeDir,
              nextCursor: 'cur_port_1',
              items: <PersonaJson>[_docItem(_doc182, 'Порт · Документ')],
            ),
          );
        }
        if (q == 'альфа' && activeOrg == _orgA) {
          orgASearchCount++;
          if (orgASearchCount == 1) {
            return delayedOrgA1.future;
          }
          return (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: activeRole,
              directionScope: activeDir,
              items: <PersonaJson>[_docItem(_doc184, 'Альфа · Свежий')],
            ),
          );
        }
        return (
          statusCode: 200,
          body: _searchRespV1(
            orgId: activeOrg,
            role: activeRole,
            directionScope: activeDir,
            status: 'empty',
            items: const <PersonaJson>[],
          ),
        );
      }
      return (statusCode: 404, body: <String, Object?>{});
    });

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        directionId: activeDir,
        moduleEpoch: 'm_v3',
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();

    // 1. Delay "Кедр", submit "Порт", then resolve late "Кедр".
    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'Кедр');
    await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
    await t.pump();
    await _submitGlobalSearch(t, 'Порт');
    expect(find.textContaining('Порт · Документ'), findsOneWidget);

    delayedKedr.complete((
      statusCode: 200,
      body: _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        directionScope: activeDir,
        items: <PersonaJson>[_docItem(_doc181, 'СТАРЫЙ_КЕДР_НЕЛЬЗЯ')],
      ),
    ));
    await t.pumpAndSettle();
    expect(find.textContaining('СТАРЫЙ_КЕДР_НЕЛЬЗЯ'), findsNothing);
    expect(find.textContaining('Порт · Документ'), findsOneWidget);

    // 2. Foreign orgId (_orgB) and hidden directionScope responses are dropped immediately.
    await _submitGlobalSearch(t, 'чужой_орг');
    expect(find.textContaining('ЧУЖОЙ_ОРГ_Б_НЕЛЬЗЯ'), findsNothing);
    await _submitGlobalSearch(t, 'скрытое_напр');
    expect(find.textContaining('СКРЫТОЕ_НАПРАВЛЕНИЕ_НЕЛЬЗЯ'), findsNothing);

    // 3. Re-submit "Порт", then verify stale cursor 409 drops cursor and shows restart CTA.
    await _submitGlobalSearch(t, 'Порт');
    expect(find.textContaining('Порт · Документ'), findsOneWidget);
    return409OnCursor = true;
    await t.tap(find.byKey(const ValueKey('global_palette_load_more_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('global_palette_cursor_mismatch')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_restart_btn')), findsOneWidget);
    expect(find.textContaining('Порт · Документ'), findsNothing);
    return409OnCursor = false;

    // 4. Switch directionId (dir_main -> dir_other) wipes query/results and fences delayed dir_main reply.
    await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'поздн_напр');
    await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
    await t.pump();
    activeDir = 'dir_other';
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        directionId: activeDir,
        moduleEpoch: 'm_v3',
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    expect(
      t.widget<AfTextField>(find.byKey(const ValueKey('global_palette_query_field'))).controller?.text,
      isEmpty,
    );
    expect(find.byKey(const ValueKey('global_palette_notice')), findsOneWidget);
    delayedDirMain.complete((
      statusCode: 200,
      body: _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        directionScope: 'dir_main',
        items: <PersonaJson>[_docItem(_doc183, 'ПОЗДНЕЕ_НАПРАВЛЕНИЕ_НЕЛЬЗЯ')],
      ),
    ));
    await t.pumpAndSettle();
    expect(find.textContaining('ПОЗДНЕЕ_НАПРАВЛЕНИЕ_НЕЛЬЗЯ'), findsNothing);

    // 5. Switch moduleEpoch m_v3 -> m_v4 invalidates prior results.
    await _submitGlobalSearch(t, 'Порт');
    expect(find.textContaining('Порт · Документ'), findsOneWidget);
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        directionId: activeDir,
        moduleEpoch: 'm_v4',
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('Порт · Документ'), findsNothing);
    expect(find.byKey(const ValueKey('global_palette_notice')), findsOneWidget);

    // 6. Org switch A -> B -> A with delayed response from first A.
    await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'Альфа');
    await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
    await t.pump();

    activeOrg = _orgB;
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgB,
        directionId: activeDir,
        moduleEpoch: 'm_v4',
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();

    activeOrg = _orgA;
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        directionId: activeDir,
        moduleEpoch: 'm_v4',
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();
    await _submitGlobalSearch(t, 'Альфа');
    expect(find.textContaining('Альфа · Свежий'), findsOneWidget);

    delayedOrgA1.complete((
      statusCode: 200,
      body: _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        directionScope: activeDir,
        items: <PersonaJson>[_docItem(_doc181, 'УСТАРЕВШАЯ_АЛЬФА_A1')],
      ),
    ));
    await t.pumpAndSettle();
    expect(find.textContaining('УСТАРЕВШАЯ_АЛЬФА_A1'), findsNothing);
    expect(find.textContaining('Альфа · Свежий'), findsOneWidget);

    // 7. Role switch chief_accountant -> owner with delayed search reply AND held owner load:
    // palette query/results must clear immediately in resetSelection() before owner load finishes.
    await t.enterText(find.byKey(const ValueKey('global_palette_query_field')), 'поздн_роль');
    await t.tap(find.byKey(const ValueKey('global_palette_submit_btn')));
    await t.pump();
    holdOwnerLoad = true;
    await t.tap(find.text('Руководитель'));
    await t.pump();
    await t.pump();
    expect(activateTargets, <String>['owner']);
    expect(find.byKey(const ValueKey('global_palette_panel')), findsNothing);
    expect(find.textContaining('Альфа · Свежий'), findsNothing);
    expect(find.textContaining('поздн_роль'), findsNothing);

    delayedBeforeRole.complete((
      statusCode: 200,
      body: _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        directionScope: activeDir,
        items: <PersonaJson>[_docItem(_doc181, 'ПОЗДНИЙ_ОТВЕТ_ПРЕЖНЕЙ_РОЛИ')],
      ),
    ));
    await t.pump();
    expect(find.textContaining('ПОЗДНИЙ_ОТВЕТ_ПРЕЖНЕЙ_РОЛИ'), findsNothing);

    delayedOwnerLoad.complete((
      statusCode: 200,
      body: <String, Object?>{
        'orgId': _orgA,
        'permissionsVersion': 'p7',
        'screen': ownerPage,
      },
    ));
    holdOwnerLoad = false;
    await t.pumpAndSettle();
    expect(find.textContaining('ПОЗДНИЙ_ОТВЕТ_ПРЕЖНЕЙ_РОЛИ'), findsNothing);
    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();
    expect(
      t.widget<AfTextField>(find.byKey(const ValueKey('global_palette_query_field'))).controller?.text,
      isEmpty,
    );

    // 8. Revocation p8 wipes previous query text and results; help remains accessible.
    await _submitGlobalSearch(t, 'Альфа');
    expect(find.textContaining('Альфа · Свежий'), findsOneWidget);
    revokeP8 = true;
    await _submitGlobalSearch(t, 'Альфа');
    expect(find.textContaining('Альфа · Свежий'), findsNothing);
    expect(find.byKey(const ValueKey('shell_global_search_toggle')), findsNothing);
    expect(find.byKey(const ValueKey('shell_help_toggle')), findsOneWidget);
    expect(find.textContaining('Альфа'), findsNothing);
  });

  testWidgets('Empty, incomplete, legacy scope notice, and open-row refusal re-reads & returns focus to search', (t) async {
    addTearDown(t.view.reset);
    await _setSurfaceSize(t, 1366);

    var mode = 'empty';
    var openFails = false;
    var searchCount = 0;
    final chiefPage = _chiefScreen();
    final api = _httpApi(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      final path = uri.path;
      if (path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _shell(
            orgId: _orgA,
            orgTitle: 'ООО «Север»',
            roles: const <String>['chief_accountant'],
            activeRole: 'chief_accountant',
          ),
        );
      }
      if (path == '/api/v1/ui/screens/studio.chief_workbench') {
        if (openFails && (uri.queryParameters['after'] ?? '').startsWith('=')) {
          return (
            statusCode: 503,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:unavailable',
              'title': 'Unavailable',
              'status': 503,
              'detail': 'upstream down',
              'code': 'aifina.infra.upstream_unavailable',
              'category': 'infra',
              'retryable': true,
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _orgA,
            'permissionsVersion': 'p7',
            'screen': chiefPage,
            'drafts': const <PersonaJson>[],
          },
        );
      }
      if (path == '/api/v1/ui/command-palette/search') {
        searchCount++;
        return switch (mode) {
          'empty' => (
            statusCode: 200,
            body: _searchRespV1(orgId: _orgA, role: 'chief_accountant', status: 'empty', items: const <PersonaJson>[]),
          ),
          'incomplete' => (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              status: 'incomplete',
              items: <PersonaJson>[_docItem(_doc184, 'Частичный результат')],
            ),
          ),
          'legacy' => (
            statusCode: 200,
            body: <String, Object?>{
              'items': <PersonaJson>[
                <String, Object?>{'id': _doc184, 'label': 'Черновик №184'},
              ],
            },
          ),
          _ => (
            statusCode: 200,
            body: _searchRespV1(
              orgId: _orgA,
              role: 'chief_accountant',
              items: <PersonaJson>[_docItem(_doc184, 'Исчезнувший №184')],
            ),
          ),
        };
      }
      return (statusCode: 404, body: <String, Object?>{});
    });

    await t.pumpWidget(
      AfDualPersonaShell(api: api, orgId: _orgA, account: const Text('account')),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();

    // Empty state
    mode = 'empty';
    await _submitGlobalSearch(t, 'нет');
    expect(find.byKey(const ValueKey('global_palette_empty')), findsOneWidget);

    // Incomplete state
    mode = 'incomplete';
    await _submitGlobalSearch(t, 'часть');
    expect(find.byKey(const ValueKey('global_palette_incomplete')), findsOneWidget);

    // Legacy response shows explicit scope limitation
    mode = 'legacy';
    await _submitGlobalSearch(t, '184');
    expect(find.byKey(const ValueKey('global_palette_legacy_notice')), findsOneWidget);

    // Open-row failure (503) re-reads targets and returns focus to search field
    mode = 'ok';
    openFails = true;
    await _submitGlobalSearch(t, '184');
    final countBeforeOpen = searchCount;
    await t.tap(find.byKey(const ValueKey('global_palette_row_$_doc184')));
    await t.pumpAndSettle();
    expect(searchCount, greaterThan(countBeforeOpen));
    expect(find.byKey(const ValueKey('global_palette_error')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_help_btn')), findsOneWidget);
    final field = t.widget<AfTextField>(find.byKey(const ValueKey('global_palette_query_field')));
    expect(field.focusNode?.hasFocus, isTrue);
  });

  testWidgets('1365 / 1366 / 1367 px preserves palette draft & results; pause wipes pages and search text', (t) async {
    addTearDown(t.view.reset);
    await _setSurfaceSize(t, 1365);

    var holdResumeShell = false;
    final resumeShell = Completer<({int statusCode, Map<String, Object?> body})>();
    final chiefPage = _chiefScreen();
    final api = _httpApi(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      final path = uri.path;
      if (path == '/api/v1/ui/shell') {
        if (holdResumeShell) return resumeShell.future;
        return (
          statusCode: 200,
          body: _shell(
            orgId: _orgA,
            orgTitle: 'ООО «Кедр»',
            roles: const <String>['chief_accountant'],
            activeRole: 'chief_accountant',
          ),
        );
      }
      if (path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _orgA,
            'permissionsVersion': 'p7',
            'screen': chiefPage,
            'drafts': <PersonaJson>[_draft(id: _doc184, orgId: _orgA, number: 'УПД №184')],
          },
        );
      }
      if (path == '/api/v1/ui/command-palette/search') {
        return (
          statusCode: 200,
          body: _searchRespV1(
            orgId: _orgA,
            role: 'chief_accountant',
            items: <PersonaJson>[_docItem(_doc184, '184 · Поставка · Кедр')],
          ),
        );
      }
      return (statusCode: 404, body: <String, Object?>{});
    });

    await t.pumpWidget(
      AfDualPersonaShell(api: api, orgId: _orgA, account: const Text('account')),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_narrow_scroll')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('shell_global_search_toggle')));
    await t.pumpAndSettle();
    await _submitGlobalSearch(t, 'Кедр');
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);

    // Resize 1365 -> 1366 -> 1367 px keeps query and result row.
    await _setSurfaceSize(t, 1366);
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);
    expect(
      t.widget<AfTextField>(find.byKey(const ValueKey('global_palette_query_field'))).controller?.text,
      'Кедр',
    );

    await _setSurfaceSize(t, 1367);
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('global_palette_row_$_doc184')), findsOneWidget);

    // Pause / collapse wipes pages and palette text before the first frame rendered on resume.
    // (Flutter disables frame scheduling while lifecycleState == paused.)
    holdResumeShell = true;
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pump();
    expect(find.byKey(const ValueKey('global_palette_panel')), findsNothing);
    expect(find.textContaining('184 · Поставка · Кедр'), findsNothing);
    expect(find.textContaining('УПД №184'), findsNothing);
    expect(find.byKey(const ValueKey('shell_loading_state')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_help_toggle')), findsOneWidget);

    resumeShell.complete((
      statusCode: 200,
      body: _shell(
        orgId: _orgA,
        orgTitle: 'ООО «Кедр»',
        roles: const <String>['chief_accountant'],
        activeRole: 'chief_accountant',
      ),
    ));
    await t.pumpAndSettle();
    // Palette remains cleared after resume verification (no stale query text restored).
    expect(find.byKey(const ValueKey('global_palette_panel')), findsNothing);
    expect(find.textContaining('184 · Поставка · Кедр'), findsNothing);
  });

  test('NativePersonaTransport percent-encodes space and ? strictly for studio.palette.v1', () async {
    final invoker = _RecordingNativeInvoker();
    final transport = NativePersonaTransport(FrbNativeTransport(invoker));
    final resp = await transport.searchPaletteV1(query: 'Кедр ?', limit: 3);
    expect(resp['schemaVersion'], 'aifina.search/v1');
    expect(invoker.fetchedScreens, hasLength(1));
    final called = invoker.fetchedScreens.single;
    expect(called, startsWith('studio.palette.v1?'));
    expect(called, contains('schemaVersion=aifina.search%2Fv1'));
    expect(called, contains('query=%D0%9A%D0%B5%D0%B4%D1%80%20%3F'));
    expect(called, isNot(contains('+')));
    expect(called, contains('limit=3'));
  });

  test('GlobalPaletteSession validates canonical directionScope and foreign org/role fencing', () {
    expect(canonicalDirectionScope(' dir_b , dir_a , dir_b '), 'dir_a,dir_b');
    expect(canonicalDirectionScope(' * '), '*');
    expect(canonicalDirectionScope('   '), '');

    final session = GlobalPaletteSession()
      ..switchContext(
        orgId: _orgA,
        role: 'chief_accountant',
        permissionsVersion: 'p7',
        moduleEpoch: 'm_v3',
        directionScope: 'dir_b, dir_a',
      );

    // Matching canonical direction scope (reordered) is accepted.
    final t1 = session.beginSearch('Кедр');
    final okPage = GlobalPalettePage.parse(
      _searchRespV1(
        orgId: _orgA,
        role: 'chief_accountant',
        directionScope: 'dir_a,dir_b',
        items: <PersonaJson>[_docItem(_doc184, '184 · Поставка · Кедр')],
      ),
      activeRole: 'chief_accountant',
    );
    expect(
      session.acceptResponse(
        t1,
        okPage,
        expectedOrgId: _orgA,
        expectedRole: 'chief_accountant',
        expectedPermissionsVersion: 'p7',
        expectedDirectionScope: 'dir_b, dir_a',
      ),
      isTrue,
    );
    expect(session.items.map((e) => e.key), <String>[_doc184]);

    // Mismatched directionScope (dir_hidden, *, empty) and foreign orgId/role are dropped.
    for (final badDir in <String>['dir_hidden', '*', '']) {
      final ticket = session.beginSearch('Кедр');
      final badPage = GlobalPalettePage.parse(
        _searchRespV1(
          orgId: _orgA,
          role: 'chief_accountant',
          directionScope: badDir,
          items: <PersonaJson>[_docItem(_doc181, 'BAD_DIR')],
        ),
        activeRole: 'chief_accountant',
      );
      expect(
        session.acceptResponse(
          ticket,
          badPage,
          expectedOrgId: _orgA,
          expectedRole: 'chief_accountant',
          expectedPermissionsVersion: 'p7',
          expectedDirectionScope: 'dir_a,dir_b',
        ),
        isFalse,
      );
      expect(session.items.where((e) => e.label == 'BAD_DIR'), isEmpty);
    }

    final tOrg = session.beginSearch('Кедр');
    final foreignOrgPage = GlobalPalettePage.parse(
      _searchRespV1(
        orgId: _orgB,
        role: 'chief_accountant',
        directionScope: 'dir_a,dir_b',
        items: <PersonaJson>[_docItem(_docB184, 'FOREIGN_ORG')],
      ),
      activeRole: 'chief_accountant',
    );
    expect(
      session.acceptResponse(
        tOrg,
        foreignOrgPage,
        expectedOrgId: _orgA,
        expectedRole: 'chief_accountant',
        expectedPermissionsVersion: 'p7',
        expectedDirectionScope: 'dir_a,dir_b',
      ),
      isFalse,
    );
    expect(session.items, isEmpty);

    // Direction switch bumps epoch and wipes query/results/cursor/selection.
    session.setQueryDraft('Кедр');
    final epochBefore = session.contextEpoch;
    session.updateDirectionScope('dir_c');
    expect(session.contextEpoch, greaterThan(epochBefore));
    expect(session.activeDirectionScope, 'dir_c');
    expect(session.query, isEmpty);
    expect(session.items, isEmpty);
    expect(session.nextCursor, isNull);
    expect(session.selectedKey, isEmpty);
  });
}
