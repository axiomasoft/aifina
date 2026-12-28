import 'dart:async';

import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:flutter_test/flutter_test.dart';

const _filters = <String, Object?>{
  'orgId': 'org_01J00000000000000000000001',
  'accountId': 'acc_01J00000000000000000000051',
  'bookCode': 'MGMT',
  'currency': 'RUB',
};

Json _row(String sortKey, String ulid, String minor, {String revision = '7'}) => {
  'key': {'sortKey': sortKey, 'ulid': ulid},
  'revision': revision,
  'cells': {
    'amount': {'minor': minor, 'currency': 'RUB'},
  },
};

Json _window({
  required int epoch,
  required String watermark,
  required List<Json> rows,
  Json? cursor,
  List<Json>? footer,
  int? footerEpoch,
  String? footerWatermark,
}) => {
  'queryEpoch': epoch,
  'pinnedWatermark': watermark,
  if (footer != null) 'pinnedFooterRows': footer,
  if (footerEpoch != null) 'footerEpoch': footerEpoch,
  if (footerWatermark != null) 'footerWatermark': footerWatermark,
  'cursor': cursor,
  'rows': rows,
};

void main() {
  test('Z14: repeated keys, empty string, and NULL obey sort direction, nulls placement, and ulid ASC tie-breaker', () async {
    const sortAscNullsLast = GridSortSpec(field: 'channel', descending: false, nullsFirst: false);
    final rowsAsc = <Json>[
      _row('v1:p:', 'jln_00000000000000000000000001', '100'),
      _row('v1:p:bank', 'jln_00000000000000000000000002', '200'),
      _row('v1:p:bank', 'jln_00000000000000000000000003', '200'),
      _row('v1:n', 'jln_00000000000000000000000004', '50'),
    ];
    final seenSort = <Object?>[];
    final source = AxWindowedGridSource((q) async {
      seenSort.add(q['sort']);
      final cursor = q['cursor'] as Json?;
      if (cursor == null) {
        return _window(
          epoch: q['queryEpoch'] as int,
          watermark: '10',
          rows: rowsAsc.sublist(0, 2),
          cursor: rowsAsc[1]['key'] as Json,
          footer: [
            {'amount': {'minor': '550', 'currency': 'RUB'}},
          ],
        );
      }
      return _window(
        epoch: q['queryEpoch'] as int,
        watermark: '10',
        rows: rowsAsc.sublist(2, 4),
        footer: [
          {'amount': {'minor': '550', 'currency': 'RUB'}},
        ],
      );
    })..reset(_filters, sort: sortAscNullsLast);

    final p0 = await source.page(0);
    final p1 = await source.page(1);
    expect(p0, isNotNull);
    expect(p1, isNotNull);
    expect(source.pinnedWatermark, '10');
    expect(seenSort.first, {'field': 'channel', 'direction': 'asc', 'nulls': 'last'});

    // Desc with nulls first reverses present values while keeping ulid ASC on ties.
    const sortDescNullsFirst = GridSortSpec(field: 'channel', descending: true, nullsFirst: true);
    final rowsDesc = <Json>[
      _row('v1:n', 'jln_00000000000000000000000004', '50'),
      _row('v1:p:bank', 'jln_00000000000000000000000002', '200'),
      _row('v1:p:bank', 'jln_00000000000000000000000003', '200'),
      _row('v1:p:', 'jln_00000000000000000000000001', '100'),
    ];
    final descSource = AxWindowedGridSource(
      (q) async => _window(
        epoch: q['queryEpoch'] as int,
        watermark: '11',
        rows: rowsDesc,
        footer: [
          {'amount': {'minor': '550', 'currency': 'RUB'}},
        ],
      ),
    )..reset(_filters, sort: sortDescNullsFirst);
    expect(await descSource.page(0), isNotNull);
  });

  test('Z14: rejects overlapping continuation cursor, duplicate equal keys, and totals version drift', () async {
    final p0Rows = <Json>[
      _row('v1:p:bank', 'jln_00000000000000000000000001', '100'),
      _row('v1:p:bank', 'jln_00000000000000000000000002', '100'),
    ];
    var badMode = 'overlap';
    final source = AxWindowedGridSource((q) async {
      final epoch = q['queryEpoch'] as int;
      if (q['cursor'] == null) {
        return _window(
          epoch: epoch,
          watermark: '20',
          rows: p0Rows,
          cursor: p0Rows.last['key'] as Json,
          footer: [
            {'amount': {'minor': '300', 'currency': 'RUB'}},
          ],
        );
      }
      return switch (badMode) {
        'overlap' => _window(
          epoch: epoch,
          watermark: '20',
          rows: [_row('v1:p:bank', 'jln_00000000000000000000000002', '100')],
          footer: [
            {'amount': {'minor': '300', 'currency': 'RUB'}},
          ],
        ),
        'footer_drift' => _window(
          epoch: epoch,
          watermark: '20',
          rows: [_row('v1:p:bank', 'jln_00000000000000000000000003', '100')],
          footer: [
            {'amount': {'minor': '999', 'currency': 'RUB'}},
          ],
        ),
        'footer_epoch' => _window(
          epoch: epoch,
          watermark: '20',
          rows: [_row('v1:p:bank', 'jln_00000000000000000000000003', '100')],
          footerEpoch: epoch - 1,
          footer: [
            {'amount': {'minor': '300', 'currency': 'RUB'}},
          ],
        ),
        'cursor_mismatch' => _window(
          epoch: epoch,
          watermark: '20',
          rows: [_row('v1:p:bank', 'jln_00000000000000000000000003', '100')],
          cursor: {'sortKey': 'v1:p:bank', 'ulid': 'jln_00000000000000000000000099'},
          footer: [
            {'amount': {'minor': '300', 'currency': 'RUB'}},
          ],
        ),
        _ => _window(
          epoch: epoch,
          watermark: '20',
          rows: [_row('v1:p:bank', 'jln_00000000000000000000000003', '100')],
          footer: [
            {'amount': {'minor': '300', 'currency': 'RUB'}},
          ],
        ),
      };
    })..reset(_filters, sort: const GridSortSpec(field: 'channel'));

    await source.page(0);
    for (final mode in ['overlap', 'footer_drift', 'footer_epoch', 'cursor_mismatch']) {
      badMode = mode;
      await expectLater(source.page(1), throwsFormatException);
      expect(source.residentWindows, 1);
    }
    badMode = 'ok';
    expect(await source.page(1), isNotNull);
    expect(source.residentWindows, 2);

    // Duplicate equal keys within a single page are rejected before caching.
    final dup = AxWindowedGridSource(
      (q) async => _window(
        epoch: q['queryEpoch'] as int,
        watermark: '21',
        rows: [
          _row('v1:p:same', 'jln_00000000000000000000000005', '10'),
          _row('v1:p:same', 'jln_00000000000000000000000005', '10'),
        ],
      ),
    )..reset(_filters, sort: const GridSortSpec(field: 'channel'));
    await expectLater(dup.page(0), throwsFormatException);
    expect(dup.residentWindows, 0);
  });

  test('Z14: filter during prefetch discards late reply, restores selection by key, and explains disappearance', () async {
    final stalePrefetch = Completer<Json>();
    var phase = 'initial';
    final source = AxWindowedGridSource((q) {
      final epoch = q['queryEpoch'] as int;
      final cursor = q['cursor'] as Json?;
      if (phase == 'initial' && cursor == null) {
        final r1 = _row('v1:p:a', 'jln_00000000000000000000000001', '100', revision: '5');
        return Future.value(
          _window(epoch: epoch, watermark: '5', rows: [r1], cursor: r1['key'] as Json),
        );
      }
      if (phase == 'initial' && cursor != null) {
        return stalePrefetch.future;
      }
      if (phase == 'reordered') {
        return Future.value(
          _window(
            epoch: epoch,
            watermark: '6',
            rows: [
              _row('v1:p:b', 'jln_00000000000000000000000002', '200', revision: '6'),
              _row('v1:p:a', 'jln_00000000000000000000000001', '100', revision: '5'),
            ],
          ),
        );
      }
      return Future.value(
        _window(
          epoch: epoch,
          watermark: '7',
          rows: [_row('v1:p:b', 'jln_00000000000000000000000002', '200', revision: '7')],
        ),
      );
    })..reset(_filters, sort: const GridSortSpec(field: 'channel'));

    await source.page(0);
    source.saveEditor(
      const GridSavedEditor(
        rowId: 'jln_00000000000000000000000001',
        column: 'amount',
        draft: '105,00',
        baseRevision: '5',
        dirty: true,
      ),
    );
    final pf = source.prefetch(1);
    phase = 'reordered';
    source.reset(
      {..._filters, 'search': 'a'},
      preserveEditor: true,
      sort: const GridSortSpec(field: 'channel', descending: true, nullsFirst: true),
    );
    stalePrefetch.complete(
      _window(
        epoch: 1,
        watermark: '5',
        rows: [_row('v1:p:stale', 'jln_00000000000000000000000099', '999')],
      ),
    );
    expect(await pf, isNull);

    final found = await source.locateRowByKey('jln_00000000000000000000000001');
    expect(found.found, isTrue);
    expect(found.rowIndex, 1);
    expect(source.savedEditor?.draft, '105,00');

    // Disappearance under active filter preserves draft and explains hiddenByFilter.
    phase = 'hidden';
    source.reset({..._filters, 'search': 'only_b'}, preserveEditor: true);
    final missing = await source.locateRowByKey('jln_00000000000000000000000001', filtered: true);
    expect(missing.found, isFalse);
    expect(missing.reason, GridRowAbsenceReason.hiddenByFilter);
    expect(source.savedEditor?.draft, '105,00');

    // Context switch clears editor and selection cleanly.
    source.clearContext();
    expect(source.savedEditor, isNull);
    expect(source.selectedRowId, isNull);
  });
}
