import 'dart:async';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../ai_chat/chat_drawer.dart';
import '../grid/grid_edit_session.dart';
import '../ui_schema/af_form_renderer.dart';
import '../routes/migration_wizard_slot.dart';
import '../cockpit/af_owner_cockpit_view.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../transport/aifina_transport.dart';

const _kSectionLabels = <String, String>{
  'cockpit': 'Обзор',
  'cash': 'Деньги',
  'taxes': 'Налоги',
  'pnl': 'Прибыль',
  'approvals': 'Согласования',
  'ledger': 'Учёт',
  'primary_docs': 'Документы',
  'edo': 'Электронные документы',
  'assets_stock': 'Активы и склад',
  'close': 'Закрытие месяца',
  'reports': 'Отчёты',
};

String _sectionLabel(String key) => _kSectionLabels[key] ?? key;

String? _readContextString(PersonaJson? map, List<String> keys) {
  if (map == null) return null;
  for (final k in keys) {
    final v = map[k];
    if (v is String && v.trim().isNotEmpty) return v.trim();
  }
  return null;
}

const double _kWideBreakpointPx = 1366;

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
  final postTarget = FocusNode();
  final menuToggleFocus = FocusNode();
  final contentFocus = FocusNode();
  int _contextEpoch = 0;

  void focusTarget(String target) {
    if (target == 'doc.primary.post') {
      final control = postTarget.traversalDescendants.firstOrNull;
      if (control == null) throw StateError('Control unavailable');
      control.requestFocus();
      if (control.context case final BuildContext ctx) Scrollable.ensureVisible(ctx);
    } else if (target == chat?.screen || target == 'studio.journal') {
      setState(() {
        chat!.epoch++;
        section = '';
        account = target == 'studio.journal';
      });
    } else {
      throw StateError('Target unavailable');
    }
  }

  @override
  void dispose() {
    ++_contextEpoch;
    chat?.dispose();
    postTarget.dispose();
    menuToggleFocus.dispose();
    contentFocus.dispose();
    super.dispose();
  }

  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '';
  String lastDraft = '', panel = '', section = '';
  String orgTitle = '', period = '', freshness = '', selectedDay = '';
  List<String> rail = [], help = [];
  bool busy = true, account = false, railCollapsed = false, menuOpen = false, contextMismatch = false;

  void toggle(String value) => setState(() => panel = panel == value ? '' : value);

  void _closeMenu() {
    setState(() => menuOpen = false);
    final btn = menuToggleFocus.traversalDescendants.firstOrNull;
    btn?.requestFocus();
  }

  void _clearContext() {
    chat?.dispose();
    chat = null;
    choices = [];
    pages.clear();
    active = '';
    error = '';
    lastDraft = '';
    panel = '';
    section = '';
    orgTitle = '';
    period = '';
    freshness = '';
    selectedDay = '';
    rail = [];
    help = [];
    account = false;
    menuOpen = false;
    contextMismatch = false;
  }

  void _applyContextMeta(PersonaJson source) {
    if (_readContextString(source, const ['orgTitle', 'orgName', 'companyName']) case final String v) {
      orgTitle = v;
    }
    if (_readContextString(source, const ['period', 'periodLabel']) case final String v) {
      period = v;
    }
    if (_readContextString(source, const ['freshness', 'asOf', 'updatedAt', 'dataMode']) case final String v) {
      freshness = v;
    }
    if (_readContextString(source, const ['selectedDay', 'asOfDay']) case final String v) {
      selectedDay = v;
    }
  }

  bool _matchesExpectedOrg(PersonaJson source) {
    final expected = widget.orgId ?? '';
    if (expected.isEmpty) return true;
    final actual = source['orgId'];
    if (actual is String && actual.isNotEmpty && actual != expected) return false;
    if (source['drafts'] case final List<Object?> drafts) {
      for (final item in drafts) {
        if (item is PersonaJson) {
          final draftOrg = item['orgId'];
          if (draftOrg is String && draftOrg.isNotEmpty && draftOrg != expected) return false;
        }
      }
    }
    return true;
  }

  void _rejectOrgMismatch() {
    _clearContext();
    contextMismatch = true;
    error = 'Контекст компании не совпадает с выбранной областью';
  }

  KeyEventResult shortcuts(FocusNode _, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    if (keys.isShiftPressed && event.physicalKey == PhysicalKeyboardKey.keyR) {
      toggle('correction');
    } else if (keys.isAltPressed) {
      switch (event.physicalKey) {
        case PhysicalKeyboardKey.keyP:
          final d = choices.where((d) => d['role'] != active).firstOrNull;
          if (!busy && d != null) select(d, true);
        case PhysicalKeyboardKey.keyI:
          toggle('inspector');
        case PhysicalKeyboardKey.keyA:
          toggle('assistant');
        default:
          return KeyEventResult.ignored;
      }
    } else if (event.physicalKey == PhysicalKeyboardKey.escape) {
      if (menuOpen) {
        _closeMenu();
      } else if (panel.isNotEmpty) {
        toggle(panel);
      } else {
        return KeyEventResult.ignored;
      }
    } else {
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  void initState() {
    super.initState();
    open();
  }

  @override
  void didUpdateWidget(AfDualPersonaShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.api != oldWidget.api || widget.orgId != oldWidget.orgId) {
      _clearContext();
      busy = true;
      unawaited(open(notifyStart: false));
    }
  }

  String _message(Object failure) {
    if (failure is ProblemDetails && RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$').hasMatch(failure.code)) {
      return failure.code;
    }
    return 'Unable to open workspace';
  }

  Future<void> open({bool notifyStart = true}) async {
    final epoch = ++_contextEpoch;
    if (notifyStart) {
      setState(() {
        _clearContext();
        busy = true;
      });
    }
    try {
      final nav = await widget.api.load('studio.shell');
      if (!mounted || epoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(nav)) {
        setState(_rejectOrgMismatch);
        return;
      }
      _applyContextMeta(nav);
      if (widget.api is NativePersonaTransport) {
        final profile = await widget.api.load('onboarding.profile');
        if (!mounted || epoch != _contextEpoch) return;
        help = ((profile['help'] as PersonaJson)['workspace'] as List<Object?>).cast<String>();
      }
      choices = (nav['destinations'] as List<Object?>).cast<PersonaJson>();
      if (nav['active'] case final PersonaJson d) {
        await _selectWithEpoch(d, false, epoch, notifyStart: false);
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        _clearContext();
        error = _message(e);
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Future<void> select(PersonaJson d, bool switchRole) async {
    if (switchRole && busy) return;
    await _selectWithEpoch(d, switchRole, switchRole ? ++_contextEpoch : _contextEpoch);
  }

  Future<void> _selectWithEpoch(PersonaJson d, bool switchRole, int epoch, {bool notifyStart = true}) async {
    chat?.dispose();
    chat = null;
    void resetSelection() {
      busy = true;
      active = '';
      panel = '';
      rail = [];
      section = '';
      menuOpen = false;
      contextMismatch = false;
      error = '';
    }
    if (notifyStart) {
      setState(resetSelection);
    } else {
      resetSelection();
    }
    try {
      if (switchRole) {
        await widget.api.activate(d['role'] as String);
        if (!mounted || epoch != _contextEpoch) return;
      }
      final page = await widget.api.load(
        d['screenKey'] as String,
        d['role'] == 'chief_accountant' && lastDraft.isNotEmpty ? '=$lastDraft' : '',
      );
      if (!mounted || epoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(page)) {
        setState(_rejectOrgMismatch);
        return;
      }
      final screen = page['screen'] as PersonaJson;
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      _applyContextMeta(page);
      _applyContextMeta(screen);
      active = d['role'] as String;
      pages[active] = page;
      chat = ChatSession(
        widget.api,
        d['screenKey'] as String,
        widget.orgId ?? '',
        () => mounted && panel == 'assistant',
        focusTarget,
      );
      rail = (d['navSections'] as List<Object?>? ?? []).cast<String>();
      if (rail.isNotEmpty) section = rail.first;
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        pages.clear();
        active = '';
        rail = [];
        section = '';
        panel = '';
        error = _message(e);
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  String _companyLabel() {
    if (orgTitle.isNotEmpty) return orgTitle;
    if (widget.orgId case final String id when id.isNotEmpty) return id;
    return 'не указана';
  }

  String _roleLabel() {
    for (final d in choices) {
      if (d['role'] == active && d['title'] is String && (d['title'] as String).isNotEmpty) {
        return d['title'] as String;
      }
    }
    return active.isNotEmpty ? active : 'не назначена';
  }

  Widget _contextBar() => Semantics(
    container: true,
    label: 'Контекст рабочего пространства',
    child: AfCard(
      key: const ValueKey('shell_context_bar'),
      child: SizedBox(
        width: double.infinity,
        child: Wrap(
          spacing: 12,
          runSpacing: 6,
          children: [
            Text('Компания · ${_companyLabel()}', key: const ValueKey('shell_context_company'), softWrap: true),
            Text('Роль · ${_roleLabel()}', key: const ValueKey('shell_context_role'), softWrap: true),
            Text('Период · ${period.isNotEmpty ? period : 'не указан'}', key: const ValueKey('shell_context_period'), softWrap: true),
            Text('Свежесть · ${freshness.isNotEmpty ? freshness : 'не указана'}', key: const ValueKey('shell_context_freshness'), softWrap: true),
            if (selectedDay.isNotEmpty)
              Text('День · $selectedDay', key: const ValueKey('shell_context_day'), softWrap: true),
            if (section.isNotEmpty)
              Text('Раздел · ${_sectionLabel(section)}', key: const ValueKey('shell_context_section'), softWrap: true),
          ],
        ),
      ),
    ),
  );

  Widget _actionBar(bool wide) => Wrap(
    spacing: 8,
    runSpacing: 6,
    children: [
      if (rail.isNotEmpty && !account)
        Focus(
          focusNode: menuToggleFocus,
          canRequestFocus: false,
          child: AfButton(
            key: const ValueKey('shell_menu_toggle'),
            primary: !wide && menuOpen,
            onPressed: () => setState(() {
              if (wide) {
                railCollapsed = !railCollapsed;
              } else {
                menuOpen = !menuOpen;
              }
            }),
            child: Text(wide && !railCollapsed ? 'Свернуть меню' : 'Меню'),
          ),
        ),
      AfButton(
        onPressed: () => setState(() {
          account = !account;
          chat?.epoch++;
        }),
        child: Text(account ? 'Workspace' : 'Account card'),
      ),
      if (widget.orgId case final String org)
        Builder(
          builder: (ctx) => AfButton(
            onPressed: () => Navigator.of(ctx).push(
              PageRouteBuilder<void>(
                pageBuilder: (_, _, _) => AfSelection(child: MigrationWizardSlot(api: widget.api, orgId: org)),
              ),
            ),
            child: const Text('Migration'),
          ),
        ),
      AfButton(onPressed: () => toggle('checklist'), child: const Text('Первые шаги')),
      AfButton(onPressed: () => toggle('help'), child: const Text('?')),
      if (chat != null) AfButton(onPressed: () => toggle('assistant'), child: const Text('AI Chat')),
      if (!account)
        for (final d in choices)
          AfButton(
            onPressed: busy ? null : () => select(d, true),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Text(d['title'] as String, softWrap: true),
            ),
          ),
    ],
  );

  List<Widget> _navItems({required bool closeOnSelect}) => [
    for (final name in rail)
      Semantics(
        selected: section == name,
        label: _sectionLabel(name),
        child: AfButton(
          key: ValueKey('shell_nav_$name'),
          primary: section == name,
          onPressed: () {
            setState(() {
              section = name;
              chat?.epoch++;
              if (closeOnSelect) menuOpen = false;
            });
            if (closeOnSelect) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (!mounted) return;
                contentFocus.requestFocus();
                if (contentFocus.context case final BuildContext ctx) {
                  Scrollable.ensureVisible(ctx);
                }
              });
            }
          },
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: SizedBox(
              width: double.infinity,
              child: Text(_sectionLabel(name), softWrap: true),
            ),
          ),
        ),
      ),
  ];

  Widget _errorBanner() => AfCard(
    key: const ValueKey('shell_error_banner'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(error, softWrap: true),
        AfButton(
          key: const ValueKey('shell_retry_btn'),
          onPressed: busy ? null : open,
          child: const Text('Повторить'),
        ),
      ],
    ),
  );

  Widget _panelContent() => switch (panel) {
    'help' => ContextualHelpCard(help),
    'checklist' => OnboardingChecklist(active, account, lastDraft.isNotEmpty),
    'assistant' => chat == null ? const SizedBox() : ChatDrawer(chat!, active == 'chief_accountant' ? lastDraft : ''),
    'correction' => CorrectionPanel(widget.api, widget.orgId),
    _ => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(section.isEmpty ? '' : _sectionLabel(section), softWrap: true),
        for (final tab in ['Учёт', 'Связи', 'Предприятие', 'Файлы и аудит'])
          AfDisclosure(title: Text(tab), children: [Text(lastDraft.isEmpty ? 'Документ не выбран' : lastDraft)]),
      ],
    ),
  };

  Widget _contentStack({required bool wrapOwnerScroll}) => IndexedStack(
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
        wrapOwnerScroll
            ? SingleChildScrollView(child: AfOwnerCockpitView(screen: pages[active]!['screen'] as PersonaJson))
            : AfOwnerCockpitView(screen: pages[active]!['screen'] as PersonaJson)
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
      if (active.isNotEmpty && active != 'chief_accountant' && active != 'owner')
        AfFormRenderer(
          schema: UiSchemaV2.fromValidatedJson(
            ((pages[active]!['screen'] as PersonaJson)['document'] as PersonaJson)['schemaJson'] as PersonaJson,
          ),
        )
      else
        const SizedBox(),
    ],
  );

  @override
  Widget build(BuildContext context) {
    return AfAppRoot(
      home: AfPage(
        body: SafeArea(
          child: LayoutBuilder(
            builder: (context, constraints) {
              final width = constraints.maxWidth.isFinite ? constraints.maxWidth : MediaQuery.sizeOf(context).width;
              final wide = width >= _kWideBreakpointPx;
              final panelWidth = (width * 0.34).clamp(280.0, 380.0);
              return Focus(
                autofocus: true,
                onKeyEvent: shortcuts,
                child: wide
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _contextBar(),
                          _actionBar(true),
                          if (error.isNotEmpty && !account) _errorBanner(),
                          Expanded(
                            child: Row(
                              children: [
                                if (rail.isNotEmpty && !account && !railCollapsed)
                                  SizedBox(
                                    key: const ValueKey('shell_wide_rail'),
                                    width: 200,
                                    child: ListView(children: _navItems(closeOnSelect: false)),
                                  ),
                                Expanded(
                                  child: Focus(
                                    focusNode: contentFocus,
                                    child: _contentStack(wrapOwnerScroll: true),
                                  ),
                                ),
                                if (panel.isNotEmpty)
                                  SizedBox(
                                    key: const ValueKey('shell_side_panel'),
                                    width: panelWidth,
                                    child: ListView(
                                      children: [
                                        AfButton(onPressed: () => toggle(panel), child: const Text('Закрыть')),
                                        _panelContent(),
                                      ],
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ],
                      )
                    : SingleChildScrollView(
                        key: const ValueKey('shell_narrow_scroll'),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            _contextBar(),
                            _actionBar(false),
                            if (error.isNotEmpty && !account) _errorBanner(),
                            if (menuOpen && rail.isNotEmpty && !account)
                              AfCard(
                                key: const ValueKey('shell_narrow_menu'),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: [
                                    AfButton(onPressed: _closeMenu, child: const Text('Закрыть меню')),
                                    ..._navItems(closeOnSelect: true),
                                  ],
                                ),
                              ),
                            if (panel.isNotEmpty)
                              AfCard(
                                key: const ValueKey('shell_side_panel'),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: [
                                    AfButton(onPressed: () => toggle(panel), child: const Text('Закрыть')),
                                    _panelContent(),
                                  ],
                                ),
                              ),
                            Focus(
                              focusNode: contentFocus,
                              child: _contentStack(wrapOwnerScroll: false),
                            ),
                          ],
                        ),
                      ),
              );
            },
          ),
        ),
      ),
    );
  }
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
