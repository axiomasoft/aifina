import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:aifina_client/aifina_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

class _Api implements PersonaTransport {
  final fixture=jsonDecode(File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync()) as PersonaJson;
  final roles=[{'role':'owner','screenKey':'studio.owner_cockpit','title':'Owner Cockpit'},
    {'role':'chief_accountant','screenKey':'studio.chief_workbench','title':'Chief Accountant Workbench'}];
  final posts=<String>[],acks=<Completer<PersonaJson>>[];
  @override
  Future<void> activate(String role) async {}
  @override
  Future<PersonaJson> load(String screen,[String term=''])async=>switch(screen){
    'migration.wizard' => jsonDecode(File('../../crates/aifina-migration/src/opening/wizard.json').readAsStringSync()) as PersonaJson,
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
class _DelayedApi extends _Api {
  final activation = Completer<void>();
  final screens = <String>[];
  int switches = 0;

  @override
  Future<void> activate(String role) {
    switches++;
    return activation.future;
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) {
    screens.add(screen);
    return super.load(screen, term);
  }
}

void main(){
  testWidgets('A pending activation cannot open a screen in a replacement session', (t) async {
    final first = _DelayedApi();
    final second = _DelayedApi();
    final document = (first.fixture['owner'] as PersonaJson)['document'] as PersonaJson;
    final schema = UiSchemaV2.fromValidatedJson(document['schemaJson'] as PersonaJson);
    Future<void> open(_DelayedApi api, String org) async {
      await t.pumpWidget(AifinaApp(session: BootstrappedAifinaClient(
        personaTransport: api, orgId: org, initialSchema: schema,
      )));
      await t.pumpAndSettle();
    }
    const original = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
    await open(first, original);
    await t.tap(find.text('Chief Accountant Workbench'));
    await t.pump();
    expect(first.switches, 1);
    await open(second, original);
    first.activation.complete();
    await t.pumpAndSettle();
    expect(first.screens, ['studio.shell', 'studio.owner_cockpit']);
    expect(second.screens, first.screens);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    await t.tap(find.text('Chief Accountant Workbench'));
    await t.pump();
    expect(second.switches, 1);
    await open(second, 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1');
    second.activation.complete();
    await t.pumpAndSettle();
    expect(second.screens, [...first.screens, ...first.screens]);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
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
    await t.tap(find.text('2 · Сопоставление'));
    await t.pump();
    await t.tap(find.text('Confirm account mappings'));
    await t.pump();
    expect(find.text('mappings'), findsOneWidget);
    expect(find.text('Request JSON'), findsNothing);
    await t.tap(find.text('3 · Сверка'));
    await t.pump();
    await t.tap(find.text('Parallel run differences'));
    await t.pump();
    expect(find.text('expected'), findsOneWidget);
  });
  testWidgets('Both Rust screens preserve focus, decimal strings, and pending document identity',(t) async{
    final api=_Api();
    final schema=(api.fixture['owner'] as PersonaJson)['document'] as PersonaJson;
    await t.pumpWidget(AifinaApp(session:BootstrappedAifinaClient(personaTransport:api,
      initialSchema:UiSchemaV2.fromValidatedJson(schema['schemaJson'] as PersonaJson))));
    await t.pumpAndSettle();
    for (final (id, current, previous) in const [
      ('free_cash', '11\u00a0500,00 RUB', '9\u00a0990,00 RUB'),
      ('tax_reserve', '800,00 RUB', '700,00 RUB · 5 / 25 / 28'),
      ('profit_mtd', '250,00 RUB', '240,00 RUB'),
      ('forecast_minimum', '11\u00a0500,00 RUB', '9\u00a0800,00 RUB'),
      ('overdue_receivables', '0,00 RUB', '10,00 RUB'),
    ]) {
      final card = find.byKey(ValueKey(id));
      expect(card, findsOneWidget);
      expect(find.descendant(of: card, matching: find.text(current)), findsOneWidget);
      expect(find.descendant(of: card, matching: find.text('Comparison $previous')), findsOneWidget);
      expect(find.ancestor(of: card, matching: find.byWidgetPredicate(
        (w) => w is Semantics && w.properties.label == 'neutral')), findsWidgets);
    }
    expect(find.text('Send draft for signature'), findsNothing);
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
    final owner = api.fixture['owner'] as PersonaJson;
    final shortfall = jsonDecode(File('../../crates/aifina-studio/tests/fixtures/owner_shortfall.json')
        .readAsStringSync()) as PersonaJson;
    api.fixture['owner'] = {...owner, 'bindings': {...owner['bindings'] as PersonaJson, ...shortfall}};
    await t.tap(find.text('Owner Cockpit'));await t.pumpAndSettle();
    for (final (id, amount, intent) in const [
      ('free_cash', '−0,16 RUB', 'danger'),
      ('tax_reserve', '0,36 RUB', 'danger'),
      ('profit_mtd', '0,00 RUB', 'neutral'),
      ('forecast_minimum', '−0,16 RUB', 'danger'),
      ('overdue_receivables', '0,00 RUB', 'neutral'),
    ]) {
      final card = find.byKey(ValueKey(id));
      expect(find.descendant(of: card, matching: find.text(amount)), findsOneWidget);
      expect(find.ancestor(of: card, matching: find.byWidgetPredicate(
        (w) => w is Semantics && w.properties.label == intent)), findsWidgets);
    }
    await t.tap(find.text('Chief Accountant Workbench'));await t.pumpAndSettle();
    expect(find.text('Paper 2'),findsOneWidget);
  });
}
