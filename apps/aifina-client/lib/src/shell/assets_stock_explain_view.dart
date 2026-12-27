/// Read-only `chief_accountant` / `assets_stock` balance explanation view (`L34a` / `Z200`).
///
/// Strictly separates confirmed warehouse positions (`1000000 микроед.`) from unconfirmed
/// pending outflows (`PENDING_UNCONFIRMED`), enforces epoch-fenced dropping of late responses
/// across org/warehouse switches and `p7 -> p8` revocations, and performs zero writes.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'role_views_http_sources.dart';
import 'warehouse_stock_view.dart';

const String kAssetsStockScreenId = 'aifina.chief_accountant.assets_stock';
const String kAssetsStockExplainActionId = 'explain_balance';
const String kAssetsStockUnconfiguredMsg =
    'Источник «Активы и склад» не подключён. Действие «Разобрать остаток» закрыто до подтверждения источника.';
const String kAssetsStockForbiddenMsg =
    'Доступ к разделу «Активы и склад» закрыт (требуются assets.card.read и inventory.stock.read).';

enum AssetsStockStatus { idle, unconfigured, loading, ok, empty, forbidden, error }

/// Host-side controller kept outside destroyed widgets so resize preserves state while
/// org/warehouse/direction switches and revocation immediately wipe protected rows.
final class AssetsStockExplainController {
  int _contextEpoch = 0;
  int _reqSeq = 0;
  String _activeOrgId = '';
  String _activeDirectionId = '';
  String _activeWarehouseId = '';
  String _activePermissionsVersion = '';
  AssetsStockStatus _status = AssetsStockStatus.idle;
  bool _complete = false;
  String? _nextCursor;
  List<String> _allowedWarehouses = const <String>[];
  List<WarehouseStockItem> _confirmedPositions = const <WarehouseStockItem>[];
  List<AssetsStockPendingOutflow> _pendingOutflows = const <AssetsStockPendingOutflow>[];
  String _errorMessage = '';
  String _supportRef = '';

  String get activeOrgId => _activeOrgId;
  String get activeWarehouseId => _activeWarehouseId;
  AssetsStockStatus get status => _status;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<String> get allowedWarehouses => List<String>.unmodifiable(_allowedWarehouses);
  List<WarehouseStockItem> get confirmedPositions => List<WarehouseStockItem>.unmodifiable(_confirmedPositions);
  List<AssetsStockPendingOutflow> get pendingOutflows => List<AssetsStockPendingOutflow>.unmodifiable(_pendingOutflows);
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;

  void _wipe() {
    _status = AssetsStockStatus.idle;
    _complete = false;
    _nextCursor = null;
    _allowedWarehouses = const <String>[];
    _confirmedPositions = const <WarehouseStockItem>[];
    _pendingOutflows = const <AssetsStockPendingOutflow>[];
    _errorMessage = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _reqSeq++;
    _activeOrgId = orgId;
    _activeDirectionId = directionId;
    _activeWarehouseId = warehouseId;
    _activePermissionsVersion = permissionsVersion;
    _wipe();
  }

  void clearOnRevocation({String message = kAssetsStockForbiddenMsg, String supportRef = ''}) {
    _contextEpoch++;
    _reqSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = AssetsStockStatus.forbidden;
    _errorMessage = message;
    _supportRef = supportRef;
  }

  Future<void> explainBalance(
    AssetsStockExplainDataSource? source, {
    required String orgId,
    required String directionId,
    required String warehouseId,
    required String permissionsVersion,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      _wipe();
      _status = AssetsStockStatus.unconfigured;
      _errorMessage = kAssetsStockUnconfiguredMsg;
      onChanged();
      return;
    }
    final changed = _activeOrgId != orgId ||
        _activeDirectionId != directionId ||
        _activeWarehouseId != warehouseId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion);
    if (changed) {
      clearOnContextChange(
        orgId: orgId,
        directionId: directionId,
        warehouseId: warehouseId,
        permissionsVersion: permissionsVersion,
      );
    } else {
      _activeOrgId = orgId;
      _activeDirectionId = directionId;
      _activeWarehouseId = warehouseId;
      _activePermissionsVersion = permissionsVersion;
    }

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_reqSeq;
    _status = AssetsStockStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.explainBalance(
        orgId: orgId,
        warehouseId: warehouseId,
        directionId: directionId,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _reqSeq ||
          _activeOrgId != orgId ||
          _activeWarehouseId != warehouseId) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnRevocation(
          message: 'Ответ относится к другой организации и отклонён.',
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
      _allowedWarehouses = List<String>.unmodifiable(resp.allowedWarehouses);
      _confirmedPositions = List<WarehouseStockItem>.unmodifiable(resp.confirmedPositions);
      _pendingOutflows = List<AssetsStockPendingOutflow>.unmodifiable(resp.pendingOutflows);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _confirmedPositions.isEmpty && _pendingOutflows.isEmpty && _complete
          ? AssetsStockStatus.empty
          : AssetsStockStatus.ok;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _reqSeq ||
          _activeOrgId != orgId ||
          _activeWarehouseId != warehouseId) {
        return;
      }
      if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
        clearOnRevocation(supportRef: e.traceId);
        onChanged();
        return;
      }
      _wipe();
      _status = AssetsStockStatus.error;
      _errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось разобрать остаток. Выберите разрешённый склад.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class AssetsStockExplainView extends StatelessWidget {
  const AssetsStockExplainView({
    super.key,
    required this.controller,
    required this.onExplain,
    required this.onSelectWarehouse,
    required this.onOpenHelp,
  });

  final AssetsStockExplainController controller;
  final VoidCallback onExplain;
  final ValueChanged<String> onSelectWarehouse;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    return AfCard(
      key: const ValueKey('assets_stock_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Активы и склад',
            key: ValueKey('assets_stock_heading'),
            softWrap: true,
          ),
          const Text(
            'Режим только чтения: подтверждённые остатки отделены от ожидающих неподтверждённых выбытий. Списаний от просмотра нет.',
            key: ValueKey('assets_stock_readonly_note'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('assets_stock_explain_btn'),
                onPressed: onExplain,
                child: const Text('Разобрать остаток'),
              ),
              AfButton(
                key: const ValueKey('assets_stock_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == AssetsStockStatus.unconfigured)
            AfCard(
              key: const ValueKey('assets_stock_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == AssetsStockStatus.loading)
            const Text(
              'Загрузка позиций…',
              key: ValueKey('assets_stock_loading'),
              softWrap: true,
            ),
          if (status == AssetsStockStatus.forbidden || status == AssetsStockStatus.error)
            AfCard(
              key: const ValueKey('assets_stock_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == AssetsStockStatus.empty)
            AfCard(
              key: const ValueKey('assets_stock_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('По выбранному складу подтверждённых позиций нет.', softWrap: true),
                  AfButton(
                    key: const ValueKey('assets_stock_select_warehouse_btn'),
                    onPressed: () => onSelectWarehouse(
                      controller.allowedWarehouses.isNotEmpty
                          ? controller.allowedWarehouses.first
                          : '',
                    ),
                    child: const Text('Выбрать склад'),
                  ),
                ],
              ),
            ),
          if (controller.confirmedPositions.isNotEmpty && status != AssetsStockStatus.forbidden)
            Column(
              key: const ValueKey('assets_stock_confirmed_positions'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                const Text('Подтверждённые позиции', softWrap: true),
                for (final pos in controller.confirmedPositions)
                  AfCard(
                    key: ValueKey('assets_stock_pos_${pos.lotId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 2,
                      children: [
                        Text('${pos.warehouseLabel} · ${pos.itemName} · партия ${pos.lotId}', softWrap: true),
                        Text('Подтверждённый остаток · ${pos.qtyMicro} микроед.', softWrap: true),
                        Text('Стоимость · ${pos.cost.display}', softWrap: true),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.pendingOutflows.isNotEmpty && status != AssetsStockStatus.forbidden)
            Column(
              key: const ValueKey('assets_stock_pending_outflows'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                const Text('Ожидание (неподтверждённые выбытия)', softWrap: true),
                for (final p in controller.pendingOutflows)
                  AfCard(
                    key: ValueKey('assets_stock_pending_${p.id}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 2,
                      children: [
                        Text('Ожидающее выбытие · ${p.id}', softWrap: true),
                        Text('Количество в ожидании · ${p.qtyMicro} микроед.', softWrap: true),
                        Text('Предварительная оценка · ${p.provisionalAmount.display}', softWrap: true),
                      ],
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
  }
}
