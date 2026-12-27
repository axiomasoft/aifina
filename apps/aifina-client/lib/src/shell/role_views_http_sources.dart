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
import 'warehouse_stock_view.dart';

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
