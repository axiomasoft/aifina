import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgLocal = 'org_01J00000000000000000000L0C';
const _period = '2026-12-01 — 2026-12-30';
const _basisAmountMinor = '-12000000';
const _secretDoc = 'СЕКРЕТНЫЙ_ДОКУМЕНТ_ИНН_7707083893';
const _secretReason = 'Конфиденциальная причина переписки';

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _shellPayload({
  String orgId = _orgA,
  String orgTitle = 'ООО «Тест»',
  String role = 'owner',
  String freshness = 'Снимок s7 · 2026-12-21',
  List<PersonaJson>? customDestinations,
}) {
  final destinations =
      customDestinations ??
      <PersonaJson>[
        {
          'role': 'owner',
          'screenKey': 'studio.owner_cockpit',
          'title': 'Руководитель',
          'navSections': ['cockpit', 'cash'],
        },
        {
          'role': 'chief_accountant',
          'screenKey': 'studio.chief_workbench',
          'title': 'Главный бухгалтер',
          'navSections': ['ledger', 'primary_docs'],
        },
      ];
  return {
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': _period,
    'freshness': freshness,
    'active': destinations.firstWhere((d) => d['role'] == role),
    'destinations': destinations,
  };
}

PersonaJson _formScreen({String orgId = _orgA}) => {
  'orgId': orgId,
  'screen': {
    'document': {
      'schemaJson': {
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'test.name_form',
        'title': 'Карточка контрагента',
        'root': {
          'component': 'AfPage',
          'id': 'page_name',
          'children': [
            {
              'component': 'AfForm',
              'id': 'form_name',
              'children': [
                {'component': 'AfField', 'id': 'company_name', 'label': 'Имя компании'},
              ],
            },
          ],
        },
      },
    },
  },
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

/// Simulated durable server-side reversal store verifying exact business-effect counts
/// (not just HTTP POST counts).
class _SimulatedReversalStore {
  final Map<String, PersonaJson> byKey = <String, PersonaJson>{};
  final List<PersonaJson> committedEffects = <PersonaJson>[];

  PersonaJson commitIfAbsent({required String idempotencyKey, required String entryId, required String date}) {
    final existing = byKey[idempotencyKey];
    if (existing != null) return existing;
    final rec = <String, Object?>{
      'cmdReceiptId': 'rcp_${byKey.length + 1}',
      'idempotencyKey': idempotencyKey,
      'aggregateId': 'jrn_01JST0RN00000000000000000${byKey.length + 1}',
      'entryId': entryId,
      'occurredOn': date,
      'basisMinor': _basisAmountMinor,
    };
    byKey[idempotencyKey] = rec;
    committedEffects.add(rec);
    return rec;
  }
}

/// Real local-mode native bridge stub serving its own local database with 0 network calls.
class _LocalDbNativeInvoker implements NativeRustBridgeInvoker {
  _LocalDbNativeInvoker({this.failSchema = false});
  final bool failSchema;
  int localReads = 0;

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelope) async =>
      fail('unexpected native write');

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    localReads++;
    if (failSchema) throw const SocketException('local store locked');
    if (schemaId == 'studio.shell') {
      return _shellPayload(
        orgId: _orgLocal,
        orgTitle: 'ООО «Локальная База»',
        role: 'owner',
        freshness: 'Локальная база · 2026-12-21',
      );
    }
    if (schemaId == 'onboarding.profile') {
      return {
        'help': {
          'workspace': ['Локальная справка из собственной базы доступна без сети.'],
        },
      };
    }
    if (schemaId == 'studio.owner_cockpit') {
      return {
        'orgId': _orgLocal,
        'period': _period,
        'freshness': 'Локальная база · 2026-12-21',
        'screen': _ownerScreen(),
      };
    }
    return {'orgId': _orgLocal, 'screen': _ownerScreen()};
  }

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

Future<void> _sendShiftR(WidgetTester t, {String? character}) async {
  await t.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await t.sendKeyEvent(LogicalKeyboardKey.keyR, character: character);
  await t.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await t.pumpAndSettle();
}

String _fieldText(WidgetTester t, int index) {
  final finder = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(index);
  return t.widget<EditableText>(finder).controller.text;
}

void main() {
  testWidgets('Typing Cyrillic К in search, name, and reason never toggles correction; visible button and outside Shift+R work', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    int writes = 0;
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (method == 'POST' && uri.path.contains('/commands/')) {
        writes++;
        return (statusCode: 200, body: {'aggregateId': 'jrn_unexpected'});
      }
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellPayload(role: 'chief_accountant'));
      }
      if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (
          statusCode: 200,
          body: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [
              {'id': 'doc-1', 'date': '2026-12-20', 'number': '№1', 'resources': <String, Object?>{}, 'ocrBoxes': <Object?>[], 'lines': <Object?>[]},
            ],
          },
        );
      }
      if (uri.path == '/api/v1/ui/command-palette/search') {
        return (statusCode: 200, body: {'items': <Object?>[]});
      }
      if (uri.path == '/api/v1/ui/screens/studio.other') {
        return (statusCode: 200, body: _formScreen());
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // 1. Search field (Command palette): typing 'К' (Shift+KeyR) MUST NOT open correction panel.
    await t.tap(find.text('Command palette'));
    await t.pumpAndSettle();
    final searchField = find.byType(EditableText).first;
    await t.tap(searchField);
    await t.pump();
    await _sendShiftR(t, character: 'К');
    expect(find.text('Исправить документ'), findsNothing);
    expect(writes, 0);

    // Close palette and open correction via visible button (no Shift+R needed).
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_correction_toggle')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(find.text('Исправить документ'), findsOneWidget);

    // 2. Reason field inside CorrectionPanel: typing 'К' MUST NOT close the panel.
    final reasonField = find.descendant(
      of: find.byType(CorrectionPanel),
      matching: find.byType(EditableText),
    ).last;
    await t.tap(reasonField);
    await t.pump();
    await _sendShiftR(t, character: 'К');
    expect(find.text('Исправить документ'), findsOneWidget);
    expect(writes, 0);

    // Close via visible button.
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(find.text('Исправить документ'), findsNothing);

    // 3. Name field inside AfFormRenderer: typing 'К' MUST NOT open correction panel.
    final nameApi = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (method == 'POST' && uri.path.contains('/commands/')) {
        writes++;
        return (statusCode: 200, body: {'aggregateId': 'jrn_unexpected'});
      }
      if (uri.path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: {
            'orgId': _orgA,
            'active': {'role': 'custom_editor', 'screenKey': 'studio.other', 'title': 'Оператор'},
            'destinations': [
              {'role': 'custom_editor', 'screenKey': 'studio.other', 'title': 'Оператор'},
            ],
          },
        );
      }
      return (statusCode: 200, body: _formScreen());
    });
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('name_shell'), api: nameApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    final nameField = find.byType(EditableText).first;
    await t.tap(nameField);
    await t.pump();
    await _sendShiftR(t, character: 'К');
    expect(find.text('Исправить документ'), findsNothing);
    expect(writes, 0);

    // 4. Outside any text input (focus on the shell itself), Shift+R still opens correction panel.
    Focus.of(t.element(find.byKey(const ValueKey('shell_context_bar')))).requestFocus();
    await t.pump();
    await _sendShiftR(t);
    expect(find.text('Исправить документ'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Pre-menu AifinaApp bootstrap failure exposes local help, safe support ref, and recovers on retry (L16A-03)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final schemaJson = jsonDecode(
      File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
    ) as PersonaJson;
    final minimalSchema = UiSchemaV2.fromValidatedJson({
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'ledger.manual_memo',
      'title': 'Мемориальный ордер',
      'root': {'component': 'AfPage', 'id': 'p_root', 'children': <Object?>[]},
    });
    final okApi = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(role: 'owner'));
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': Map<String, Object?>.from(schemaJson['owner'] as PersonaJson)});
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    int retries = 0;
    await t.pumpWidget(
      AifinaApp(
        session: const BootstrappedAifinaClient(
          orgId: _orgA,
          writeMode: 'CLOUD',
          unlockProblem: ProblemDetails(
            type: 'urn:aifina:problem:transport:unavailable',
            code: 'aifina.transport.unavailable',
            status: 503,
            title: _secretDoc,
            detail: _secretDoc,
            traceId: 'req-pre-menu-01',
            retryable: true,
          ),
        ),
        onRetryBootstrap: () async {
          retries++;
          return BootstrappedAifinaClient(
            orgId: _orgA,
            writeMode: 'CLOUD',
            initialSchema: minimalSchema,
            personaTransport: okApi,
          );
        },
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('app_pre_menu_error')), findsOneWidget);
    expect(find.text('aifina.transport.unavailable'), findsOneWidget);
    expect(find.text('Код обращения · req-pre-menu-01'), findsOneWidget);
    expect(find.textContaining('Режим · Сеть. Разрешённый снимок отсутствует'), findsOneWidget);
    expect(find.textContaining(_secretDoc), findsNothing);

    await t.tap(find.byKey(const ValueKey('app_pre_menu_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('shell_local_help_card')),
        matching: find.textContaining('Код обращения · req-pre-menu-01'),
      ),
      findsOneWidget,
    );
    expect(find.textContaining(_secretDoc), findsNothing);

    // Unsafe traceId with PII must be stripped on pre-menu launch screen.
    await t.pumpWidget(
      const AifinaApp(
        key: ValueKey('unsafe_pre_menu'),
        session: BootstrappedAifinaClient(
          orgId: _orgA,
          writeMode: 'CLOUD',
          unlockProblem: ProblemDetails(
            type: 'urn:aifina:problem:transport:unavailable',
            code: 'aifina.transport.unavailable',
            status: 503,
            title: _secretDoc,
            detail: _secretDoc,
            traceId: 'req $_secretDoc',
            retryable: true,
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('app_pre_menu_support_ref')), findsNothing);
    expect(find.textContaining(_secretDoc), findsNothing);

    // Recovering connection via retry mounts AfDualPersonaShell cleanly.
    await t.pumpWidget(
      AifinaApp(
        key: const ValueKey('recovering_pre_menu'),
        session: const BootstrappedAifinaClient(
          orgId: _orgA,
          writeMode: 'CLOUD',
          unlockProblem: ProblemDetails(
            type: 'urn:aifina:problem:transport:unavailable',
            code: 'aifina.transport.unavailable',
            status: 503,
            title: 'Service unavailable',
            detail: _secretDoc,
            traceId: 'req-pre-menu-02',
            retryable: true,
          ),
        ),
        onRetryBootstrap: () async {
          retries++;
          return BootstrappedAifinaClient(
            orgId: _orgA,
            writeMode: 'CLOUD',
            initialSchema: minimalSchema,
            personaTransport: okApi,
          );
        },
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('app_pre_menu_retry_btn')));
    await t.pumpAndSettle();
    expect(retries, 1);
    expect(find.byType(AfDualPersonaShell), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Local DB reads own data offline while cloud network error exposes safe local help (L16A-06)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // 1. Accessible local DB (NativePersonaTransport) reads its own org/period/data offline.
    final localInvoker = _LocalDbNativeInvoker();
    final nativeApi = NativePersonaTransport(FrbNativeTransport(localInvoker));
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('local_ok_shell'), api: nativeApi, orgId: _orgLocal, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(localInvoker.localReads, greaterThanOrEqualTo(3));
    expect(find.textContaining('ООО «Локальная База»'), findsOneWidget);
    expect(find.textContaining(_period), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_error_banner')), findsNothing);
    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pumpAndSettle();
    expect(find.textContaining('Локальная справка из собственной базы доступна без сети.'), findsOneWidget);

    // 2. Shell error before menu loads in network mode shows safe code, support ref, and local help.
    final networkApi = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      return (
        statusCode: 503,
        body: {
          'code': 'aifina.transport.unavailable',
          'title': _secretDoc,
          'detail': _secretDoc,
          'traceId': 'req-l16a-001',
          'retryable': true,
        },
      );
    });
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('net_err_shell'), api: networkApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    expect(find.text('aifina.transport.unavailable'), findsOneWidget);
    expect(find.text('Код обращения · req-l16a-001'), findsOneWidget);
    expect(find.textContaining('Режим · Сеть. Разрешённый снимок отсутствует'), findsOneWidget);
    expect(find.textContaining(_secretDoc), findsNothing);
    await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(find.textContaining('Код обращения · req-l16a-001'), findsWidgets);

    // 3. Locked local DB error clearly states local mode.
    final lockedNative = NativePersonaTransport(FrbNativeTransport(_LocalDbNativeInvoker(failSchema: true)));
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('local_err_shell'), api: lockedNative, orgId: _orgLocal, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.textContaining('Режим · Локальная база. Своя база доступна без сети.'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Shell owns pending write across panel close, preserves draft, handles post-commit drop and real studio.journal 422/no-receipt contract (L16A-01, L16A-02, L16A-04, L16A-06)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final store = _SimulatedReversalStore();
    int stornoWrites = 0;
    int journalReads = 0;
    final seenKeys = <String>[];
    final pendingResponse = Completer<({int statusCode, Map<String, Object?> body})>();
    String journalMode = 'offline_read'; // offline_read -> incompatible_422 -> real_journal_no_receipt

    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellPayload(role: 'owner'));
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        stornoWrites++;
        final key = headers['Idempotency-Key'] ?? '';
        seenKeys.add(key);
        final decoded = jsonDecode(bodyJson ?? '{}') as PersonaJson;
        // Commit in durable store BEFORE response drops!
        store.commitIfAbsent(
          idempotencyKey: key,
          entryId: decoded['entryId'] as String? ?? '',
          date: decoded['occurredOn'] as String? ?? '',
        );
        return pendingResponse.future;
      }
      if (method == 'GET' && uri.path == '/api/v1/ui/screens/studio.journal') {
        journalReads++;
        final after = uri.queryParameters['after'] ?? '';
        if (journalMode == 'offline_read') throw const SocketException('still offline');
        if (journalMode == 'incompatible_422' || !after.startsWith('doc_')) {
          // Real backend contract: crates/aifina-docs/src/storage.rs parses filter_id as DocumentId.
          return (
            statusCode: 422,
            body: {'code': 'aifina.validation.invalid_payload', 'detail': 'invalid document id'},
          );
        }
        // Real backend contract: crates/aifina-docs/src/workbench.rs returns journalEntryId only.
        return (
          statusCode: 200,
          body: {'journalEntryId': 'jrn_01JST0RN000000000000000001'},
        );
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Verify context: org, period, basis amount.
    expect(find.textContaining('ООО «Тест»'), findsOneWidget);
    expect(find.textContaining(_period), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);

    // Fill draft, close to help, reopen -> ALL 3 draft fields preserved (L16A-04).
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000001');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), _secretReason);
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(_fieldText(t, 0), 'jrn_01J000000000000000000001');
    expect(_fieldText(t, 1), '2026-12-21');
    expect(_fieldText(t, 2), _secretReason);

    // Submit while server holds response in flight (already committed in store!).
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pump();
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    final attemptKey = seenKeys.single;
    expect(attemptKey, startsWith('cmd_'));

    // Unmount CorrectionPanel by switching to Help while PENDING (L16A-01).
    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pump();
    expect(find.byType(CorrectionPanel), findsNothing);
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(find.textContaining('Исправление записи (сторно) · Проверяем результат · $attemptKey'), findsOneWidget);
    expect(find.textContaining(_secretReason), findsNothing);

    // Reopen CorrectionPanel while STILL pending -> button MUST stay disabled, key and draft intact!
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pump();
    expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
    expect(find.textContaining('Ключ операции · $attemptKey'), findsOneWidget);
    expect(_fieldText(t, 0), 'jrn_01J000000000000000000001');
    expect(_fieldText(t, 1), '2026-12-21');
    expect(_fieldText(t, 2), _secretReason);

    // Unmount again BEFORE delayed 504 timeout resolves -> shell MUST receive it!
    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pump();
    pendingResponse.completeError(
      const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        status: 504,
        title: 'Timeout',
        detail: _secretDoc,
        traceId: 'req-storno-timeout',
        retryable: true,
      ),
    );
    await t.pumpAndSettle();

    // Reopen CorrectionPanel -> transitioned cleanly to uncertain with traceId, original key, and draft!
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('correction_reconcile_btn')), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
    expect(find.textContaining('Ключ операции · $attemptKey'), findsOneWidget);
    expect(find.textContaining('Код обращения · req-storno-timeout'), findsWidgets);
    expect(find.textContaining(_secretDoc), findsNothing);
    expect(_fieldText(t, 0), 'jrn_01J000000000000000000001');
    expect(_fieldText(t, 1), '2026-12-21');
    expect(_fieldText(t, 2), _secretReason);
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));

    // Reconcile while offline -> stays uncertain, 0 extra writes.
    journalMode = 'offline_read';
    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 1);
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    expect(find.textContaining('Нет связи — повтор не выполнялся'), findsOneWidget);

    // Reconcile against real backend studio.journal returning 422 for non-DocumentId (L16A-02).
    journalMode = 'incompatible_422';
    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 2);
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    expect(find.textContaining('Контракт чтения studio.journal требует DocumentId'), findsOneWidget);
    expect(find.textContaining('Состояние · Проверяем результат'), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
    expect(t.takeException(), isNull);
  });

  testWidgets('studio.journal returning only journalEntryId (real doc_ shape) never falsely confirms (L16A-02)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final store = _SimulatedReversalStore();
    int stornoWrites = 0;
    int journalReads = 0;
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(role: 'owner'));
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        stornoWrites++;
        store.commitIfAbsent(idempotencyKey: headers['Idempotency-Key'] ?? '', entryId: 'doc_01J000000000000000000001', date: '2026-12-21');
        return (statusCode: 200, body: <String, Object?>{}); // Incomplete receipt -> uncertain.
      }
      if (method == 'GET' && uri.path == '/api/v1/ui/screens/studio.journal') {
        journalReads++;
        expect(uri.queryParameters['after'], 'doc_01J000000000000000000001');
        return (statusCode: 200, body: {'journalEntryId': 'jrn_01JST0RN000000000000000001'});
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'doc_01J000000000000000000001');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), 'Сверка по DocumentId');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    expect(find.byKey(const ValueKey('correction_reconcile_btn')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 1);
    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    expect(find.textContaining('сверка квитанции по ключу недоступна'), findsWidgets);
    expect(find.textContaining('Состояние · Проверяем результат'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Malformed HTTP 200 response after commit keeps attempt key and blocks duplicate write (L16A-05)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final store = _SimulatedReversalStore();
    int stornoWrites = 0;
    final seenKeys = <String>[];
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(role: 'owner'));
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        stornoWrites++;
        final key = headers['Idempotency-Key'] ?? '';
        seenKeys.add(key);
        store.commitIfAbsent(idempotencyKey: key, entryId: 'jrn_01J000000000000000000099', date: '2026-12-21');
        throw const ProblemDetails(
          type: 'urn:aifina:problem:client:invalid-response',
          code: 'aifina.client.invalid_response',
          status: 200,
          title: 'Invalid server response',
          detail: 'HTTP 200: response body was not valid JSON',
          traceId: 'req-malformed-200',
        );
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000099');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), 'Повреждённый ответ после фиксации');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();

    expect(stornoWrites, 1);
    expect(store.committedEffects, hasLength(1));
    final attemptKey = seenKeys.single;
    expect(find.textContaining('Состояние · Проверяем результат'), findsOneWidget);
    expect(find.textContaining('Ключ операции · $attemptKey'), findsOneWidget);
    expect(find.textContaining('Код обращения · req-malformed-200'), findsWidgets);
    expect(find.textContaining('Ответ повреждён'), findsWidgets);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
    expect(find.byKey(const ValueKey('correction_reconcile_btn')), findsOneWidget);
    expect(_fieldText(t, 0), 'jrn_01J000000000000000000099');
    expect(_fieldText(t, 2), 'Повреждённый ответ после фиксации');
    expect(t.takeException(), isNull);
  });

  test('HttpWsTransport turns malformed HTTP 200 body into ProblemDetails(invalid_response, status: 200) without leaking body', () async {
    await HttpOverrides.runWithHttpOverrides(() async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((req) async {
        req.response
          ..statusCode = HttpStatus.ok
          ..headers.contentType = ContentType.html
          ..write('<html>$_secretDoc</html>');
        await req.response.close();
      });
      final transport = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
      try {
        await expectLater(
          transport.dispatchCommand(
            const CommandEnvelope(
              cmdId: 'cmd_01J000000000000000000001',
              orgId: _orgA,
              idempotencyKey: 'cmd_01J000000000000000000001',
              commandType: 'ledger.red_storno',
              payloadJcs: '{"entryId":"jrn_1","occurredOn":"2026-12-21","reason":"test"}',
            ),
          ),
          throwsA(
            isA<ProblemDetails>()
                .having((e) => e.status, 'status', 200)
                .having((e) => e.code, 'code', 'aifina.client.invalid_response')
                .having((e) => e.detail, 'detail', isNot(contains(_secretDoc))),
          ),
        );
      } finally {
        await transport.dispose();
        await server.close(force: true);
      }
    }, _RealHttpOverrides());
  });

  testWidgets('Separate restricted role login receives 403, keeps draft across panel close, and leaks no secrets (L16A-04, L16A-06)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final store = _SimulatedReversalStore();
    int restrictedWrites = 0;
    final restrictedApi = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _shellPayload(
            role: 'junior_accountant',
            customDestinations: [
              {
                'role': 'junior_accountant',
                'screenKey': 'studio.junior',
                'title': 'Младший бухгалтер',
                'navSections': ['ledger'],
              },
            ],
          ),
        );
      }
      if (uri.path == '/api/v1/ui/screens/studio.junior') {
        return (statusCode: 200, body: _formScreen());
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        restrictedWrites++;
        return (
          statusCode: 403,
          body: {
            'code': 'aifina.auth.permission_denied',
            'detail': _secretDoc,
            'traceId': 'req-storno-403',
          },
        );
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('restricted_shell'), api: restrictedApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.textContaining('Младший бухгалтер'), findsWidgets);

    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000002');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), _secretReason);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();

    expect(restrictedWrites, 1);
    expect(store.committedEffects, isEmpty);
    expect(find.textContaining('Отклонено · aifina.auth.permission_denied · Код обращения · req-storno-403'), findsOneWidget);
    expect(find.textContaining(_secretDoc), findsNothing);

    // Close and reopen -> draft AND rejection notice stay preserved (L16A-04).
    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(_fieldText(t, 0), 'jrn_01J000000000000000000002');
    expect(_fieldText(t, 1), '2026-12-21');
    expect(_fieldText(t, 2), _secretReason);
    expect(find.textContaining('Состояние · Отклонено'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Authorized snapshot date and limitation remain visible on network loss and clear on 403', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    String activateMode = 'offline';
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellPayload(role: 'owner', freshness: 'Снимок s7 · 2026-12-21'));
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (uri.path == '/api/v1/personas/activate') {
        if (activateMode == 'offline') throw const SocketException('network down');
        return (
          statusCode: 403,
          body: {'code': 'aifina.auth.permission_denied', 'traceId': 'req-denied-after-snap'},
        );
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.text('Свежесть · Снимок s7 · 2026-12-21'), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);

    // 1. Network loss during role switch preserves authorized snapshot with explicit date & limitation.
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(
      find.textContaining('Показан разрешённый снимок (Снимок s7 · 2026-12-21)'),
      findsOneWidget,
    );

    // Local help shows snapshot limitation too.
    await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(
      find.textContaining('Ограничение снимка: Снимок s7 · 2026-12-21'),
      findsOneWidget,
    );

    // 2. Auth denial (403) clears snapshot immediately and shows sanitized support reference.
    activateMode = 'denied';
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('free_cash')), findsNothing);
    expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.text('Код обращения · req-denied-after-snap'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Legacy and new write response shapes stay compatible (rollback check)', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final responses = <Map<String, Object?>>[
      {'aggregateId': 'jrn_legacy_001'},
      {
        'data': {'aggregateId': 'jrn_envelope_002'},
        'meta': {'cmdReceiptId': 'rcp_env_002'},
      },
      {'cmdReceiptId': 'rcp_new_003', 'aggregateId': 'jrn_new_003'},
      {'data': {'aggregateId': 'jrn_incomplete_004'}},
    ];
    int idx = 0;
    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(role: 'owner'));
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        return (statusCode: 200, body: responses[idx++]);
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();

    for (final expectedRef in ['jrn_legacy_001', 'rcp_env_002', 'rcp_new_003']) {
      final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
      await t.enterText(fields.at(0), 'jrn_01J000000000000000000010');
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Проверка совместимости');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Состояние · Подтверждено'), findsOneWidget);
      expect(find.textContaining('Квитанция · $expectedRef'), findsOneWidget);
    }
    // Incomplete envelope (missing meta.cmdReceiptId) stays uncertain instead of falsely confirming.
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000011');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), 'Неполная квитанция');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Состояние · Проверяем результат'), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);
    expect(idx, 4);
    expect(t.takeException(), isNull);
  });
}

final class _RealHttpOverrides extends HttpOverrides {}
