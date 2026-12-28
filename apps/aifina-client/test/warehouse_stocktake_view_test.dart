import 'package:aifina_client/src/shell/warehouse_stocktake_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _v1 = 'stk_01J00000000000000000000001';
const _v2 = 'stk_01J00000000000000000000002';

class _FakeStocktakeSource implements WarehouseStocktakeDataSource {
  _FakeStocktakeSource(this.records);

  final Map<String, WarehouseStocktakeRecord> records;
  final List<String> approveKeys = [];
  StocktakeFailure? nextApproveError;

  @override
  Future<List<WarehouseStocktakeRecord>> listStocktakes({
    required String orgId,
    String statusFilter = '',
  }) async =>
      records.values
          .where((r) => statusFilter.isEmpty || r.status == statusFilter)
          .toList(growable: false);

  @override
  Future<WarehouseStocktakeRecord> getStocktake({
    required String orgId,
    required String stocktakeId,
  }) async =>
      records[stocktakeId]!;

  @override
  Future<String> approveStocktake({
    required String orgId,
    required String stocktakeId,
    required String idempotencyKey,
  }) async {
    approveKeys.add(idempotencyKey);
    final err = nextApproveError;
    if (err != null) {
      nextApproveError = null;
      throw err;
    }
    return stocktakeId;
  }
}

WarehouseStocktakeRecord _rec(String id, String orgId, String status, int rev, {String? prev, String? reason}) =>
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
      attestedMembers: const ['mem_1', 'mem_2'],
      quorumMet: true,
      bookQtyMicro: '3000000',
      rawQtyMicro: '2000000',
      adjustedQtyMicro: '2000000',
      varianceQtyMicro: '-1000000',
      recorder: 'usr_1',
      previousStocktakeId: prev,
      returnReason: reason,
    );

void main() {
  testWidgets('Z224 stocktake view handles SOD-07 403, unknown outcome, V1 jump, and p8 revocation',
      (tester) async {
    final src = _FakeStocktakeSource({
      _v2: _rec(_v2, _orgA, 'OPEN', 2, prev: _v1),
      _v1: _rec(_v1, _orgA, 'RETURNED', 1, reason: 'Recheck shelf'),
    });
    final ctrl = WarehouseStocktakeController(dataSource: src, canApprove: true);
    await ctrl.load(orgId: _orgA);
    await ctrl.selectSheet(_v2);

    await tester.pumpWidget(
      AfTheme(
        data: const AfThemeData(),
        child: WidgetsApp(
          color: const Color(0xFFFFFFFF),
          pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
            settings: settings,
            pageBuilder: (context, _, _) => builder(context),
          ),
          home: Directionality(
            textDirection: TextDirection.ltr,
            child: SingleChildScrollView(
              child: WarehouseStocktakeView(
                controller: ctrl,
                onOpenStockSection: () {},
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('warehouse_stocktake_detail_$_v2')), findsOneWidget);
    expect(find.textContaining('FIFO'), findsOneWidget);

    // SOD-07 denial keeps view alive with error message, does not set unknownOutcome.
    src.nextApproveError = const StocktakeFailure(
      statusCode: 403,
      code: 'aifina.auth.sod_conflict',
      message: 'SOD-07 conflict',
    );
    await ctrl.approve(stocktakeId: _v2, idempotencyKey: 'idem-self');
    await tester.pumpAndSettle();
    expect(ctrl.pendingAction, isNull);
    expect(find.text('SOD-07 conflict'), findsOneWidget);

    // Lost response keeps pendingAction outside widget and exposes same-key retry button.
    src.nextApproveError = const StocktakeFailure(
      statusCode: 0,
      code: 'network_drop',
      message: 'Network dropped',
      unknownOutcome: true,
    );
    await ctrl.approve(stocktakeId: _v2, idempotencyKey: 'idem-chief-2');
    await tester.pumpAndSettle();
    expect(ctrl.pendingAction?.idempotencyKey, 'idem-chief-2');
    expect(find.byKey(const ValueKey('warehouse_stocktake_unknown_banner')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_retry_btn')));
    await tester.pumpAndSettle();
    expect(src.approveKeys.last, 'idem-chief-2');
    expect(ctrl.pendingAction, isNull);

    // Jump to V1 read-only history.
    await tester.tap(find.byKey(const ValueKey('warehouse_stocktake_prev_$_v1')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Recheck shelf'), findsOneWidget);

    // Org mismatch fails closed and clears records.
    src.records[_v2] = _rec(_v2, _orgB, 'OPEN', 2);
    await ctrl.load(orgId: _orgA);
    await tester.pumpAndSettle();
    expect(ctrl.status, WarehouseStocktakeStatus.forbidden);
    expect(ctrl.items, isEmpty);
  });
}
