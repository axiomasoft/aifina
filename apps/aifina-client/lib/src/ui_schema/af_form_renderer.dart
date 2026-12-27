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
    this.gridSession,
    this.maxPasteRows = 80,
    this.resolvePasteRowKeys,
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
  final GridEditSession? gridSession;
  final int maxPasteRows;
  final PasteRowKeysResolver? resolvePasteRowKeys;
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
        key: ValueKey(n['id']),
        fetch: widget.window!,
        edit: widget.edit,
        compact: n['compact'] == true || MediaQuery.sizeOf(context).height <= 768,
        columns: (n['columns'] as List<Object?>).cast<Json>(),
        initialFilters: widget.initialFilters,
        session: widget.gridSession,
        maxPasteRows: widget.maxPasteRows,
        resolvePasteRowKeys: widget.resolvePasteRowKeys,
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
      final rawCurrency = n['currency'] ?? widget.initialFilters?['currency'] ?? widget.preview?.currency;
      final currency = rawCurrency is String ? rawCurrency : '';
      final rawBind = n['bind'] as String? ?? '';
      final fieldKey = rawBind.startsWith('/') ? rawBind.substring(1) : rawBind;
      final rowId = (n['rowId'] as String?) ??
          (widget.initialFilters?['rowId'] as String?) ??
          widget.schema.revisionId.replaceFirst(RegExp('^[^_]+_'), 'row_');
      final targetPath = '/rows/$rowId/$fieldKey';
      final fieldLabel = n['label'] as String? ?? fieldKey;
      final isRequired = n['required'] == true;
      return _MoneyField(
        key: ValueKey('${n['id']}|$rowId|$fieldKey'),
        label: fieldLabel,
        rowId: rowId,
        requiredField: isRequired,
        submit: (rawInput) async {
          if (!RegExp(r'^[A-Z]{3}$').hasMatch(currency)) {
            throw const FormatException('Не задана валюта поля');
          }
          final minor = rawInput.trim().replaceAll('\u2212', '-');
          if (minor.isEmpty) {
            throw const FormatException('Введите значение');
          }
          final id = operationId();
          final receipt = await widget.edit!({
            'clientOpId': id,
            'value': {
              'minor': minor,
              'currency': currency,
            },
            'field': fieldKey,
            'rowId': rowId,
          });
          if (receipt['ackClientOpId'] != id) {
            throw const FormatException('Unexpected acknowledgement');
          }
          final patches = (receipt['patch'] as List<Object?>? ?? const []).cast<Json>();
          if (patches.isEmpty) {
            throw const FormatException('Пустой ответ сервера');
          }
          Json? matched;
          final hasPaths = patches.any((p) => p['path'] is String);
          if (hasPaths) {
            for (final patch in patches) {
              if (patch['path'] == targetPath) {
                matched = patch;
                break;
              }
            }
            if (matched == null) {
              throw FormatException('Ответ не содержит поле $targetPath');
            }
          } else {
            matched = patches.first;
          }
          return MoneyDto.fromJson(matched['value'] as Json).minorString;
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
  const _MoneyField({
    super.key,
    required this.label,
    required this.submit,
    this.rowId,
    this.requiredField = false,
  });
  final String label;
  final String? rowId;
  final bool requiredField;
  final Future<String> Function(String) submit;
  @override
  State<_MoneyField> createState() => _MoneyState();
}

class _MoneyState extends State<_MoneyField> {
  final controller = TextEditingController();
  final focus = FocusNode();
  int _editRevision = 0;
  int _lastSubmittedRevision = -1;
  int _nextOpSeq = 0;
  int? _inFlightOpSeq;
  int? _inFlightDraftRevision;
  bool _inFlight = false;
  bool _cancelledWhileInFlight = false;
  bool _userEdited = false;
  String? _inFlightText;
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
    if (isComposing) _editRevision++;
  }

  void _restoreFocusAfterReject() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !focus.canRequestFocus) return;
      if (!focus.hasFocus) focus.requestFocus();
    });
  }

  void blur() {
    if (focus.hasFocus) return;
    final text = controller.text;
    final requiredEmpty = widget.requiredField && text.trim().isEmpty && _userEdited;
    if (text == confirmed && !requiredEmpty) return;
    if (_inFlight && _inFlightText == text) return;
    if (_lastSubmittedRevision == _editRevision && !requiredEmpty) return;
    if (text.trim().isEmpty && !widget.requiredField) return;
    submit(fromBlur: true);
  }

  String _formatFieldError(Object err) {
    final prefix = widget.rowId != null && widget.rowId!.isNotEmpty
        ? 'Строка ${widget.rowId}, поле «${widget.label}»'
        : 'Поле «${widget.label}»';
    final detail = err is FormatException ? err.message : 'Проверьте значение и повторите';
    return '$prefix: $detail';
  }

  Future<void> submit({bool fromBlur = false}) async {
    if (isComposing) return;
    final text = controller.text;
    if (text.trim().isEmpty && widget.requiredField) {
      if (mounted) {
        setState(
          () => error = _formatFieldError(
            const FormatException('обязательное значение'),
          ),
        );
        if (!fromBlur || _userEdited) _restoreFocusAfterReject();
      }
      return;
    }
    if (_inFlight && _inFlightText == text) return;
    if (text == confirmed && error == null) return;
    final issuedDraftRevision = _editRevision;
    final opSeq = ++_nextOpSeq;
    _lastSubmittedRevision = issuedDraftRevision;
    _inFlight = true;
    _inFlightOpSeq = opSeq;
    _inFlightDraftRevision = issuedDraftRevision;
    _inFlightText = text;
    _cancelledWhileInFlight = false;
    try {
      final minor = await widget.submit(text);
      if (!mounted) return;
      // Always record the accepted server value so Esc never drops an already-sent receipt.
      final isLatestOp = _inFlightOpSeq == opSeq;
      confirmed = minor;
      final shouldSyncDisplay =
          _editRevision == issuedDraftRevision || _cancelledWhileInFlight;
      if (shouldSyncDisplay) {
        final sel = controller.selection;
        controller.value = TextEditingValue(
          text: minor,
          selection: TextSelection(
            baseOffset: sel.baseOffset.clamp(0, minor.length),
            extentOffset: sel.extentOffset.clamp(0, minor.length),
          ),
        );
        _userEdited = false;
        setState(() => error = null);
      } else if (isLatestOp) {
        setState(
          () => error = _formatFieldError(
            FormatException('принято сервером: $minor; проверьте новый ввод'),
          ),
        );
      }
    } catch (e) {
      if (!mounted) return;
      if (_editRevision == issuedDraftRevision || _cancelledWhileInFlight) {
        setState(() => error = _formatFieldError(e));
      }
    } finally {
      if (_inFlightOpSeq == opSeq) {
        _inFlight = false;
        _inFlightOpSeq = null;
        _inFlightDraftRevision = null;
        _inFlightText = null;
        _cancelledWhileInFlight = false;
      }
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
    onKeyEvent: (_, event) {
      if (isComposing || event is! KeyDownEvent) return KeyEventResult.ignored;
      if (event.physicalKey == PhysicalKeyboardKey.escape) {
        // Cancel only the local draft; keep tracking any already-sent in-flight receipt.
        _editRevision++;
        _lastSubmittedRevision = -1;
        _userEdited = false;
        if (_inFlight && _inFlightDraftRevision != null) {
          _cancelledWhileInFlight = true;
        }
        controller.value = TextEditingValue(
          text: confirmed,
          selection: TextSelection.collapsed(offset: confirmed.length),
        );
        setState(() => error = null);
        return KeyEventResult.handled;
      }
      if (event.physicalKey == PhysicalKeyboardKey.f2 && !focus.hasFocus) {
        focus.requestFocus();
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    },
    child: Semantics(
      liveRegion: error != null,
      child: AfTextField(
        controller: controller,
        focusNode: focus,
        label: widget.label,
        error: error,
        onChanged: (_) {
          _editRevision++;
          _userEdited = true;
          if (_cancelledWhileInFlight) _cancelledWhileInFlight = false;
        },
        onEditingComplete: submit,
      ),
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
