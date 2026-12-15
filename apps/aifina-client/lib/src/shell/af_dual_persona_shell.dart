import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../ai_chat/chat_drawer.dart';
import '../grid/grid_edit_session.dart';
import '../ui_schema/af_form_renderer.dart';
import '../routes/migration_wizard_slot.dart';
import '../cockpit/af_owner_cockpit_view.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../transport/aifina_transport.dart';

class AfDualPersonaShell extends StatefulWidget {
  const AfDualPersonaShell({super.key, required this.api, required this.account, this.orgId});
  final String? orgId;
  final PersonaTransport api;
  final Widget account;
  @override
  State<AfDualPersonaShell> createState() => _Shell();
}

class _Shell extends State<AfDualPersonaShell> {
  ChatSession? chat;
  final postTarget=FocusNode();
  void focusTarget(String target){
    if(target=='doc.primary.post'){
      final control=postTarget.traversalDescendants.firstOrNull;
      if(control==null)throw StateError('Control unavailable');
      control.requestFocus();
      if(control.context case final BuildContext ctx)Scrollable.ensureVisible(ctx);
    }else if(target==chat?.screen||target=='studio.journal'){
      setState((){
        chat!.epoch++;
        section='';
        account=target=='studio.journal';
      });
    }else{throw StateError('Target unavailable');}
  }
  @override void dispose(){
    chat?.dispose();
    postTarget.dispose();
    super.dispose();
  }
  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '';
  String lastDraft = '',panel='',section='';
  List<String> rail=[],help=[];
  void toggle(String value)=>setState(()=>panel=panel==value?'':value);
  KeyEventResult shortcuts(FocusNode _,KeyEvent event){
    if(event is! KeyDownEvent)return KeyEventResult.ignored;
    final keys=HardwareKeyboard.instance;
    if(keys.isShiftPressed&&event.physicalKey==PhysicalKeyboardKey.keyR){
      toggle('correction');
    }else if(keys.isAltPressed){
      switch(event.physicalKey){
        case PhysicalKeyboardKey.keyP:
          final d=choices.where((d)=>d['role']!=active).firstOrNull;
          if(!busy&&d!=null)select(d,true);
        case PhysicalKeyboardKey.keyI:toggle('inspector');
        case PhysicalKeyboardKey.keyA:toggle('assistant');
        default:return KeyEventResult.ignored;
      }
    }else if(event.physicalKey==PhysicalKeyboardKey.escape&&panel.isNotEmpty){
      toggle(panel);
    }else{return KeyEventResult.ignored;}
    return KeyEventResult.handled;
  }
  bool busy = true, account = false;
  @override
  void initState() {
    super.initState();
    open();
  }

  String _message(Object failure) {
    if (failure is ProblemDetails && RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$').hasMatch(failure.code)) {
      return failure.code;
    }
    return 'Unable to open workspace';
  }

  Future<void> open() async {
    try {
      final nav = await widget.api.load('studio.shell');
      if (!mounted) return;
      if(widget.api is NativePersonaTransport){
        final profile=await widget.api.load('onboarding.profile');
        if(!mounted)return;
        help=((profile['help'] as PersonaJson)['workspace'] as List<Object?>).cast<String>();
      }
      choices = (nav['destinations'] as List<Object?>).cast<PersonaJson>();
      if (nav['active'] case final PersonaJson d) {
        await select(d, false);
      }
    } catch (e) {
      if (mounted) error = _message(e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> select(PersonaJson d, bool switchRole) async {
    if (switchRole && busy) return;
    chat?.dispose();
    chat=null;
    setState(() {
      busy = true;
      active = '';panel='';rail=[];section='';
      error = '';
    });
    try {
      if (switchRole) {
        await widget.api.activate(d['role'] as String);
        if (!mounted) return;
      }
      final page = await widget.api.load(
        d['screenKey'] as String,
        d['role'] == 'chief_accountant' && lastDraft.isNotEmpty ? '=$lastDraft' : '',
      );
      if (!mounted) return;
      final screen = page['screen'] as PersonaJson;
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      active = d['role'] as String;
      pages[active] = page;
      chat=ChatSession(widget.api,d['screenKey'] as String,widget.orgId??'',
        ()=>mounted&&panel=='assistant',focusTarget);
      rail=(d['navSections'] as List<Object?>? ?? []).cast<String>();
    } catch (e) {
      if (mounted) error = _message(e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => AfAppRoot(
    home: AfPage(
      body: SafeArea(
        child: Focus(autofocus:true,onKeyEvent:shortcuts,
          child: Column(
            children: [
              Wrap(
                children: [
                  AfButton(
                    onPressed: () => setState((){account=!account;chat?.epoch++;}),
                    child: Text(account ? 'Workspace' : 'Account card'),
                  ),
                  if (widget.orgId case final String org)
                    Builder(builder: (ctx) => AfButton(
                      onPressed: () => Navigator.of(ctx).push(PageRouteBuilder<void>(
                        pageBuilder: (_, _, _) => AfSelection(child: MigrationWizardSlot(api:widget.api, orgId:org)))),
                      child: const Text('Migration'))),
                  AfButton(onPressed:()=>toggle('checklist'),child:const Text('Первые шаги')),
                  AfButton(onPressed:()=>toggle('help'),child:const Text('?')),
                  if(chat!=null)AfButton(onPressed:()=>toggle('assistant'),child:const Text('AI Chat')),
                  if (!account)
                    for (final d in choices)
                      AfButton(onPressed: busy ? null : () => select(d, true), child: Text(d['title'] as String)),
                ],
              ),
              if (error.isNotEmpty && !account) Text(error),
              Expanded(
                child: Row(children:[
                  if(rail.isNotEmpty&&!account)SizedBox(width:MediaQuery.sizeOf(context).width<=1366?56:220,
                    child:ListView(children:[for(final name in rail)
                      Semantics(label:name,child:AfButton(onPressed:()=>setState((){section=name;panel='inspector';chat?.epoch++;}),
                        child:Text(MediaQuery.sizeOf(context).width<=1366?name.characters.take(2).toString():name)))])),
                  Expanded(child: IndexedStack(
                  index: account
                      ? 0
                      : active == 'owner'
                      ? 1
                      : active == 'chief_accountant'
                      ? 2
                      : 3,
                  children: [
                    if (account) widget.account else const SizedBox(),
                    if (active == 'owner')
                      SingleChildScrollView(child: AfOwnerCockpitView(screen: pages[active]!['screen'] as PersonaJson))
                    else
                      const SizedBox(),
                    if (pages['chief_accountant'] case final PersonaJson page)
                      ExcludeFocus(
                        excluding: active != 'chief_accountant' || account,
                        child: DetailSplitDocWorkbench(
                          postTarget: postTarget,
                          page: page,
                          api: widget.api,
                          bookmark: (id) => lastDraft = id,
                          active: active == 'chief_accountant' && !account,
                        ),
                      )
                    else
                      const SizedBox(),
                    if(active.isNotEmpty&&active!='chief_accountant'&&active!='owner')
                      AfFormRenderer(schema:UiSchemaV2.fromValidatedJson(
                        ((pages[active]!['screen'] as PersonaJson)['document'] as PersonaJson)['schemaJson'] as PersonaJson))
                    else const SizedBox(),
                  ],
                )),
                if(panel.isNotEmpty)SizedBox(width:MediaQuery.sizeOf(context).width.clamp(0,1000)*.34,
                  child:ListView(children:[
                    AfButton(onPressed:()=>toggle(panel),child:const Text('Закрыть')),
                    switch(panel){
                      'help'=>ContextualHelpCard(help),
                      'checklist'=>OnboardingChecklist(active,account,lastDraft.isNotEmpty),
                      'assistant'=>chat==null?const SizedBox():ChatDrawer(chat!,active=='chief_accountant'?lastDraft:''),
                      'correction'=>CorrectionPanel(widget.api,widget.orgId),
                      _=>Column(children:[Text(section),for(final tab in ['Учёт','Связи','Предприятие','Файлы и аудит'])
                        AfDisclosure(title:Text(tab),children:[Text(lastDraft.isEmpty?'Документ не выбран':lastDraft)])]),
                    }
                  ])),
                ]),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}

class ContextualHelpCard extends StatelessWidget{
  const ContextualHelpCard(this.lines,{super.key});
  final List<String> lines;
  @override Widget build(BuildContext context)=>AfCard(child:Column(children:[
    for(final s in (lines.isEmpty?['Alt+I · Инспектор','Alt+A · Помощник','Shift+R · Исправление']:lines).take(5))Text(s)]));
}

class OnboardingChecklist extends StatelessWidget{
  const OnboardingChecklist(this.role,this.account,this.reviewed,{super.key});
  final String role;
  final bool account,reviewed;
  @override Widget build(BuildContext context)=>Column(children:[
    Text('Роль · $role'),Text('${account?"✓":"○"} Открыть карточку'),Text('${reviewed?"✓":"○"} Проверить документ')]);
}

class CorrectionPanel extends StatefulWidget {
  const CorrectionPanel(this.api,this.org,{super.key});
  final PersonaTransport api;
  final String? org;
  @override State<CorrectionPanel> createState()=>_Correction();
}
class _Correction extends State<CorrectionPanel>{
  String entry='',date='',reason='',result='',key='';
  bool busy=false;
  Future<void> correct()async{
    if(busy||widget.org==null)return;
    setState(()=>busy=true);
    try{
      if(key.isEmpty)key=operationId();
      final response=await widget.api.migrationOperation({'write':true,'key':'ledger.red_storno'},
        {'entryId':entry,'occurredOn':date,'reason':reason},widget.org!,key);
      result='Сторно · ${response["aggregateId"]??(response["data"] as PersonaJson)["aggregateId"]}';
    }catch(_){result='Проверьте период или обратитесь к главному бухгалтеру';}
    finally{if(mounted)setState(()=>busy=false);}
  }
  @override Widget build(BuildContext context)=>Column(children:[
    const Text('Исправить документ'),
    AfTextField(enabled:!busy,label:'Было · номер записи',onChanged:(v)=>setState((){entry=v;key='';})),
    AfTextField(enabled:!busy,label:'Дата исправления',onChanged:(v)=>setState((){date=v;key='';})),
    AfTextField(enabled:!busy,label:'Причина',onChanged:(v)=>setState((){reason=v;key='';})),
    Text('Станет · обратная запись за $date. Исходная запись сохранится.'),
    AfButton(onPressed:busy||entry.isEmpty||date.isEmpty||reason.isEmpty?null:correct,child:const Text('Создать сторно')),
    Text(result)
  ]);
}
