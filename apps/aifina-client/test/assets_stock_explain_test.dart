import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/assets_stock_explain_view.dart';
import 'package:aifina_client/src/shell/role_views_http_sources.dart';
import 'package:aifina_client/src/shell/warehouse_stock_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport(this.role, this.sections);

  final String role;
  final List<String> sections;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return {
        'active': {
          'role': role,
          'screenKey': 'studio.chief_workbench',
          'title': 'Главный бухгалтер',
          'navSections': sections,
          'rowHeightPx': 40,
        },
        'destinations': [
          {
            'role': role,
            'screenKey': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
            'navSections': sections,
            'rowHeightPx': 40,
          },
        ],
        'permissionsVersion': 'p7',
      };
    }
    return {
      'orgId': 'org_01',
      'permissionsVersion': 'p7',
      'drafts': const <Object?>[],
      'dimensions': const <Object?>[],
      'canCreateDraft': false,
      'queueCount': 0,
      'queueComplete': true,
      'queueEmptyConfirmed': true,
      'screen': {
        'document': {
          'formKey': 'studio.chief_workbench',
          'version': 1,
          'schemaSha256': '00',
          'schemaJson': {
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
            'root': {'component': 'AfPage', 'id': 'root', 'children': const <Object?>[]},
          },
        },
      },
    };
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const {};
}

final class _FakeAssetsSource implements AssetsStockExplainDataSource {
  _FakeAssetsSource(this.handler);

  final Future<AssetsStockExplainResponse> Function({
    required String orgId,
    String warehouseId,
    String directionId,
  }) handler;

  @override
  Future<AssetsStockExplainResponse> explainBalance({
    required String orgId,
    String warehouseId = '',
    String directionId = '',
    String assetId = '',
    String? cursor,
    int limit = 50,
  }) => handler(orgId: orgId, warehouseId: warehouseId, directionId: directionId);
}

void main() {
  testWidgets(
    'L34a Z200: chief_accountant assets_stock replaces workbench, separates pending, drops stale warehouse, handles empty & revocation',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1367, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final staleA = Completer<AssetsStockExplainResponse>();
      bool failAuth = false;
      bool emptyMode = false;

      final source = _FakeAssetsSource(({
        required String orgId,
        String warehouseId = '',
        String directionId = '',
      }) {
        if (failAuth) {
          return Future<AssetsStockExplainResponse>.error(
            const ProblemDetails(
              type: 'urn:aifina:problem:auth',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: 'Forbidden',
              detail: 'denied',
              traceId: 'trc_l34a_403',
              retryable: false,
            ),
          );
        }
        if (warehouseId == 'whs_stale') return staleA.future;
        if (emptyMode) {
          return Future<AssetsStockExplainResponse>.value(
            const AssetsStockExplainResponse(
              orgId: 'org_01',
              directionId: 'dir_A',
              warehouseId: 'whs_B',
              complete: true,
              permissionsVersion: 'p7',
              allowedWarehouses: ['whs_B'],
              confirmedPositions: [],
              pendingOutflows: [],
            ),
          );
        }
        return Future<AssetsStockExplainResponse>.value(
          AssetsStockExplainResponse(
            orgId: orgId,
            directionId: directionId,
            warehouseId: warehouseId,
            complete: true,
            permissionsVersion: 'p7',
            allowedWarehouses: ['whs_B'],
            confirmedPositions: const [
              WarehouseStockItem(
                lotId: 'lot_B1',
                itemId: 'itm_1',
                itemName: 'Актив Б',
                warehouseId: 'whs_B',
                warehouseLabel: 'Склад Б',
                directionId: 'dir_B',
                orgId: 'org_01',
                qtyMicro: '1000000',
                cost: WarehouseMoney(minor: '5000', currency: 'RUB'),
              ),
            ],
            pendingOutflows: const [
              AssetsStockPendingOutflow(
                id: 'shr_1',
                basisId: 'doc_p1',
                qtyMicro: '500000',
                provisionalAmount: WarehouseMoney(minor: '2500', currency: 'RUB'),
                economicDate: '2026-12-21',
                status: 'PENDING_UNCONFIRMED',
              ),
            ],
          ),
        );
      });

      final api = _FakePersonaTransport('chief_accountant', ['primary_docs', 'assets_stock']);
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            account: const SizedBox.shrink(),
            orgId: 'org_01',
            warehouseId: 'whs_B',
            directionId: 'dir_B',
            assetsStockSource: source,
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Switch to assets_stock via wide rail at 1367 px.
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('shell_nav_assets_stock')));
      await tester.pumpAndSettle();

      // assets_stock view is visible and confirmed position is strictly separated from pending outflow.
      expect(find.byKey(const ValueKey('assets_stock_view')), findsOneWidget);
      expect(find.textContaining('1000000 микроед.'), findsOneWidget);
      expect(find.byKey(const ValueKey('assets_stock_pending_outflows')), findsOneWidget);
      expect(find.textContaining('500000 микроед.'), findsOneWidget);

      // Verify rail stays visible at 1366 px without wiping state.
      await tester.binding.setSurfaceSize(const Size(1366, 900));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      expect(find.textContaining('1000000 микроед.'), findsOneWidget);

      // Empty state exposes «Выбрать склад».
      emptyMode = true;
      await tester.tap(find.byKey(const ValueKey('assets_stock_explain_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('assets_stock_select_warehouse_btn')), findsOneWidget);

      // Revocation wipes rows and displays safe code.
      failAuth = true;
      await tester.tap(find.byKey(const ValueKey('assets_stock_explain_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('assets_stock_confirmed_positions')), findsNothing);
      expect(find.textContaining('trc_l34a_403'), findsOneWidget);

      // Controller drops late response from stale warehouse.
      final ctrl = AssetsStockExplainController();
      unawaited(
        ctrl.explainBalance(
          source,
          orgId: 'org_01',
          directionId: 'dir_A',
          warehouseId: 'whs_stale',
          permissionsVersion: 'p7',
          onChanged: () {},
        ),
      );
      ctrl.clearOnContextChange(
        orgId: 'org_01',
        directionId: 'dir_B',
        warehouseId: 'whs_B',
        permissionsVersion: 'p7',
      );
      staleA.complete(
        const AssetsStockExplainResponse(
          orgId: 'org_01',
          directionId: 'dir_A',
          warehouseId: 'whs_stale',
          complete: true,
          confirmedPositions: [
            WarehouseStockItem(
              lotId: 'lot_STALE',
              itemId: 'itm_s',
              itemName: 'Чужой',
              warehouseId: 'whs_stale',
              warehouseLabel: 'Старый склад',
              directionId: 'dir_A',
              orgId: 'org_01',
              qtyMicro: '999999',
              cost: WarehouseMoney(minor: '1', currency: 'RUB'),
            ),
          ],
          pendingOutflows: [],
        ),
      );
      await tester.pump();
      expect(ctrl.confirmedPositions, isEmpty);
    },
  );
}
