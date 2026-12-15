import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:ulid/ulid.dart';

import 'ax_windowed_grid_source.dart';

final _ids = UlidFactory(monotonic: true);
String operationId() => 'cmd_${_ids.next().toString().toUpperCase()}';
String formatMoneyMinor(String minor, String currency) => MoneyDto.fromJson({'minor': minor, 'currency': currency}).formatDisplay();

/// Track each cell independently of the editor that currently owns focus.
class GridEditSession {
  final pendingFieldSeq = <String, int>{}, applied = <String, int>{};
  final values = <String, Json>{};
  String? focusAnchor;
  int _seq = 0;
  void typing(String path) {
    focusAnchor = path;
    pendingFieldSeq[path] = ++_seq;
  }

  Future<void> paste(GridCall send, List<String> rows, List<String> fields, String currency, String text) async {
    final issued = ++_seq, id = operationId();
    for (final r in rows) {
      for (final f in fields) {
        pendingFieldSeq['/rows/$r/$f'] = issued;
      }
    }
    final reply = await send({
      'clientOpId': id,
      'kind': 'PasteTsvRange',
      'rows': rows,
      'columns': fields,
      'currency': currency,
      'tsv': text,
    });
    if (reply['ackClientOpId'] != id) throw const FormatException('Unexpected acknowledgement');
    for (final patch in (reply['patch'] as List<Object?>).cast<Json>()) {
      final path = patch['path'] as String;
      if ((pendingFieldSeq[path] ?? 0) > issued || (applied[path] ?? 0) > issued) continue;
      if (pendingFieldSeq[path] == issued) pendingFieldSeq.remove(path);
      if (focusAnchor != path) {
        values[path] = patch['value'] as Json;
        applied[path] = issued;
      }
    }
  }
}

class UiDirectiveRegistry {
  final _seen = <String>{};
  Future<void> deliver(Json directive, void Function(String) focus, GridCall ack) async {
    final id = directive['id'] as String;
    if (directive['kind'] != 'focus') throw const FormatException('Unsupported directive');
    if (!_seen.contains(id)) {
      focus(directive['target'] as String);
      _seen.add(id);
      if (_seen.length > 256) _seen.remove(_seen.first);
    }
    final op = operationId();
    final receipt = await ack({'clientOpId': op, 'kind': 'AckDirective', 'directiveId': id});
    if (receipt['ackClientOpId'] != op) throw const FormatException('Unexpected directive acknowledgement');
  }
}
