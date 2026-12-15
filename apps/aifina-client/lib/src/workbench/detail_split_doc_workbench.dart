import 'dart:async';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../cockpit/af_owner_cockpit_view.dart';
import '../transport/aifina_transport.dart';

class DetailSplitDocWorkbench extends StatefulWidget {
  const DetailSplitDocWorkbench({
    super.key,
    required this.page,
    required this.api,
    required this.bookmark,
    required this.active,
    this.postTarget,
  });
  final PersonaJson page;
  final PersonaTransport api;
  final bool active;
  final FocusNode? postTarget;
  final ValueChanged<String> bookmark;
  @override
  State<DetailSplitDocWorkbench> createState() => _Workbench();
}

class _Workbench extends State<DetailSplitDocWorkbench> {
  late List<PersonaJson> queue;
  final sent = <String>{}, statuses = <String, String>{};
  final host = FocusNode(), date = FocusNode(), number = FocusNode();
  List<PersonaJson> results = [];
  bool palette = false, lookup = false, chord = false;
  String section = '', error = '';
  int searchEpoch = 0, queueEpoch = 0;
  PersonaJson get screen => widget.page['screen'] as PersonaJson;
  PersonaJson get schema => (screen['document'] as PersonaJson)['schemaJson'] as PersonaJson;
  List<PersonaJson> get nodes => screenNodes(schema['root'] as PersonaJson).toList();
  bool get canPost => nodes.any((n) => n['id'] == 'posting_toolbar');
  @override
  void initState() {
    super.initState();
    queue = (widget.page['drafts'] as List<Object?>).cast<PersonaJson>().toList();
  }

  @override
  void didUpdateWidget(DetailSplitDocWorkbench oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.page == oldWidget.page) return;
    ++queueEpoch;
    final previous = queue;
    queue = (widget.page['drafts'] as List<Object?>).cast<PersonaJson>().where((d) => !sent.contains(d['id'])).map((d) {
      final saved = previous
          .where((v) => v['id'] == d['id'] && v['orgId'] == d['orgId'] && v['revision'] == d['revision'])
          .firstOrNull;
      return {...d, if (saved != null) 'resources': saved['resources']};
    }).toList();
    palette = false;
    lookup = false;
    chord = false;
  }

  @override
  void dispose() {
    host.dispose();
    date.dispose();
    number.dispose();
    super.dispose();
  }

  Future<void> search(String q) async {
    final epoch = ++searchEpoch;
    try {
      final r = await widget.api.load('studio.palette', q);
      if (mounted && epoch == searchEpoch) setState(() => results = (r['items'] as List<Object?>).cast<PersonaJson>());
    } catch (e) {
      if (mounted && epoch == searchEpoch) setState(() => error = e.toString());
    }
  }

  Future<void> fetch(String after, bool replace) async {
    final epoch = ++queueEpoch;
    try {
      final r = await widget.api.load('studio.chief_workbench', after);
      if (!mounted || epoch != queueEpoch) return;
      setState(() {
        if (replace) queue.clear();
        final seen = {...sent, ...queue.map((d) => d['id'])};
        queue.addAll(
          (r['drafts'] as List<Object?>).cast<PersonaJson>().where((d) => seen.add(d['id'])).take(3 - queue.length),
        );
      });
    } catch (e) {
      if (mounted && epoch == queueEpoch) setState(() => error = e.toString());
    }
  }

  Future<void> post() async {
    if (queue.isEmpty || !canPost) return;
    final d = queue.first, id = d['id'] as String;
    if (!sent.add(id)) return;
    final last = queue.last['id'] as String;
    setState(() {
      queue.removeAt(0);
      statuses[id] = 'PENDING_SERVER_ACK';
      lookup = false;
    });
    host.requestFocus();
    unawaited(fetch(last, false));
    try {
      final ack = await widget.api.postDraft(d);
      if (!mounted ||
          ack['aggregateId'] != id ||
          !RegExp(r'^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$').hasMatch(ack['cmdReceiptId'] as String? ?? ''))
        return;
      setState(() => statuses[id] = 'POSTED');
      final linked = await widget.api.load('studio.journal', id);
      final j = linked['journalEntryId'];
      if (mounted && j is String) setState(() => statuses[id] = 'POSTED $j');
    } catch (e) {
      if (!mounted) return;
      setState(() {
        error = e.toString();
        if (statuses[id] == 'PENDING_SERVER_ACK') {
          sent.remove(id);
          statuses[id] = 'Posting failed';
          queue = [d, ...queue].take(3).toList();
        }
      });
    }
  }

  KeyEventResult key(FocusNode _, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final k = event.physicalKey, ctrl = HardwareKeyboard.instance.isControlPressed;
    if (ctrl && k == PhysicalKeyboardKey.keyK) {
      setState(() => palette = true);
      search('');
    } else if (k == PhysicalKeyboardKey.escape) {
      setState(() {
        palette = false;
        lookup = false;
      });
      host.requestFocus();
    } else if (palette)
      return KeyEventResult.ignored;
    else if (ctrl && k == PhysicalKeyboardKey.enter) {
      post();
    } else if (k == PhysicalKeyboardKey.f4) {
      setState(() => lookup = true);
    } else if (k == PhysicalKeyboardKey.f2) {
      number.requestFocus();
    } else if (!host.hasPrimaryFocus) {
      chord = false;
      return KeyEventResult.ignored;
    } else {
      final binding = (screen['bindings'] as PersonaJson)['page_root'] as PersonaJson;
      final letter=k.usbHidUsage-PhysicalKeyboardKey.keyA.usbHidUsage;
      final target = letter<0||letter>25?null:(binding['sectionChords'] as PersonaJson)['G ${String.fromCharCode(65+letter)}'];
      if (chord && target is String) setState(() => section = target);
      chord = k == PhysicalKeyboardKey.keyG;
      if (!chord && target == null) return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  Widget document(PersonaJson d) {
    final fields = <String, FocusNode>{'doc_number': number, 'doc_date': date};
    return Row(
      key: ValueKey(d['id']),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: Column(
            children: [
              const Text('Source document'),
              for (final box in (d['ocrBoxes'] as List<Object?>).whereType<PersonaJson>())
                if (fields.containsKey(box['field']))
                  AfButton(
                    onPressed: () => fields[box['field']]?.requestFocus(),
                    child: Text(box['label'] as String),
                  ),
            ],
          ),
        ),
        Expanded(
          flex: 2,
          child: Column(
            children: [
              Text(d['id'] as String),
              for (final n in nodes.where((n) => fields.containsKey(n['id'])))
                AfTextField(
                  focusNode: fields[n['id']],
                  readOnly: true,
                  initialValue: d[n['id'] == 'doc_date' ? 'date' : 'number'] as String,
                  label: n['label'] as String,
                ),
              for (final line in (d['lines'] as List<Object?>).cast<PersonaJson>()) ...[
                Text('${line['id']} ${MoneyDto.fromJson(line['amount'] as PersonaJson).formatDisplay()}'),
                if (lookup) ...[
                  const Text('Line dimensions'),
                  for (final r in (widget.page['dimensions'] as List<Object?>? ?? []).cast<PersonaJson>())
                    AfButton(
                      onPressed: () => setState(() {
                        (d['resources'] as PersonaJson)[line['id'] as String] = {
                          'scopeKind': 'STOCK_SKU',
                          'warehouseId': r['warehouse'],
                          'itemVariantId': r['variant'],
                        };
                      }),
                      child: Text("${r['warehouse']} / ${r['variant']}"),
                    ),
                  if ((d['resources'] as PersonaJson)[line['id']] case final PersonaJson r)
                    Text("Selected ${r['warehouseId']} / ${r['itemVariantId']}"),
                ],
              ],
              for (final n in nodes.where(
                (n) => n['queryRef'] != null && (n['id'] as String).endsWith('_preview'),
              )) ...[
                Text((n['columns'] as List<Object?>).cast<PersonaJson>().map((c) => c['title']).join(' · ')),
                for (final row in (d[n['id']] as List<Object?>? ?? []).cast<PersonaJson>())
                  Text(
                    "${row['debit_account']} · ${row['credit_account']} · ${MoneyDto.fromJson(row['amount'] as PersonaJson).formatDisplay()}",
                  ),
              ],
              if (canPost) Focus(focusNode: widget.postTarget, canRequestFocus: false,
                child: AfButton(onPressed: post, child: const Text('Post document'))),
            ],
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.active) return const SizedBox();
    if (queue.isNotEmpty) widget.bookmark(queue.first['id'] as String);
    return Focus(
      focusNode: host,
      autofocus: true,
      onKeyEvent: key,
      child: SingleChildScrollView(
        child: Column(
          children: [
            Text(schema['title'] as String),
            AfButton(
              onPressed: () {
                setState(() => palette = true);
                search('');
              },
              child: const Text('Command palette'),
            ),
            if (palette) ...[
              AfTextField(
                autofocus: true,
                label: 'Search drafts',
                onChanged: search,
              ),
              for (final i in results)
                AfButton(
                  onPressed: () {
                    setState(() => palette = false);
                    fetch('=${i['id']}', true);
                  },
                  child: Text(i['label'] as String),
                ),
            ],
            if (error.isNotEmpty) Text(error),
            if (queue.isNotEmpty) document(queue.first),
            if (section.isNotEmpty) Text(section),
            for (final entry in statuses.entries) Text('${entry.key} ${entry.value}'),
          ],
        ),
      ),
    );
  }
}
