import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/role_views_http_sources.dart';
import 'package:aifina_client/src/shell/warehouse_stocktake_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _cabM = 'cab_01J0000000000000000000000M';
const _rptId = 'rpt_01J00000000000000000000001';
const _stkV1 = 'stk_01J00000000000000000000001';

HttpPersonaTransport _makeApi(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) =>
    HttpPersonaTransport(
      HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
    );

void main() {
  test('HttpWarehouseSellersDataSource matches metadata.rs SuccessEnvelope & rejects org mismatch',
      () async {
    final seenPaths = <String>[];
    final api = _makeApi(({required method, required uri, required headers, bodyJson}) async {
      seenPaths.add('${uri.path}?${uri.query}');
      if (uri.path == '/api/v1/metadata/views/sellers.report.list') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'data': <String, Object?>{
              'orgId': _orgA,
              'permissionsVersion': 'p7',
              'canRead': true,
              'canIngestStage': true,
              'canPost': false,
              'allowedCabinets': <Object?>[
                <String, Object?>{'id': _cabM, 'label': 'WB (cab-m)'},
              ],
              'complete': true,
              'nextCursor': null,
              'items': <Object?>[
                <String, Object?>{
                  'aggregateId': _rptId,
                  'orgId': _orgA,
                  'cabinetId': _cabM,
                  'cabinetLabel': 'WB (cab-m)',
                  'externalReportId': 'rep_z219',
                  'postingStatus': 'POSTED',
                  'payoutStatus': 'PARTIAL_PAYOUT_IN_TRANSIT',
                  'periodStart': '2026-12-01',
                  'periodEnd': '2026-12-31',
                },
              ],
            },
            'meta': <String, Object?>{'requestId': 'req_1'},
          },
        );
      }
      return (
        statusCode: 200,
        body: <String, Object?>{
          'data': <String, Object?>{
            'orgId': _orgA,
            'permissionsVersion': 'p7',
            'canRead': true,
            'canIngestStage': true,
            'canPost': false,
            'aggregateId': _rptId,
            'postingStatus': 'POSTED',
            'controlForPay': <String, Object?>{'minor': '65000', 'currency': 'RUB'},
            'calculatedLinesNet': <String, Object?>{'minor': '65000', 'currency': 'RUB'},
            'reconciliationDelta': <String, Object?>{'minor': '0', 'currency': 'RUB'},
            'documentId': 'doc_z219',
            'journalEntryId': 'jrn_z219',
            'period': <String, Object?>{'start': '2026-12-01', 'end': '2026-12-31'},
            'pageAcknowledged': true,
            'nextCursor': null,
            'complete': true,
            'payout': <String, Object?>{
              'expected': <String, Object?>{'minor': '65000', 'currency': 'RUB'},
              'settled': <String, Object?>{'minor': '60000', 'currency': 'RUB'},
              'residual': <String, Object?>{'minor': '5000', 'currency': 'RUB'},
              'status': 'PARTIAL_PAYOUT_IN_TRANSIT',
              'evidence': <Object?>[
                <String, Object?>{'bankStatementRowId': 'bsr_1', 'journalEntryId': 'jrn_1'},
              ],
            },
            'lines': <Object?>[
              <String, Object?>{
                'id': 'lin_1',
                'fingerprint': 'fp1',
                'operation': 'SALE',
                'qtyMicro': '-1000000',
                'netForPay': <String, Object?>{'minor': '100000', 'currency': 'RUB'},
              },
            ],
          },
          'meta': <String, Object?>{'requestId': 'req_2'},
        },
      );
    });

    final src = HttpWarehouseSellersDataSource(api);
    final list = await src.listReports(orgId: _orgA);
    expect(list.items.single.externalReportId, 'rep_z219');
    expect(list.canIngestStage, isTrue);
    expect(list.canPost, isFalse);

    final detail = await src.getReport(
      orgId: _orgA,
      cabinetId: _cabM,
      externalReportId: 'rep_z219',
    );
    expect(detail.controlForPay.minor, '65000');
    expect(detail.payout.settled.minor, '60000');
    expect(detail.payout.residual.minor, '5000');
    expect(detail.payout.evidenceCount, 1);
    expect(seenPaths.first, contains('/api/v1/metadata/views/sellers.report.list'));

    // Cross-org check fails closed with 403 ProblemDetails.
    expect(() => src.listReports(orgId: _orgB), throwsA(isA<ProblemDetails>()));
  });

  test('HttpWarehouseStocktakeDataSource mirrors inventory.rs endpoints, Idempotency-Key, and network drop',
      () async {
    String? sentKey;
    Map<String, Object?>? sentBody;
    var dropNext = false;
    final api = _makeApi(({required method, required uri, required headers, bodyJson}) async {
      if (dropNext) {
        dropNext = false;
        throw const SocketException('simulated drop');
      }
      if (method == 'POST') {
        sentKey = headers['Idempotency-Key'];
        sentBody = jsonDecode(bodyJson!) as Map<String, Object?>;
        return (statusCode: 200, body: <String, Object?>{'aggregateId': _stkV1});
      }
      final record = <String, Object?>{
        'stocktakeId': _stkV1,
        'orgId': _orgA,
        'status': 'OPEN',
        'revision': 1,
        'warehouseId': 'whs_1',
        'itemId': 'itm_1',
        'itemVariantId': 'sku_1',
        'custody': 'OWN',
        'commission': <String, Object?>{
          'members': <String>['mem_1', 'mem_2'],
          'accountId': 'acc_41',
          'method': 'FIFO',
        },
        'quorum': 2,
        'attestedMembers': <String>['mem_1'],
        'quorumMet': false,
        'bookQtyMicro': '3000000',
        'rawQtyMicro': '2000000',
        'adjustedQtyMicro': '2000000',
        'varianceQtyMicro': '-1000000',
      };
      if (uri.path == '/api/v1/inventory/stocktakes') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _orgA,
            'permissionsVersion': 'p7',
            'items': <Object?>[record],
            'complete': true,
          },
        );
      }
      return (statusCode: 200, body: record);
    });

    final src = HttpWarehouseStocktakeDataSource(api);
    final list = await src.listStocktakes(orgId: _orgA);
    expect(list.single.accountId, 'acc_41');
    expect(list.single.method, 'FIFO');
    expect(list.single.shortageQtyMicro, '1000000');

    await src.recordCount(
      orgId: _orgA,
      stocktakeId: _stkV1,
      rawQtyMicro: '2000000',
      idempotencyKey: 'idem-z218-v1',
    );
    expect(sentKey, 'idem-z218-v1');
    expect(sentBody?['rawQtyMicro'], '2000000');
    expect(sentBody?['stocktakeId'], _stkV1);

    dropNext = true;
    try {
      await src.recordCount(
        orgId: _orgA,
        stocktakeId: _stkV1,
        rawQtyMicro: '2000000',
        idempotencyKey: 'idem-z218-v1',
      );
      fail('expected StocktakeFailure');
    } on StocktakeFailure catch (err) {
      expect(err.unknownOutcome, isTrue);
    }

    // Cross-org detail rejected.
    expect(() => src.getStocktake(orgId: _orgB, stocktakeId: _stkV1), throwsA(isA<StocktakeFailure>()));
  });
}
