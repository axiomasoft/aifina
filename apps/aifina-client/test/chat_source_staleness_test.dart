import 'dart:convert';

import 'package:aifina_client/src/ai_chat/chat_drawer.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _doc = 'doc_00000000000000000000000005';
const _org = 'org_00000000000000000000000005';

PersonaJson _draftAt(int revision, String minor) => <String, Object?>{
      'docId': _doc,
      'status': 'DRAFT',
      'draftRevision': revision,
      'total': <String, Object?>{'minor': minor, 'currency': 'RUB'},
    };

void main() {
  testWidgets(
    'D05/Z20: separates source from proposal, detects stale revision, removes confirm on reject/403/409, and falls back to menu on 503',
    (t) async {
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      int liveRevision = 2;
      String liveMinor = '15000000';
      int? nextApproveStatus;
      int? nextToolStatus;
      final rpcCalls = <String>[];
      final focusedTargets = <String>[];

      final http = HttpWsTransport(
        baseUri: Uri.parse('https://app.test'),
        httpExecutor: ({
          required method,
          required uri,
          required headers,
          bodyJson,
        }) async {
          final body = jsonDecode(bodyJson ?? '{}') as PersonaJson;
          final params = body['params'] as PersonaJson? ?? <String, Object?>{};
          final name = (params['name'] ?? body['method']) as String;
          rpcCalls.add(name);

          if (name == 'app/approve' && nextApproveStatus != null) {
            final status = nextApproveStatus!;
            nextApproveStatus = null;
            return (
              statusCode: status,
              body: <String, Object?>{
                'type': 'urn:aifina:problem:doc:stale',
                'code': status == 409
                    ? 'aifina.doc.revision_conflict'
                    : 'aifina.auth.denied',
                'title': status == 409 ? 'Conflict' : 'Forbidden',
              },
            );
          }

          if (name != 'app/approve' && nextToolStatus != null) {
            final status = nextToolStatus!;
            nextToolStatus = null;
            return (
              statusCode: status,
              body: <String, Object?>{
                'type': 'urn:aifina:problem:assistant:unavailable',
                'code': 'aifina.ai.unavailable',
                'title': 'Service Unavailable',
              },
            );
          }

          PersonaJson ok(PersonaJson result) => <String, Object?>{
                'jsonrpc': '2.0',
                'id': body['id'],
                'result': result,
              };

          if (name == 'doc__propose_commit') {
            return (
              statusCode: 200,
              body: ok(<String, Object?>{
                '_meta': <String, Object?>{
                  'hitl': <String, Object?>{
                    'draft': _draftAt(liveRevision, liveMinor),
                    'source': 'ServerResolved',
                    'afterStatus': 'POSTED',
                    'challenge': 'challenge-rev-$liveRevision',
                  },
                },
              }),
            );
          }

          final args = params['arguments'] as PersonaJson? ?? <String, Object?>{};
          return (
            statusCode: 200,
            body: ok(<String, Object?>{
              '_meta': <String, Object?>{
                'uiDirective': <String, Object?>{
                  'kind': name.replaceAll('__', '.'),
                  'version': '1',
                  'applyIfBackground': false,
                  'expectedScreenEpoch': 0,
                  'expectedOrgId': _org,
                  'expectedPersonaEpoch': 1,
                  'payload': args.containsKey('target')
                      ? <String, Object?>{'target': args['target']}
                      : <String, Object?>{
                          ..._draftAt(liveRevision, liveMinor),
                          'narrative': 'Итого {{metric_ref:total}}',
                        },
                },
              },
            }),
          );
        },
      );
      addTearDown(http.dispose);

      final chat = ChatSession(
        HttpPersonaTransport(http),
        'studio.chief_workbench',
        _org,
        () => true,
        focusedTargets.add,
      );
      addTearDown(chat.dispose);

      await t.pumpWidget(
        AfAppRoot(
          home: SingleChildScrollView(
            child: ChatDrawer(chat, _doc),
          ),
        ),
      );
      await t.pumpAndSettle();

      Future<void> tap(String label) async {
        final finder = find.text(label).last;
        await t.ensureVisible(finder);
        await t.pumpAndSettle();
        await t.tap(finder);
        await t.pumpAndSettle();
      }

      // 1. Answer with source separates "Открыть источник" from "Предложить правку".
      await tap('Сумма документа');
      expect(find.text('Открыть источник'), findsOneWidget);
      expect(find.text('Предложить правку'), findsOneWidget);
      expect(find.text('Подтвердить проведение'), findsNothing);

      // 2. Propose edit at rev 2; zero approve/commit calls without confirmation.
      await tap('Предложить правку');
      expect(find.text('Редакция источника: rev 2'), findsOneWidget);
      expect(find.text('Подтвердить проведение'), findsOneWidget);
      expect(rpcCalls.where((c) => c == 'app/approve'), isEmpty);
      expect(rpcCalls.where((c) => c == 'app__commit_approved'), isEmpty);

      // 3. Source changes to rev 3 on server; checking revision marks proposal stale and removes confirm!
      liveRevision = 3;
      liveMinor = '16500000';
      await tap('Проверить редакцию');
      expect(
        find.text(
          'Редакция источника устарела: было rev 2, стало rev 3. Подтверждение снято.',
        ),
        findsOneWidget,
      );
      expect(find.text('Подтвердить проведение'), findsNothing);
      expect(find.text('Открыть текущую редакцию'), findsOneWidget);
      expect(find.text('Перейти к разделу'), findsWidgets);
      expect(rpcCalls.where((c) => c == 'app/approve'), isEmpty);

      // 4. Open current revision loads rev 3; stale rev 2 stays without confirm even across rebuilds/thread switch.
      await tap('Открыть текущую редакцию');
      expect(find.text('Редакция источника: rev 3'), findsOneWidget);
      expect(find.text('Подтвердить проведение'), findsOneWidget);

      await tap('+ Новый чат');
      await tap('Чат 1');
      expect(find.text('Подтвердить проведение'), findsOneWidget);
      expect(
        find.text(
          'Редакция источника устарела: было rev 2, стало rev 3. Подтверждение снято.',
        ),
        findsOneWidget,
      );

      // 5. Reject proposal -> zero RPC calls, confirm removed, explicit cancelled note.
      final callsBeforeReject = rpcCalls.length;
      await tap('Отклонить предложение');
      expect(rpcCalls.length, callsBeforeReject);
      expect(find.text('Подтвердить проведение'), findsNothing);
      expect(
        find.text('Предложение отклонено. Изменения не внесены.'),
        findsWidgets,
      );

      // 6. Server 403 on app/approve (live != draft or revoked) removes action and keeps menu path.
      await tap('Проверить документ');
      nextApproveStatus = 403;
      await t.enterText(
        find.byWidgetPredicate((w) => w is EditableText && w.obscureText),
        'proof-1',
      );
      await tap('Подтвердить проведение');
      expect(
        find.text(
          'Предложение устарело или доступ отозван (403). Откройте текущую редакцию или выполните задачу из меню.',
        ),
        findsOneWidget,
      );
      expect(find.text('Подтвердить проведение'), findsNothing);
      expect(rpcCalls.where((c) => c == 'app__commit_approved'), isEmpty);

      // 7. Server 409 on app/approve marks stale and removes action.
      await tap('Проверить документ');
      nextApproveStatus = 409;
      await t.enterText(
        find.byWidgetPredicate((w) => w is EditableText && w.obscureText),
        'proof-2',
      );
      await tap('Подтвердить проведение');
      expect(
        find.text(
          'Редакция источника устарела (409). Подтверждение снято — откройте текущую редакцию.',
        ),
        findsOneWidget,
      );
      expect(find.text('Подтвердить проведение'), findsNothing);
      expect(rpcCalls.where((c) => c == 'app__commit_approved'), isEmpty);

      // 8. Server 503 disables assistant; task resolves via manual menu fallback with zero extra AI RPC.
      nextToolStatus = 503;
      await tap('Сумма документа');
      expect(
        find.text('Помощник недоступен (503). Выполните задачу вручную из меню.'),
        findsOneWidget,
      );
      expect(find.text('Подтвердить проведение'), findsNothing);
      final callsBeforeMenu = rpcCalls.length;
      await tap('Открыть раздел вручную');
      expect(rpcCalls.length, callsBeforeMenu);
      expect(focusedTargets, <String>['studio.chief_workbench']);
    },
  );
}
