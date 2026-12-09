import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:aifina_client/aifina_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

class _Api implements PersonaTransport {
  final fixture=jsonDecode(File('../../crates/aifina-rs/crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync()) as PersonaJson;
  final roles=[{'role':'owner','screenKey':'studio.owner_cockpit','title':'Owner Cockpit'},
    {'role':'chief_accountant','screenKey':'studio.chief_workbench','title':'Chief Accountant Workbench'}];
  final posts=<String>[],acks=<Completer<PersonaJson>>[];
  @override
  Future<void> activate(String role) async {}
  @override
  Future<PersonaJson> load(String screen,[String term=''])async=>switch(screen){
    'migration.wizard' => jsonDecode(File('../../crates/aifina-rs/crates/aifina-migration/src/opening/wizard.json').readAsStringSync()) as PersonaJson,
    'studio.shell'=>{'active':roles.first,'destinations':roles},
    'studio.journal'=>{'journalEntryId':'jrn_01J00000000000000000000001'},
    'studio.palette'=>{'items':[{'id':'doc-1','label':'Paper 1'}]},
    'studio.owner_cockpit'=>{'screen':fixture['owner']},
    'studio.chief_workbench'=>{'screen':fixture['chiefAccountant'],'drafts':term.isNotEmpty&&!term.startsWith('=')?[]:List.generate(3,(i)=><String,Object?>{
      'id':'doc-$i','date':'2026-04-15','number':'Paper $i','resources':<String,Object?>{},
      'ocrBoxes':[{'field':'doc_number','label':'OCR number'}],
      'lines':[{'id':'line','amount':{'minor':'9007199254740993','currency':'RUB'}}]})},
    _=>throw ArgumentError(screen)
  };
  @override
  Future<PersonaJson> postDraft(PersonaJson d){
    posts.add(d['id'] as String);
    final ack=Completer<PersonaJson>();acks.add(ack);return ack.future;
  }
}
void main(){
  testWidgets('Migration navigation opens the reviewed mapping and document comparison', (t) async {
    final api = _Api();
    final document = (api.fixture['owner'] as PersonaJson)['document'] as PersonaJson;
    await t.pumpWidget(AifinaApp(session: BootstrappedAifinaClient(
      orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      personaTransport: api,
      initialSchema: UiSchemaV2.fromValidatedJson(document['schemaJson'] as PersonaJson),
    )));
    await t.pumpAndSettle();
    await t.tap(find.text('Migration'));
    await t.pumpAndSettle();
    expect(find.text('D73 migration'), findsOneWidget);
    String requestText() => t.widgetList<EditableText>(find.byType(EditableText))
        .singleWhere((field) => !field.readOnly).controller.text;
    await t.tap(find.text('Confirm account mappings'));
    await t.pump();
    expect(requestText(), contains('"mappings"'));
    await t.tap(find.text('Parallel run differences'));
    await t.pump();
    expect(requestText(), contains('"expected"'));
  });
  testWidgets('Both Rust screens preserve focus, decimal strings, and pending document identity',(t) async{
    final api=_Api();
    final schema=(api.fixture['owner'] as PersonaJson)['document'] as PersonaJson;
    await t.pumpWidget(AifinaApp(session:BootstrappedAifinaClient(personaTransport:api,
      initialSchema:UiSchemaV2.fromValidatedJson(schema['schemaJson'] as PersonaJson))));
    await t.pumpAndSettle();
    for(final id in ['free_cash','tax_reserve','profit_mtd','forecast_minimum','overdue_receivables']){
      expect(find.byKey(ValueKey(id)),findsOneWidget);
    }
    expect(find.ancestor(of:find.byKey(const ValueKey('tax_reserve')),matching:find.byWidgetPredicate(
      (w)=>w is Semantics && w.properties.label=='neutral')),findsWidgets);
    await t.tap(find.text('Chief Accountant Workbench'));await t.pumpAndSettle();
    Future<void> key(LogicalKeyboardKey k,{bool ctrl=false})async{
      if(ctrl)await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(k);
      if(ctrl)await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pump();
    }
    await t.tap(find.text('OCR number'));await t.pump();
    expect(t.widgetList<EditableText>(find.byType(EditableText)).singleWhere((e)=>e.focusNode.hasFocus).controller.text,'Paper 0');
    await key(LogicalKeyboardKey.keyG);await key(LogicalKeyboardKey.keyB);expect(find.text('bank'),findsNothing);
    await key(LogicalKeyboardKey.keyK,ctrl:true);expect(find.text('Search drafts'),findsOneWidget);
    await key(LogicalKeyboardKey.escape);await key(LogicalKeyboardKey.f4);expect(find.text('Line dimensions'),findsOneWidget);
    expect(find.text('line 90\u00a0071\u00a0992\u00a0547\u00a0409,93 RUB'),findsOneWidget);
    await key(LogicalKeyboardKey.enter,ctrl:true);
    expect(api.posts,['doc-0']);expect(find.text('doc-0 PENDING_SERVER_ACK'),findsOneWidget);
    expect(find.text('Paper 1'),findsOneWidget);
    api.acks.first.complete({'aggregateId':'foreign','cmdReceiptId':'cmd_01J00000000000000000000001'});
    await t.pump();expect(find.text('doc-0 PENDING_SERVER_ACK'),findsOneWidget);
    await key(LogicalKeyboardKey.enter,ctrl:true);
    api.acks.last.complete({'aggregateId':'doc-1','cmdReceiptId':'cmd_01J00000000000000000000002'});
    await t.pump();expect(find.text('doc-1 POSTED jrn_01J00000000000000000000001'),findsOneWidget);
    await t.tap(find.text('Owner Cockpit'));await t.pumpAndSettle();
    await t.tap(find.text('Chief Accountant Workbench'));await t.pumpAndSettle();
    expect(find.text('Paper 2'),findsOneWidget);
  });
}
