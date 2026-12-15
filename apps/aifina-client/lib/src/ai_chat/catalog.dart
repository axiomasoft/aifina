import '../transport/aifina_transport.dart';

const catalog = 'aifina.chat.widgets.v1';
const allowedChildren = {
  'surface': ['text_delta', 'tool_status', 'ui_directive', 'hitl_card', 'elicitation_card', 'usage_update', 'done', 'error'],
  'ui_directive': ['inline_table', 'action'],
};
final allowedParents = {
  for (final entry in allowedChildren.entries)
    for (final child in entry.value) child: entry.key,
};
void checkEdge(String parent, String child) {
  if (allowedParents[child] != parent) throw const FormatException('component');
}

String text(Object? raw) {
  if (raw is! String || raw.trim().isEmpty) throw const FormatException('text');
  return raw;
}

String documentId(Object? raw) {
  if (raw is! String || !RegExp(r'^doc_[0-7][0-9A-HJKMNP-TV-Z]{25}$').hasMatch(raw)) {
    throw const FormatException('document');
  }
  return raw;
}

String money(Object? raw) {
  if (raw is! PersonaJson || raw.length != 2) throw const FormatException('WireMoney');
  return MoneyDto.fromJson(raw).formatDisplay();
}

PersonaJson callAgentFunction(String name, String target, int epoch) {
  final screenEpoch = epoch.toString();
  return switch (name) {
    'ui.navigate' || 'ui.open_report' || 'ui.highlight_control' => {'target': target, 'screenEpoch': screenEpoch},
    'doc.propose_commit' => {'docId': documentId(target)},
    'ui.render_inline_table' =>
      target.startsWith('doc_')
          ? {
              'viewKey': 'doc.header',
              'filters': {'docId': documentId(target)},
              'screenEpoch': screenEpoch,
              'narrative': 'Итого {{metric_ref:total}}',
            }
          : {
              'viewKey': 'docs.workbench.search',
              'filters': {'id': target},
              'screenEpoch': screenEpoch,
            },
    _ => throw const FormatException('function'),
  };
}

typedef ChatRow = ({String label, String id, String value});

class AiChatEvent {
  const AiChatEvent(this.kind, this.message, {this.rows, this.draft, this.challenge});
  final String kind, message;
  final List<ChatRow>? rows;
  final PersonaJson? draft;
  final String? challenge;

  factory AiChatEvent.decode(PersonaJson raw, String surfaceId, String functionCallId) {
    if (raw['catalog'] != catalog || raw['surfaceId'] != surfaceId || raw['functionCallId'] != functionCallId) {
      throw const FormatException('correlation');
    }
    final kind = text(raw['kind']);
    checkEdge('surface', kind);
    if (const ['children', 'function', 'functionCall', 'callAgentFunction', 'action'].any(raw.containsKey) ||
        (kind != 'ui_directive' && raw.containsKey('component')))
      throw const FormatException('unexpected child');
    if (kind == 'hitl_card') {
      final draft = raw['draft'] as PersonaJson;
      if (raw['source'] != 'ServerResolved' ||
          draft['status'] != 'DRAFT' ||
          raw['afterStatus'] != 'POSTED' ||
          draft['draftRevision'] is! int)
        throw const FormatException('draft');
      return AiChatEvent(
        kind,
        '${documentId(draft["docId"])} · ${money(draft["total"])} · Черновик → Проведён',
        draft: draft,
        challenge: text(raw['challenge']),
      );
    }
    if (kind == 'ui_directive') {
      checkEdge(kind, text(raw['component']));
      if (raw['component'] != 'inline_table') throw const FormatException('table');
      final data = raw['payload'] as PersonaJson;
      final rows = <ChatRow>[];
      if (data.containsKey('rows')) {
        final list = data['rows'] as List<Object?>;
        if (list.length > 15) throw const FormatException('rows');
        for (final row in list.cast<PersonaJson>()) {
          rows.add((
            label: text(row['label'] ?? row['id']),
            id: documentId(row['id']),
            value: row.containsKey('amount') ? money(row['amount']) : '',
          ));
        }
      } else {
        rows.add((label: text(data['status']), id: documentId(data['docId']), value: money(data['total'])));
      }
      final total = data['total'] == null ? '' : money(data['total']);
      const slot = '{{metric_ref:total}}';
      final narrative = data['narrative'] as String? ?? (total.isEmpty ? '' : 'Итого $slot');
      if (RegExp(r'[{}\p{N}]', unicode: true).hasMatch(narrative.replaceAll(slot, '')) ||
          (total.isEmpty && narrative.contains(slot)))
        throw const FormatException('metric_ref');
      return AiChatEvent(kind, narrative.replaceAll(slot, total), rows: rows);
    }
    if (kind == 'usage_update') {
      final count = text(raw['tokens']);
      if (!RegExp(r'^\d+$').hasMatch(count)) throw const FormatException('usage');
      final cap = raw['cap'] == null ? '' : ' · Лимит ${money(raw["cap"])}';
      return AiChatEvent(kind, '${text(raw["mode"])} · $count токенов$cap');
    }
    return AiChatEvent(kind, kind == 'done' ? 'Готово' : text(raw['text']));
  }
}
