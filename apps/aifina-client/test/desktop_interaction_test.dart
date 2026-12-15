import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/grid/ax_data_grid.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class _Owner implements PersonaTransport{
  @override Future<Json> load(String screen,[String term=''])async{
    if(screen=='studio.shell')return {'active':{'role':'owner','screenKey':'studio.owner_cockpit'},'destinations':[]};
    final fixture=jsonDecode(File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync()) as Json;
    return {'screen':fixture['owner']};
  }
  @override Future<void> activate(String role)async=>fail('unexpected switch');
  @override Future<Json> postDraft(Json draft)async=>fail('unexpected write');
}
void main(){
  testWidgets('Physical inspector and assistant shortcuts share one slot and Shift+R previews reversal',(t)async{
    await t.binding.setSurfaceSize(const Size(1366,768));
    addTearDown(()=>t.binding.setSurfaceSize(null));
    await t.pumpWidget(AfDualPersonaShell(api:_Owner(),account:const SizedBox()));
    await t.pumpAndSettle();
    Future<void> chord(LogicalKeyboardKey modifier,LogicalKeyboardKey key)async{
      await t.sendKeyDownEvent(modifier);await t.sendKeyEvent(key);await t.sendKeyUpEvent(modifier);await t.pumpAndSettle();
    }
    await chord(LogicalKeyboardKey.altLeft,LogicalKeyboardKey.keyI);
    expect(find.text('Учёт'),findsOneWidget);
    await chord(LogicalKeyboardKey.altLeft,LogicalKeyboardKey.keyA);
    expect(find.text('Учёт'),findsNothing);
    expect(find.text('Помощник · Alt+A'),findsOneWidget);
    await chord(LogicalKeyboardKey.shiftLeft,LogicalKeyboardKey.keyR);
    expect(find.text('Исправить документ'),findsOneWidget);
    expect(find.textContaining('Исходная запись сохранится'),findsOneWidget);
  });
  testWidgets('Tab commits price while a late price reply leaves quantity typing intact',(t)async{
    final delayed=Completer<Json>();
    final sent=<Json>[];
    const row='row_01J00000000000000000000001';
    await t.pumpWidget(AfAppRoot(home:AfPage(body:AxDataGrid(
      initialFilters:const {'currency':'EUR'},compact:true,
      columns:const [{'key':'price','title':'Price','editable':true},{'key':'quantity','title':'Quantity','editable':true}],
      fetch:(q)async=>{'queryEpoch':q['queryEpoch'],'pinnedFooterRows':[],'rows':[
        {'rowId':row,'cells':{'price':{'text':'Edit price'},'quantity':{'text':'Edit quantity'}}}
      ]},
      edit:(q){sent.add(q);return delayed.future;}
    ))));
    await t.pumpAndSettle();
    await t.tap(find.text('Edit price'));await t.pump(const Duration(milliseconds:400));await t.pumpAndSettle();
    await t.sendKeyEvent(LogicalKeyboardKey.f2);await t.pumpAndSettle();
    await t.enterText(find.byType(EditableText),'12500,50');
    await t.sendKeyEvent(LogicalKeyboardKey.tab);await t.pumpAndSettle();
    expect(sent.single['tsv'],'12500,50');
    await t.sendKeyEvent(LogicalKeyboardKey.digit3,character:'3');await t.pumpAndSettle();
    delayed.complete({'ackClientOpId':sent.single['clientOpId'],'patch':[
      {'path':'/rows/$row/price','value':{'minor':'1250050','currency':'EUR'}},
      {'path':'/rows/$row/quantity','value':{'minor':'0','currency':'EUR'}}
    ]});
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(find.byType(EditableText)).controller.text,'3');
  });
  test('Tab keeps the price fence while dependent patches and directive ACK advance',()async{
    final session=GridEditSession(),lateReply=Completer<Json>();
    const row='row_01J00000000000000000000001',path='/rows/$row/price';
    String first='';
    final pending=session.paste((q){first=q['clientOpId'] as String;return lateReply.future;},[row],['price'],'EUR','12500,50');
    session.typing(path);
    session.focusAnchor=null;
    await session.paste((q)async=>{'ackClientOpId':q['clientOpId'],'patch':[
      {'path':path,'value':{'minor':'300','currency':'EUR'}}]},[row],['price'],'EUR','3');
    lateReply.complete({'ackClientOpId':first,'patch':[
      {'path':path,'value':{'minor':'1250050','currency':'EUR'}},
      {'path':'/rows/$row/vat','value':{'minor':'5','currency':'EUR'}}]});
    await pending;
    expect(session.values[path]?['minor'],'300');
    expect(session.values['/rows/$row/vat']?['minor'],'5');
    final registry=UiDirectiveRegistry(),log=<String>[];
    for(var i=0;i<2;i++){
      await registry.deliver({'kind':'focus','id':'request','target':path},log.add,(q)async{
        log.add('${q["kind"]} ${q["directiveId"]}');return {'ackClientOpId':q['clientOpId']};
      });
    }
    expect(log,[path,'AckDirective request','AckDirective request']);
  });
  testWidgets('Managed form mounts the twelve catalog nodes and contribution overflow',(t)async{
    final schema=UiSchemaV2.fromValidatedJson({
      'schemaVersion':'aifina.ui/v2','schemaId':'sample','title':'Example',
      'root':{'component':'AfPage','id':'root','children':[
        {'component':'AfSection','id':'section','title':'Section'},
        {'component':'AfTabs','id':'tabs','children':[{'component':'AfCard','id':'card','title':'Details'}]},
        {'component':'AfForm','id':'form','children':[{'component':'AfField','id':'text','label':'Note'}]},
        {'component':'AfFilterBar','id':'filters','label':'Search'},
        {'component':'AfToolbar','id':'tools','actions':[for(final label in ['Open','More'])
          {'label':label,'extensionId':'extension'}]},
        {'component':'AfKpi','id':'metric','label':'Revenue','value':{'minor':'1200','currency':'EUR'}},
        {'component':'AfReportSkd','id':'report','title':'Report'},
        {'component':'AfDataGrid','id':'grid','columns':[{'key':'amount','title':'Value'}]},
        {'component':'AfWebViewSlot','id':'slot','extensionId':'ext_01J00000000000000000000051','resourceUri':'ui://waybill/main'}
      ]}});
    await t.pumpWidget(AfFormRenderer(schema:schema,window:(q)async=>{}));
    for(final label in ['Section','Note','Search','Open','Ещё ⋯','12,00 EUR','Report']){expect(find.text(label),findsOneWidget);}
    expect(find.byType(AxDataGrid),findsOneWidget);
    expect(find.byType(Form),findsOneWidget);
  });
}
