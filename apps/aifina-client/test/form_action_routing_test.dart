import 'dart:async';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeNativeInvoker implements NativeRustBridgeInvoker {
  _FakeNativeInvoker({required this.schemaJson});

  final Json schemaJson;
  final List<String> calls = <String>[];
  int fetchCount = 0;
  int dispatchCount = 0;
  ProblemDetails? nextError;

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    calls.add('schema:$schemaId');
    fetchCount++;
    final err = nextError;
    if (err != null) {
      nextError = null;
      throw err;
    }
    return schemaJson;
  }

  @override
  Future<Map<String, Object?>> dispatchCommand(
    Map<String, Object?> envelope,
  ) async {
    calls.add('cmd:${envelope['commandType']}');
    dispatchCount++;
    final err = nextError;
    if (err != null) {
      nextError = null;
      throw err;
    }
    return <String, Object?>{
      'cmdReceiptId': 'rcp_01J00000000000000000000001',
      'cmdId': envelope['cmdId'],
      'idempotencyKey': envelope['idempotencyKey'],
      'aggregateId': 'doc_01J00000000000000000000001',
      'walLsn': '0/1',
      'committedAtUtc': '2026-12-24T00:00:00Z',
    };
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) =>
      throw UnimplementedError();

  @override
  Future<Uint8List> loadAttachmentBytes(
    String attachmentId, {
    int? maxWidthPx,
  }) =>
      throw UnimplementedError();

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => <String, Object?>{};

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async =>
      <String, Object?>{};
}

UiSchemaV2 _sampleSchema() => UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'studio.form_action_sample',
      'title': 'Форма проверки действий',
      'root': <String, Object?>{
        'id': 'page_root',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{
            'id': 'note_form',
            'component': 'AfForm',
            'children': <Object?>[
              <String, Object?>{
                'id': 'note_field',
                'component': 'AfField',
                'label': 'Примечание',
              },
            ],
          },
          <String, Object?>{
            'id': 'main_toolbar',
            'component': 'AfToolbar',
            'actions': <Object?>[
              <String, Object?>{
                'actionId': 'read_card',
                'command': 'ui.screen.read',
                'label': 'Прочитать',
                'readOnly': true,
              },
              <String, Object?>{
                'actionId': 'submit_doc',
                'command': 'docs.post_primary',
                'label': 'Провести',
                'requiresHumanProof': true,
              },
              <String, Object?>{
                'actionId': 'unsupported_op',
                'command': '',
                'label': 'Без команды',
              },
              <String, Object?>{
                'actionId': 'ext_read',
                'command': 'ext.inspect',
                'label': 'Чтение расширения',
                'extensionId': 'ext_01J00000000000000000000099',
              },
            ],
          },
        ],
      },
    });

bool _buttonHasFocus(WidgetTester t, String label) {
  final btn = t.widget<AfButton>(
    find.ancestor(of: find.text(label), matching: find.byType(AfButton)),
  );
  return btn.focusNode?.hasFocus == true;
}

void main() {
  testWidgets(
    'Local FrbNativeTransport handles read, extension isolation, missing ext handler, and focus return',
    (t) async {
      final schema = _sampleSchema();
      final invoker = _FakeNativeInvoker(schemaJson: schema.rawJson);
      final local = FrbNativeTransport(invoker);

      await t.pumpWidget(
        AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: 'org_01J00000000000000000000001',
            transport: local,
            initialSchema: schema,
          ),
        ),
      );
      await t.pumpAndSettle();

      // 1. Regular read goes to FrbNativeTransport.
      await t.tap(find.text('Прочитать'));
      await t.pumpAndSettle();
      expect(invoker.fetchCount, 1);
      expect(
        find.text('Выполнено · Получатель: Локальный адаптер (FrbNativeTransport)'),
        findsOneWidget,
      );
      expect(find.text('Повторное чтение: подтверждено'), findsOneWidget);
      expect(_buttonHasFocus(t, 'Прочитать'), isTrue);

      // 2. Extension action without extension handler MUST explain unavailability and NOT hit local host.
      final callsBeforeExt = invoker.calls.length;
      await t.tap(find.text('Чтение расширения'));
      await t.pumpAndSettle();
      expect(invoker.calls.length, callsBeforeExt);
      expect(
        find.text(
          'Обработчик не подключён · Получатель: Расширение (ext_01J00000000000000000000099)',
        ),
        findsOneWidget,
      );
      expect(
        find.text(
          'Обработчик расширения ext_01J00000000000000000000099 не подключён. Команда не выполнена.',
        ),
        findsOneWidget,
      );
      expect(find.text('Примечание'), findsOneWidget);
      expect(_buttonHasFocus(t, 'Чтение расширения'), isTrue);

      // 3. Action with empty command surfaces unsupported status (distinct from missingHandler).
      await t.tap(find.text('Без команды'));
      await t.pumpAndSettle();
      expect(
        find.text(
          'Не поддерживается · Получатель: Локальный адаптер (FrbNativeTransport)',
        ),
        findsOneWidget,
      );
      expect(
        find.text('Действие не поддерживается выбранным адаптером.'),
        findsOneWidget,
      );
      expect(_buttonHasFocus(t, 'Без команды'), isTrue);
    },
  );

  testWidgets(
    'HttpWsTransport separates form vs extension, handles 403/retry, confirm cancel/accept + reread, and resize draft preservation',
    (t) async {
      final schema = _sampleSchema();
      final httpCalls = <String>[];
      int? nextGetStatus;
      int? nextPostStatus;
      int rereadStatus = 200;

      final http = HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18080'),
        httpExecutor: ({
          required String method,
          required Uri uri,
          required Map<String, String> headers,
          String? bodyJson,
        }) async {
          httpCalls.add('$method ${uri.path}');
          if (method == 'GET') {
            final status = nextGetStatus ?? rereadStatus;
            nextGetStatus = null;
            if (status >= 400) {
              return (
                statusCode: status,
                body: <String, Object?>{
                  'type': 'urn:aifina:problem:auth:denied',
                  'code': 'aifina.auth.denied',
                  'title': 'Forbidden',
                  'detail': 'Role forbidden',
                },
              );
            }
            return (statusCode: 200, body: schema.rawJson);
          }
          final status = nextPostStatus ?? 200;
          nextPostStatus = null;
          if (status >= 400) {
            return (
              statusCode: status,
              body: <String, Object?>{
                'type': 'urn:aifina:problem:auth:denied',
                'code': 'aifina.auth.denied',
                'title': 'Forbidden',
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'cmdReceiptId': 'rcp_01J00000000000000000000077',
              'cmdId': 'cmd_test',
              'idempotencyKey': headers['Idempotency-Key'] ?? 'idem',
              'aggregateId': 'doc_01J00000000000000000000077',
              'walLsn': '0/2',
              'committedAtUtc': '2026-12-24T00:00:00Z',
            },
          );
        },
      );

      final extCalls = <String>[];
      await t.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(size: Size(1366, 768)),
          child: AifinaApp(
            session: BootstrappedAifinaClient(
              orgId: 'org_01J00000000000000000000010',
              transport: http,
              formTransport: http,
              initialSchema: schema,
            ),
            extensionActionHandler: (req) async {
              extCalls.add(req.extensionId ?? '');
              return FormActionOutcome(
                status: FormActionStatus.ok,
                receiver: FormActionReceiver.extension,
                adapterLabel: 'Расширение (${req.extensionId})',
                message: 'Ответ от расширения получен.',
                actionId: req.actionId,
                command: req.command,
                orgId: req.orgId,
                extensionId: req.extensionId,
              );
            },
          ),
        ),
      );
      await t.pumpAndSettle();

      // Draft input survives resize & actions.
      await t.enterText(find.byType(EditableText).first, 'Черновик заметки');
      await t.pump();

      // Extension read hits ONLY extension handler, not HTTP.
      await t.tap(find.text('Чтение расширения'));
      await t.pumpAndSettle();
      expect(extCalls, <String>['ext_01J00000000000000000000099']);
      expect(httpCalls, isEmpty);
      expect(
        find.text('Выполнено · Получатель: Расширение (ext_01J00000000000000000000099)'),
        findsOneWidget,
      );

      // 403 on regular read shows denied message and returns focus; retry succeeds.
      nextGetStatus = 403;
      await t.tap(find.text('Прочитать'));
      await t.pumpAndSettle();
      expect(
        find.text('Доступ запрещён · Получатель: Сетевой адаптер (HttpWsTransport)'),
        findsOneWidget,
      );
      expect(
        find.text('Недостаточно прав для выполнения действия в текущей роли.'),
        findsOneWidget,
      );
      expect(_buttonHasFocus(t, 'Прочитать'), isTrue);

      await t.tap(find.text('Прочитать'));
      await t.pumpAndSettle();
      expect(
        find.text('Выполнено · Получатель: Сетевой адаптер (HttpWsTransport)'),
        findsOneWidget,
      );

      // Confirmation action: first click prompts WITHOUT writing.
      final postCallsBefore = httpCalls.where((c) => c.startsWith('POST')).length;
      await t.tap(find.text('Провести'));
      await t.pumpAndSettle();
      expect(httpCalls.where((c) => c.startsWith('POST')).length, postCallsBefore);
      expect(find.byKey(const ValueKey('af_form_action_confirm')), findsOneWidget);
      expect(find.byKey(const ValueKey('af_form_action_cancel')), findsOneWidget);

      // Resize keeps pending confirmation & draft alive!
      await t.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(size: Size(800, 600)),
          child: AifinaApp(
            session: BootstrappedAifinaClient(
              orgId: 'org_01J00000000000000000000010',
              transport: http,
              formTransport: http,
              initialSchema: schema,
            ),
            extensionActionHandler: (req) async => FormActionOutcome(
              status: FormActionStatus.ok,
              receiver: FormActionReceiver.extension,
              adapterLabel: 'Расширение (${req.extensionId})',
              message: 'Ответ от расширения получен.',
              actionId: req.actionId,
              command: req.command,
              orgId: req.orgId,
              extensionId: req.extensionId,
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_form_action_confirm')), findsOneWidget);
      expect(find.text('Черновик заметки'), findsOneWidget);

      // Cancel confirmation -> 0 writes, distinct cancelled text, focus returned to 'Провести'.
      await t.tap(find.byKey(const ValueKey('af_form_action_cancel')));
      await t.pumpAndSettle();
      expect(httpCalls.where((c) => c.startsWith('POST')).length, postCallsBefore);
      expect(find.text('Подтверждение отменено. Данные не изменены.'), findsOneWidget);
      expect(_buttonHasFocus(t, 'Провести'), isTrue);

      // Accept confirmation -> 1 POST + 1 GET reread verified.
      final getCallsBefore = httpCalls.where((c) => c.startsWith('GET')).length;
      await t.tap(find.text('Провести'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('af_form_action_confirm')));
      await t.pumpAndSettle();
      expect(httpCalls.where((c) => c.startsWith('POST')).length, postCallsBefore + 1);
      expect(httpCalls.where((c) => c.startsWith('GET')).length, getCallsBefore + 1);
      expect(find.text('Квитанция: rcp_01J00000000000000000000077'), findsOneWidget);
      expect(find.text('Повторное чтение: подтверждено'), findsOneWidget);
      expect(_buttonHasFocus(t, 'Провести'), isTrue);

      // Reread failure (503) is surfaced explicitly as unverified.
      rereadStatus = 503;
      await t.tap(find.text('Провести'));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('af_form_action_confirm')));
      await t.pumpAndSettle();
      expect(find.text('Повторное чтение: не подтверждено'), findsOneWidget);

      // Switching orgId clears previous org's action outcome.
      await t.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(size: Size(800, 600)),
          child: AifinaApp(
            session: BootstrappedAifinaClient(
              orgId: 'org_01J00000000000000000000020',
              transport: http,
              formTransport: http,
              initialSchema: schema,
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_form_action_status')), findsNothing);
    },
  );

  testWidgets(
    'Disabled/missing host handler explains unavailability, keeps view accessible, returns focus, and preserves legacy callback',
    (t) async {
      final schema = _sampleSchema();

      await t.pumpWidget(
        AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: 'org_01J00000000000000000000005',
            initialSchema: schema,
          ),
        ),
      );
      await t.pumpAndSettle();

      await t.tap(find.text('Прочитать'));
      await t.pumpAndSettle();
      expect(
        find.text('Обработчик не подключён · Получатель: Не подключён'),
        findsOneWidget,
      );
      expect(
        find.text('Обработчик действия формы не подключён. Команда не выполнена.'),
        findsOneWidget,
      );
      expect(find.text('Форма проверки действий'), findsOneWidget);
      expect(_buttonHasFocus(t, 'Прочитать'), isTrue);

      // Keyboard activation via Enter also triggers explicit explanation.
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.pumpAndSettle();
      expect(
        find.text('Обработчик действия формы не подключён. Команда не выполнена.'),
        findsOneWidget,
      );

      // Legacy callback compatibility check on standalone AfFormRenderer.
      final legacyCalls = <String>[];
      await t.pumpWidget(
        AfFormRenderer(
          schema: schema,
          action: (a, _) => legacyCalls.add(a['actionId'] as String),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.text('Прочитать'));
      await t.pumpAndSettle();
      expect(legacyCalls, <String>['read_card']);
    },
  );
}
