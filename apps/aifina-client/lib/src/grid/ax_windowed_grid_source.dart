import 'dart:collection';

typedef Json = Map<String, Object?>;
typedef GridCall = Future<Json> Function(Json request);

/// Cursor history contains keys only. At most three decoded windows stay resident.
class AxWindowedGridSource {
  AxWindowedGridSource(this.fetch);
  final GridCall fetch;
  final _pages = LinkedHashMap<int, Json>();
  final _anchors = <int, Object?>{};
  final _pending = <int, Future<Json?>>{};
  Json filters = {};
  String? _pin;
  int epoch = 0;
  int _requested = 0;
  int get residentWindows => _pages.length;

  int get residentRows =>
      _pages.values.fold<int>(0, (count, page) => count + (page['rows'] as List<Object?>).length);
  int get lastWindow => _anchors.length;

  void reset(Json value) {
    epoch++;
    _pin = null;
    filters = value;
    _pages.clear();
    _pending.clear();
    _anchors.clear();
  }

  Future<Json?> page(int index) {
    _requested = index;
    final hit = _pages.remove(index);
    if (hit != null) {
      _pages[index] = hit;
      return Future.value(hit);
    }
    if (index != 0 && !_anchors.containsKey(index)) throw StateError('Unknown cursor');
    return _pending.putIfAbsent(index, () => _load(index, epoch));
  }

  Future<Json?> _load(int index, int revision) async {
    try {
      final window = await Future<Json>.sync(
        () => fetch({
          'cursor': _anchors[index],
          'filters': filters,
          'pinnedWatermark': _pin,
          'limit': 80,
          'queryEpoch': revision,
        }),
      );
      if (revision != epoch) return null;
      if (window['queryEpoch'] != revision || (_pin != null && window['pinnedWatermark'] != _pin)) {
        throw const FormatException('Window snapshot changed');
      }
      if ((window['rows'] as List<Object?>).length > 80) throw const FormatException('Oversized window');
      // A late seek must not evict the displayed window from the LRU.
      if (_requested != index) return window;
      _pin = window['pinnedWatermark'] as String?;
      _pages[index] = window;
      if (_pages.length > 3) _pages.remove(_pages.keys.first);
      if (window['cursor'] != null) _anchors[index + 1] = window['cursor'];
      return window;
    } catch (_) {
      if (revision != epoch) return null;
      rethrow;
    } finally {
      if (epoch == revision) _pending.removeWhere((key, _) => key == index);
    }
  }
}
