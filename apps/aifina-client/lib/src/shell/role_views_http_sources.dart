/// Live HTTP data sources for:
/// - `L50a` (`Z216`): `warehouse_marketplace` / `stock` (`GET /api/v1/inventory/balances` and
///   `GET /api/v1/inventory/lots/{lotId}/moves`)
/// - `L34a` (`Z200`): `chief_accountant` / `assets_stock` (`GET /api/v1/assets/explain-balance`)
/// - `L49a` (`Z215`): `hr_payroll` / `pii_cards` (`GET /api/v1/hr/employees` and
///   `GET /api/v1/hr/employees/{employeeId}`)
///
/// Field names strictly mirror `crates/aifina-api/src/routes/{inventory,assets,hr_pii}.rs`
/// and `crates/aifina-store-sqlite/src/adapters/stock_views.rs`.
/// Zero `double`/`num` for money or quantities (canonical decimal strings only).
library;

import '../transport/aifina_transport.dart';
import 'hr_pii_cards_view.dart';
import 'warehouse_sellers_view.dart';
import 'warehouse_stock_view.dart';
import 'warehouse_stocktake_view.dart';

ProblemDetails _orgMismatchError(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.auth.permission_denied',
  status: 403,
  title: 'Forbidden',
  detail: detail,
  retryable: false,
);

ProblemDetails _invalidPayloadError(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_response',
  code: 'aifina.client.invalid_response',
  status: 502,
  title: 'Invalid server response',
  detail: detail,
  retryable: false,
);

WarehouseMoney _parseMoney(Object? raw, String field) {
  if (raw is! Map<Object?, Object?>) {
    throw _invalidPayloadError('Missing money object for $field.');
  }
  final minor = raw['minor'];
  final currency = raw['currency'];
  if (minor is! String || currency is! String) {
    throw _invalidPayloadError('Money field $field must use decimal string minor and currency.');
  }
  final money = WarehouseMoney(minor: minor, currency: currency);
  if (!money.isValid) {
    throw _invalidPayloadError('Invalid canonical money value for $field.');
  }
  return money;
}

String _reqStr(Map<Object?, Object?> map, String key) {
  final value = map[key];
  if (value is! String) {
    throw _invalidPayloadError('Missing string field $key.');
  }
  return value;
}

String _optStr(Map<Object?, Object?> map, String key) {
  final value = map[key];
  return value is String ? value : '';
}

String? _optCursor(Map<Object?, Object?> map, String key) {
  final value = map[key];
  return value is String && value.isNotEmpty ? value : null;
}

List<String> _strList(Object? raw) => raw is List<Object?>
    ? raw.whereType<String>().toList(growable: false)
    : const <String>[];

WarehouseStockItem _parseStockItem(Map<Object?, Object?> map, String fallbackOrgId) {
  return WarehouseStockItem(
    lotId: _reqStr(map, 'lotId'),
    itemId: _reqStr(map, 'itemId'),
    itemName: _optStr(map, 'itemName'),
    warehouseId: _reqStr(map, 'warehouseId'),
    warehouseLabel: _optStr(map, 'warehouseLabel'),
    directionId: _optStr(map, 'directionId'),
    orgId: _optStr(map, 'orgId').isNotEmpty ? _optStr(map, 'orgId') : fallbackOrgId,
    qtyMicro: _reqStr(map, 'qtyMicro'),
    cost: _parseMoney(map['cost'], 'cost'),
    discrepancyQtyMicro: _optStr(map, 'discrepancyQtyMicro').isNotEmpty
        ? _optStr(map, 'discrepancyQtyMicro')
        : '0',
  );
}

/// Strictly read-only HTTP implementation of [WarehouseStockDataSource].
final class HttpWarehouseStockDataSource implements WarehouseStockDataSource {
  const HttpWarehouseStockDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<WarehouseStockResponse> loadStockBalances({
    required String orgId,
    required String directionId,
    String warehouseId = '',
    String? cursor,
    int limit = 50,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'limit=$clamped',
      if (directionId.isNotEmpty) 'directionId=${Uri.encodeQueryComponent(directionId)}',
      if (warehouseId.isNotEmpty) 'warehouseId=${Uri.encodeQueryComponent(warehouseId)}',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('inventory/balances?$query');
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Stock balance response belongs to a different organization.');
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw _invalidPayloadError('Stock balances response is missing items array.');
    }
    return WarehouseStockResponse(
      orgId: respOrg,
      directionId: _optStr(body, 'directionId'),
      warehouseId: _optStr(body, 'warehouseId'),
      canReadStock: body['canReadStock'] == true,
      complete: body['complete'] == true,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      allowedWarehouses: _strList(body['allowedWarehouses']),
      nextCursor: _optCursor(body, 'nextCursor'),
      items: <WarehouseStockItem>[
        for (final raw in rawItems)
          if (raw is Map<Object?, Object?>) _parseStockItem(raw, respOrg),
      ],
    );
  }

  @override
  Future<WarehouseLotMovesResponse> loadLotMoves({
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String lotId,
    String? cursor,
    int limit = 50,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'limit=$clamped',
      if (directionId.isNotEmpty) 'directionId=${Uri.encodeQueryComponent(directionId)}',
      if (warehouseId.isNotEmpty) 'warehouseId=${Uri.encodeQueryComponent(warehouseId)}',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('inventory/lots/${Uri.encodeComponent(lotId)}/moves?$query');
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Lot moves response belongs to a different organization.');
    }
    final rawMoves = body['moves'];
    if (rawMoves is! List<Object?>) {
      throw _invalidPayloadError('Lot moves response is missing moves array.');
    }
    final moves = <WarehouseLotMove>[
      for (final raw in rawMoves)
        if (raw is Map<Object?, Object?>)
          WarehouseLotMove(
            moveId: _reqStr(raw, 'moveId'),
            lotId: _reqStr(raw, 'lotId'),
            warehouseId: _reqStr(raw, 'warehouseId'),
            directionId: _optStr(raw, 'directionId'),
            orgId: _optStr(raw, 'orgId').isNotEmpty ? _optStr(raw, 'orgId') : respOrg,
            qtyDeltaMicro: _reqStr(raw, 'qtyDeltaMicro'),
            amount: _parseMoney(raw['amount'], 'amount'),
            confirmed: raw['confirmed'] == true,
            label: _optStr(raw, 'label'),
            sourceDocRef: _optStr(raw, 'sourceDocRef'),
          ),
    ];
    return WarehouseLotMovesResponse(
      orgId: respOrg,
      directionId: _optStr(body, 'directionId'),
      warehouseId: _optStr(body, 'warehouseId'),
      lotId: _reqStr(body, 'lotId'),
      canReadStock: body['canReadStock'] == true,
      canReadSourceBasis: body['canReadSourceBasis'] == true,
      complete: body['complete'] == true,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      openingQtyMicro: _reqStr(body, 'openingQtyMicro'),
      openingCost: _parseMoney(body['openingCost'], 'openingCost'),
      closingQtyMicro: _reqStr(body, 'closingQtyMicro'),
      closingCost: _parseMoney(body['closingCost'], 'closingCost'),
      totalIssueCost: _parseMoney(body['totalIssueCost'], 'totalIssueCost'),
      nextCursor: _optCursor(body, 'nextCursor'),
      moves: moves,
    );
  }
}

/// Strictly read-only HTTP implementation of [HrPiiCardsDataSource].
final class HttpHrPiiCardsDataSource implements HrPiiCardsDataSource {
  const HttpHrPiiCardsDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<HrEmployeesResponse> loadEmployees({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 50,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'limit=$clamped',
      if (filter.isNotEmpty) 'filter=${Uri.encodeQueryComponent(filter)}',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('hr/employees?$query');
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Employee list belongs to a different organization.');
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw _invalidPayloadError('Employee list response is missing items array.');
    }
    return HrEmployeesResponse(
      orgId: respOrg,
      canReadEmployee: body['canReadEmployee'] == true,
      canReadPii: body['canReadPii'] == true,
      complete: body['complete'] == true,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      filterApplied: _optStr(body, 'filterApplied'),
      nextCursor: _optCursor(body, 'nextCursor'),
      items: <HrEmployeeSummary>[
        for (final raw in rawItems)
          if (raw is Map<Object?, Object?>)
            HrEmployeeSummary(
              employeeId: _reqStr(raw, 'employeeId'),
              orgId: _optStr(raw, 'orgId').isNotEmpty ? _optStr(raw, 'orgId') : respOrg,
              maskedLabel: _optStr(raw, 'maskedLabel'),
              departmentLabel: _optStr(raw, 'departmentLabel'),
              maskedIdentifier: _optStr(raw, 'maskedIdentifier'),
            ),
      ],
    );
  }

  @override
  Future<HrEmployeeCardResponse> openEmployeeCard({
    required String orgId,
    required String employeeId,
    String? revealPurpose,
  }) async {
    final purpose = revealPurpose?.trim() ?? '';
    final suffix = purpose.isNotEmpty
        ? '?revealPurpose=${Uri.encodeQueryComponent(purpose)}'
        : '';
    final body = await _api.request('hr/employees/${Uri.encodeComponent(employeeId)}$suffix');
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Employee card belongs to a different organization.');
    }
    return HrEmployeeCardResponse(
      employeeId: _reqStr(body, 'employeeId'),
      orgId: respOrg,
      canReadEmployee: body['canReadEmployee'] == true,
      canReadPii: body['canReadPii'] == true,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      maskedName: _optStr(body, 'maskedName'),
      maskedIdentifier: _optStr(body, 'maskedIdentifier'),
      revealAllowed: body['revealAllowed'] == true,
      revealedFieldLabel: _optStr(body, 'revealedFieldLabel'),
      revealedFieldValue: _optStr(body, 'revealedFieldValue'),
      historyEntries: _strList(body['historyEntries']),
      searchHints: _strList(body['searchHints']),
      previewText: _optStr(body, 'previewText'),
    );
  }
}

/// Unconfirmed pending outflow item returned separately from confirmed positions (`L34a` / `Z200`).
final class AssetsStockPendingOutflow {
  const AssetsStockPendingOutflow({
    required this.id,
    required this.basisId,
    required this.qtyMicro,
    required this.provisionalAmount,
    required this.economicDate,
    required this.status,
  });

  final String id;
  final String basisId;
  final String qtyMicro;
  final WarehouseMoney provisionalAmount;
  final String economicDate;
  final String status;
}

final class AssetsStockExplainResponse {
  const AssetsStockExplainResponse({
    required this.orgId,
    required this.directionId,
    required this.warehouseId,
    required this.complete,
    required this.confirmedPositions,
    required this.pendingOutflows,
    this.allowedWarehouses = const <String>[],
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String directionId;
  final String warehouseId;
  final bool complete;
  final String permissionsVersion;
  final List<String> allowedWarehouses;
  final String? nextCursor;
  final List<WarehouseStockItem> confirmedPositions;
  final List<AssetsStockPendingOutflow> pendingOutflows;
}

/// Strictly read-only data source for `chief_accountant` / `assets_stock` (`explain_balance`).
abstract interface class AssetsStockExplainDataSource {
  Future<AssetsStockExplainResponse> explainBalance({
    required String orgId,
    String warehouseId = '',
    String directionId = '',
    String assetId = '',
    String? cursor,
    int limit = 50,
  });
}

/// Live HTTP implementation backed by `GET /api/v1/assets/explain-balance`.
final class HttpAssetsStockExplainDataSource implements AssetsStockExplainDataSource {
  const HttpAssetsStockExplainDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<AssetsStockExplainResponse> explainBalance({
    required String orgId,
    String warehouseId = '',
    String directionId = '',
    String assetId = '',
    String? cursor,
    int limit = 50,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'limit=$clamped',
      if (warehouseId.isNotEmpty) 'warehouseId=${Uri.encodeQueryComponent(warehouseId)}',
      if (directionId.isNotEmpty) 'directionId=${Uri.encodeQueryComponent(directionId)}',
      if (assetId.isNotEmpty) 'assetId=${Uri.encodeQueryComponent(assetId)}',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('assets/explain-balance?$query');
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Assets stock response belongs to a different organization.');
    }
    final rawConfirmed = body['confirmedPositions'] ?? body['items'];
    if (rawConfirmed is! List<Object?>) {
      throw _invalidPayloadError('Assets explain response is missing confirmedPositions.');
    }
    final rawPending = body['pendingOutflows'];
    final pending = rawPending is List<Object?>
        ? <AssetsStockPendingOutflow>[
            for (final raw in rawPending)
              if (raw is Map<Object?, Object?>)
                AssetsStockPendingOutflow(
                  id: _reqStr(raw, 'id'),
                  basisId: _optStr(raw, 'basisId'),
                  qtyMicro: _reqStr(raw, 'qtyMicro'),
                  provisionalAmount: _parseMoney(raw['provisionalAmount'], 'provisionalAmount'),
                  economicDate: _optStr(raw, 'economicDate'),
                  status: _optStr(raw, 'status'),
                ),
          ]
        : const <AssetsStockPendingOutflow>[];
    return AssetsStockExplainResponse(
      orgId: respOrg,
      directionId: _optStr(body, 'directionId'),
      warehouseId: _optStr(body, 'warehouseId'),
      complete: body['complete'] == true,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      allowedWarehouses: _strList(body['allowedWarehouses']),
      nextCursor: _optCursor(body, 'nextCursor'),
      confirmedPositions: <WarehouseStockItem>[
        for (final raw in rawConfirmed)
          if (raw is Map<Object?, Object?>) _parseStockItem(raw, respOrg),
      ],
      pendingOutflows: pending,
    );
  }
}

/// Strictly read-only HTTP implementation of [WarehouseSellersDataSource] (`L53a` / `Z219`).
/// Mirrors `crates/aifina-api/src/adapters/metadata.rs` and
/// `crates/aifina-store-sqlite/src/adapters/seller_reports/{list,rs}`.
final class HttpWarehouseSellersDataSource implements WarehouseSellersDataSource {
  const HttpWarehouseSellersDataSource(this._api);

  final HttpPersonaTransport _api;

  static String _encodeFilters(Map<String, Object?> filters) {
    final parts = <String>[];
    filters.forEach((k, v) {
      if (v == null) return;
      final val = v is String ? '"${v.replaceAll('"', '\\"')}"' : '$v';
      parts.add('"$k":$val');
    });
    return Uri.encodeQueryComponent('{${parts.join(',')}}');
  }

  static Map<Object?, Object?> _unwrapData(Map<Object?, Object?> envelope) {
    final inner = envelope['data'];
    if (inner is Map<Object?, Object?>) return inner;
    throw _invalidPayloadError('Seller report response is missing data envelope.');
  }

  @override
  Future<SellerReportListResponse> listReports({
    required String orgId,
    String cabinetId = '',
    String? cursor,
    int limit = 50,
  }) async {
    final filters = _encodeFilters(<String, Object?>{
      'limit': limit.clamp(1, 100),
      if (cabinetId.isNotEmpty) 'cabinetId': cabinetId,
      if (cursor != null && cursor.isNotEmpty) 'cursor': cursor,
    });
    final envelope = await _api.request('metadata/views/sellers.report.list?filters=$filters');
    final body = _unwrapData(envelope);
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Seller report list belongs to a different organization.');
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw _invalidPayloadError('Seller report list is missing items array.');
    }
    final rawCabinets = body['allowedCabinets'];
    return SellerReportListResponse(
      orgId: respOrg,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      canRead: body['canRead'] == true,
      canIngestStage: body['canIngestStage'] == true,
      canPost: body['canPost'] == true,
      complete: body['complete'] == true,
      nextCursor: _optCursor(body, 'nextCursor'),
      allowedCabinets: <SellerCabinetRef>[
        if (rawCabinets is List<Object?>)
          for (final c in rawCabinets)
            if (c is Map<Object?, Object?>)
              SellerCabinetRef(id: _reqStr(c, 'id'), label: _optStr(c, 'label')),
      ],
      items: <SellerReportListItem>[
        for (final raw in rawItems)
          if (raw is Map<Object?, Object?>)
            SellerReportListItem(
              aggregateId: _reqStr(raw, 'aggregateId'),
              orgId: _optStr(raw, 'orgId').isNotEmpty ? _optStr(raw, 'orgId') : respOrg,
              cabinetId: _reqStr(raw, 'cabinetId'),
              cabinetLabel: _optStr(raw, 'cabinetLabel'),
              externalReportId: _reqStr(raw, 'externalReportId'),
              postingStatus: _optStr(raw, 'postingStatus'),
              payoutStatus: _optStr(raw, 'payoutStatus'),
              periodStart: _optStr(raw, 'periodStart'),
              periodEnd: _optStr(raw, 'periodEnd'),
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
    final filters = _encodeFilters(<String, Object?>{
      'cabinetId': cabinetId,
      'externalReportId': externalReportId,
    });
    final envelope = await _api.request('metadata/views/sellers.report.get?filters=$filters');
    final body = _unwrapData(envelope);
    final respOrg = _optStr(body, 'orgId');
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Seller report detail belongs to a different organization.');
    }
    final period = body['period'] is Map<Object?, Object?>
        ? body['period']! as Map<Object?, Object?>
        : const <Object?, Object?>{};
    final payoutRaw = body['payout'];
    if (payoutRaw is! Map<Object?, Object?>) {
      throw _invalidPayloadError('Seller report detail is missing payout object.');
    }
    final evidence = payoutRaw['evidence'];
    final rawLines = body['lines'];
    if (rawLines is! List<Object?>) {
      throw _invalidPayloadError('Seller report detail is missing lines array.');
    }
    return SellerReportDetailResponse(
      orgId: respOrg,
      permissionsVersion: _optStr(body, 'permissionsVersion'),
      aggregateId: _reqStr(body, 'aggregateId'),
      cabinetId: cabinetId,
      externalReportId: externalReportId,
      postingStatus: _optStr(body, 'postingStatus'),
      controlForPay: _parseMoney(body['controlForPay'], 'controlForPay'),
      calculatedLinesNet: _parseMoney(body['calculatedLinesNet'], 'calculatedLinesNet'),
      reconciliationDelta: _parseMoney(body['reconciliationDelta'], 'reconciliationDelta'),
      documentId: _optStr(body, 'documentId'),
      journalEntryId: _optStr(body, 'journalEntryId'),
      periodStart: _optStr(period, 'start'),
      periodEnd: _optStr(period, 'end'),
      pageAcknowledged: body['pageAcknowledged'] == true,
      nextCursor: _optCursor(body, 'nextCursor'),
      complete: body['complete'] == true,
      canRead: body['canRead'] == true,
      canIngestStage: body['canIngestStage'] == true,
      canPost: body['canPost'] == true,
      payout: SellerPayoutSummary(
        expected: _parseMoney(payoutRaw['expected'], 'payout.expected'),
        settled: _parseMoney(payoutRaw['settled'], 'payout.settled'),
        residual: _parseMoney(payoutRaw['residual'], 'payout.residual'),
        status: _optStr(payoutRaw, 'status'),
        evidenceCount: evidence is List<Object?> ? evidence.length : 0,
      ),
      lines: <SellerReportLine>[
        for (final raw in rawLines)
          if (raw is Map<Object?, Object?>)
            SellerReportLine(
              id: _reqStr(raw, 'id'),
              fingerprint: _optStr(raw, 'fingerprint'),
              operation: _optStr(raw, 'operation'),
              qtyMicro: _optStr(raw, 'qtyMicro'),
              netForPay: _parseMoney(raw['netForPay'], 'line.netForPay'),
              originLineId: _optStr(raw, 'originLineId'),
              buyerSegment: _optStr(raw, 'buyerSegment'),
              paymentStatus: _optStr(raw, 'paymentStatus'),
              bankOrderDate: _optStr(raw, 'bankOrderDate'),
            ),
      ],
    );
  }
}

/// Live HTTP implementation of [WarehouseStocktakeDataSource] and
/// [WarehouseStocktakeCountWriter] (`L52a` / `Z218` + `L58` / `Z224`).
/// Mirrors `crates/aifina-api/src/routes/inventory.rs` and
/// `crates/aifina-store-sqlite/src/adapters/stock_reconciliation_audit.rs`.
final class HttpWarehouseStocktakeDataSource
    implements WarehouseStocktakeDataSource, WarehouseStocktakeCountWriter {
  const HttpWarehouseStocktakeDataSource(this._api);

  final HttpPersonaTransport _api;

  static WarehouseStocktakeRecord _parseRecord(
    Map<Object?, Object?> raw, {
    String permissionsVersion = '',
  }) {
    final comm = raw['commission'] is Map<Object?, Object?>
        ? raw['commission']! as Map<Object?, Object?>
        : const <Object?, Object?>{};
    final revRaw = raw['revision'];
    final quorumRaw = raw['quorum'];
    return WarehouseStocktakeRecord(
      stocktakeId: _reqStr(raw, 'stocktakeId'),
      orgId: _reqStr(raw, 'orgId'),
      status: _reqStr(raw, 'status'),
      revision: revRaw is int ? revRaw : 1,
      warehouseId: _optStr(raw, 'warehouseId'),
      itemId: _optStr(raw, 'itemId'),
      itemVariantId: _optStr(raw, 'itemVariantId'),
      custody: _optStr(raw, 'custody'),
      accountId: _optStr(comm, 'accountId'),
      method: _optStr(comm, 'method'),
      members: _strList(comm['members']),
      quorum: quorumRaw is int ? quorumRaw : 0,
      attestedMembers: _strList(raw['attestedMembers']),
      quorumMet: raw['quorumMet'] == true,
      bookQtyMicro: _reqStr(raw, 'bookQtyMicro'),
      rawQtyMicro: raw['rawQtyMicro'] is String ? raw['rawQtyMicro']! as String : null,
      adjustedQtyMicro:
          raw['adjustedQtyMicro'] is String ? raw['adjustedQtyMicro']! as String : null,
      varianceQtyMicro:
          raw['varianceQtyMicro'] is String ? raw['varianceQtyMicro']! as String : null,
      recorder: raw['recorder'] is String ? raw['recorder']! as String : null,
      approverUserId:
          raw['approverUserId'] is String ? raw['approverUserId']! as String : null,
      postingEntryId:
          raw['postingEntryId'] is String ? raw['postingEntryId']! as String : null,
      previousStocktakeId: raw['previousStocktakeId'] is String
          ? raw['previousStocktakeId']! as String
          : null,
      supersededByStocktakeId: raw['supersededByStocktakeId'] is String
          ? raw['supersededByStocktakeId']! as String
          : null,
      returnReason: raw['returnReason'] is String ? raw['returnReason']! as String : null,
      previousReturnReason: raw['previousReturnReason'] is String
          ? raw['previousReturnReason']! as String
          : null,
      permissionsVersion: permissionsVersion,
    );
  }

  static StocktakeFailure _mapError(Object err) {
    if (err is ProblemDetails) {
      return StocktakeFailure(
        statusCode: err.status,
        code: err.code,
        message: err.detail,
        traceId: err.traceId,
        unknownOutcome: err.status == 0 || err.status == 504,
      );
    }
    return const StocktakeFailure(
      statusCode: 0,
      code: 'network_drop',
      message: 'Связь прервана после отправки команды.',
      unknownOutcome: true,
    );
  }

  @override
  Future<List<WarehouseStocktakeRecord>> listStocktakes({
    required String orgId,
    String statusFilter = '',
  }) async {
    try {
      final query = statusFilter.isEmpty
          ? ''
          : '?status=${Uri.encodeQueryComponent(statusFilter)}';
      final body = await _api.request('inventory/stocktakes$query');
      final respOrg = _optStr(body, 'orgId');
      if (orgId.isNotEmpty && respOrg != orgId) {
        throw const StocktakeFailure(
          statusCode: 403,
          code: 'aifina.auth.permission_denied',
          message: 'Stocktake list belongs to a different organization.',
        );
      }
      final pv = _optStr(body, 'permissionsVersion');
      final rawItems = body['items'];
      if (rawItems is! List<Object?>) {
        throw const StocktakeFailure(
          statusCode: 502,
          code: 'aifina.client.invalid_response',
          message: 'Stocktakes response is missing items array.',
        );
      }
      return <WarehouseStocktakeRecord>[
        for (final raw in rawItems)
          if (raw is Map<Object?, Object?>) _parseRecord(raw, permissionsVersion: pv),
      ];
    } on StocktakeFailure {
      rethrow;
    } catch (err) {
      throw _mapError(err);
    }
  }

  @override
  Future<WarehouseStocktakeRecord> getStocktake({
    required String orgId,
    required String stocktakeId,
  }) async {
    try {
      final body = await _api.request(
        'inventory/stocktakes/${Uri.encodeComponent(stocktakeId)}',
      );
      final rec = _parseRecord(body, permissionsVersion: _optStr(body, 'permissionsVersion'));
      if (orgId.isNotEmpty && rec.orgId != orgId) {
        throw const StocktakeFailure(
          statusCode: 403,
          code: 'aifina.auth.permission_denied',
          message: 'Stocktake detail belongs to a different organization.',
        );
      }
      return rec;
    } on StocktakeFailure {
      rethrow;
    } catch (err) {
      throw _mapError(err);
    }
  }

  @override
  Future<String> recordCount({
    required String orgId,
    required String stocktakeId,
    required String rawQtyMicro,
    required String idempotencyKey,
  }) async {
    try {
      await _api.request(
        'inventory/stocktakes/${Uri.encodeComponent(stocktakeId)}/record',
        body: <String, Object?>{
          'stocktakeId': stocktakeId,
          'rawQtyMicro': rawQtyMicro,
        },
        key: idempotencyKey,
      );
      return stocktakeId;
    } catch (err) {
      throw _mapError(err);
    }
  }

  @override
  Future<String> approveStocktake({
    required String orgId,
    required String stocktakeId,
    required String idempotencyKey,
  }) async {
    try {
      await _api.request(
        'inventory/stocktakes/${Uri.encodeComponent(stocktakeId)}/approve',
        body: <String, Object?>{'stocktakeId': stocktakeId},
        key: idempotencyKey,
      );
      return stocktakeId;
    } catch (err) {
      throw _mapError(err);
    }
  }
}
