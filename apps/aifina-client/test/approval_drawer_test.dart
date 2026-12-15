import 'dart:async';
import 'dart:convert';
import 'package:flutter/services.dart';

import 'package:aifina_client/src/renderers/af_hitl_approval_drawer.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:aifina_ui/aifina_ui.dart';

typedef _Json = Map<String, Object?>;

class _Transport implements ConfirmationTransport {
  late Completer<_Json> pending;
  late _Json confirmationArgs;

  @override
  Future<_Json> confirmation(_Json rpc) {
    final meta = (rpc['params'] as _Json)['_meta'] as _Json;
    confirmationArgs = meta['confirmation'] as _Json;
    pending = Completer<_Json>();
    return pending.future;
  }

  void challenge(String id) {
    pending.complete({
      'result': {'resultType': 'input_required', 'challenge': id},
    });
  }
}

Future<void> paste(WidgetTester t,String text)async{
  t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform,(call)async=>
    call.method=='Clipboard.getData'?{'text':text}:null);
  await t.tap(find.text('Открыть предложение из буфера'));
  await t.pump();
  t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform,null);
}
void main() {
  testWidgets(
    'binds confirmation to one proposal and clears each submitted proof',
    (t) async {
      final transport = _Transport();
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: SingleChildScrollView(
              child: AfHitlApprovalDrawer(transport: transport),
            ),
          ),
        ),
      );
      await t.tap(find.text('Review proposal'));
      await t.pumpAndSettle();
      final fields = find.byType(AfTextField);
      await paste(t,'private-payload');
      await t.pump();
      expect(find.text('A prepared result is required.'), findsOneWidget);
      const money = {'currency': 'EUR', 'minor': '9007199254740993'};
      await paste(t,
        jsonEncode({
          'requestState': 'state',
          'arguments': {'cost_account': 'account'},
          'proposal': {
            'targetId': 'doc',
            'preview': {'before': money, 'after': money},
          },
        }),
      );
      await t.pump();
      expect(find.textContaining('requestState'),findsNothing);
      expect(find.textContaining('90\u00a0071\u00a0992\u00a0547\u00a0409,93 EUR'),findsNWidgets(2));
      Future<void> send() async {
        final approve = find.text('approve');
        await t.ensureVisible(approve);
        await t.tap(approve);
        await t.pump();
        expect(
          t.widgetList<AfTextField>(fields).every((f) => f.enabled == false),
          isTrue,
        );
      }

      await send();
      transport.challenge('first');
      await t.pump();
      await t.enterText(fields.last, 'private-proof');
      await send();
      expect(transport.confirmationArgs['proofToken'], 'private-proof');
      transport.challenge('second');
      await t.pump();
      expect(t.widget<AfTextField>(fields.last).controller!.text, isEmpty);
      await send();
      expect(transport.confirmationArgs.containsKey('proofToken'), isFalse);
      transport.pending.complete({'detail': 'private-error'});
      await t.pump();
      expect(find.text('Confirmation failed.'), findsOneWidget);
      expect(find.textContaining('private-error'), findsNothing);
      await send();
      await t.pumpWidget(const SizedBox.shrink());
      transport.challenge('late');
      await t.pump();
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'replacing confirmation transport resets the approval drawer and ignores late challenges',
    (t) async {
      final first = _Transport();
      final second = _Transport();
      final schema = UiSchemaV2.fromValidatedJson(const <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'ledger.manual_memo',
        'title': 'Ledger Memo',
        'root': <String, Object?>{'id': 'root', 'component': 'AfPage'},
      });
      await t.pumpWidget(AfFormRenderer(schema: schema, confirmation: first));
      await t.tap(find.text('Review proposal'));
      await t.pumpAndSettle();
      const money = {'currency': 'EUR', 'minor': '100'};
      await paste(t,
        jsonEncode({
          'requestState': 'org1-state',
          'arguments': {'cost_account': 'account'},
          'proposal': {
            'targetId': 'doc-org1',
            'preview': {'before': money, 'after': money},
          },
        }),
      );
      await t.pump();
      expect(find.text('doc-org1'), findsOneWidget);
      await t.tap(find.text('approve'));
      await t.pump();
      await t.pumpWidget(AfFormRenderer(schema: schema, confirmation: second));
      first.challenge('late-org1-challenge');
      await t.pumpAndSettle();
      expect(find.text('doc-org1'), findsNothing);
      expect(find.text('late-org1-challenge'), findsNothing);
      expect(t.takeException(), isNull);
    },
  );
}
