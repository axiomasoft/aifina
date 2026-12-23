import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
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

PersonaJson _shellPayload({String role = 'owner', String freshness = 'Снимок s7 · 2026-12-21'}) {
  final destinations = <PersonaJson>[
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
    'orgId': _orgA,
    'orgTitle': 'ООО «Тест»',
    'period': '2026-12',
    'freshness': freshness,
    'active': destinations.firstWhere((d) => d['role'] == role),
    'destinations': destinations,
  };
}

PersonaJson _formScreen() => {
  'orgId': _orgA,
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

class _StubNativeInvoker implements NativeRustBridgeInvoker {
  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelope) async =>
      fail('unexpected native write');

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    throw const SocketException('offline');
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

  testWidgets('Local help and sanitized support ref are available before menu loads; local vs network modes differ', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // Network failure before menu loads with traceId and secret body detail.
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

    await t.pumpWidget(AfDualPersonaShell(api: networkApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    expect(find.text('aifina.transport.unavailable'), findsOneWidget);
    expect(find.text('Код обращения · req-l16a-001'), findsOneWidget);
    expect(find.textContaining('Режим · Сеть. Разрешённый снимок отсутствует'), findsOneWidget);
    expect(find.textContaining(_secretDoc), findsNothing);

    // Local help opens BEFORE menu loads, without network or AI.
    await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('shell_local_help_card')),
        matching: find.textContaining('Локальная помощь (работает без сети и ИИ)'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('shell_local_help_card')),
        matching: find.textContaining('Код обращения · req-l16a-001'),
      ),
      findsOneWidget,
    );
    expect(find.textContaining(_secretDoc), findsNothing);

    // Unsafe traceId containing PII/spaces is rejected and never rendered.
    final unsafeRefApi = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      return (
        statusCode: 503,
        body: {
          'code': 'aifina.transport.unavailable',
          'traceId': 'req $_secretDoc',
          'retryable': true,
        },
      );
    });
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('unsafe_shell'), api: unsafeRefApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_support_ref')), findsNothing);
    expect(find.textContaining(_secretDoc), findsNothing);

    // Compare local DB mode (NativePersonaTransport).
    final nativeApi = NativePersonaTransport(FrbNativeTransport(_StubNativeInvoker()));
    await t.pumpWidget(AfDualPersonaShell(key: const ValueKey('native_shell'), api: nativeApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.textContaining('Режим · Локальная база. Своя база доступна без сети.'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_error_help_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Режим · Локальная база (своя база доступна без сети).'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Interrupted reversal preserves attempt key, blocks duplicate write, reconciles read-only, and handles 403', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    int stornoWrites = 0;
    int journalReads = 0;
    final seenKeys = <String>[];
    String mode = 'timeout'; // timeout -> offline_read -> no_receipt -> matched -> forbidden

    final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellPayload(role: 'owner'));
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
      }
      if (method == 'POST' && uri.path == '/api/v1/commands/ledger.red_storno') {
        stornoWrites++;
        seenKeys.add(headers['Idempotency-Key'] ?? '');
        if (mode == 'timeout') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: _secretDoc,
            traceId: 'req-storno-timeout',
            retryable: true,
          );
        }
        if (mode == 'forbidden') {
          return (
            statusCode: 403,
            body: {
              'code': 'aifina.auth.permission_denied',
              'detail': _secretDoc,
              'traceId': 'req-storno-403',
            },
          );
        }
      }
      if (method == 'GET' && uri.path == '/api/v1/ui/screens/studio.journal') {
        journalReads++;
        if (mode == 'offline_read') throw const SocketException('still offline');
        if (mode == 'no_receipt') return (statusCode: 200, body: {'journalEntryId': 'jrn_other'});
        if (mode == 'matched') {
          return (
            statusCode: 200,
            body: {
              'cmdReceiptId': seenKeys.single,
              'aggregateId': 'jrn_01JST0RN000000000000000001',
            },
          );
        }
      }
      return (statusCode: 404, body: {'code': 'aifina.not_found'});
    });

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Open correction via visible button and submit interrupted storno.
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    final fields = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000001');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), _secretReason);
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();

    expect(stornoWrites, 1);
    expect(seenKeys.single, startsWith('cmd_'));
    final attemptKey = seenKeys.single;
    expect(find.textContaining('Проверяем результат'), findsWidgets);
    expect(find.textContaining(attemptKey), findsWidgets);
    expect(find.textContaining('Код обращения · req-storno-timeout'), findsWidgets);
    expect(find.textContaining(_secretDoc), findsNothing);
    expect(find.byKey(const ValueKey('correction_reconcile_btn')), findsOneWidget);

    // Duplicate submit is blocked while uncertain.
    final submitBtn = t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn')));
    expect(submitBtn.onPressed, isNull);

    // Local help shows last action state without leaking reason text or document body.
    await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
    expect(find.textContaining('Исправление записи (сторно) · Проверяем результат · $attemptKey'), findsOneWidget);
    expect(find.textContaining(_secretReason), findsNothing);
    expect(find.textContaining(_secretDoc), findsNothing);

    // Reopen CorrectionPanel -> uncertain state and key are preserved.
    await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
    await t.pumpAndSettle();
    expect(find.textContaining('Ключ операции · $attemptKey'), findsOneWidget);

    // Reconcile while still offline -> stays uncertain, 0 extra writes.
    mode = 'offline_read';
    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 1);
    expect(stornoWrites, 1);
    expect(find.textContaining('Нет связи — повтор не выполнялся'), findsOneWidget);

    // Reconcile after network returns without matching receipt -> stays honestly uncertain, 0 extra writes.
    mode = 'no_receipt';
    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 2);
    expect(stornoWrites, 1);
    expect(find.textContaining('сверка квитанции по ключу недоступна'), findsOneWidget);

    // Reconcile when provider confirms matching receipt -> transitions to committed, 0 extra writes.
    mode = 'matched';
    await t.tap(find.byKey(const ValueKey('correction_reconcile_btn')));
    await t.pumpAndSettle();
    expect(journalReads, 3);
    expect(stornoWrites, 1);
    expect(find.textContaining('Квитанция подтверждена · $attemptKey'), findsOneWidget);
    expect(find.textContaining('Состояние · Подтверждено'), findsOneWidget);

    // Restricted role (403): definitive rejection with safe code and support ref, no secret leak.
    mode = 'forbidden';
    await t.enterText(fields.at(0), 'jrn_01J000000000000000000002');
    await t.enterText(fields.at(1), '2026-12-21');
    await t.enterText(fields.at(2), _secretReason);
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
    await t.pumpAndSettle();
    expect(stornoWrites, 2);
    expect(find.textContaining('Отклонено · aifina.auth.permission_denied · Код обращения · req-storno-403'), findsOneWidget);
    expect(find.textContaining(_secretDoc), findsNothing);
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
}
