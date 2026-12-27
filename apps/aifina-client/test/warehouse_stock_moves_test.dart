import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/warehouse_stock_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _dirA = 'dir_A';
const _dirB = 'dir_B';
const _whA = 'wh_A';
const _whB = 'wh_B';

PersonaJson _warehouseShell(
  String orgId, {
  String permissionsVersion = 'p7',
  String lastDraft = '',
}) {
  const warehouse = <String, Object?>{
    'role': 'warehouse_marketplace',
    'screenKey': 'warehouse_marketplace',
    'title': 'Warehouse / Marketplace Manager',
    'navSections': <String>['stock', 'movements', 'stocktakes', 'sellers'],
    'rowHeightPx': 36,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    if (lastDraft.isNotEmpty) 'lastDraft': lastDraft,
    'active': warehouse,
    'destinations': <PersonaJson>[warehouse],
    'help': <String>['Помощь по остаткам склада.'],
  };
}

PersonaJson _warehousePage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'warehouse_marketplace',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'warehouse_marketplace',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'warehouse_marketplace',
        'title': 'Warehouse / Marketplace Manager',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

HttpPersonaTransport _makeTransport(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

final class _FakeWarehouseStockSource implements WarehouseStockDataSource {
  _FakeWarehouseStockSource({required this.onBalances, required this.onMoves});

  final Future<WarehouseStockResponse> Function(
    String orgId,
    String directionId,
    String warehouseId,
    String? cursor,
  ) onBalances;
  final Future<WarehouseLotMovesResponse> Function(
    String orgId,
    String directionId,
    String warehouseId,
    String lotId,
    String? cursor,
  ) onMoves;

  int balanceCalls = 0;
  int moveCalls = 0;

  @override
  Future<WarehouseStockResponse> loadStockBalances({
    required String orgId,
    required String directionId,
    String warehouseId = '',
    String? cursor,
    int limit = 50,
  }) {
    balanceCalls++;
    return onBalances(orgId, directionId, warehouseId, cursor);
  }

  @override
  Future<WarehouseLotMovesResponse> loadLotMoves({
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String lotId,
    String? cursor,
    int limit = 50,
  }) {
    moveCalls++;
    return onMoves(orgId, directionId, warehouseId, lotId, cursor);
  }
}

WarehouseStockItem _lotA({String orgId = _orgA, String dirId = _dirA}) => WarehouseStockItem(
  lotId: 'lot_A1',
  itemId: 'itm_01',
  itemName: 'Кофе зерно 1кг',
  warehouseId: _whA,
  warehouseLabel: 'Склад А',
  directionId: dirId,
  orgId: orgId,
  qtyMicro: '3000000',
  cost: const WarehouseMoney(minor: '10000', currency: 'RUB'),
  discrepancyQtyMicro: '0',
);

WarehouseStockItem _lotB({String orgId = _orgA, String dirId = _dirB}) => WarehouseStockItem(
  lotId: 'lot_B1',
  itemId: 'itm_02',
  itemName: 'Чай зелёный',
  warehouseId: _whB,
  warehouseLabel: 'Склад Б',
  directionId: dirId,
  orgId: orgId,
  qtyMicro: '5000000',
  cost: const WarehouseMoney(minor: '20000', currency: 'RUB'),
);

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.physicalSize = Size(width, 900);
  t.view.devicePixelRatio = 1.0;
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
}

Future<void> _pumpShell(
  WidgetTester t, {
  Key? key,
  required PersonaTransport api,
  required String orgId,
  required String directionId,
  required String warehouseId,
  WarehouseStockDataSource? source,
}) async {
  await t.pumpWidget(
    AfDualPersonaShell(
      key: key,
      api: api,
      orgId: orgId,
      directionId: directionId,
      warehouseId: warehouseId,
      warehouseStockSource: source,
      account: const Text('Account Card'),
    ),
  );
  await t.pumpAndSettle();
}

void main() {
  testWidgets('unconfigured data source stays fail-closed without owner fallback', (t) async {
    await _setWidth(t, 1366);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _warehouseShell(_orgA, lastDraft: 'doc_LEAK_OLD_DRAFT'));
      }
      return (statusCode: 200, body: _warehousePage(_orgA));
    });

    await _pumpShell(t, api: api, orgId: _orgA, directionId: _dirA, warehouseId: _whA);
    expect(find.byKey(const ValueKey('warehouse_stock_view')), findsOneWidget);
    expect(find.textContaining('doc_LEAK_OLD_DRAFT'), findsNothing);
    expect(find.textContaining('Owner Cockpit'), findsNothing);

    await t.tap(find.byKey(const ValueKey('warehouse_stock_reload_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_unconfigured')), findsOneWidget);
    expect(find.text(kWarehouseStockUnconfiguredMsg), findsOneWidget);
  });

  testWidgets('Z216: 3000000 micro-units / 10000 kop. -> 0 after 3 confirmed issues; late page dropped on direction switch', (t) async {
    await _setWidth(t, 1367);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _warehouseShell(_orgA));
      }
      return (statusCode: 200, body: _warehousePage(_orgA));
    });

    Completer<WarehouseLotMovesResponse>? delayedPage2;
    final source = _FakeWarehouseStockSource(
      onBalances: (orgId, dirId, whId, cursor) async => WarehouseStockResponse(
        orgId: orgId,
        directionId: dirId,
        warehouseId: whId,
        canReadStock: true,
        complete: true,
        permissionsVersion: 'p7',
        allowedWarehouses: <String>[whId],
        snapshotLabel: 'snap_$dirId',
        items: <WarehouseStockItem>[dirId == _dirA ? _lotA() : _lotB()],
      ),
      onMoves: (orgId, dirId, whId, lotId, cursor) async {
        if (dirId == _dirA && cursor == 'page_2') {
          if (delayedPage2 != null) return delayedPage2.future;
          return const WarehouseLotMovesResponse(
            orgId: _orgA,
            directionId: _dirA,
            warehouseId: _whA,
            lotId: 'lot_A1',
            canReadStock: true,
            complete: true,
            permissionsVersion: 'p7',
            openingQtyMicro: '3000000',
            openingCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
            closingQtyMicro: '0',
            closingCost: WarehouseMoney(minor: '0', currency: 'RUB'),
            totalIssueCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
            moves: <WarehouseLotMove>[
              WarehouseLotMove(
                moveId: 'mv_3',
                lotId: 'lot_A1',
                warehouseId: _whA,
                directionId: _dirA,
                orgId: _orgA,
                qtyDeltaMicro: '-1000000',
                amount: WarehouseMoney(minor: '3334', currency: 'RUB'),
                confirmed: true,
                label: 'Расход #3',
                sourceDocRef: 'doc_issue_3',
              ),
            ],
          );
        }
        if (dirId == _dirA) {
          return const WarehouseLotMovesResponse(
            orgId: _orgA,
            directionId: _dirA,
            warehouseId: _whA,
            lotId: 'lot_A1',
            canReadStock: true,
            complete: false,
            nextCursor: 'page_2',
            permissionsVersion: 'p7',
            openingQtyMicro: '3000000',
            openingCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
            closingQtyMicro: '1000000',
            closingCost: WarehouseMoney(minor: '3334', currency: 'RUB'),
            totalIssueCost: WarehouseMoney(minor: '6666', currency: 'RUB'),
            moves: <WarehouseLotMove>[
              WarehouseLotMove(
                moveId: 'mv_1',
                lotId: 'lot_A1',
                warehouseId: _whA,
                directionId: _dirA,
                orgId: _orgA,
                qtyDeltaMicro: '-1000000',
                amount: WarehouseMoney(minor: '3333', currency: 'RUB'),
                confirmed: true,
                label: 'Расход #1',
                sourceDocRef: 'doc_issue_1',
              ),
              WarehouseLotMove(
                moveId: 'mv_2',
                lotId: 'lot_A1',
                warehouseId: _whA,
                directionId: _dirA,
                orgId: _orgA,
                qtyDeltaMicro: '-1000000',
                amount: WarehouseMoney(minor: '3333', currency: 'RUB'),
                confirmed: true,
                label: 'Расход #2',
                sourceDocRef: 'doc_issue_2',
              ),
            ],
          );
        }
        return const WarehouseLotMovesResponse(
          orgId: _orgA,
          directionId: _dirB,
          warehouseId: _whB,
          lotId: 'lot_B1',
          canReadStock: true,
          complete: true,
          permissionsVersion: 'p7',
          openingQtyMicro: '5000000',
          openingCost: WarehouseMoney(minor: '20000', currency: 'RUB'),
          closingQtyMicro: '5000000',
          closingCost: WarehouseMoney(minor: '20000', currency: 'RUB'),
          totalIssueCost: WarehouseMoney(minor: '0', currency: 'RUB'),
          moves: <WarehouseLotMove>[],
        );
      },
    );

    await _pumpShell(
      t,
      api: api,
      orgId: _orgA,
      directionId: _dirA,
      warehouseId: _whA,
      source: source,
    );
    await t.tap(find.byKey(const ValueKey('shell_nav_stock')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.text('Раздел · Остатки'), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_A1')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    expect(find.textContaining('3000000 микроед.'), findsWidgets);
    expect(find.byKey(const ValueKey('warehouse_moves_load_more_btn')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('warehouse_moves_load_more_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('warehouse_moves_opening')), findsOneWidget);
    expect(find.textContaining('Начало · 3000000 микроед. · 10000 коп. RUB'), findsOneWidget);
    expect(find.textContaining('Итог после движений · 0 микроед. · 0 коп. RUB'), findsOneWidget);
    expect(find.textContaining('Сумма расходов · 10000 коп. RUB'), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_move_row_mv_1')), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_move_row_mv_2')), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_move_row_mv_3')), findsOneWidget);

    // Second pass: delay page 2 from dir_A, switch to dir_B, resolve late dir_A response.
    delayedPage2 = Completer<WarehouseLotMovesResponse>();
    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_moves_load_more_btn')));
    await t.pump();

    await _pumpShell(t, api: api, orgId: _orgA, directionId: _dirB, warehouseId: _whB, source: source);
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_B1')), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_A1')), findsNothing);

    delayedPage2.complete(
      const WarehouseLotMovesResponse(
        orgId: _orgA,
        directionId: _dirA,
        warehouseId: _whA,
        lotId: 'lot_A1',
        canReadStock: true,
        complete: true,
        permissionsVersion: 'p7',
        openingQtyMicro: '3000000',
        openingCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
        closingQtyMicro: '0',
        closingCost: WarehouseMoney(minor: '0', currency: 'RUB'),
        totalIssueCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
        moves: <WarehouseLotMove>[
          WarehouseLotMove(
            moveId: 'mv_LATE_A',
            lotId: 'lot_A1',
            warehouseId: _whA,
            directionId: _dirA,
            orgId: _orgA,
            qtyDeltaMicro: '-1000000',
            amount: WarehouseMoney(minor: '3334', currency: 'RUB'),
            confirmed: true,
            label: 'Поздний ответ А',
          ),
        ],
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('Поздний ответ А'), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_moves_panel_lot_A1')), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_B1')), findsOneWidget);
  });

  testWidgets('empty state exposes warehouse check step and denied basis hides source doc ref', (t) async {
    await _setWidth(t, 1366);
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _warehouseShell(_orgA));
      }
      return (statusCode: 200, body: _warehousePage(_orgA));
    });

    var returnEmpty = true;
    final source = _FakeWarehouseStockSource(
      onBalances: (orgId, dirId, whId, cursor) async => WarehouseStockResponse(
        orgId: orgId,
        directionId: dirId,
        warehouseId: whId,
        canReadStock: true,
        complete: true,
        permissionsVersion: 'p7',
        items: returnEmpty ? const <WarehouseStockItem>[] : <WarehouseStockItem>[_lotA()],
      ),
      onMoves: (orgId, dirId, whId, lotId, cursor) async => WarehouseLotMovesResponse(
        orgId: orgId,
        directionId: dirId,
        warehouseId: whId,
        lotId: lotId,
        canReadStock: true,
        canReadSourceBasis: false,
        complete: true,
        permissionsVersion: 'p7',
        openingQtyMicro: '3000000',
        openingCost: const WarehouseMoney(minor: '10000', currency: 'RUB'),
        closingQtyMicro: '2000000',
        closingCost: const WarehouseMoney(minor: '6667', currency: 'RUB'),
        totalIssueCost: const WarehouseMoney(minor: '3333', currency: 'RUB'),
        moves: const <WarehouseLotMove>[
          WarehouseLotMove(
            moveId: 'mv_secret',
            lotId: 'lot_A1',
            warehouseId: _whA,
            directionId: _dirA,
            orgId: _orgA,
            qtyDeltaMicro: '-1000000',
            amount: WarehouseMoney(minor: '3333', currency: 'RUB'),
            confirmed: true,
            label: 'Расход #1',
            sourceDocRef: 'SECRET_DOC_999',
          ),
        ],
      ),
    );

    await _pumpShell(
      t,
      api: api,
      orgId: _orgA,
      directionId: _dirA,
      warehouseId: _whA,
      source: source,
    );
    await t.tap(find.byKey(const ValueKey('shell_nav_stock')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_check_selected_btn')), findsOneWidget);

    returnEmpty = false;
    await t.tap(find.byKey(const ValueKey('warehouse_check_selected_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_A1')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_moves_basis_denied')), findsOneWidget);
    expect(find.textContaining('SECRET_DOC_999'), findsNothing);
  });

  testWidgets('system back closes moves and restores focus; 403/503, p8 revocation, and org switch drop stale data', (t) async {
    await _setWidth(t, 1366);
    var shellStatus = 200;
    var activeServerOrgId = _orgA;
    Completer<({int statusCode, Map<String, Object?> body})>? resumeGate;
    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      final orgId = activeServerOrgId;
      if (uri.path == '/api/v1/ui/shell') {
        if (resumeGate != null) return resumeGate.future;
        if (shellStatus == 403) {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:forbidden',
              'title': 'Forbidden',
              'status': 403,
              'detail': 'Доступ запрещён',
              'code': 'aifina.auth.permission_denied',
              'category': 'auth',
              'retryable': false,
              'traceId': 'trc_pre_403',
            },
          );
        }
        return (statusCode: 200, body: _warehouseShell(orgId));
      }
      return (statusCode: 200, body: _warehousePage(orgId));
    });

    // 403 before entry stays closed.
    shellStatus = 403;
    await _pumpShell(t, api: api, orgId: _orgA, directionId: _dirA, warehouseId: _whA);
    expect(find.byKey(const ValueKey('warehouse_stock_items')), findsNothing);
    shellStatus = 200;

    var failMode = 'none';
    Completer<WarehouseStockResponse>? delayedOrgA;
    final source = _FakeWarehouseStockSource(
      onBalances: (orgId, dirId, whId, cursor) async {
        if (failMode == '503') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:unavailable',
            title: 'Service Unavailable',
            status: 503,
            detail: 'Сервис остатков временно недоступен',
            code: 'aifina.infra.upstream_unavailable',
            retryable: true,
            traceId: 'trc_503',
          );
        }
        if (orgId == _orgA && delayedOrgA != null) {
          return delayedOrgA.future;
        }
        if (orgId == _orgB) {
          return WarehouseStockResponse(
            orgId: _orgB,
            directionId: dirId,
            warehouseId: whId,
            canReadStock: true,
            complete: true,
            permissionsVersion: 'p7',
            items: <WarehouseStockItem>[_lotB(orgId: _orgB, dirId: dirId)],
          );
        }
        return WarehouseStockResponse(
          orgId: _orgA,
          directionId: dirId,
          warehouseId: whId,
          canReadStock: true,
          complete: true,
          permissionsVersion: 'p7',
          items: <WarehouseStockItem>[_lotA()],
        );
      },
      onMoves: (orgId, dirId, whId, lotId, cursor) async {
        if (failMode == '403') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:forbidden',
            title: 'Forbidden',
            status: 403,
            detail: 'Права отозваны',
            code: 'aifina.auth.permission_denied',
            retryable: false,
            traceId: 'trc_p8_403',
          );
        }
        return const WarehouseLotMovesResponse(
          orgId: _orgA,
          directionId: _dirA,
          warehouseId: _whA,
          lotId: 'lot_A1',
          canReadStock: true,
          complete: true,
          permissionsVersion: 'p7',
          openingQtyMicro: '3000000',
          openingCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
          closingQtyMicro: '3000000',
          closingCost: WarehouseMoney(minor: '10000', currency: 'RUB'),
          totalIssueCost: WarehouseMoney(minor: '0', currency: 'RUB'),
          moves: <WarehouseLotMove>[],
        );
      },
    );

    await _pumpShell(
      t,
      key: const ValueKey('shell_after_403'),
      api: api,
      orgId: _orgA,
      directionId: _dirA,
      warehouseId: _whA,
      source: source,
    );
    // 503 after entry shows error with safe trace id.
    failMode = '503';
    await t.tap(find.byKey(const ValueKey('shell_nav_stock')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_error')), findsOneWidget);
    expect(find.textContaining('trc_503'), findsOneWidget);

    // Load OK, open moves, test system back closes moves and restores focus.
    failMode = 'none';
    await t.tap(find.byKey(const ValueKey('warehouse_stock_reload_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_moves_panel_lot_A1')), findsOneWidget);

    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_moves_panel_lot_A1')), findsNothing);
    final btnCtx = t.element(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    expect(Focus.of(btnCtx).hasFocus, isTrue);

    // p7 -> p8 revocation clears all protected rows and shows safe support ref.
    failMode = '403';
    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_error')), findsOneWidget);
    expect(find.textContaining('trc_p8_403'), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_stock_items')), findsNothing);

    // Late orgA response after switching to orgB is dropped.
    failMode = 'none';
    delayedOrgA = Completer<WarehouseStockResponse>();
    await t.tap(find.byKey(const ValueKey('warehouse_stock_reload_btn')));
    await t.pump();
    activeServerOrgId = _orgB;
    await _pumpShell(
      t,
      key: const ValueKey('shell_after_403'),
      api: api,
      orgId: _orgB,
      directionId: _dirA,
      warehouseId: _whB,
      source: source,
    );
    await t.tap(find.byKey(const ValueKey('shell_nav_stock')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_B1')), findsOneWidget);

    delayedOrgA.complete(
      WarehouseStockResponse(
        orgId: _orgA,
        directionId: _dirA,
        warehouseId: _whA,
        canReadStock: true,
        complete: true,
        permissionsVersion: 'p7',
        items: <WarehouseStockItem>[_lotA()],
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_A1')), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_stock_row_lot_B1')), findsOneWidget);

    // Rail navigation updates section label to match loaded page.
    await t.tap(find.byKey(const ValueKey('shell_nav_movements')));
    await t.pumpAndSettle();
    expect(find.text('Раздел · Движения'), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_section_movements')), findsOneWidget);

    // Collapse clears protected view on the very first wake frame before re-verification.
    resumeGate = Completer<({int statusCode, Map<String, Object?> body})>();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pump();
    expect(find.byKey(const ValueKey('warehouse_stock_view')), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_stock_items')), findsNothing);
    resumeGate.complete((statusCode: 200, body: _warehouseShell(_orgB)));
    resumeGate = null;
    await t.pumpAndSettle();
  });

  test('WarehouseStockController unit exact integer sums (no double/num)', () {
    final c = WarehouseStockController();
    expect(c.confirmedMovesQtySumMicro, '0');
    expect(c.confirmedMovesAmountSumMinor, '0');
    final lotMoves = [
      const WarehouseLotMove(
        moveId: 'm1',
        lotId: 'l1',
        warehouseId: 'w1',
        directionId: 'd1',
        orgId: 'o1',
        qtyDeltaMicro: '-1000000',
        amount: WarehouseMoney(minor: '3333', currency: 'RUB'),
        confirmed: true,
        label: '1',
      ),
      const WarehouseLotMove(
        moveId: 'm2',
        lotId: 'l1',
        warehouseId: 'w1',
        directionId: 'd1',
        orgId: 'o1',
        qtyDeltaMicro: '-1000000',
        amount: WarehouseMoney(minor: '3333', currency: 'RUB'),
        confirmed: true,
        label: '2',
      ),
      const WarehouseLotMove(
        moveId: 'm3',
        lotId: 'l1',
        warehouseId: 'w1',
        directionId: 'd1',
        orgId: 'o1',
        qtyDeltaMicro: '-1000000',
        amount: WarehouseMoney(minor: '3334', currency: 'RUB'),
        confirmed: true,
        label: '3',
      ),
    ];
    final qtySum = lotMoves.fold<BigInt>(
      BigInt.zero,
      (acc, m) => acc + BigInt.parse(m.qtyDeltaMicro),
    );
    final amountSum = lotMoves.fold<BigInt>(
      BigInt.zero,
      (acc, m) => acc + m.amount.asBigInt!,
    );
    expect(qtySum, BigInt.from(-3000000));
    expect(BigInt.from(3000000) + qtySum, BigInt.zero);
    expect(amountSum, BigInt.from(10000));
    expect(
      const WarehouseMoney(minor: '10000', currency: 'RUB').isValid,
      isTrue,
    );
    expect(
      const WarehouseMoney(minor: '100.00', currency: 'RUB').isValid,
      isFalse,
    );
    expect(
      File('lib/src/shell/warehouse_stock_view.dart').readAsStringSync().contains('package:flutter/material.dart'),
      isFalse,
    );
  });

  testWidgets('Late receipt basis inspection from movements: 3300->3400 (+100 kop.), reproducible report, denied basis, empty period CTA, focus return', (t) async {
    await _setWidth(t, 1366);
    final writes = <String>[];
    var canReadBasis = true;
    var emptyResponse = false;

    final api = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (method != 'GET') writes.add('$method ${uri.path}');
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _warehouseShell(_orgA));
      }
      return (statusCode: 200, body: _warehousePage(_orgA));
    });

    final source = _FakeWarehouseStockSource(
      onBalances: (orgId, dirId, whId, cursor) async => WarehouseStockResponse(
        orgId: orgId,
        directionId: dirId,
        warehouseId: whId,
        canReadStock: true,
        complete: true,
        permissionsVersion: 'p7',
        allowedWarehouses: <String>[whId],
        items: emptyResponse ? const [] : <WarehouseStockItem>[_lotA()],
      ),
      onMoves: (orgId, dirId, whId, lotId, cursor) async => WarehouseLotMovesResponse(
        orgId: orgId,
        directionId: dirId,
        warehouseId: whId,
        lotId: lotId,
        canReadStock: true,
        canReadSourceBasis: canReadBasis,
        complete: true,
        permissionsVersion: 'p7',
        openingQtyMicro: '1000000',
        openingCost: const WarehouseMoney(minor: '3300', currency: 'RUB'),
        closingQtyMicro: '0',
        closingCost: const WarehouseMoney(minor: '0', currency: 'RUB'),
        totalIssueCost: const WarehouseMoney(minor: '3400', currency: 'RUB'),
        moves: const <WarehouseLotMove>[
          WarehouseLotMove(
            moveId: 'mv_late_1',
            lotId: 'lot_A1',
            warehouseId: _whA,
            directionId: _dirA,
            orgId: _orgA,
            qtyDeltaMicro: '-1000000',
            amount: WarehouseMoney(minor: '3300', currency: 'RUB'),
            confirmed: true,
            label: 'Расход по поздней партии',
            sourceDocRef: 'doc_late_receipt_17',
            provisionalAmount: WarehouseMoney(minor: '3300', currency: 'RUB'),
            lateReceiptActualAmount: WarehouseMoney(minor: '3400', currency: 'RUB'),
            economicDate: '2026-12-20',
            correctionPeriod: '2027-01',
            snapshotVersion: 'closed_2026-12_v1',
            isLateReceipt: true,
          ),
        ],
      ),
    );

    await _pumpShell(
      t,
      api: api,
      orgId: _orgA,
      directionId: _dirA,
      warehouseId: _whA,
      source: source,
    );

    // Load lot moves from stock, then switch to movements via rail at 1366 px.
    await t.tap(find.byKey(const ValueKey('shell_nav_stock')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_movements')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_section_movements')), findsOneWidget);
    expect(find.text('Исходная оценка · 3300 коп. RUB'), findsOneWidget);
    expect(find.text('Поздний приход · 3400 коп. RUB'), findsOneWidget);
    expect(find.text('Разница по стоимости расхода · +100 коп. RUB'), findsOneWidget);

    // Open basis at 1366 and keep state across resize to 1367 px.
    await t.ensureVisible(find.byKey(const ValueKey('warehouse_open_source_mv_late_1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_open_source_mv_late_1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_source_basis_panel')), findsOneWidget);
    expect(find.text('Документ-основание · doc_late_receipt_17'), findsOneWidget);
    expect(find.text('Воспроизводимый отчёт · closed_2026-12_v1'), findsOneWidget);
    expect(find.text('Разница · +100 коп. RUB'), findsOneWidget);
    expect(find.text('Доступный период исправления · 2027-01'), findsOneWidget);

    await _setWidth(t, 1367);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_source_basis_panel')), findsOneWidget);

    // Close basis restores focus to the originating move button.
    await t.ensureVisible(find.byKey(const ValueKey('warehouse_source_basis_back_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_source_basis_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_source_basis_panel')), findsNothing);
    expect(
      Focus.of(t.element(find.byKey(const ValueKey('warehouse_open_source_mv_late_1')))).hasFocus,
      isTrue,
    );

    // Denied doc.primary.read hides closed doc ref while keeping correction period.
    canReadBasis = false;
    await t.tap(find.byKey(const ValueKey('warehouse_go_stock_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_show_moves_lot_A1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_movements')));
    await t.pumpAndSettle();
    await t.ensureVisible(find.byKey(const ValueKey('warehouse_open_source_mv_late_1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('warehouse_open_source_mv_late_1')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_source_basis_denied')), findsOneWidget);
    expect(find.textContaining('doc_late_receipt_17'), findsNothing);
    expect(find.text('Доступный период исправления · 2027-01'), findsOneWidget);

    // Empty stock/movements response shows «Выбрать период» CTA.
    emptyResponse = true;
    await t.tap(find.byKey(const ValueKey('warehouse_go_stock_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_movements')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_movements_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_movements_select_period_btn')), findsOneWidget);

    // Zero writes throughout retry & inspection.
    expect(writes, isEmpty);
  });
}
