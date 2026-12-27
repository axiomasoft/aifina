import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/role_views_http_sources.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

Map<String, Object?> _problem(int status, String code, String detail, String traceId) => {
  'type': 'urn:aifina:problem:test',
  'title': 'Error',
  'status': status,
  'code': code,
  'detail': detail,
  'traceId': traceId,
  'category': 'auth',
  'retryable': false,
};

void main() {
  test(
    'L50a Z216, L34a Z200, and L49a Z215 run end-to-end through HttpPersonaTransport',
    () async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      bool whRevoked = false;
      bool chiefRevoked = false;
      bool hrRevoked = false;
      int writesSeen = 0;

      server.listen((HttpRequest req) async {
        if (req.method != 'GET' && req.method != 'POST') {
          writesSeen++;
        }
        final path = req.uri.path;
        final q = req.uri.queryParameters;

        void sendJson(int status, Object body) {
          req.response.statusCode = status;
          req.response.headers.contentType = ContentType.json;
          req.response.write(jsonEncode(body));
          req.response.close();
        }

        if (path == '/api/v1/inventory/balances') {
          if (whRevoked) {
            sendJson(403, _problem(403, 'aifina.auth.permission_denied', 'revoked', 'trc_wh_rev'));
            return;
          }
          sendJson(200, {
            'orgId': 'org_01',
            'directionId': q['directionId'] ?? 'dir_A',
            'warehouseId': q['warehouseId'] ?? 'whs_A',
            'canReadStock': true,
            'complete': true,
            'permissionsVersion': 'p7',
            'allowedWarehouses': ['whs_A'],
            'nextCursor': null,
            'items': [
              {
                'lotId': 'lot_A1',
                'itemId': 'itm_1',
                'itemName': 'Товар А',
                'warehouseId': 'whs_A',
                'warehouseLabel': 'Склад А',
                'directionId': 'dir_A',
                'orgId': 'org_01',
                'qtyMicro': '0',
                'cost': {'minor': '0', 'currency': 'RUB'},
                'discrepancyQtyMicro': '0',
              },
            ],
          });
          return;
        }
        if (path == '/api/v1/inventory/lots/lot_A1/moves') {
          if (whRevoked) {
            sendJson(403, _problem(403, 'aifina.auth.permission_denied', 'revoked', 'trc_wh_rev2'));
            return;
          }
          final isPage2 = q['cursor'] == 'mov_2';
          sendJson(200, {
            'orgId': 'org_01',
            'directionId': 'dir_A',
            'warehouseId': 'whs_A',
            'lotId': 'lot_A1',
            'canReadStock': true,
            'canReadSourceBasis': false,
            'complete': isPage2,
            'permissionsVersion': 'p7',
            'openingQtyMicro': '3000000',
            'openingCost': {'minor': '10000', 'currency': 'RUB'},
            'closingQtyMicro': '0',
            'closingCost': {'minor': '0', 'currency': 'RUB'},
            'totalIssueCost': {'minor': '10000', 'currency': 'RUB'},
            'nextCursor': isPage2 ? null : 'mov_2',
            'moves': isPage2
                ? [
                    {
                      'moveId': 'mov_3',
                      'lotId': 'lot_A1',
                      'warehouseId': 'whs_A',
                      'directionId': 'dir_A',
                      'orgId': 'org_01',
                      'qtyDeltaMicro': '-1000000',
                      'amount': {'minor': '3334', 'currency': 'RUB'},
                      'confirmed': true,
                      'label': 'Расход со склада',
                      'sourceDocRef': '',
                    },
                  ]
                : [
                    {
                      'moveId': 'mov_1',
                      'lotId': 'lot_A1',
                      'warehouseId': 'whs_A',
                      'directionId': 'dir_A',
                      'orgId': 'org_01',
                      'qtyDeltaMicro': '-1000000',
                      'amount': {'minor': '3333', 'currency': 'RUB'},
                      'confirmed': true,
                      'label': 'Расход со склада',
                      'sourceDocRef': '',
                    },
                    {
                      'moveId': 'mov_2',
                      'lotId': 'lot_A1',
                      'warehouseId': 'whs_A',
                      'directionId': 'dir_A',
                      'orgId': 'org_01',
                      'qtyDeltaMicro': '-1000000',
                      'amount': {'minor': '3333', 'currency': 'RUB'},
                      'confirmed': true,
                      'label': 'Расход со склада',
                      'sourceDocRef': '',
                    },
                  ],
          });
          return;
        }
        if (path == '/api/v1/assets/explain-balance') {
          if (chiefRevoked) {
            sendJson(403, _problem(403, 'aifina.auth.permission_denied', 'revoked', 'trc_chief_rev'));
            return;
          }
          sendJson(200, {
            'orgId': 'org_01',
            'directionId': 'dir_B',
            'warehouseId': 'whs_B',
            'complete': true,
            'permissionsVersion': 'p7',
            'allowedWarehouses': ['whs_B'],
            'nextCursor': null,
            'confirmedPositions': [
              {
                'lotId': 'lot_B1',
                'itemId': 'itm_1',
                'itemName': 'Актив Б',
                'warehouseId': 'whs_B',
                'warehouseLabel': 'Склад Б',
                'directionId': 'dir_B',
                'orgId': 'org_01',
                'qtyMicro': '1000000',
                'cost': {'minor': '5000', 'currency': 'RUB'},
                'discrepancyQtyMicro': '0',
              },
            ],
            'pendingOutflows': [
              {
                'id': 'shr_1',
                'basisId': 'doc_p1',
                'qtyMicro': '500000',
                'provisionalAmount': {'minor': '2500', 'currency': 'RUB'},
                'economicDate': '2026-12-21',
                'status': 'PENDING_UNCONFIRMED',
                'confirmed': false,
              },
            ],
          });
          return;
        }
        if (path == '/api/v1/hr/employees') {
          if (hrRevoked) {
            sendJson(403, _problem(403, 'aifina.auth.permission_denied', 'revoked', 'trc_hr_p8'));
            return;
          }
          sendJson(200, {
            'orgId': 'org_01',
            'canReadEmployee': true,
            'canReadPii': true,
            'complete': true,
            'permissionsVersion': 'p7',
            'filterApplied': '',
            'nextCursor': null,
            'items': [
              {
                'employeeId': 'emp_E',
                'orgId': 'org_01',
                'maskedLabel': 'Сотрудник •••p_E',
                'departmentLabel': 'dir_A',
                'maskedIdentifier': '•••7890',
              },
            ],
          });
          return;
        }
        if (path == '/api/v1/hr/employees/emp_E') {
          if (hrRevoked) {
            sendJson(403, _problem(403, 'aifina.auth.permission_denied', 'revoked', 'trc_hr_p8'));
            return;
          }
          final reveal = q['revealPurpose'] != null;
          sendJson(200, {
            'employeeId': 'emp_E',
            'orgId': 'org_01',
            'canReadEmployee': true,
            'canReadPii': true,
            'permissionsVersion': 'p7',
            'maskedName': 'Сотрудник •••p_E',
            'maskedIdentifier': '•••7890',
            'revealAllowed': reveal,
            'revealedFieldLabel': reveal ? 'Защищённый идентификатор (по цели)' : '',
            'revealedFieldValue': reveal ? 'subject:sub_SECRET_E' : '',
            'historyEntries': reveal ? ['audit:aud_1 purpose:payroll_verification'] : <String>[],
            'searchHints': reveal ? ['subject:sub_SECRET_E'] : <String>[],
            'previewText': reveal ? 'Раскрытие по цели payroll_verification: subject:sub_SECRET_E' : '',
          });
          return;
        }
        sendJson(404, _problem(404, 'aifina.http.not_found', 'not found', 'trc_404'));
      });

      final transport = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
      final api = HttpPersonaTransport(transport);
      final whSource = HttpWarehouseStockDataSource(api);
      final assetsSource = HttpAssetsStockExplainDataSource(api);
      final hrSource = HttpHrPiiCardsDataSource(api);

      // 1. L50a / Z216 over real HTTP.
      final bal = await whSource.loadStockBalances(orgId: 'org_01', directionId: 'dir_A');
      expect(bal.items.single.qtyMicro, '0');
      expect(bal.items.single.cost.minor, '0');
      final m1 = await whSource.loadLotMoves(
        orgId: 'org_01',
        directionId: 'dir_A',
        warehouseId: 'whs_A',
        lotId: 'lot_A1',
        limit: 2,
      );
      expect(m1.openingQtyMicro, '3000000');
      expect(m1.openingCost.minor, '10000');
      expect(m1.totalIssueCost.minor, '10000');
      expect(m1.canReadSourceBasis, isFalse);
      expect(m1.complete, isFalse);
      final m2 = await whSource.loadLotMoves(
        orgId: 'org_01',
        directionId: 'dir_A',
        warehouseId: 'whs_A',
        lotId: 'lot_A1',
        cursor: m1.nextCursor,
        limit: 2,
      );
      expect(m2.complete, isTrue);
      expect(m2.moves.single.amount.minor, '3334');

      whRevoked = true;
      await expectLater(
        () => whSource.loadLotMoves(
          orgId: 'org_01',
          directionId: 'dir_A',
          warehouseId: 'whs_A',
          lotId: 'lot_A1',
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      // 2. L34a / Z200 over real HTTP.
      final exp = await assetsSource.explainBalance(orgId: 'org_01', directionId: 'dir_B');
      expect(exp.confirmedPositions.single.qtyMicro, '1000000');
      expect(exp.pendingOutflows.single.qtyMicro, '500000');
      expect(exp.pendingOutflows.single.status, 'PENDING_UNCONFIRMED');
      chiefRevoked = true;
      await expectLater(
        () => assetsSource.explainBalance(orgId: 'org_01', directionId: 'dir_B'),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      // 3. L49a / Z215 over real HTTP.
      final empList = await hrSource.loadEmployees(orgId: 'org_01');
      expect(empList.items.single.maskedIdentifier, '•••7890');
      final masked = await hrSource.openEmployeeCard(orgId: 'org_01', employeeId: 'emp_E');
      expect(masked.revealAllowed, isFalse);
      expect(masked.revealedFieldValue, isEmpty);
      final revealed = await hrSource.openEmployeeCard(
        orgId: 'org_01',
        employeeId: 'emp_E',
        revealPurpose: 'payroll_verification',
      );
      expect(revealed.revealAllowed, isTrue);
      expect(revealed.revealedFieldValue, contains('sub_SECRET_E'));

      hrRevoked = true;
      await expectLater(
        () => hrSource.openEmployeeCard(
          orgId: 'org_01',
          employeeId: 'emp_E',
          revealPurpose: 'payroll_verification',
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      expect(writesSeen, 0);
      // Confirm shell accepts all 3 live HTTP sources cleanly.
      final _ = AfDualPersonaShell(
        api: api,
        account: const SizedBox.shrink(),
        orgId: 'org_01',
        warehouseStockSource: whSource,
        assetsStockSource: assetsSource,
        hrPiiSource: hrSource,
      );
    },
  );
}
