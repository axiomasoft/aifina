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

  testWidgets(
    'revision check keeps _Proof on actual revision and transient 500, retries, and disables assistant on 503',
    (t) async {
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      int? nextCheckStatus;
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

          if (name == 'ui__render_inline_table' && nextCheckStatus != null) {
            final status = nextCheckStatus!;
            nextCheckStatus = null;
            return (
              statusCode: status,
              body: <String, Object?>{
                'type': 'urn:aifina:problem:assistant:error',
                'code': status == 503
                    ? 'aifina.ai.unavailable'
                    : 'aifina.server.internal',
                'title': status == 503 ? 'Service Unavailable' : 'Internal Error',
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
                    'draft': _draftAt(2, '15000000'),
                    'source': 'ServerResolved',
                    'afterStatus': 'POSTED',
                    'challenge': 'challenge-rev-2',
                  },
                },
              }),
            );
          }
          if (name == 'app/approve') {
            return (
              statusCode: 200,
              body: ok(<String, Object?>{
                '_meta': <String, Object?>{'approval_token': 'one-use-token'},
              }),
            );
          }
          if (name == 'app__commit_approved') {
            return (
              statusCode: 200,
              body: ok(<String, Object?>{
                'structuredContent': <String, Object?>{
                  'receiptId': 'cmd_00000000000000000000000007',
                },
              }),
            );
          }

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
                  'payload': <String, Object?>{
                    ..._draftAt(2, '15000000'),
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

      await tap('Проверить документ');
      expect(find.text('Подтвердить проведение'), findsOneWidget);

      // 1. Transient 500 during revision check keeps _Proof visible for retry.
      nextCheckStatus = 500;
      await tap('Проверить редакцию');
      expect(
        find.text('Не удалось проверить редакцию источника. Повторите попытку.'),
        findsOneWidget,
      );
      expect(find.text('Редакция источника актуальна (rev 2).'), findsNothing);
      expect(find.text('Проверить редакцию'), findsOneWidget);
      expect(find.text('Подтвердить проведение'), findsOneWidget);
      expect(find.text('Отклонить предложение'), findsOneWidget);

      // 2. Retry succeeds with current rev 2: _Proof stays visible and commit completes.
      await tap('Проверить редакцию');
      expect(find.text('Редакция источника актуальна (rev 2).'), findsOneWidget);
      expect(find.text('Подтвердить проведение'), findsOneWidget);
      expect(find.text('Отклонить предложение'), findsOneWidget);
      await t.enterText(
        find.byWidgetPredicate((w) => w is EditableText && w.obscureText),
        'proof-ok',
      );
      await tap('Подтвердить проведение');
      expect(rpcCalls.where((c) => c == 'app/approve').length, 1);
      expect(rpcCalls.where((c) => c == 'app__commit_approved').length, 1);
      expect(
        find.text('Проведено · cmd_00000000000000000000000007'),
        findsWidgets,
      );

      // 3. 503 during revision check disables assistant and offers manual menu fallback.
      await tap('Проверить документ');
      nextCheckStatus = 503;
      await tap('Проверить редакцию');
      expect(chat.assistantDisabled, isTrue);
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

  testWidgets(
    'revision check fails closed on mismatched org/persona/correlation/docId or missing/invalid draftRevision',
    (t) async {
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      final cases = <({
        String name,
        PersonaJson Function(PersonaJson baseMeta) mutateMeta,
        String expectedReason,
      })>[
        (
          name: 'wrong expectedOrgId',
          mutateMeta: (m) {
            final d = Map<String, Object?>.from(m['uiDirective']! as PersonaJson);
            d['expectedOrgId'] = 'org_00000000000000000000000009';
            return <String, Object?>{...m, 'uiDirective': d};
          },
          expectedReason:
              'Несовпадение организации или персоны в ответе проверки. Подтверждение снято.',
        ),
        (
          name: 'wrong expectedPersonaEpoch',
          mutateMeta: (m) {
            final d = Map<String, Object?>.from(m['uiDirective']! as PersonaJson);
            d['expectedPersonaEpoch'] = 2;
            return <String, Object?>{...m, 'uiDirective': d};
          },
          expectedReason:
              'Несовпадение организации или персоны в ответе проверки. Подтверждение снято.',
        ),
        (
          name: 'wrong correlation catalog',
          mutateMeta: (m) => <String, Object?>{...m, 'catalog': 'aifina.chat.widgets.v2'},
          expectedReason:
              'Несовпадение корреляции ответа проверки. Подтверждение снято.',
        ),
        (
          name: 'wrong correlation surfaceId',
          mutateMeta: (m) => <String, Object?>{...m, 'surfaceId': 'thr_wrong'},
          expectedReason:
              'Несовпадение корреляции ответа проверки. Подтверждение снято.',
        ),
        (
          name: 'wrong correlation functionCallId',
          mutateMeta: (m) => <String, Object?>{...m, 'functionCallId': 'tcl_wrong'},
          expectedReason:
              'Несовпадение корреляции ответа проверки. Подтверждение снято.',
        ),
        (
          name: 'wrong payload docId',
          mutateMeta: (m) {
            final d = Map<String, Object?>.from(m['uiDirective']! as PersonaJson);
            final p = Map<String, Object?>.from(d['payload']! as PersonaJson);
            p['docId'] = 'doc_00000000000000000000000009';
            d['payload'] = p;
            return <String, Object?>{...m, 'uiDirective': d};
          },
          expectedReason:
              'Несовпадение документа в ответе проверки. Подтверждение снято.',
        ),
        (
          name: 'missing draftRevision',
          mutateMeta: (m) {
            final d = Map<String, Object?>.from(m['uiDirective']! as PersonaJson);
            final p = Map<String, Object?>.from(d['payload']! as PersonaJson);
            p.remove('draftRevision');
            d['payload'] = p;
            return <String, Object?>{...m, 'uiDirective': d};
          },
          expectedReason:
              'В ответе проверки отсутствует редакция источника (draftRevision). Подтверждение снято.',
        ),
        (
          name: 'non-int draftRevision',
          mutateMeta: (m) {
            final d = Map<String, Object?>.from(m['uiDirective']! as PersonaJson);
            final p = Map<String, Object?>.from(d['payload']! as PersonaJson);
            p['draftRevision'] = '2';
            d['payload'] = p;
            return <String, Object?>{...m, 'uiDirective': d};
          },
          expectedReason:
              'В ответе проверки отсутствует редакция источника (draftRevision). Подтверждение снято.',
        ),
      ];

      for (final c in cases) {
        var shouldMutate = false;
        final rpcCalls = <String>[];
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
                      'draft': _draftAt(2, '15000000'),
                      'source': 'ServerResolved',
                      'afterStatus': 'POSTED',
                      'challenge': 'challenge-rev-2',
                    },
                  },
                }),
              );
            }

            final baseMeta = <String, Object?>{
              'uiDirective': <String, Object?>{
                'kind': name.replaceAll('__', '.'),
                'version': '1',
                'applyIfBackground': false,
                'expectedScreenEpoch': 0,
                'expectedOrgId': _org,
                'expectedPersonaEpoch': 1,
                'payload': <String, Object?>{
                  ..._draftAt(2, '15000000'),
                  'narrative': 'Итого {{metric_ref:total}}',
                },
              },
            };
            return (
              statusCode: 200,
              body: ok(<String, Object?>{
                '_meta': shouldMutate ? c.mutateMeta(baseMeta) : baseMeta,
              }),
            );
          },
        );
        final chat = ChatSession(
          HttpPersonaTransport(http),
          'studio.chief_workbench',
          _org,
          () => true,
          (_) {},
        );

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

        // Prime _persona = 1 from valid source read, then open proposal.
        await tap('Сумма документа');
        await tap('Предложить правку');
        expect(find.text('Подтвердить проведение'), findsOneWidget);

        shouldMutate = true;
        await tap('Проверить редакцию');
        expect(
          find.text(c.expectedReason),
          findsOneWidget,
          reason: 'case: ${c.name}',
        );
        expect(
          find.text('Редакция источника актуальна (rev 2).'),
          findsNothing,
          reason: 'case: ${c.name}',
        );
        expect(
          find.text('Подтвердить проведение'),
          findsNothing,
          reason: 'case: ${c.name}',
        );
        expect(find.text('Открыть текущую редакцию'), findsOneWidget);
        expect(find.text('Перейти к разделу'), findsWidgets);
        expect(rpcCalls.where((r) => r == 'app/approve'), isEmpty);
        expect(rpcCalls.where((r) => r == 'app__commit_approved'), isEmpty);

        await t.pumpWidget(const SizedBox.shrink());
        chat.dispose();
        await http.dispose();
      }
    },
  );
}
