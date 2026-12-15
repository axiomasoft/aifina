import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

class _Forms implements ManagedFormTransport {
  String? submitted;
  @override
  Future<Json> formRequest(bool edit,Json q) async {
    if(edit){
      submitted=(q['value'] as Json)['minor'] as String;
      return {'ackClientOpId':q['clientOpId'],'patch':[{'value':{'minor':submitted,'currency':'EUR'}}]};
    }
    return {'queryEpoch':q['queryEpoch'],'pinnedWatermark':'81','cursor':null,'rows':[
      {'cells':{'debit':{'minor':'17','currency':'EUR'}}}
    ],'pinnedFooterRows':[{'debit':{'minor':'9007199254740993','currency':'EUR'}}]};
  }
}

void main(){
  testWidgets('Account card shows server footer and keeps the editor focused on acknowledgement',(t)async{
    final file=File('../../crates/aifina-studio/src/adapters/account_card.json');
    final raw=jsonDecode(file.readAsStringSync()) as Json;
    final forms=_Forms();
    await t.pumpWidget(AifinaApp(session:BootstrappedAifinaClient(
      initialSchema:UiSchemaV2.fromValidatedJson(raw),formTransport:forms,
      initialFilters:{'accountId':'acc_01J00000000000000000000051','bookCode':'MGMT','currency':'EUR',
        'period':{'start':'2026-03-01','end':'2026-03-31'}})));
    await t.pump();
    expect(find.text('90\u00a0071\u00a0992\u00a0547\u00a0409,93 EUR'),findsOneWidget);
    expect(find.text('0,17 EUR'),findsOneWidget);
    final field=find.byType(EditableText).first;
    await t.enterText(field,'47');
    await t.testTextInput.receiveAction(TextInputAction.done);
    await t.pump();
    expect(forms.submitted,'47');
    expect(t.widget<EditableText>(field).focusNode.hasFocus,isTrue);
    raw['root']={'id':'root','component':'AfPage','children':[{'id':'field','component':'AfField'}]};
    expect(()=>UiSchemaV2.fromValidatedJson(raw),throwsFormatException);
  });

  test('Three windows retained and stale completion cannot clear the new epoch',()async{
    final pending=Completer<Json>();
    final source=AxWindowedGridSource((q) async => q['queryEpoch']==1 ? pending.future :
      {'queryEpoch':q['queryEpoch'],'rows':List<Json>.generate(80,(_)=>{}),'cursor':{'sortKey':'next'}});
    source.reset({});
    final old=source.page(0);
    source.reset({'bookCode':'MGMT'});
    for(var i=0;i<5;i++){await source.page(i);}
    pending.complete({'queryEpoch':1});
    expect(await old,isNull);
    expect(source.residentWindows,3);
  });
}
