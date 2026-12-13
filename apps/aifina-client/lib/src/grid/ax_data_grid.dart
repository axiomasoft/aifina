import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:two_dimensional_scrollables/two_dimensional_scrollables.dart';
import 'package:aifina_contracts/aifina_contracts.dart';

import 'ax_windowed_grid_source.dart';

class AxDataGrid extends StatefulWidget {
  const AxDataGrid({super.key, required this.fetch, required this.columns, this.initialFilters});
  final GridCall fetch;
  final List<Json> columns;
  final Json? initialFilters;
  @override
  State<AxDataGrid> createState() => _GridState();
}

typedef _Heading = ({String label, int depth});

class _GridState extends State<AxDataGrid> {
  late final source = AxWindowedGridSource(widget.fetch);
  final filters = <String, String>{};
  final focus = FocusNode(debugLabel: "Grid");
  final vertical = ScrollController();
  final horizontal = ScrollController();
  final collapsed = <String>{};
  Future<Json?>? page;
  int index = 0;
  int row = 0;
  int col = 0;
  bool compact = false;
  bool pivot = false;
  double get height => compact ? 28 : 44;

  @override
  void initState() {
    super.initState();
    final initial = widget.initialFilters;
    if (initial != null) reset(initial);
  }

  @override
  void dispose() {
    focus.dispose();
    vertical.dispose();
    horizontal.dispose();
    super.dispose();
  }

  void reset(Json filter) {
    source.reset(filter);
    collapsed.clear();
    index = row = col = 0;
    page = source.page(index);
  }

  void move(int i) {
    if (i < 0 || i > source.lastWindow) return;
    setState(() {
      index = i;
      row = 0;
      page = source.page(i);
    });
  }

  String? initial(String k) {
    if (k == 'start' || k == 'end') {
      final period = widget.initialFilters?['period'] as Json?;
      return period?[k] as String?;
    }
    return widget.initialFilters?[k] as String?;
  }

  String cell(Object? value) {
    if (value is! Json) return '';
    if (value['text'] case final String text) return text;
    final money = MoneyDto.fromJson(value);
    return '${money.minorString} ${money.currency}';
  }

  // Group only the visible ISO labels. The server owns every value and footer.
  List<Object> outline(List<Json> rows) {
    if (!pivot) return rows;
    final entries = <Object>[];
    var previous = '';
    for (final entry in rows) {
      final date = cell((entry['cells'] as Json)['date']);
      var hidden = false;
      if (RegExp(r'^\d{4}-\d{2}-\d{2}$').hasMatch(date)) {
        for (final (depth, length) in const [4, 7, 10].indexed) {
          final label = date.substring(0, length);
          if (!previous.startsWith(label)) entries.add((label: label, depth: depth));
          if (collapsed.contains(label)) {
            hidden = true;
            break;
          }
        }
      }
      if (!hidden) entries.add(entry);
      previous = date;
    }
    return entries;
  }

  void toggle(_Heading heading) {
    if (!collapsed.remove(heading.label)) collapsed.add(heading.label);
  }

  void reveal() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      void scroll(ScrollController controller, double start, double end) {
        if (!controller.hasClients) return;
        final position = controller.position;
        final offset = position.pixels;
        final target = start < offset ? start : end - position.viewportDimension;
        if (start < offset || target > offset) {
          controller.jumpTo(target.clamp(0, position.maxScrollExtent));
        }
      }

      scroll(vertical, row * height, (row + 1 + footerCount + 1) * height);
      scroll(horizontal, col * 180, (col + 1) * 180);
    });
  }

  int footerCount = 0;

  String value(Object entry, int column) => entry is _Heading
      ? (column == 0 ? entry.label : '')
      : cell(((entry as Json)['cells'] as Json)[widget.columns[column]['key']]);

  KeyEventResult navigate(KeyEvent event, List<Object> rows) {
    if (event is KeyUpEvent || rows.isEmpty || widget.columns.isEmpty) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    final shift = keys.isShiftPressed;
    final command = keys.isControlPressed || keys.isMetaPressed;
    final last = widget.columns.length - 1;
    var r = row;
    var c = col;
    final entry = rows[row];
    switch (event.logicalKey) {
      case LogicalKeyboardKey.pageUp:
        if (index > 0) move(index - 1);
      case LogicalKeyboardKey.pageDown:
        move(index + 1);
      case LogicalKeyboardKey.arrowDown:
        r++;
      case LogicalKeyboardKey.arrowUp:
        r--;
      case LogicalKeyboardKey.arrowLeft:
        c--;
      case LogicalKeyboardKey.arrowRight:
        c++;
      case LogicalKeyboardKey.home:
        c = 0;
        if (command) r = 0;
      case LogicalKeyboardKey.end:
        c = last;
        if (command) r = rows.length - 1;
      case LogicalKeyboardKey.tab:
        if (shift && c == 0) {
          if (r == 0) return KeyEventResult.ignored;
          r--;
          c = last;
        } else if (!shift && c == last) {
          if (r == rows.length - 1) return KeyEventResult.ignored;
          r++;
          c = 0;
        } else {
          c += shift ? -1 : 1;
        }
      case LogicalKeyboardKey.enter:
        if (entry is _Heading) {
          toggle(entry);
        } else {
          r += shift ? -1 : 1;
        }
      case LogicalKeyboardKey.escape:
        r = c = 0;
      case LogicalKeyboardKey.keyC when command:
        unawaited(Clipboard.setData(ClipboardData(text: value(entry, col))));
      default:
        return KeyEventResult.ignored;
    }
    if (event.logicalKey != LogicalKeyboardKey.pageUp && event.logicalKey != LogicalKeyboardKey.pageDown) {
      setState(() {
        row = r.clamp(0, rows.length - 1);
        col = c.clamp(0, last);
      });
      reveal();
    }
    return KeyEventResult.handled;
  }

  Widget label(String text) =>
      FittedBox(fit: BoxFit.scaleDown, alignment: Alignment.centerLeft, child: Text(text));

  TableViewCell bodyCell(List<Object> rows, int r, int c) {
    final entry = rows[r];
    final selected = row == r && col == c;
    final heading = entry is _Heading && c == 0 ? entry : null;
    return TableViewCell(
      child: Semantics(
        selected: selected,
        expanded: heading == null ? null : !collapsed.contains(heading.label),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () {
            focus.requestFocus();
            setState(() {
              row = r;
              col = c;
              if (heading != null) toggle(heading);
            });
          },
          child: Container(
            alignment: Alignment.centerLeft,
            color: selected ? Theme.of(context).colorScheme.secondaryContainer : null,
            padding: EdgeInsets.only(left: (heading?.depth ?? 0) * 14),
            child: heading == null
                ? label(value(entry, c))
                : Row(
                    children: [
                      Icon(collapsed.contains(heading.label) ? Icons.arrow_right : Icons.arrow_drop_down),
                      Flexible(child: label(heading.label)),
                    ],
                  ),
          ),
        ),
      ),
    );
  }

  Widget table(Json window, List<Object> rows) {
    final footer = (window['pinnedFooterRows'] as List<Object?>).cast<Json>();
    footerCount = footer.length;
    return SizedBox(
      height: 240,
      child: TableView.builder(
        verticalDetails: ScrollableDetails.vertical(controller: vertical),
        horizontalDetails: ScrollableDetails.horizontal(controller: horizontal),
        columnCount: widget.columns.length,
        rowCount: rows.length + footer.length + 1,
        pinnedRowCount: 1,
        trailingPinnedRowCount: footer.length,
        columnBuilder: (_) => const TableSpan(extent: FixedTableSpanExtent(180)),
        rowBuilder: (_) => TableSpan(extent: FixedTableSpanExtent(height)),
        cellBuilder: (_, pos) {
          final column = widget.columns[pos.column];
          if (pos.row == 0) return TableViewCell(child: Text(column['title'] as String));
          if (pos.row <= rows.length) return bodyCell(rows, pos.row - 1, pos.column);
          return TableViewCell(child: label(cell(footer[pos.row - 1 - rows.length][column['key']])));
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      children: [
        Wrap(
          children: [
            for (final k in ['accountId', 'bookCode', 'currency', 'start', 'end'])
              SizedBox(
                width: 145,
                child: TextFormField(
                  decoration: InputDecoration(labelText: k),
                  initialValue: initial(k),
                  onChanged: (v) => filters[k] = v,
                ),
              ),
            TextButton(
              onPressed: () {
                final initial = widget.initialFilters;
                setState(
                  () => reset({
                    for (final k in ['accountId', 'bookCode', 'currency']) k: filters[k] ?? initial?[k] ?? '',
                    'period': {
                      for (final k in ['start', 'end'])
                        k: filters[k] ?? (initial?['period'] as Json?)?[k] ?? '',
                    },
                  }),
                );
              },
              child: const Text('Apply filters'),
            ),
          ],
        ),
        Wrap(
          children: [
            FilterChip(
              label: const Text('Compact'),
              selected: compact,
              onSelected: (v) {
                setState(() => compact = v);
                reveal();
              },
            ),
            FilterChip(
              label: const Text('Date pivot'),
              selected: pivot,
              onSelected: (v) {
                setState(() {
                  pivot = v;
                  row = col = 0;
                });
                reveal();
              },
            ),
          ],
        ),
        FutureBuilder<Json?>(
          future: page,
          builder: (context, snapshot) {
            final window = snapshot.data;
            final ready =
                snapshot.connectionState == ConnectionState.done &&
                window != null &&
                window['queryEpoch'] == source.epoch;
            final rows = ready ? outline((window['rows'] as List<Object?>).cast<Json>()) : const <Object>[];
            return Column(
              children: [
                Focus(
                  focusNode: focus,
                  onKeyEvent: (_, event) => ready ? navigate(event, rows) : KeyEventResult.ignored,
                  child: ready ? table(window, rows) : const SizedBox.shrink(),
                ),
                if (snapshot.hasError)
                  TextButton(onPressed: () => move(index), child: Text('Retry: ${snapshot.error}')),
                Row(
                  children: [
                    TextButton(
                      onPressed: index > 0 ? () => move(index - 1) : null,
                      child: const Text('Previous'),
                    ),
                    Expanded(
                      child: Slider(
                        label: 'Window ${index + 1}',
                        max: source.lastWindow.toDouble(),
                        value: index.toDouble(),
                        onChanged: source.lastWindow == 0 ? null : (v) => move(v.round()),
                      ),
                    ),
                    TextButton(
                      onPressed: ready && window['cursor'] != null ? () => move(index + 1) : null,
                      child: const Text('Next'),
                    ),
                  ],
                ),
              ],
            );
          },
        ),
      ],
    );
  }
}
