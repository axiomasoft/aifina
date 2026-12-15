import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/ai_chat/catalog.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const doc = 'doc_00000000000000000000000001', org = 'org_00000000000000000000000001';
const draft = {
  'docId': doc,
  'status': 'DRAFT',
  'draftRevision': 2,
  'total': {'minor': '15000000', 'currency': 'RUB'},
};
const roles = [
  {'role': 'chief_accountant', 'title': 'Chief', 'screenKey': 'studio.chief_workbench'},
  {'role': 'owner', 'title': 'Owner', 'screenKey': 'studio.owner_cockpit'},
];

void main() {
  test('catalog rejects invalid edges, mismatched calls, money and approval functions', () {
    const base = {
      'surfaceId': 'chat',
      'functionCallId': 'call',
      'kind': 'ui_directive',
      'catalog': 'aifina.chat.widgets.v1',
      'component': 'inline_table',
      'payload': draft,
    };
    AiChatEvent decode(PersonaJson v) => AiChatEvent.decode({...base, ...v}, 'chat', 'call');
    expect(decode({}).message, 'Итого 150\u00a0000,00 RUB');
    for (final value in <PersonaJson>[
      {'surfaceId': 'another'},
      {'functionCallId': 'late'},
      {'catalog': 'v2'},
      {'component': 'web'},
      {
        'payload': {
          ...draft,
          'total': {'minor': 123, 'currency': 'RUB'},
        },
      },
      {
        'payload': {...draft, 'narrative': '{{metric_ref:untrusted}}'},
      },
      {'function': 'app.commit_approved'},
      {
        'children': ['hitl_card'],
      },
    ]) {
      expect(() => decode(value), throwsFormatException);
    }
    for (final name in ['app/approve', 'app.commit_approved', 'app__commit_approved', 'bank.payment.sign_send', 'unknown']) {
      expect(() => callAgentFunction(name, doc, 1), throwsFormatException);
    }
    expect(() => checkEdge('action', 'hitl_card'), throwsFormatException);
  });

  testWidgets('exact draft, registry focus, human approval and sealed persona switch', (t) async {
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));
    final fixture =
        jsonDecode(File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync()) as PersonaJson;
    final calls = <String>[], acks = <String>[];
    final delayed = Completer<void>();
    String? pending, cancelled;
    final host = HttpWsTransport(
      baseUri: Uri.parse('https://app.test'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        final body = jsonDecode(bodyJson ?? '{}') as PersonaJson;
        ({int statusCode, PersonaJson body}) ok(PersonaJson data) => (statusCode: 200, body: data);
        switch (uri.path) {
          case '/api/v1/ui/shell':
            return ok({'active': roles.first, 'destinations': roles});
          case '/api/v1/ui/screens/studio.chief_workbench':
            return ok({
              'screen': fixture['chiefAccountant'],
              'drafts': [
                {
                  'id': doc,
                  'orgId': org,
                  'date': '2026-03-01',
                  'number': 'A',
                  'ocrBoxes': <PersonaJson>[],
                  'resources': <String, Object?>{},
                  'lines': <PersonaJson>[],
                },
              ],
            });
          case '/api/v1/ui/screens/studio.owner_cockpit':
            return ok({'screen': fixture['owner']});
          case '/api/v1/personas/activate':
            return ok({});
          case '/api/v1/ui/form-preview':
            acks.add(body['kind'] as String);
            return ok({'ackClientOpId': body['clientOpId']});
          case '/api/v1/ai/mcp':
            break;
          default:
            if (!uri.path.endsWith('/cancel')) fail(uri.path);
            cancelled = uri.pathSegments[4];
            return ok({'cancelled': true});
        }
        final params = body['params'] as PersonaJson;
        final name = (params['name'] ?? body['method']) as String;
        expect(headers['MCP-Method'], body['method']);
        expect(headers['MCP-Protocol-Version'], '2026-07-28');
        calls.add(name);
        PersonaJson reply(PersonaJson result) => {'jsonrpc': '2.0', 'id': body['id'], 'result': result};
        if (name == 'doc__propose_commit') {
          expect(params['arguments'], {'docId': doc});
          return ok(
            reply({
              '_meta': {
                'hitl': {'draft': draft, 'source': 'ServerResolved', 'afterStatus': 'POSTED', 'challenge': 'bind'},
              },
            }),
          );
        }
        if (name == 'app/approve') {
          expect(params, {'draft': draft, 'proofToken': 'signed'});
          return ok(
            reply({
              '_meta': {'approval_token': 'one-use'},
            }),
          );
        }
        if (name == 'app__commit_approved') {
          expect(params['arguments'], {'draft': draft, 'approval_token': 'one-use'});
          return ok(
            reply({
              'structuredContent': {'receiptId': 'cmd_00000000000000000000000003'},
            }),
          );
        }
        final args = params['arguments'] as PersonaJson;
        if (args['viewKey'] == 'docs.workbench.search') {
          pending = body['id'] as String;
          await delayed.future;
        }
        return ok(
          reply({
            '_meta': {
              'uiDirective': {
                'kind': name.replaceAll('__', '.'),
                'version': '1',
                'applyIfBackground': false,
                'expectedScreenEpoch': 0,
                'expectedOrgId': org,
                'expectedPersonaEpoch': 1,
                'payload': args.containsKey('target')
                    ? {'target': args['target']}
                    : {...draft, 'narrative': 'Итого {{metric_ref:total}}'},
              },
            },
          }),
        );
      },
    );
    addTearDown(host.dispose);
    await t.pumpWidget(AfDualPersonaShell(api: HttpPersonaTransport(host), orgId: org, account: const Text('Отчёт')));
    await t.pumpAndSettle();
    Future<void> tap(String label) async {
      final finder = find.text(label).last;
      await t.ensureVisible(finder);
      await t.pumpAndSettle();
      await t.tap(finder);
      await t.pumpAndSettle();
    }

    await tap('AI Chat');
    await tap('Сумма документа');
    expect(find.text('Итого 150\u00a0000,00 RUB'), findsOneWidget);
    await tap('Показать кнопку');
    expect(acks, ['AckDirective']);
    await tap('+ Новый чат');
    expect(find.textContaining('Итого'), findsNothing);
    await tap('Проверить документ');
    expect(calls, ['ui__render_inline_table', 'ui__highlight_control', 'doc__propose_commit']);
    await t.enterText(find.byWidgetPredicate((w) => w is EditableText && w.obscureText), 'signed');
    await tap('Подтвердить проведение');
    expect(calls.skip(3), ['app/approve', 'app__commit_approved']);
    expect(find.text('Проведено · cmd_00000000000000000000000003'), findsOneWidget);
    await tap('Найти');
    expect(pending, startsWith('tcl_'));
    await t.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyP);
    await t.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    await t.pumpAndSettle();
    expect(cancelled, pending);
    delayed.complete();
    await tap('AI Chat');
    expect(find.text('Чат 2'), findsNothing);
    expect(find.textContaining('150\u00a0000'), findsNothing);
  });
}
