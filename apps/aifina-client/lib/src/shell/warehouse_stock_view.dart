/// Read-only warehouse stock balance and lot-movements review view for `warehouse_marketplace`.
///
/// Covers `L50a` (`Z216`, `aifina.warehouse_marketplace.stock` + `show_moves`).
/// - Requires confirmed [WarehouseStockDataSource]; otherwise stays fail-closed.
/// - Viewing requires `inventory.stock.read` within the active org and direction scope.
/// - Zero writes, zero `double`/`num` for money or quantities (canonical decimal strings only),
///   zero `standalone_owner` or `lastDraft` substitution, and strict epoch-fenced dropping of
///   late responses from a previous org or direction.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kWarehouseStockScreenId = 'aifina.warehouse_marketplace.stock';
const String kWarehouseShowMovesActionId = 'show_moves';
const String kWarehouseStockUnconfiguredMsg =
    'Источник остатков склада не подключён. Действие «Показать движения» закрыто до подтверждения источника.';
const String kWarehouseStockForbiddenMsg =
    'Доступ к остаткам и движениям закрыт (требуется inventory.stock.read в выбранном складе и направлении).';
const String kWarehouseBasisDeniedMsg =
    'Доступ к основанию запрещён. Показан только разрешённый уровень остатка без полей закрытого документа.';
const String kWarehouseStockReadOnlyNote =
    'Режим «Склад и площадки»: только чтение остатков и движений выбранного направления. Проведение и списание исключены.';
const String kWarehouseEmptyCheckLabel = 'Проверить выбранный склад';
const String kWarehouseEmptyNoAccessMsg =
    'Нет доступных строк остатка. Шаг «Проверить выбранный склад» закрыт без права inventory.stock.read.';

final _kIntStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,24})$');

enum WarehouseStockStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class WarehouseMoney {
  const WarehouseMoney({required this.minor, required this.currency});

  /// Canonical decimal string in minor units (ISO 4217), never double/num.
  final String minor;
  final String currency;

  bool get isValid => _kIntStrRe.hasMatch(minor) && currency.length == 3;

  BigInt? get asBigInt => isValid ? BigInt.tryParse(minor) : null;

  String get display => '$minor коп. $currency';
}

final class WarehouseStockItem {
  const WarehouseStockItem({
    required this.lotId,
    required this.itemId,
    required this.itemName,
    required this.warehouseId,
    required this.warehouseLabel,
    required this.directionId,
    required this.orgId,
    required this.qtyMicro,
    required this.cost,
    this.discrepancyQtyMicro = '0',
  });

  final String lotId;
  final String itemId;
  final String itemName;
  final String warehouseId;
  final String warehouseLabel;
  final String directionId;
  final String orgId;

  /// Canonical decimal string in micro-units (10^6), never double/num.
  final String qtyMicro;
  final WarehouseMoney cost;
  final String discrepancyQtyMicro;

  String get identityKey => '$orgId:$directionId:$warehouseId:$lotId';
}

final class WarehouseLotMove {
  const WarehouseLotMove({
    required this.moveId,
    required this.lotId,
    required this.warehouseId,
    required this.directionId,
    required this.orgId,
    required this.qtyDeltaMicro,
    required this.amount,
    required this.confirmed,
    required this.label,
    this.sourceDocRef = '',
  });

  final String moveId;
  final String lotId;
  final String warehouseId;
  final String directionId;
  final String orgId;

  /// Canonical signed decimal string in micro-units (10^6), never double/num.
  final String qtyDeltaMicro;
  final WarehouseMoney amount;
  final bool confirmed;
  final String label;
  final String sourceDocRef;
}

final class WarehouseStockResponse {
  const WarehouseStockResponse({
    required this.orgId,
    required this.directionId,
    required this.warehouseId,
    required this.canReadStock,
    required this.complete,
    required this.items,
    this.allowedWarehouses = const <String>[],
    this.permissionsVersion = '',
    this.snapshotLabel = '',
    this.nextCursor,
  });

  final String orgId;
  final String directionId;
  final String warehouseId;
  final bool canReadStock;
  final bool complete;
  final List<String> allowedWarehouses;
  final String permissionsVersion;
  final String snapshotLabel;
  final String? nextCursor;
  final List<WarehouseStockItem> items;
}

final class WarehouseLotMovesResponse {
  const WarehouseLotMovesResponse({
    required this.orgId,
    required this.directionId,
    required this.warehouseId,
    required this.lotId,
    required this.canReadStock,
    required this.complete,
    required this.openingQtyMicro,
    required this.openingCost,
    required this.closingQtyMicro,
    required this.closingCost,
    required this.totalIssueCost,
    required this.moves,
    this.canReadSourceBasis = true,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String directionId;
  final String warehouseId;
  final String lotId;
  final bool canReadStock;
  final bool canReadSourceBasis;
  final bool complete;
  final String permissionsVersion;
  final String? nextCursor;
  final String openingQtyMicro;
  final WarehouseMoney openingCost;
  final String closingQtyMicro;
  final WarehouseMoney closingCost;
  final WarehouseMoney totalIssueCost;
  final List<WarehouseLotMove> moves;
}

/// Strictly read-only data source for `warehouse_marketplace` stock balances and lot moves.
abstract interface class WarehouseStockDataSource {
  Future<WarehouseStockResponse> loadStockBalances({
    required String orgId,
    required String directionId,
    String warehouseId = '',
    String? cursor,
    int limit = 50,
  });

  Future<WarehouseLotMovesResponse> loadLotMoves({
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String lotId,
    String? cursor,
    int limit = 50,
  });
}

/// Host-side controller stored outside destroyed panel widgets so resizes
/// (1366 / 1367 px) preserve the authorized view while org/direction change,
/// `p8` revocation, and collapse wipe protected rows and cursors immediately.
final class WarehouseStockController {
  int _contextEpoch = 0;
  int _stockReqSeq = 0;
  int _movesReqSeq = 0;
  String _activeOrgId = '';
  String _activeDirectionId = '';
  String _activeWarehouseId = '';
  String _activePermissionsVersion = '';
  String _selectedLotId = '';
  WarehouseStockStatus _status = WarehouseStockStatus.idle;
  WarehouseStockStatus _movesStatus = WarehouseStockStatus.idle;
  bool _canReadStock = false;
  bool _basisDenied = false;
  bool _complete = false;
  bool _movesComplete = false;
  String _snapshotLabel = '';
  String? _nextCursor;
  String? _movesNextCursor;
  List<String> _allowedWarehouses = const <String>[];
  List<WarehouseStockItem> _items = const <WarehouseStockItem>[];
  List<WarehouseLotMove> _moves = const <WarehouseLotMove>[];
  String _openingQtyMicro = '';
  WarehouseMoney? _openingCost;
  String _closingQtyMicro = '';
  WarehouseMoney? _closingCost;
  WarehouseMoney? _totalIssueCost;
  String _errorMessage = '';
  String _movesErrorMessage = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  String get activeOrgId => _activeOrgId;
  String get activeDirectionId => _activeDirectionId;
  String get activeWarehouseId => _activeWarehouseId;
  String get selectedLotId => _selectedLotId;
  WarehouseStockStatus get status => _status;
  WarehouseStockStatus get movesStatus => _movesStatus;
  bool get canReadStock => _canReadStock;
  bool get canCheckWarehouse =>
      _canReadStock && _status != WarehouseStockStatus.forbidden;
  bool get basisDenied => _basisDenied;
  bool get complete => _complete;
  bool get movesComplete => _movesComplete;
  String get snapshotLabel => _snapshotLabel;
  String? get nextCursor => _nextCursor;
  String? get movesNextCursor => _movesNextCursor;
  List<String> get allowedWarehouses => List<String>.unmodifiable(_allowedWarehouses);
  List<WarehouseStockItem> get items => List<WarehouseStockItem>.unmodifiable(_items);
  List<WarehouseLotMove> get moves => List<WarehouseLotMove>.unmodifiable(_moves);
  String get openingQtyMicro => _openingQtyMicro;
  WarehouseMoney? get openingCost => _openingCost;
  String get closingQtyMicro => _closingQtyMicro;
  WarehouseMoney? get closingCost => _closingCost;
  WarehouseMoney? get totalIssueCost => _totalIssueCost;
  String get errorMessage => _errorMessage;
  String get movesErrorMessage => _movesErrorMessage;
  String get supportRef => _supportRef;

  bool get hasMovesOpen => _selectedLotId.isNotEmpty;

  String get confirmedMovesQtySumMicro {
    var sum = BigInt.zero;
    for (final m in _moves) {
      if (!m.confirmed) continue;
      final parsed = BigInt.tryParse(m.qtyDeltaMicro);
      if (parsed != null) sum += parsed;
    }
    return sum.toString();
  }

  String get confirmedMovesAmountSumMinor {
    var sum = BigInt.zero;
    for (final m in _moves) {
      if (!m.confirmed) continue;
      final parsed = m.amount.asBigInt;
      if (parsed != null) sum += parsed;
    }
    return sum.toString();
  }

  void _wipeMoves() {
    _selectedLotId = '';
    _movesStatus = WarehouseStockStatus.idle;
    _basisDenied = false;
    _movesComplete = false;
    _movesNextCursor = null;
    _moves = const <WarehouseLotMove>[];
    _openingQtyMicro = '';
    _openingCost = null;
    _closingQtyMicro = '';
    _closingCost = null;
    _totalIssueCost = null;
    _movesErrorMessage = '';
  }

  void _wipeAll() {
    _status = WarehouseStockStatus.idle;
    _canReadStock = false;
    _complete = false;
    _snapshotLabel = '';
    _nextCursor = null;
    _allowedWarehouses = const <String>[];
    _items = const <WarehouseStockItem>[];
    _errorMessage = '';
    _supportRef = '';
    _wipeMoves();
  }

  void clearOnContextChange({
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _stockReqSeq++;
    _movesReqSeq++;
    _activeOrgId = orgId;
    _activeDirectionId = directionId;
    _activeWarehouseId = warehouseId;
    _activePermissionsVersion = permissionsVersion;
    _wipeAll();
  }

  void clearOnRevocation({String message = kWarehouseStockForbiddenMsg}) {
    _contextEpoch++;
    _stockReqSeq++;
    _movesReqSeq++;
    _activePermissionsVersion = '';
    _wipeAll();
    _status = WarehouseStockStatus.forbidden;
    _errorMessage = message;
  }

  void closeMoves() {
    _movesReqSeq++;
    _wipeMoves();
  }

  void markUnconfigured() {
    _wipeAll();
    _status = WarehouseStockStatus.unconfigured;
    _errorMessage = kWarehouseStockUnconfiguredMsg;
  }

  Future<void> loadBalances(
    WarehouseStockDataSource? source, {
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    final contextChanged = _activeOrgId != orgId ||
        _activeDirectionId != directionId ||
        _activeWarehouseId != warehouseId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion);
    if (contextChanged) {
      clearOnContextChange(
        orgId: orgId,
        directionId: directionId,
        warehouseId: warehouseId,
        permissionsVersion: permissionsVersion,
      );
    } else if (!loadMore) {
      _activeOrgId = orgId;
      _activeDirectionId = directionId;
      _activeWarehouseId = warehouseId;
      _activePermissionsVersion = permissionsVersion;
    }
    final cursor = loadMore && !contextChanged ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_stockReqSeq;
    _status =
        loadMore ? WarehouseStockStatus.loadingMore : WarehouseStockStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadStockBalances(
        orgId: orgId,
        directionId: directionId,
        warehouseId: warehouseId,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _stockReqSeq ||
          _activeOrgId != orgId ||
          _activeDirectionId != directionId) {
        return;
      }
      if (resp.orgId != orgId || resp.directionId != directionId) {
        clearOnRevocation(
          message: 'Ответ относится к другой организации или направлению и отклонён.',
        );
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation();
        onChanged();
        return;
      }
      if (!resp.canReadStock) {
        clearOnRevocation();
        onChanged();
        return;
      }
      _canReadStock = true;
      _allowedWarehouses = List<String>.unmodifiable(resp.allowedWarehouses);
      final byId = <String, WarehouseStockItem>{
        if (loadMore && !contextChanged)
          for (final existing in _items) existing.identityKey: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId || item.directionId != directionId) continue;
        byId[item.identityKey] = item;
      }
      _items = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _snapshotLabel = resp.snapshotLabel;
      _status = _items.isEmpty && _complete
          ? WarehouseStockStatus.empty
          : WarehouseStockStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _stockReqSeq ||
          _activeOrgId != orgId ||
          _activeDirectionId != directionId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = WarehouseStockStatus.error;
      _errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось загрузить остатки. Проверьте выбранный склад.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }

  Future<void> loadLotMoves(
    WarehouseStockDataSource? source, {
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String lotId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (_activeOrgId != orgId || _activeDirectionId != directionId) {
      clearOnContextChange(
        orgId: orgId,
        directionId: directionId,
        warehouseId: warehouseId,
        permissionsVersion: permissionsVersion,
      );
    }
    final isSameLot = _selectedLotId == lotId && _activeWarehouseId == warehouseId;
    if (!loadMore || !isSameLot) {
      _wipeMoves();
      _selectedLotId = lotId;
      _activeWarehouseId = warehouseId;
    }
    final cursor = loadMore && isSameLot ? _movesNextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_movesReqSeq;
    _movesStatus =
        loadMore ? WarehouseStockStatus.loadingMore : WarehouseStockStatus.loading;
    _movesErrorMessage = '';
    onChanged();

    try {
      final resp = await source.loadLotMoves(
        orgId: orgId,
        directionId: directionId,
        warehouseId: warehouseId,
        lotId: lotId,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _movesReqSeq ||
          _activeOrgId != orgId ||
          _activeDirectionId != directionId ||
          _selectedLotId != lotId) {
        return;
      }
      if (resp.orgId != orgId ||
          resp.directionId != directionId ||
          resp.lotId != lotId) {
        clearOnRevocation(
          message: 'Ответ по движениям относится к другому складу или направлению и отклонён.',
        );
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation();
        onChanged();
        return;
      }
      if (!resp.canReadStock) {
        clearOnRevocation();
        onChanged();
        return;
      }
      final byId = <String, WarehouseLotMove>{
        if (loadMore && isSameLot)
          for (final existing in _moves) existing.moveId: existing,
      };
      for (final m in resp.moves) {
        if (m.orgId != orgId || m.directionId != directionId || m.lotId != lotId) {
          continue;
        }
        byId[m.moveId] = m;
      }
      _moves = byId.values.toList(growable: false);
      _basisDenied = !resp.canReadSourceBasis;
      _movesComplete = resp.complete;
      _movesNextCursor = resp.nextCursor;
      _openingQtyMicro = resp.openingQtyMicro;
      _openingCost = resp.openingCost;
      _closingQtyMicro = resp.closingQtyMicro;
      _closingCost = resp.closingCost;
      _totalIssueCost = resp.totalIssueCost;
      _movesStatus = _moves.isEmpty && _movesComplete
          ? WarehouseStockStatus.empty
          : WarehouseStockStatus.ok;
      _movesErrorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _movesReqSeq ||
          _activeOrgId != orgId ||
          _activeDirectionId != directionId ||
          _selectedLotId != lotId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _movesStatus = WarehouseStockStatus.error;
      _movesErrorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось догрузить движения партии. Перечитайте остаток.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class WarehouseStockView extends StatelessWidget {
  const WarehouseStockView({
    super.key,
    required this.controller,
    required this.section,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMoreBalances,
    required this.onCheckWarehouse,
    required this.onShowMoves,
    required this.onLoadMoreMoves,
    required this.onCloseMoves,
    required this.onOpenStockSection,
    required this.onOpenHelp,
  });

  final WarehouseStockController controller;
  final String section;
  final FocusNode Function(String lotId) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMoreBalances;
  final VoidCallback onCheckWarehouse;
  final ValueChanged<WarehouseStockItem> onShowMoves;
  final VoidCallback onLoadMoreMoves;
  final VoidCallback onCloseMoves;
  final VoidCallback onOpenStockSection;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    if (section != 'stock') {
      final label = switch (section) {
        'movements' => 'Движения (только чтение)',
        'stocktakes' => 'Инвентаризация (только чтение)',
        'sellers' => 'Площадки (только чтение)',
        _ => 'Раздел «Склад и площадки»',
      };
      return AfCard(
        key: ValueKey('warehouse_section_$section'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Text(label, softWrap: true),
            const Text(kWarehouseStockReadOnlyNote, softWrap: true),
            AfButton(
              key: const ValueKey('warehouse_go_stock_btn'),
              onPressed: onOpenStockSection,
              child: const Text('Перейти к «Остатки»'),
            ),
          ],
        ),
      );
    }

    final status = controller.status;
    final showItems =
        status != WarehouseStockStatus.forbidden && controller.items.isNotEmpty;

    return AfCard(
      key: const ValueKey('warehouse_stock_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Остатки склада',
            key: ValueKey('warehouse_stock_heading'),
            softWrap: true,
          ),
          const Text(
            kWarehouseStockReadOnlyNote,
            key: ValueKey('warehouse_stock_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: inventory.stock.read — ${controller.canReadStock ? 'да' : 'нет'}'
            '${controller.activeDirectionId.isNotEmpty ? ' · направление ${controller.activeDirectionId}' : ''}',
            key: const ValueKey('warehouse_stock_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('warehouse_stock_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить остатки'),
              ),
              AfButton(
                key: const ValueKey('warehouse_stock_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == WarehouseStockStatus.unconfigured)
            AfCard(
              key: const ValueKey('warehouse_stock_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == WarehouseStockStatus.loading ||
              status == WarehouseStockStatus.loadingMore)
            const Text(
              'Загрузка остатков…',
              key: ValueKey('warehouse_stock_loading'),
              softWrap: true,
            ),
          if (status == WarehouseStockStatus.forbidden ||
              status == WarehouseStockStatus.error)
            AfCard(
              key: const ValueKey('warehouse_stock_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == WarehouseStockStatus.empty)
            AfCard(
              key: const ValueKey('warehouse_stock_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canCheckWarehouse
                        ? 'По выбранному складу строк остатка нет.'
                        : kWarehouseEmptyNoAccessMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('warehouse_check_selected_btn'),
                    onPressed: controller.canCheckWarehouse ? onCheckWarehouse : null,
                    child: const Text(kWarehouseEmptyCheckLabel),
                  ),
                ],
              ),
            ),
          if (showItems)
            Column(
              key: const ValueKey('warehouse_stock_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                if (controller.snapshotLabel.isNotEmpty)
                  Text('Срез: ${controller.snapshotLabel}', softWrap: true),
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('warehouse_stock_row_${item.lotId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${item.warehouseLabel} · ${item.itemName} · партия ${item.lotId}',
                          softWrap: true,
                        ),
                        Text('Остаток · ${item.qtyMicro} микроед.', softWrap: true),
                        Text('Стоимость · ${item.cost.display}', softWrap: true),
                        if (item.discrepancyQtyMicro != '0')
                          Text(
                            'Расхождение · ${item.discrepancyQtyMicro} микроед.',
                            softWrap: true,
                          ),
                        AfButton(
                          key: ValueKey('warehouse_show_moves_${item.lotId}'),
                          focusNode: rowFocusFor(item.lotId),
                          onPressed: () => onShowMoves(item),
                          child: const Text('Показать движения'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != WarehouseStockStatus.loading &&
              status != WarehouseStockStatus.loadingMore &&
              status != WarehouseStockStatus.forbidden)
            AfButton(
              key: const ValueKey('warehouse_stock_load_more_btn'),
              onPressed: onLoadMoreBalances,
              child: const Text('Показать ещё остатки'),
            ),
          if (controller.hasMovesOpen && status != WarehouseStockStatus.forbidden)
            _movesCard(),
        ],
      ),
    );
  }

  Widget _movesCard() {
    final mStatus = controller.movesStatus;
    return AfCard(
      key: ValueKey('warehouse_moves_panel_${controller.selectedLotId}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  'Движения партии ${controller.selectedLotId}',
                  key: const ValueKey('warehouse_moves_heading'),
                  softWrap: true,
                ),
              ),
              AfButton(
                key: const ValueKey('warehouse_moves_close_btn'),
                onPressed: onCloseMoves,
                child: const Text('Закрыть движения'),
              ),
            ],
          ),
          if (controller.basisDenied)
            const AfCard(
              key: ValueKey('warehouse_moves_basis_denied'),
              child: Text(kWarehouseBasisDeniedMsg, softWrap: true),
            ),
          if (mStatus == WarehouseStockStatus.loading ||
              mStatus == WarehouseStockStatus.loadingMore)
            const Text(
              'Загрузка движений…',
              key: ValueKey('warehouse_moves_loading'),
              softWrap: true,
            ),
          if (mStatus == WarehouseStockStatus.error)
            Text(
              controller.movesErrorMessage,
              key: const ValueKey('warehouse_moves_error'),
              softWrap: true,
            ),
          if (controller.openingQtyMicro.isNotEmpty)
            Text(
              'Начало · ${controller.openingQtyMicro} микроед.'
              '${controller.openingCost != null ? ' · ${controller.openingCost!.display}' : ''}',
              key: const ValueKey('warehouse_moves_opening'),
              softWrap: true,
            ),
          for (final move in controller.moves)
            AfCard(
              key: ValueKey('warehouse_move_row_${move.moveId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 2,
                children: [
                  Text(
                    '${move.label} · ${move.confirmed ? 'подтверждено' : 'черновик'}',
                    softWrap: true,
                  ),
                  Text('Количество · ${move.qtyDeltaMicro} микроед.', softWrap: true),
                  Text('Сумма · ${move.amount.display}', softWrap: true),
                  if (!controller.basisDenied && move.sourceDocRef.isNotEmpty)
                    Text('Основание · ${move.sourceDocRef}', softWrap: true),
                ],
              ),
            ),
          if (controller.closingQtyMicro.isNotEmpty && controller.movesComplete)
            AfCard(
              key: const ValueKey('warehouse_moves_summary'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 2,
                children: [
                  Text(
                    'Итог после движений · ${controller.closingQtyMicro} микроед.'
                    '${controller.closingCost != null ? ' · ${controller.closingCost!.display}' : ''}',
                    key: const ValueKey('warehouse_moves_closing'),
                    softWrap: true,
                  ),
                  if (controller.totalIssueCost != null)
                    Text(
                      'Сумма расходов · ${controller.totalIssueCost!.display}',
                      key: const ValueKey('warehouse_moves_total_issue'),
                      softWrap: true,
                    ),
                ],
              ),
            ),
          if (controller.movesNextCursor != null &&
              mStatus != WarehouseStockStatus.loading &&
              mStatus != WarehouseStockStatus.loadingMore)
            AfButton(
              key: const ValueKey('warehouse_moves_load_more_btn'),
              onPressed: onLoadMoreMoves,
              child: const Text('Показать ещё движения'),
            ),
        ],
      ),
    );
  }
}
