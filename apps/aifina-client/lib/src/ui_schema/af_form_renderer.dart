import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:aifina_contracts/aifina_contracts.dart';

import '../grid/ax_windowed_grid_source.dart';
import '../grid/ax_data_grid.dart';
import '../renderers/af_hitl_approval_drawer.dart';
import '../transport/aifina_transport.dart' show ConfirmationTransport;
import '../webview/af_webview_slot.dart';

class AfFormRenderer extends StatefulWidget {
  const AfFormRenderer({super.key, required this.schema, this.window, this.edit, this.initialFilters, this.preview,this.confirmation});
  final UiSchemaV2 schema;
  final GridCall? window, edit;
  final MoneyDto? preview;
  final ConfirmationTransport? confirmation;
  final Json? initialFilters;
  @override
  State<AfFormRenderer> createState() => _FormState();
}

class _FormState extends State<AfFormRenderer> {
  static int sequence = 0;
  Widget node(Json n) {
    if (n['component'] == 'AfWebViewSlot') {
      return AfWebViewSlot(key: ValueKey([widget.schema.revisionId,n['id'],n['extensionId'],n['resourceUri']].join('|')),
        extension:n['extensionId'] as String? ?? '', resource:n['resourceUri'] as String? ?? '',
        height:n['minHeightPx'] as int? ?? 120);
    }
    if (n['component'] == 'AfDataGrid' && widget.window != null && n['queryRef'] == 'reports.card') {
      return AxDataGrid(
        fetch: widget.window!,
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
          final id = 'cmd_${(++sequence).toString().padLeft(26, '0')}';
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
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (n['label'] case final String label) Text(label),
        if (n['title'] case final String title) Text(title),
        if (n['proCodeHookRef'] case {'hookId': final String hookId}) Text(hookId),
        for (final child in (n['children'] as List<Object?>? ?? [])) node(child as Json),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    ClientCatalogGuard.assertValidTree(widget.schema.rawJson);
    return MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(widget.schema.title),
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
      if (mounted && revision == issued) setState(() => error = e.toString());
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
  Widget build(BuildContext context) => CallbackShortcuts(
    bindings: {
      const SingleActivator(LogicalKeyboardKey.escape): () {
        if (isComposing) return;
        revision++;
        controller.value = TextEditingValue(text: confirmed);
        setState(() => error = null);
      },
    },
    child: TextField(
      controller: controller,
      focusNode: focus,
      decoration: InputDecoration(labelText: widget.label, errorText: error),
      onChanged: (_) => revision++,
      onEditingComplete: submit,
    ),
  );
}
