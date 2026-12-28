import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/warehouse_stocktake_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _stkV1 = 'stk_01J00000000000000000000001';
const _stkV2 = 'stk_01J00000000000000000000002';

final class _ShellTransport implements PersonaTransport {
  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return const <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО «Альфа»',
        'period': '2026-12',
        'permissionsVersion': 'p7',
        'active': <String, Object?>{
          'role': 'warehouse_marketplace',
          'screenKey': 'warehouse_marketplace',
          'title': 'Склад и площадки',
          'navSections': <String>['stock', 'movements', 'stocktakes', 'sellers'],
          'rowHeightPx': 36,
        },
        'destinations': <Object?>[
          <String, Object?>{
            'role': 'warehouse_marketplace',
            'screenKey': 'warehouse_marketplace',
            'title': 'Склад и площадки',
            'navSections': <String>['stock', 'movements', 'stocktakes', 'sellers'],
            'rowHeightPx': 36,
          },
        ],
      };
    }
    if (screen == 'warehouse_marketplace') {
      return <String, Object?>{
        'orgId': _orgA,
        'role': 'warehouse_marketplace',
        'permissionsVersion': 'p7',
        'screen': <String, Object?>{
          'document': <String, Object?>{
            'formKey': 'warehouse_marketplace',
            'version': 1,
            'schemaSha256': '0' * 64,
            'schemaJson': <String, Object?>{
              'schemaVersion': 'aifina.ui/v2',
              'schemaId': 'warehouse_marketplace',
              'title': 'Склад и площадки',
              'root': <String, Object?>{
                'component': 'AfPage',
                'id': 'page_root',
                'children': <Object?>[],
              },
            },
          },
        },
      };
    }
    return <String, Object?>{'items': const <Object?>[]};
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => throw StateError('read-only');
}

final class _FakeCountStocktakeSource
    implements WarehouseStocktakeDataSource, WarehouseStocktakeCountWriter {
  final Map<String, WarehouseStocktakeRecord> records = <String, WarehouseStocktakeRecord>{};
  final List<({String id, String rawQty, String key})> recordCalls = [];
  StocktakeFailure? nextRecordError;
  Future<List<WarehouseStocktakeRecord>> Function(String orgId)? onList;

  @override
  Future<List<WarehouseStocktakeRecord>> listStocktakes({
    required String orgId,
    String statusFilter = '',
  }) async {
    final fn = onList;
    if (fn != null) return fn(orgId);
    return records.values.toList(growable: false);
  }

  @override
  Future<WarehouseStocktakeRecord> getStocktake({
    required String orgId,
    required String stocktakeId,
  }) async =>
      records[stocktakeId]!;

  @override
  Future<String> recordCount({
    required String orgId,
    required String stocktakeId,
    required String rawQtyMicro,
    required String idempotencyKey,
  }) async {
    recordCalls.add((id: stocktakeId, rawQty: rawQtyMicro, key: idempotencyKey));
    final err = nextRecordError;
    if (err != null) {
      nextRecordError = null;
      throw err;
    }
    final old = records[stocktakeId]!;
    final shortage = BigInt.parse(rawQtyMicro) - BigInt.parse(old.bookQtyMicro);
    records[stocktakeId] = WarehouseStocktakeRecord(
      stocktakeId: old.stocktakeId,
      orgId: old.orgId,
      status: old.status,
      revision: old.revision,
      warehouseId: old.warehouseId,
      itemId: old.itemId,
      itemVariantId: old.itemVariantId,
      custody: old.custody,
      accountId: old.accountId,
      method: old.method,
      members: old.members,
      quorum: old.quorum,
      attestedMembers: const ['mem_1'],
      quorumMet: false,
      bookQtyMicro: old.bookQtyMicro,
      rawQtyMicro: rawQtyMicro,
      adjustedQtyMicro: rawQtyMicro,
      varianceQtyMicro: shortage.toString(),
      recorder: 'usr_wh',
      permissionsVersion: old.permissionsVersion,
    );
    return stocktakeId;
  }

  @override
  Future<String> approveStocktake({
    required String orgId,
    required String stocktakeId,
    required String idempotencyKey,
  }) async =>
      throw const StocktakeFailure(
        statusCode: 403,
        code: 'aifina.auth.permission_denied',
        message: 'Warehouse role cannot approve writeoff',
      );
}

WarehouseStocktakeRecord _sheet({
  required String id,
  required String orgId,
  String status = 'OPEN',
  int rev = 1,
  String? raw,
  String? variance,
  String? prev,
  String? supersededBy,
  String? reason,
}) =>
    WarehouseStocktakeRecord(
      stocktakeId: id,
      orgId: orgId,
      status: status,
      revision: rev,
      warehouseId: 'whs_01J00000000000000000000001',
      itemId: 'itm_01J00000000000000000000001',
      itemVariantId: 'sku_01J00000000000000000000001',
      custody: 'OWN',
      accountId: 'acc_01J00000000000000000000001',
      method: 'FIFO',
      members: const ['mem_1', 'mem_2'],
      quorum: 2,
      attestedMembers: raw == null ? const [] : const ['mem_1'],
      quorumMet: false,
      bookQtyMicro: '3000000',
      rawQtyMicro: raw,
      adjustedQtyMicro: raw,
      varianceQtyMicro: variance,
      previousStocktakeId: prev,
      supersededByStocktakeId: supersededBy,
      returnReason: reason,
      permissionsVersion: 'p7',
    );

Future<void> _setWidth(WidgetTester tester, double width) async {
  tester.view.physicalSize = Size(width, 900);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

Widget _wrapShell({
  required PersonaTransport api,
  required String orgId,
  WarehouseStocktakeDataSource? source,
}) {
  return AfDualPersonaShell(
    api: api,
    orgId: orgId,
    warehouseStocktakeSource: source,
    account: const SizedBox.shrink(),
  );
}

void main() {
  testWidgets('L52a Z218 enter_count, lost response, history, resize draft, and system back',
      (tester) async {
    final api = _ShellTransport();
    final src = _FakeCountStocktakeSource();
    src.records[_stkV1] = _sheet(id: _stkV1, orgId: _orgA);

    await _setWidth(tester, 1366);
    await tester.pumpWidget(_wrapShell(api: api, orgId: _orgA, source: src));
    await tester.pumpAndSettle();

    // Navigate from `stock` to `stocktakes` via rail at 1366 px.
    await tester.tap(find.text('Инвентаризация').first);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_section_stocktakes')), findsOneWidget);
    expect(find.textContaining('inventory.stocktake.record — да'), findsOneWidget);
    expect(find.textContaining('inventory.stocktake.approve_writeoff — нет'), findsOneWidget);

    // Select sheet and resize to 1367 px.
    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_row_$_stkV1')));
    await tester.pumpAndSettle();
    await _setWidth(tester, 1367);
    await tester.pumpAndSettle();

    // Enter Z218 actual qty = 2000000 micro-units, simulate lost response.
    src.nextRecordError = const StocktakeFailure(
      statusCode: 0,
      code: 'network_drop',
      message: 'Connection lost after send',
      unknownOutcome: true,
    );
    await tester.enterText(
      find.byKey(const ValueKey('warehouse_stocktake_raw_qty_field')),
      '2000000',
    );
    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_enter_count_btn')));
    await tester.pumpAndSettle();

    // Zero automatic retry; pending banner persists across resize.
    expect(src.recordCalls.length, 1);
    expect(find.byKey(const ValueKey('warehouse_stocktake_unknown_banner')), findsOneWidget);
    await _setWidth(tester, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stocktake_unknown_banner')), findsOneWidget);

    // Explicit same-key retry records V1 count and shows shortage 1000000 + expected decision.
    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_retry_btn')));
    await tester.pumpAndSettle();
    expect(src.recordCalls.length, 2);
    expect(src.recordCalls[1].key, src.recordCalls[0].key);
    expect(src.recordCalls[1].rawQty, '2000000');
    expect(find.text('Недостача: 1000000 микроед.'), findsOneWidget);
    expect(find.textContaining('Ожидает решения главбуха'), findsOneWidget);

    // Open commission history and verify system back closes history before detail.
    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_history_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stocktake_history_panel')), findsOneWidget);

    final nav = tester.state<NavigatorState>(find.byType(Navigator));
    await nav.maybePop();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stocktake_history_panel')), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_stocktake_detail_$_stkV1')), findsOneWidget);

    await nav.maybePop();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stocktake_detail_$_stkV1')), findsNothing);
  });

  testWidgets('L52a empty state, invalid qty, returned/superseded V1, stale org drop, p8 revoke',
      (tester) async {
    final ctrl = WarehouseStocktakeController(canRecord: true);
    final src = _FakeCountStocktakeSource();

    // Unconfigured stays fail-closed.
    await ctrl.load(orgId: _orgA);
    expect(ctrl.status, WarehouseStocktakeStatus.unconfigured);

    // Empty state.
    await ctrl.load(orgId: _orgA, source: src, permissionsVersion: 'p7');
    expect(ctrl.status, WarehouseStocktakeStatus.empty);

    // Invalid fractional quantity rejected (no double/num).
    await ctrl.recordCount(stocktakeId: _stkV1, rawQtyMicro: '2.5', idempotencyKey: 'k-bad');
    expect(ctrl.errorMessage, kWarehouseStocktakesInvalidQtyMsg);
    expect(src.recordCalls, isEmpty);

    // Stale delayed response from orgA dropped after switch to orgB.
    final pendingA = Completer<List<WarehouseStocktakeRecord>>();
    src.onList = (orgId) => orgId == _orgA
        ? pendingA.future
        : Future.value([_sheet(id: _stkV2, orgId: _orgB)]);
    final fA = ctrl.load(orgId: _orgA);
    ctrl.clearOnContextChange(orgId: _orgB, permissionsVersion: 'p7');
    await ctrl.load(orgId: _orgB);
    pendingA.complete([_sheet(id: _stkV1, orgId: _orgA)]);
    await fA;
    expect(ctrl.items.single.stocktakeId, _stkV2);
    expect(ctrl.items.single.orgId, _orgB);

    // Returned V1 does not write off stock and flags superseded version.
    src.onList = null;
    src.records[_stkV1] = _sheet(
      id: _stkV1,
      orgId: _orgB,
      status: 'RETURNED',
      raw: '2000000',
      variance: '-1000000',
      supersededBy: _stkV2,
      reason: 'Need recount',
    );
    await ctrl.load(orgId: _orgB);
    await ctrl.selectSheet(_stkV1);
    expect(ctrl.selected?.expectedDecisionLabel, kWarehouseStocktakesReturnNote);
    expect(ctrl.selected?.supersededByStocktakeId, _stkV2);

    // Revocation clears all state & draft.
    ctrl.updateDraftRawQtyMicro('123');
    ctrl.clearOnRevocation(traceId: 'trc_l52a_p8');
    expect(ctrl.status, WarehouseStocktakeStatus.forbidden);
    expect(ctrl.items, isEmpty);
    expect(ctrl.draftRawQtyMicro, isEmpty);
    expect(ctrl.supportRef, 'trc_l52a_p8');
    ctrl.dispose();
  });
}
