import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:aifina_contracts/aifina_contracts.dart';

import '../grid/ax_windowed_grid_source.dart';
import '../grid/ax_data_grid.dart';
import '../grid/grid_edit_session.dart';
import '../renderers/af_hitl_approval_drawer.dart';
import '../transport/aifina_transport.dart' show ConfirmationTransport;
import '../webview/af_webview_slot.dart';
import 'af_form_action_router.dart';

export 'af_form_action_router.dart';

class AfFormRenderer extends StatefulWidget {
  const AfFormRenderer({
    super.key,
    required this.schema,
    this.window,
    this.edit,
    this.initialFilters,
    this.preview,
    this.confirmation,
    this.action,
    this.onFormAction,
    this.actionController,
    this.orgId = '',
  });
  final void Function(Json,Json)? action;
  final FormActionHandler? onFormAction;
  final FormActionSessionController? actionController;
  final String orgId;
  final UiSchemaV2 schema;
  final GridCall? window, edit;
  final MoneyDto? preview;
  final ConfirmationTransport? confirmation;
  final Json? initialFilters;
  @override
  State<AfFormRenderer> createState() => _FormState();
}

class _FormState extends State<AfFormRenderer> {
  final tabs=<String,int>{};
  final filters=<String,String>{};
  final Map<String, FocusNode> _actionFocusNodes = <String, FocusNode>{};
  FormActionSessionController? _ownedController;
  FormActionSessionController get _actionController =>
      widget.actionController ?? (_ownedController ??= FormActionSessionController());

  FocusNode _actionFocusNode(String key) =>
      _actionFocusNodes.putIfAbsent(key, () => FocusNode(debugLabel: 'af_action_$key'));

  @override
  void initState() {
    super.initState();
    _actionController.bindScope('${widget.orgId}|${widget.schema.schemaId}');
    _actionController.addListener(_onActionStateChanged);
  }

  @override
  void didUpdateWidget(covariant AfFormRenderer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.actionController != widget.actionController) {
      final prev = oldWidget.actionController ?? _ownedController;
      prev?.removeListener(_onActionStateChanged);
      _actionController.addListener(_onActionStateChanged);
    }
    _actionController.bindScope('${widget.orgId}|${widget.schema.schemaId}');
  }

  void _onActionStateChanged() {
    if (mounted) setState(() {});
  }

  void _restoreActionFocus(String? key) {
    if (key == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final node = _actionFocusNodes[key];
      if (node != null && node.canRequestFocus) {
        node.requestFocus();
      }
    });
  }

  Future<void> _handleToolbarAction(Json a) async {
    final key = formActionKey(a);
    final node = _actionFocusNode(key);
    if (node.canRequestFocus) node.requestFocus();
    if (widget.action != null &&
        widget.onFormAction == null &&
        widget.actionController == null) {
      widget.action!(a, filters);
      return;
    }
    final outcome = await _actionController.invoke(
      action: a,
      filters: filters,
      orgId: widget.orgId,
      schemaId: widget.schema.schemaId,
      handler: widget.onFormAction,
    );
    if (outcome.status != FormActionStatus.needsConfirmation) {
      _restoreActionFocus(key);
    }
  }

  Future<void> _confirmPendingAction() async {
    final initiator = _actionController.pendingConfirmation?.actionKey;
    await _actionController.confirmPending(widget.onFormAction);
    _restoreActionFocus(initiator);
  }

  void _cancelPendingAction() {
    final initiator = _actionController.pendingConfirmation?.actionKey;
    _actionController.cancelPending();
    _restoreActionFocus(initiator);
  }

  @override
  void dispose() {
    _actionController.removeListener(_onActionStateChanged);
    _ownedController?.dispose();
    for (final node in _actionFocusNodes.values) {
      node.dispose();
    }
    _actionFocusNodes.clear();
    super.dispose();
  }

  Widget _buildActionFeedback() {
    final outcome = _actionController.lastOutcome;
    final pending = _actionController.pendingConfirmation;
    if (outcome == null && pending == null) return const SizedBox.shrink();
    return Semantics(
      container: true,
      liveRegion: true,
      child: AfCard(
        key: const ValueKey('af_form_action_status'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (outcome != null) ...[
              Text('${outcome.statusLabel} · Получатель: ${outcome.adapterLabel}'),
              Text(outcome.message),
              if (outcome.receiptRef != null) Text('Квитанция: ${outcome.receiptRef}'),
              if (outcome.rereadVerified == true)
                const Text('Повторное чтение: подтверждено')
              else if (outcome.rereadVerified == false)
                const Text('Повторное чтение: не подтверждено'),
            ],
            if (pending != null) ...[
              Text(outcome?.confirmPrompt ??
                  'Подтвердите действие «${pending.label}»?'),
              Wrap(
                children: [
                  AfButton(
                    key: const ValueKey('af_form_action_confirm'),
                    primary: true,
                    busy: _actionController.busy,
                    onPressed: _actionController.busy ? null : _confirmPendingAction,
                    child: const Text('Подтвердить'),
                  ),
                  AfButton(
                    key: const ValueKey('af_form_action_cancel'),
                    onPressed: _actionController.busy ? null : _cancelPendingAction,
                    child: const Text('Отменить'),
                  ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget childOf(Json node)=>this.node(node);
  Widget node(Json n) {
    if (n['component'] == 'AfWebViewSlot') {
      return AfWebViewSlot(key: ValueKey([widget.schema.revisionId,n['id'],n['extensionId'],n['resourceUri']].join('|')),
        extension:n['extensionId'] as String? ?? '', resource:n['resourceUri'] as String? ?? '',
        height:n['minHeightPx'] as int? ?? 120);
    }
    if (n['component'] == 'AfDataGrid' && widget.window != null) {
      return AxDataGrid(
        key:ValueKey(n['id']),fetch: widget.window!,edit:widget.edit,
        compact:n['compact']==true||MediaQuery.sizeOf(context).height<=768,
        columns: (n['columns'] as List<Object?>).cast<Json>(),
        initialFilters: widget.initialFilters,
      );
    }
    if (n['component'] == 'AfField' && n['readOnly'] == true) {
      return Semantics(
        textField: true,
        readOnly: true,
        child: Text(n['label'] as String? ?? n['id'] as String),
      );
    }
    if (n['fieldKind'] == 'money' && widget.edit != null) {
      return _MoneyField(
        key: ValueKey(n['id']),
        label: n['label'] as String,
        submit: (minor) async {
          final id = operationId();
          final receipt = await widget.edit!({
            'clientOpId': id,
            'value': {
              'minor': minor,
              'currency': widget.initialFilters?['currency'] ?? widget.preview?.currency ?? 'EUR',
            },
            'field': (n['bind'] as String).substring(1),
            'rowId': widget.schema.revisionId.replaceFirst(RegExp('^[^_]+_'), 'row_'),
          });
          if (receipt['ackClientOpId'] != id) throw const FormatException('Unexpected acknowledgement');
          return MoneyDto.fromJson(((receipt['patch'] as List<Object?>).first as Json)['value'] as Json).minorString;
        },
      );
    }
    final id=n['id'] as String;
    final label=(n['label']??n['title']??id) as String;
    final children=(n['children'] as List<Object?>? ?? []).cast<Json>().where((v)=>v['hidden']!=true).toList();
    final content=Column(crossAxisAlignment:CrossAxisAlignment.start,children:[
      if(n['title'] case final String title)Text(title),
      if(n['proCodeHookRef'] case {'hookId':final String hook})Text(hook),
      for(final child in children.where((v)=>v['disclosureLevel']!='L2'))node(child),
      if(children.any((v)=>v['disclosureLevel']=='L2'))AfDisclosure(title:const Text('Подробности'),
        children:children.where((v)=>v['disclosureLevel']=='L2').map(childOf).toList()),
    ]);
    switch(n['component']){
      case 'AfPage':return content;
      case 'AfSection':return Padding(padding:const EdgeInsets.symmetric(vertical:6),child:content);
      case 'AfTabs':
        final selected=tabs[id]??0;
        return Column(children:[if(n['title']!=null)Text(label),Wrap(children:[for(final (i,tab) in children.indexed)
          AfFilterChip(label:Text((tab['title']??tab['id']) as String),selected:selected==i,
            onSelected:(_)=>setState(()=>tabs[id]=i))]),
          if(children.isNotEmpty)IndexedStack(index:selected,children:children.map(childOf).toList())]);
      case 'AfCard':return AfCard(child:content);
      case 'AfForm':return Form(child:content);
      case 'AfField':return AfTextField(label:label,initialValue:n['value'] as String?,onChanged:(v)=>filters[id]=v);
      case 'AfDataGrid':return AfCard(child:Text('$label · Нет данных'));
      case 'AfToolbar':
        final actions=ContributionRegistry((n['actions'] as List<Object?>? ?? []).cast<Json>());
        Widget button(Json a) {
          final key = formActionKey(a);
          final label = a['label'] as String;
          final isExt = isExtensionFormAction(a);
          return AfButton(
            focusNode: _actionFocusNode(key),
            busy: _actionController.busy && _actionController.lastInitiatorKey == key,
            semanticLabel: label,
            semanticHint: isExt
                ? 'Действие расширения ${a['extensionId']}'
                : 'Действие формы',
            onPressed: _actionController.busy ? null : () => _handleToolbarAction(a),
            child: Text(label),
          );
        }
        return Wrap(children:[...actions.inline.map(button),
          if(actions.more.isNotEmpty)AfDisclosure(title:const Text('Ещё ⋯'),children:actions.more.map(button).toList())]);
      case 'AfFilterBar':return Wrap(children:[for(final f in (n['fields'] as List<Object?>? ?? [n]).cast<Json>())
        SizedBox(width:180,child:AfTextField(label:(f['label']??label) as String,onChanged:(v)=>filters[f['id'] as String]=v))]);
      case 'AfReportSkd':return AfDisclosure(title:Text(label),children:[
        for(final row in (n['rows'] as List<Object?>? ?? []).cast<Json>())
          Wrap(children:[for(final value in row.values)Text(display(value))])]);
      case 'AfKpi':return AfCard(child:Column(children:[Text(label),Text(display(n['value']))]));
      default:throw const FormatException('Unknown component');
    }
  }

  String display(Object? v)=>switch(v){String s=>s,Json m when m.containsKey('minor')=>MoneyDto.fromJson(m).formatDisplay(),_=>'—'};

  @override
  Widget build(BuildContext context) {
    ClientCatalogGuard.assertValidTree(widget.schema.rawJson);
    return AfAppRoot(
      home: AfPage(
        body: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(widget.schema.title),
              _buildActionFeedback(),
              if(widget.confirmation case final ConfirmationTransport transport) AfHitlApprovalDrawer(key: ValueKey(transport), transport: transport),
              if (widget.preview != null) Text(widget.preview!.formatDisplay()),
              node(widget.schema.rawJson['root'] as Json),
            ],
          ),
        ),
      ),
    );
  }
}

class _MoneyField extends StatefulWidget {
  const _MoneyField({super.key, required this.label, required this.submit});
  final String label;
  final Future<String> Function(String) submit;
  @override
  State<_MoneyField> createState() => _MoneyState();
}

class _MoneyState extends State<_MoneyField> {
  final controller = TextEditingController();
  final focus = FocusNode();
  int revision = 0;
  String confirmed = '';
  String? error;
  @override
  void initState() {
    super.initState();
    focus.addListener(blur);
    controller.addListener(guardComposition);
  }

  bool get isComposing => !controller.value.composing.isCollapsed;

  void guardComposition() {
    if (isComposing) revision++;
  }

  void blur() {
    if (!focus.hasFocus && controller.text != confirmed) submit();
  }

  Future<void> submit() async {
    if (isComposing) return;
    final issued = ++revision;
    try {
      final minor = await widget.submit(controller.text);
      if (!mounted || revision != issued) return;
      confirmed = minor;
      final sel = controller.selection;
      controller.value = TextEditingValue(
        text: minor,
        selection: TextSelection(
          baseOffset: sel.baseOffset.clamp(0, minor.length),
          extentOffset: sel.extentOffset.clamp(0, minor.length),
        ),
      );
      setState(() => error = null);
    } catch (e) {
      if (mounted && revision == issued) setState(() => error = 'Проверьте значение и повторите');
    }
  }

  @override
  void dispose() {
    focus.removeListener(blur);
    focus.dispose();
    controller.removeListener(guardComposition);
    controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Focus(
    onKeyEvent: (_,event) {
        if(isComposing||event is! KeyDownEvent||event.physicalKey!=PhysicalKeyboardKey.escape)return KeyEventResult.ignored;
        revision++;
        controller.value = TextEditingValue(text: confirmed);
        setState(() => error = null);
        return KeyEventResult.handled;
    },
    child: AfTextField(
      controller: controller,
      focusNode: focus,
      label: widget.label, error: error,
      onChanged: (_) => revision++,
      onEditingComplete: submit,
    ),
  );
}

/// Presentation only. The host resolves extension trust and admitted commands.
class ContributionRegistry {
  final inline=<Json>[],more=<Json>[];
  ContributionRegistry(List<Json> actions){
    final seen=<String>{};
    int rank(Json action)=>const {'first_party':0,'verified':1}[action['trustTier']]??2;
    final ordered=actions.indexed.toList()..sort((a,b){
      final order=rank(a.$2).compareTo(rank(b.$2));
      return order==0?a.$1.compareTo(b.$1):order;
    });
    for(final (_,action) in ordered){
      final id=action['extensionId'] as String?;
      (id==null||seen.add(id)?inline:more).add(action);
    }
  }
}
