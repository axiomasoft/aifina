import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/warehouse_sellers_view.dart';
import 'package:aifina_client/src/shell/warehouse_stock_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _cabM = 'cab_01J0000000000000000000000M';
const _rptId = 'rpt_01J00000000000000000000001';
const _extRep = 'rep_z219';

final class _ShellTransport implements PersonaTransport {
  _ShellTransport();

  String permissionsVersion = 'p7';
  bool includeSellers = true;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      final sections = <String>[
        'stock',
        'movements',
        'stocktakes',
        if (includeSellers) 'sellers',
      ];
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО «Альфа»',
        'period': '2026-12',
        'permissionsVersion': permissionsVersion,
        'active': <String, Object?>{
          'role': 'warehouse_marketplace',
          'screenKey': 'warehouse_marketplace',
          'title': 'Склад и площадки',
          'navSections': sections,
          'rowHeightPx': 36,
        },
        'destinations': <Object?>[
          <String, Object?>{
            'role': 'warehouse_marketplace',
            'screenKey': 'warehouse_marketplace',
            'title': 'Склад и площадки',
            'navSections': sections,
            'rowHeightPx': 36,
          },
        ],
      };
    }
    if (screen == 'warehouse_marketplace') {
      return <String, Object?>{
        'orgId': _orgA,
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

final class _FakeSellersSource implements WarehouseSellersDataSource {
  Future<SellerReportListResponse> Function(String orgId, String? cursor)? onList;
  Future<SellerReportDetailResponse> Function(String orgId, String cab, String ext)? onGet;
  int listCalls = 0;
  int getCalls = 0;

  @override
  Future<SellerReportListResponse> listReports({
    required String orgId,
    String cabinetId = '',
    String? cursor,
    int limit = 50,
  }) async {
    listCalls++;
    final fn = onList;
    if (fn != null) return fn(orgId, cursor);
    return SellerReportListResponse(
      orgId: orgId,
      permissionsVersion: 'p7',
      canRead: true,
      canIngestStage: true,
      canPost: false,
      allowedCabinets: const [SellerCabinetRef(id: _cabM, label: 'WB (cab-m)')],
      complete: true,
      items: [
        SellerReportListItem(
          aggregateId: _rptId,
          orgId: orgId,
          cabinetId: _cabM,
          cabinetLabel: 'WB (cab-m)',
          externalReportId: _extRep,
          postingStatus: 'POSTED',
          payoutStatus: 'PARTIAL_PAYOUT_IN_TRANSIT',
          periodStart: '2026-12-01',
          periodEnd: '2026-12-31',
        ),
      ],
    );
  }

  @override
  Future<SellerReportDetailResponse> getReport({
    required String orgId,
    required String cabinetId,
    required String externalReportId,
  }) async {
    getCalls++;
    final fn = onGet;
    if (fn != null) return fn(orgId, cabinetId, externalReportId);
    return SellerReportDetailResponse(
      orgId: orgId,
      permissionsVersion: 'p7',
      aggregateId: _rptId,
      cabinetId: cabinetId,
      externalReportId: externalReportId,
      postingStatus: 'POSTED',
      controlForPay: const WarehouseMoney(minor: '65000', currency: 'RUB'),
      calculatedLinesNet: const WarehouseMoney(minor: '65000', currency: 'RUB'),
      reconciliationDelta: const WarehouseMoney(minor: '0', currency: 'RUB'),
      documentId: 'doc_z219',
      periodStart: '2026-12-01',
      periodEnd: '2026-12-31',
      pageAcknowledged: true,
      complete: true,
      canRead: true,
      canIngestStage: true,
      canPost: false,
      payout: const SellerPayoutSummary(
        expected: WarehouseMoney(minor: '65000', currency: 'RUB'),
        settled: WarehouseMoney(minor: '60000', currency: 'RUB'),
        residual: WarehouseMoney(minor: '5000', currency: 'RUB'),
        status: 'PARTIAL_PAYOUT_IN_TRANSIT',
        evidenceCount: 1,
      ),
      lines: const [
        SellerReportLine(
          id: 'lin_1',
          fingerprint: 'fp1',
          operation: 'SALE',
          qtyMicro: '-1000000',
          netForPay: WarehouseMoney(minor: '100000', currency: 'RUB'),
        ),
        SellerReportLine(
          id: 'lin_2',
          fingerprint: 'fp2',
          operation: 'RETURN',
          qtyMicro: '1000000',
          netForPay: WarehouseMoney(minor: '-20000', currency: 'RUB'),
          originLineId: 'lin_1',
        ),
        SellerReportLine(
          id: 'lin_3',
          fingerprint: 'fp3',
          operation: 'COMMISSION',
          qtyMicro: '0',
          netForPay: WarehouseMoney(minor: '-10000', currency: 'RUB'),
        ),
        SellerReportLine(
          id: 'lin_4',
          fingerprint: 'fp4',
          operation: 'LOGISTICS',
          qtyMicro: '0',
          netForPay: WarehouseMoney(minor: '-5000', currency: 'RUB'),
        ),
        SellerReportLine(
          id: 'lin_5',
          fingerprint: 'fp5',
          operation: 'TRANSFER',
          qtyMicro: '-2000000',
          netForPay: WarehouseMoney(minor: '0', currency: 'RUB'),
        ),
      ],
    );
  }
}

Future<void> _setWidth(WidgetTester tester, double width) async {
  tester.view.physicalSize = Size(width, 900);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

Widget _wrapShell({
  required PersonaTransport api,
  required String orgId,
  WarehouseSellersDataSource? sellersSource,
}) {
  return AfDualPersonaShell(
    api: api,
    orgId: orgId,
    warehouseSellersSource: sellersSource,
    account: const SizedBox.shrink(),
  );
}

void main() {
  testWidgets('L53a Z219 sellers route: rail 1366/1367, return basis, system back, p8 revocation',
      (tester) async {
    final api = _ShellTransport();
    final source = _FakeSellersSource();
    await _setWidth(tester, 1366);
    await tester.pumpWidget(_wrapShell(api: api, orgId: _orgA, sellersSource: source));
    await tester.pumpAndSettle();

    // Navigate from start `stock` to `sellers` via rail at 1366 px.
    await tester.tap(find.text('Площадки').first);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_section_sellers')), findsOneWidget);
    expect(find.textContaining('sellers.report.read — да'), findsOneWidget);
    expect(find.textContaining('sellers.report.ingest_stage — да'), findsOneWidget);
    expect(find.textContaining('sellers.report.post — нет'), findsOneWidget);
    expect(find.textContaining('POSTED'), findsOneWidget);
    expect(find.textContaining('PARTIAL_PAYOUT_IN_TRANSIT'), findsOneWidget);

    // Resize to 1367 px and open Z219 report (`compare_sales`).
    await _setWidth(tester, 1367);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('warehouse_seller_compare_$_rptId')));
    await tester.pumpAndSettle();

    expect(find.text('Итог отчёта: 65000 коп. RUB'), findsOneWidget);
    expect(find.text('Подтверждено выплатой: 60000 коп. RUB'), findsOneWidget);
    expect(find.text('Остаток выплаты: 5000 коп. RUB'), findsOneWidget);
    expect(find.textContaining('Передача на склад площадки — не признана продажей.'), findsOneWidget);

    // Open return basis without any write.
    await tester.tap(find.byKey(const ValueKey('warehouse_seller_open_return_lin_2')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_seller_return_basis_panel')), findsOneWidget);
    expect(find.textContaining('lin_1'), findsOneWidget);

    // System back closes return basis first, then detail.
    final nav = tester.state<NavigatorState>(find.byType(Navigator));
    await nav.maybePop();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_seller_return_basis_panel')), findsNothing);
    expect(find.byKey(const ValueKey('warehouse_seller_detail_$_rptId')), findsOneWidget);

    await nav.maybePop();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_seller_detail_$_rptId')), findsNothing);

    // p8 revocation wipes all report data and shows forbidden state.
    source.onList = (_, _) async => throw const ProblemDetails(
          type: 'urn:aifina:problem:auth',
          code: 'aifina.auth.permission_denied',
          status: 403,
          title: 'Forbidden',
          detail: 'Revoked at p8',
          traceId: 'trc_l53a_p8',
          retryable: false,
        );
    await tester.tap(find.byKey(const ValueKey('warehouse_sellers_reload_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_sellers_error')), findsOneWidget);
    expect(find.textContaining('trc_l53a_p8'), findsOneWidget);
    expect(find.byKey(const ValueKey('warehouse_seller_row_$_rptId')), findsNothing);
  });

  testWidgets('L53a empty state, incomplete page warning, unconfigured, and stale org drop',
      (tester) async {
    final ctrl = WarehouseSellersController();
    final source = _FakeSellersSource();

    // Unconfigured stays fail-closed.
    await ctrl.loadReports(null, orgId: _orgA, permissionsVersion: 'p7');
    expect(ctrl.status, WarehouseSellersStatus.unconfigured);

    // Empty state exposes whenEmpty button when canRead.
    source.onList = (orgId, _) async => SellerReportListResponse(
          orgId: orgId,
          permissionsVersion: 'p7',
          canRead: true,
          canIngestStage: false,
          canPost: false,
          allowedCabinets: const [],
          complete: true,
          items: const [],
        );
    await ctrl.loadReports(source, orgId: _orgA, permissionsVersion: 'p7');
    expect(ctrl.status, WarehouseSellersStatus.empty);

    // Stale delayed response from orgA dropped after switch to orgB.
    final pendingA = Completer<SellerReportListResponse>();
    source.onList = (orgId, _) => orgId == _orgA
        ? pendingA.future
        : Future.value(
            const SellerReportListResponse(
              orgId: _orgB,
              permissionsVersion: 'p7',
              canRead: true,
              canIngestStage: false,
              canPost: false,
              allowedCabinets: const [],
              complete: true,
              items: const [],
            ),
          );
    final fA = ctrl.loadReports(source, orgId: _orgA, permissionsVersion: 'p7');
    ctrl.clearOnContextChange(orgId: _orgB, permissionsVersion: 'p7');
    await ctrl.loadReports(source, orgId: _orgB, permissionsVersion: 'p7');
    pendingA.complete(
      const SellerReportListResponse(
        orgId: _orgA,
        permissionsVersion: 'p7',
        canRead: true,
        canIngestStage: true,
        canPost: true,
        allowedCabinets: [SellerCabinetRef(id: _cabM, label: 'Secret A')],
        complete: true,
        items: [
          SellerReportListItem(
            aggregateId: 'rpt_secret_a',
            orgId: _orgA,
            cabinetId: _cabM,
            cabinetLabel: 'Secret A',
            externalReportId: 'rep_secret_a',
            postingStatus: 'POSTED',
            payoutStatus: 'MATCHED_ZERO_DELTA',
            periodStart: '2026-12-01',
            periodEnd: '2026-12-31',
          ),
        ],
      ),
    );
    await fA;
    expect(ctrl.activeOrgId, _orgB);
    expect(ctrl.items, isEmpty);
    expect(ctrl.allowedCabinets, isEmpty);
    ctrl.dispose();
  });

  testWidgets('L53a incomplete report detail warns before final reconciliation', (tester) async {
    final source = _FakeSellersSource();
    source.onGet = (orgId, cab, ext) async => SellerReportDetailResponse(
          orgId: orgId,
          permissionsVersion: 'p7',
          aggregateId: _rptId,
          cabinetId: cab,
          externalReportId: ext,
          postingStatus: 'INGESTED',
          controlForPay: const WarehouseMoney(minor: '65000', currency: 'RUB'),
          calculatedLinesNet: const WarehouseMoney(minor: '70000', currency: 'RUB'),
          reconciliationDelta: const WarehouseMoney(minor: '-5000', currency: 'RUB'),
          periodStart: '2026-12-01',
          periodEnd: '2026-12-31',
          pageAcknowledged: true,
          nextCursor: 'cur_last',
          complete: false,
          canRead: true,
          canIngestStage: true,
          canPost: false,
          lines: const [],
          payout: const SellerPayoutSummary(
            expected: WarehouseMoney(minor: '65000', currency: 'RUB'),
            settled: WarehouseMoney(minor: '0', currency: 'RUB'),
            residual: WarehouseMoney(minor: '65000', currency: 'RUB'),
            status: 'AWAITING_RECEIPT',
            evidenceCount: 0,
          ),
        );
    final api = _ShellTransport();
    await _setWidth(tester, 1366);
    await tester.pumpWidget(_wrapShell(api: api, orgId: _orgA, sellersSource: source));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Площадки').first);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('warehouse_seller_compare_$_rptId')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('warehouse_seller_incomplete_warning')), findsOneWidget);
  });
}
