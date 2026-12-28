/// Stocktake queue and reconciliation view for `warehouse_marketplace` and `chief_accountant`.
///
/// Covers `L58` (`Z224`, `aifina.warehouse_marketplace.stocktakes`).
/// - Requires an explicitly injected [WarehouseStocktakeDataSource]; otherwise stays fail-closed.
/// - Quantities stay canonical decimal strings (zero `double`/`num`).
/// - Pending/unknown-outcome state lives inside [WarehouseStocktakeController], outside the widget tree.
/// - Zero automatic retry of mutations on unknown outcome.
library;

import 'package:aifina_ui/aifina_ui.dart';

const String kWarehouseStocktakesScreenId = 'aifina.warehouse_marketplace.stocktakes';
const String kWarehouseStocktakesUnconfiguredMsg =
    'Источник инвентаризации не подключён. Очередь закрыта до подтверждения источника.';
const String kWarehouseStocktakesForbiddenMsg =
    'Доступ к инвентаризации закрыт или отозван. Данные очищены.';
const String kWarehouseStocktakesEmptyMsg = 'Очередь пересчётов пуста.';
const String kWarehouseStocktakesUnknownMsg =
    'Ответ потерян после отправки. Повторите чтение статуса или явно повторите команду с тем же ключом.';

enum WarehouseStocktakeStatus {
  idle,
  unconfigured,
  loading,
  ready,
  empty,
  forbidden,
  error,
}

final class WarehouseStocktakeRecord {
  const WarehouseStocktakeRecord({
    required this.stocktakeId,
    required this.orgId,
    required this.status,
    required this.revision,
    required this.warehouseId,
    required this.itemId,
    required this.itemVariantId,
    required this.custody,
    required this.accountId,
    required this.method,
    required this.members,
    required this.quorum,
    required this.attestedMembers,
    required this.quorumMet,
    required this.bookQtyMicro,
    this.rawQtyMicro,
    this.adjustedQtyMicro,
    this.varianceQtyMicro,
    this.recorder,
    this.approverUserId,
    this.postingEntryId,
    this.previousStocktakeId,
    this.supersededByStocktakeId,
    this.returnReason,
    this.previousReturnReason,
  });

  final String stocktakeId;
  final String orgId;
  final String status;
  final int revision;
  final String warehouseId;
  final String itemId;
  final String itemVariantId;
  final String custody;
  final String accountId;
  final String method;
  final List<String> members;
  final int quorum;
  final List<String> attestedMembers;
  final bool quorumMet;
  final String bookQtyMicro;
  final String? rawQtyMicro;
  final String? adjustedQtyMicro;
  final String? varianceQtyMicro;
  final String? recorder;
  final String? approverUserId;
  final String? postingEntryId;
  final String? previousStocktakeId;
  final String? supersededByStocktakeId;
  final String? returnReason;
  final String? previousReturnReason;
}

final class StocktakePendingAction {
  const StocktakePendingAction({
    required this.action,
    required this.stocktakeId,
    required this.idempotencyKey,
  });

  final String action;
  final String stocktakeId;
  final String idempotencyKey;
}

final class StocktakeFailure {
  const StocktakeFailure({
    required this.statusCode,
    required this.code,
    required this.message,
    this.unknownOutcome = false,
  });

  final int statusCode;
  final String code;
  final String message;
  final bool unknownOutcome;
}

abstract interface class WarehouseStocktakeDataSource {
  Future<List<WarehouseStocktakeRecord>> listStocktakes({
    required String orgId,
    String statusFilter = '',
  });

  Future<WarehouseStocktakeRecord> getStocktake({
    required String orgId,
    required String stocktakeId,
  });

  Future<String> approveStocktake({
    required String orgId,
    required String stocktakeId,
    required String idempotencyKey,
  });
}

final class WarehouseStocktakeController extends ChangeNotifier {
  WarehouseStocktakeController({
    this.dataSource,
    this.canRecord = false,
    this.canApprove = false,
  });

  final WarehouseStocktakeDataSource? dataSource;
  final bool canRecord;
  final bool canApprove;

  WarehouseStocktakeStatus status = WarehouseStocktakeStatus.idle;
  List<WarehouseStocktakeRecord> items = const [];
  WarehouseStocktakeRecord? selected;
  StocktakePendingAction? pendingAction;
  String errorMessage = '';
  String noticeMessage = '';
  String activeOrgId = '';
  int _seq = 0;

  void clearOnRevocation({String message = kWarehouseStocktakesForbiddenMsg}) {
    _seq++;
    items = const [];
    selected = null;
    pendingAction = null;
    status = WarehouseStocktakeStatus.forbidden;
    errorMessage = message;
    noticeMessage = '';
    notifyListeners();
  }

  Future<void> load({required String orgId, String statusFilter = ''}) async {
    final src = dataSource;
    if (src == null) {
      status = WarehouseStocktakeStatus.unconfigured;
      errorMessage = kWarehouseStocktakesUnconfiguredMsg;
      notifyListeners();
      return;
    }
    final reqSeq = ++_seq;
    activeOrgId = orgId;
    status = WarehouseStocktakeStatus.loading;
    errorMessage = '';
    notifyListeners();
    try {
      final rows = await src.listStocktakes(orgId: orgId, statusFilter: statusFilter);
      if (reqSeq != _seq || activeOrgId != orgId) return;
      if (rows.any((r) => r.orgId != orgId)) {
        clearOnRevocation();
        return;
      }
      items = List.unmodifiable(rows);
      status = items.isEmpty
          ? WarehouseStocktakeStatus.empty
          : WarehouseStocktakeStatus.ready;
      if (selected != null) {
        final match = items.where((r) => r.stocktakeId == selected!.stocktakeId);
        selected = match.isEmpty ? null : match.first;
      }
      notifyListeners();
    } on StocktakeFailure catch (err) {
      if (reqSeq != _seq || activeOrgId != orgId) return;
      if (err.statusCode == 401 || err.statusCode == 403) {
        clearOnRevocation(message: err.message);
      } else {
        status = WarehouseStocktakeStatus.error;
        errorMessage = err.message;
        notifyListeners();
      }
    }
  }

  Future<void> selectSheet(String stocktakeId) async {
    final src = dataSource;
    if (src == null) return;
    final reqSeq = ++_seq;
    final orgId = activeOrgId;
    try {
      final rec = await src.getStocktake(orgId: orgId, stocktakeId: stocktakeId);
      if (reqSeq != _seq || activeOrgId != orgId) return;
      if (rec.orgId != orgId) {
        clearOnRevocation();
        return;
      }
      selected = rec;
      notifyListeners();
    } on StocktakeFailure catch (err) {
      if (reqSeq != _seq || activeOrgId != orgId) return;
      if (err.statusCode == 401 || err.statusCode == 403) {
        clearOnRevocation(message: err.message);
      } else {
        errorMessage = err.message;
        notifyListeners();
      }
    }
  }

  Future<void> approve({
    required String stocktakeId,
    required String idempotencyKey,
  }) async {
    final src = dataSource;
    if (src == null || !canApprove) return;
    final orgId = activeOrgId;
    errorMessage = '';
    noticeMessage = '';
    try {
      await src.approveStocktake(
        orgId: orgId,
        stocktakeId: stocktakeId,
        idempotencyKey: idempotencyKey,
      );
      pendingAction = null;
      noticeMessage = 'Списание подтверждено.';
      await load(orgId: orgId);
      await selectSheet(stocktakeId);
    } on StocktakeFailure catch (err) {
      if (err.unknownOutcome) {
        pendingAction = StocktakePendingAction(
          action: 'approve',
          stocktakeId: stocktakeId,
          idempotencyKey: idempotencyKey,
        );
      } else if ((err.statusCode == 401 || err.statusCode == 403) &&
          err.code != 'aifina.auth.sod_conflict') {
        clearOnRevocation(message: err.message);
        return;
      }
      errorMessage = err.message;
      notifyListeners();
    }
  }

  void clearPending() {
    pendingAction = null;
    notifyListeners();
  }
}

class WarehouseStocktakeView extends StatelessWidget {
  const WarehouseStocktakeView({
    super.key,
    required this.controller,
    required this.onOpenStockSection,
  });

  final WarehouseStocktakeController controller;
  final VoidCallback onOpenStockSection;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final children = <Widget>[
          const Text(
            'Инвентаризация',
            key: ValueKey('warehouse_stocktakes_heading'),
            softWrap: true,
          ),
        ];

        final pending = controller.pendingAction;
        if (pending != null) {
          children.add(
            AfCard(
              key: const ValueKey('warehouse_stocktake_unknown_banner'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  const Text(kWarehouseStocktakesUnknownMsg, softWrap: true),
                  Text('Ключ: ${pending.idempotencyKey}', softWrap: true),
                  AfButton(
                    key: const ValueKey('warehouse_stocktake_check_btn'),
                    onPressed: () => controller.selectSheet(pending.stocktakeId),
                    child: const Text('Проверить статус'),
                  ),
                  AfButton(
                    key: const ValueKey('warehouse_stocktake_retry_btn'),
                    onPressed: () => controller.approve(
                      stocktakeId: pending.stocktakeId,
                      idempotencyKey: pending.idempotencyKey,
                    ),
                    child: const Text('Повторить с тем же ключом'),
                  ),
                ],
              ),
            ),
          );
        }

        if (controller.status == WarehouseStocktakeStatus.unconfigured) {
          children.add(
            const Text(
              kWarehouseStocktakesUnconfiguredMsg,
              key: ValueKey('warehouse_stocktakes_unconfigured'),
              softWrap: true,
            ),
          );
        } else if (controller.status == WarehouseStocktakeStatus.forbidden) {
          children.add(
            Text(
              controller.errorMessage.isEmpty
                  ? kWarehouseStocktakesForbiddenMsg
                  : controller.errorMessage,
              key: const ValueKey('warehouse_stocktakes_forbidden'),
              softWrap: true,
            ),
          );
        } else if (controller.status == WarehouseStocktakeStatus.empty) {
          children.add(
            const Text(
              kWarehouseStocktakesEmptyMsg,
              key: ValueKey('warehouse_stocktakes_empty'),
              softWrap: true,
            ),
          );
        } else {
          if (controller.errorMessage.isNotEmpty) {
            children.add(
              Text(
                controller.errorMessage,
                key: const ValueKey('warehouse_stocktakes_error'),
                softWrap: true,
              ),
            );
          }
          for (final item in controller.items) {
            children.add(
              AfButton(
                key: ValueKey('warehouse_stocktake_row_${item.stocktakeId}'),
                onPressed: () => controller.selectSheet(item.stocktakeId),
                child: Text(
                  '${item.stocktakeId} · V${item.revision} · ${item.status} · '
                  'учёт ${item.bookQtyMicro} · факт ${item.rawQtyMicro ?? "—"}',
                  softWrap: true,
                ),
              ),
            );
          }
          final sel = controller.selected;
          if (sel != null) {
            children.add(
              AfCard(
                key: ValueKey('warehouse_stocktake_detail_${sel.stocktakeId}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 4,
                  children: [
                    Text('Склад: ${sel.warehouseId}', softWrap: true),
                    Text('Метод: ${sel.method} · Счёт: ${sel.accountId}', softWrap: true),
                    Text('Комиссия: ${sel.members.join(", ")}', softWrap: true),
                    Text('Автор: ${sel.recorder ?? "—"}', softWrap: true),
                    Text('Утвердил: ${sel.approverUserId ?? "—"}', softWrap: true),
                    Text('Проводка: ${sel.postingEntryId ?? "—"}', softWrap: true),
                    Text(
                      'Причина возврата: ${sel.returnReason ?? sel.previousReturnReason ?? "—"}',
                      softWrap: true,
                    ),
                    if (sel.previousStocktakeId != null)
                      AfButton(
                        key: ValueKey('warehouse_stocktake_prev_${sel.previousStocktakeId}'),
                        onPressed: () => controller.selectSheet(sel.previousStocktakeId!),
                        child: Text('Открыть V${sel.revision - 1}'),
                      ),
                    if (controller.canApprove && sel.status == 'OPEN')
                      AfButton(
                        key: const ValueKey('warehouse_stocktake_approve_btn'),
                        onPressed: () => controller.approve(
                          stocktakeId: sel.stocktakeId,
                          idempotencyKey: 'approve_${sel.stocktakeId}_v${sel.revision}',
                        ),
                        child: const Text('Утвердить списание'),
                      ),
                  ],
                ),
              ),
            );
          }
        }

        children.add(
          AfButton(
            key: const ValueKey('warehouse_go_stock_btn'),
            onPressed: onOpenStockSection,
            child: const Text('Перейти к «Остатки»'),
          ),
        );

        return AfCard(
          key: const ValueKey('warehouse_section_stocktakes'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 8,
            children: children,
          ),
        );
      },
    );
  }
}
