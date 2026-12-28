/// Stocktake queue, `enter_count` entry, commission history, and reconciliation view.
///
/// Covers:
/// - `L52a` (`Z218`, `aifina.warehouse_marketplace.stocktakes` + `enter_count`)
/// - `L58` (`Z224`, multi-member SOD-07 writeoff approval and V1 -> RETURNED -> V2 lineage)
/// - Requires an explicitly injected [WarehouseStocktakeDataSource]; otherwise stays fail-closed.
/// - Quantities stay canonical decimal strings (zero `double`/`num`).
/// - Pending/unknown-outcome state and count draft live inside [WarehouseStocktakeController],
///   outside the widget tree, so resize/panel close never loses them.
/// - Zero automatic retry of mutations on unknown outcome.
library;

import 'package:aifina_ui/aifina_ui.dart';

const String kWarehouseStocktakesScreenId = 'aifina.warehouse_marketplace.stocktakes';
const String kWarehouseStocktakesEnterCountActionId = 'enter_count';
const String kWarehouseStocktakesUnconfiguredMsg =
    'Источник инвентаризации не подключён. Очередь закрыта до подтверждения источника.';
const String kWarehouseStocktakesForbiddenMsg =
    'Доступ к инвентаризации закрыт или отозван. Данные очищены.';
const String kWarehouseStocktakesEmptyMsg = 'Очередь пересчётов пуста.';
const String kWarehouseStocktakesEmptyActionLabel = 'Выбрать склад и начать пересчёт';
const String kWarehouseStocktakesUnknownMsg =
    'Ответ потерян после отправки. Повторите чтение статуса или явно повторите команду с тем же ключом.';
const String kWarehouseStocktakesReturnNote =
    'Возврат не списывает товар. Исправленная версия с основанием требует нового подтверждения.';
const String kWarehouseStocktakesInvalidQtyMsg =
    'Факт должен быть целым неотрицательным числом микроединиц (без дробной части).';

final _kNonNegIntRe = RegExp(r'^(?:0|[1-9][0-9]{0,24})$');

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
    this.permissionsVersion = '',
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
  final String permissionsVersion;

  /// Human-readable shortage magnitude (`BigInt`, zero `double`/`num`), if variance < 0.
  String? get shortageQtyMicro {
    final v = varianceQtyMicro;
    if (v == null || v.isEmpty) return null;
    final parsed = BigInt.tryParse(v);
    if (parsed == null || parsed >= BigInt.zero) return null;
    return (-parsed).toString();
  }

  /// Expected next decision label for the current lifecycle status.
  String get expectedDecisionLabel {
    if (status == 'CLOSED') return 'Списание утверждено';
    if (status == 'RETURNED') return kWarehouseStocktakesReturnNote;
    if (rawQtyMicro == null) return 'Ожидается внесение факта (inventory.stocktake.record)';
    if (shortageQtyMicro != null) {
      return 'Ожидает решения главбуха (inventory.stocktake.approve_writeoff)';
    }
    return 'Расхождений к списанию нет';
  }
}

final class StocktakePendingAction {
  const StocktakePendingAction({
    required this.action,
    required this.stocktakeId,
    required this.idempotencyKey,
    this.rawQtyMicro,
  });

  final String action;
  final String stocktakeId;
  final String idempotencyKey;
  final String? rawQtyMicro;
}

final class StocktakeFailure {
  const StocktakeFailure({
    required this.statusCode,
    required this.code,
    required this.message,
    this.unknownOutcome = false,
    this.traceId = '',
  });

  final int statusCode;
  final String code;
  final String message;
  final bool unknownOutcome;
  final String traceId;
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

/// Optional write extension for `L52a` (`enter_count` -> `inventory.stocktake.record`).
abstract interface class WarehouseStocktakeCountWriter {
  Future<String> recordCount({
    required String orgId,
    required String stocktakeId,
    required String rawQtyMicro,
    required String idempotencyKey,
  });
}

final class WarehouseStocktakeController extends ChangeNotifier {
  WarehouseStocktakeController({
    this.dataSource,
    this.canRecord = false,
    this.canApprove = false,
  });

  WarehouseStocktakeDataSource? dataSource;
  bool canRecord;
  bool canApprove;

  WarehouseStocktakeStatus status = WarehouseStocktakeStatus.idle;
  List<WarehouseStocktakeRecord> items = const [];
  WarehouseStocktakeRecord? selected;
  StocktakePendingAction? pendingAction;
  String draftRawQtyMicro = '';
  bool historyOpen = false;
  String errorMessage = '';
  String noticeMessage = '';
  String supportRef = '';
  String activeOrgId = '';
  String activePermissionsVersion = '';
  int _seq = 0;
  int _contextEpoch = 0;

  bool get hasDetailOpen => selected != null;

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _seq++;
    activeOrgId = orgId;
    activePermissionsVersion = permissionsVersion;
    items = const [];
    selected = null;
    pendingAction = null;
    draftRawQtyMicro = '';
    historyOpen = false;
    status = WarehouseStocktakeStatus.idle;
    errorMessage = '';
    noticeMessage = '';
    supportRef = '';
    notifyListeners();
  }

  void clearOnRevocation({
    String message = kWarehouseStocktakesForbiddenMsg,
    String traceId = '',
  }) {
    _contextEpoch++;
    _seq++;
    items = const [];
    selected = null;
    pendingAction = null;
    draftRawQtyMicro = '';
    historyOpen = false;
    status = WarehouseStocktakeStatus.forbidden;
    errorMessage = message;
    noticeMessage = '';
    supportRef = traceId;
    notifyListeners();
  }

  void updateDraftRawQtyMicro(String value) {
    draftRawQtyMicro = value;
  }

  void openCommissionHistory() {
    if (selected == null) return;
    historyOpen = true;
    notifyListeners();
  }

  void closeCommissionHistory() {
    historyOpen = false;
    notifyListeners();
  }

  void closeDetail() {
    _seq++;
    selected = null;
    historyOpen = false;
    notifyListeners();
  }

  Future<void> load({
    required String orgId,
    String statusFilter = '',
    WarehouseStocktakeDataSource? source,
    String permissionsVersion = '',
    bool? canRecordOverride,
    bool? canApproveOverride,
  }) async {
    if (source != null) dataSource = source;
    if (canRecordOverride != null) canRecord = canRecordOverride;
    if (canApproveOverride != null) canApprove = canApproveOverride;
    final src = dataSource;
    if (src == null) {
      status = WarehouseStocktakeStatus.unconfigured;
      errorMessage = kWarehouseStocktakesUnconfiguredMsg;
      notifyListeners();
      return;
    }
    if (activeOrgId.isNotEmpty &&
        (activeOrgId != orgId ||
            (activePermissionsVersion.isNotEmpty &&
                permissionsVersion.isNotEmpty &&
                activePermissionsVersion != permissionsVersion))) {
      clearOnContextChange(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
      );
    } else if (permissionsVersion.isNotEmpty) {
      activePermissionsVersion = permissionsVersion;
    }
    final epoch = _contextEpoch;
    final reqSeq = ++_seq;
    activeOrgId = orgId;
    status = WarehouseStocktakeStatus.loading;
    errorMessage = '';
    notifyListeners();
    try {
      final rows = await src.listStocktakes(orgId: orgId, statusFilter: statusFilter);
      if (epoch != _contextEpoch || reqSeq != _seq || activeOrgId != orgId) return;
      if (rows.any((r) => r.orgId != orgId)) {
        clearOnRevocation();
        return;
      }
      if (activePermissionsVersion.isNotEmpty &&
          rows.any(
            (r) =>
                r.permissionsVersion.isNotEmpty &&
                r.permissionsVersion != activePermissionsVersion,
          )) {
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
      if (epoch != _contextEpoch || reqSeq != _seq || activeOrgId != orgId) return;
      if (err.statusCode == 401 || err.statusCode == 403) {
        clearOnRevocation(message: err.message, traceId: err.traceId);
      } else {
        status = WarehouseStocktakeStatus.error;
        errorMessage = err.message;
        supportRef = err.traceId;
        notifyListeners();
      }
    }
  }

  Future<void> selectSheet(String stocktakeId) async {
    final src = dataSource;
    if (src == null) return;
    final epoch = _contextEpoch;
    final reqSeq = ++_seq;
    final orgId = activeOrgId;
    try {
      final rec = await src.getStocktake(orgId: orgId, stocktakeId: stocktakeId);
      if (epoch != _contextEpoch || reqSeq != _seq || activeOrgId != orgId) return;
      if (rec.orgId != orgId) {
        clearOnRevocation();
        return;
      }
      if (activePermissionsVersion.isNotEmpty &&
          rec.permissionsVersion.isNotEmpty &&
          rec.permissionsVersion != activePermissionsVersion) {
        clearOnRevocation();
        return;
      }
      selected = rec;
      historyOpen = false;
      if (rec.rawQtyMicro != null &&
          pendingAction?.action == 'record_count' &&
          pendingAction?.stocktakeId == stocktakeId) {
        pendingAction = null;
      }
      notifyListeners();
    } on StocktakeFailure catch (err) {
      if (epoch != _contextEpoch || reqSeq != _seq || activeOrgId != orgId) return;
      if (err.statusCode == 401 || err.statusCode == 403) {
        clearOnRevocation(message: err.message, traceId: err.traceId);
      } else {
        errorMessage = err.message;
        supportRef = err.traceId;
        notifyListeners();
      }
    }
  }

  Future<void> recordCount({
    required String stocktakeId,
    required String rawQtyMicro,
    required String idempotencyKey,
  }) async {
    final src = dataSource;
    if (src == null || !canRecord) return;
    if (src is! WarehouseStocktakeCountWriter) {
      errorMessage = 'Источник не поддерживает запись факта пересчёта.';
      notifyListeners();
      return;
    }
    final writer = src as WarehouseStocktakeCountWriter;
    final trimmed = rawQtyMicro.trim();
    if (!_kNonNegIntRe.hasMatch(trimmed)) {
      errorMessage = kWarehouseStocktakesInvalidQtyMsg;
      notifyListeners();
      return;
    }
    final epoch = _contextEpoch;
    final orgId = activeOrgId;
    draftRawQtyMicro = trimmed;
    errorMessage = '';
    noticeMessage = '';
    try {
      await writer.recordCount(
        orgId: orgId,
        stocktakeId: stocktakeId,
        rawQtyMicro: trimmed,
        idempotencyKey: idempotencyKey,
      );
      if (epoch != _contextEpoch || activeOrgId != orgId) return;
      pendingAction = null;
      draftRawQtyMicro = '';
      noticeMessage = 'Факт пересчёта сохранён. Ожидается проверка комиссии и главбуха.';
      await load(orgId: orgId);
      await selectSheet(stocktakeId);
    } on StocktakeFailure catch (err) {
      if (epoch != _contextEpoch || activeOrgId != orgId) return;
      if (err.unknownOutcome) {
        pendingAction = StocktakePendingAction(
          action: 'record_count',
          stocktakeId: stocktakeId,
          idempotencyKey: idempotencyKey,
          rawQtyMicro: trimmed,
        );
      } else if ((err.statusCode == 401 || err.statusCode == 403) &&
          err.code != 'aifina.auth.sod_conflict') {
        clearOnRevocation(message: err.message, traceId: err.traceId);
        return;
      }
      errorMessage = err.message;
      supportRef = err.traceId;
      notifyListeners();
    }
  }

  Future<void> approve({
    required String stocktakeId,
    required String idempotencyKey,
  }) async {
    final src = dataSource;
    if (src == null || !canApprove) return;
    final epoch = _contextEpoch;
    final orgId = activeOrgId;
    errorMessage = '';
    noticeMessage = '';
    try {
      await src.approveStocktake(
        orgId: orgId,
        stocktakeId: stocktakeId,
        idempotencyKey: idempotencyKey,
      );
      if (epoch != _contextEpoch || activeOrgId != orgId) return;
      pendingAction = null;
      noticeMessage = 'Списание подтверждено.';
      await load(orgId: orgId);
      await selectSheet(stocktakeId);
    } on StocktakeFailure catch (err) {
      if (epoch != _contextEpoch || activeOrgId != orgId) return;
      if (err.unknownOutcome) {
        pendingAction = StocktakePendingAction(
          action: 'approve',
          stocktakeId: stocktakeId,
          idempotencyKey: idempotencyKey,
        );
      } else if ((err.statusCode == 401 || err.statusCode == 403) &&
          err.code != 'aifina.auth.sod_conflict') {
        clearOnRevocation(message: err.message, traceId: err.traceId);
        return;
      }
      errorMessage = err.message;
      supportRef = err.traceId;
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
    this.onStartNewStocktake,
    this.onCloseDetail,
    this.rowFocusFor,
  });

  final WarehouseStocktakeController controller;
  final VoidCallback onOpenStockSection;
  final VoidCallback? onStartNewStocktake;
  final VoidCallback? onCloseDetail;
  final FocusNode Function(String stocktakeId)? rowFocusFor;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final children = <Widget>[
          const Text(
            'Инвентаризация · Внести факт',
            key: ValueKey('warehouse_stocktakes_heading'),
            softWrap: true,
          ),
          Text(
            'Допуск: inventory.stocktake.record — ${controller.canRecord ? 'да' : 'нет'}'
            ' · inventory.stocktake.approve_writeoff — ${controller.canApprove ? 'да' : 'нет'}',
            key: const ValueKey('warehouse_stocktakes_abilities'),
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
                    onPressed: () => pending.action == 'record_count'
                        ? controller.recordCount(
                            stocktakeId: pending.stocktakeId,
                            rawQtyMicro: pending.rawQtyMicro ?? controller.draftRawQtyMicro,
                            idempotencyKey: pending.idempotencyKey,
                          )
                        : controller.approve(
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
            AfCard(
              key: const ValueKey('warehouse_stocktakes_forbidden'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    controller.errorMessage.isEmpty
                        ? kWarehouseStocktakesForbiddenMsg
                        : controller.errorMessage,
                    softWrap: true,
                  ),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          );
        } else if (controller.status == WarehouseStocktakeStatus.empty) {
          children.add(
            AfCard(
              key: const ValueKey('warehouse_stocktakes_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text(kWarehouseStocktakesEmptyMsg, softWrap: true),
                  AfButton(
                    key: const ValueKey('warehouse_stocktake_start_btn'),
                    onPressed: controller.canRecord ? onStartNewStocktake : null,
                    child: const Text(kWarehouseStocktakesEmptyActionLabel),
                  ),
                ],
              ),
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
          if (controller.noticeMessage.isNotEmpty) {
            children.add(
              Text(
                controller.noticeMessage,
                key: const ValueKey('warehouse_stocktakes_notice'),
                softWrap: true,
              ),
            );
          }
          for (final item in controller.items) {
            children.add(
              AfButton(
                key: ValueKey('warehouse_stocktake_row_${item.stocktakeId}'),
                focusNode: rowFocusFor?.call(item.stocktakeId),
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
            final shortage = sel.shortageQtyMicro;
            children.add(
              AfCard(
                key: ValueKey('warehouse_stocktake_detail_${sel.stocktakeId}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 4,
                  children: [
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        Text('Версия: V${sel.revision} · ${sel.status}', softWrap: true),
                        AfButton(
                          key: const ValueKey('warehouse_stocktake_history_btn'),
                          onPressed: controller.openCommissionHistory,
                          child: const Text('История комиссии'),
                        ),
                        if (onCloseDetail != null)
                          AfButton(
                            key: const ValueKey('warehouse_stocktake_close_detail_btn'),
                            onPressed: onCloseDetail,
                            child: const Text('Закрыть пересчёт'),
                          ),
                      ],
                    ),
                    Text('Склад: ${sel.warehouseId}', softWrap: true),
                    Text('Метод: ${sel.method} · Счёт: ${sel.accountId}', softWrap: true),
                    Text('Учёт: ${sel.bookQtyMicro} микроед.', softWrap: true),
                    Text('Факт: ${sel.rawQtyMicro ?? "—"} микроед.', softWrap: true),
                    if (shortage != null)
                      Text(
                        'Недостача: $shortage микроед.',
                        key: const ValueKey('warehouse_stocktake_shortage'),
                        softWrap: true,
                      ),
                    Text(
                      sel.expectedDecisionLabel,
                      key: const ValueKey('warehouse_stocktake_expected_decision'),
                      softWrap: true,
                    ),
                    Text('Комиссия: ${sel.members.join(", ")}', softWrap: true),
                    Text('Автор: ${sel.recorder ?? "—"}', softWrap: true),
                    Text('Утвердил: ${sel.approverUserId ?? "—"}', softWrap: true),
                    Text('Проводка: ${sel.postingEntryId ?? "—"}', softWrap: true),
                    Text(
                      'Причина возврата: ${sel.returnReason ?? sel.previousReturnReason ?? "—"}',
                      softWrap: true,
                    ),
                    if (sel.supersededByStocktakeId != null)
                      Text(
                        'Заменена версией ${sel.supersededByStocktakeId}. Требуется новое подтверждение.',
                        key: const ValueKey('warehouse_stocktake_superseded_note'),
                        softWrap: true,
                      ),
                    if (controller.canRecord &&
                        sel.status == 'OPEN' &&
                        sel.rawQtyMicro == null &&
                        sel.supersededByStocktakeId == null) ...[
                      AfTextField(
                        key: const ValueKey('warehouse_stocktake_raw_qty_field'),
                        label: 'Факт (микроед.)',
                        initialValue: controller.draftRawQtyMicro,
                        onChanged: controller.updateDraftRawQtyMicro,
                      ),
                      AfButton(
                        key: const ValueKey('warehouse_stocktake_enter_count_btn'),
                        onPressed: () => controller.recordCount(
                          stocktakeId: sel.stocktakeId,
                          rawQtyMicro: controller.draftRawQtyMicro,
                          idempotencyKey: 'record_${sel.stocktakeId}_v${sel.revision}',
                        ),
                        child: const Text('Внести факт'),
                      ),
                    ],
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
                    if (controller.historyOpen)
                      AfCard(
                        key: const ValueKey('warehouse_stocktake_history_panel'),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          spacing: 4,
                          children: [
                            AfButton(
                              key: const ValueKey('warehouse_stocktake_history_back_btn'),
                              onPressed: controller.closeCommissionHistory,
                              child: const Text('Назад к пересчёту'),
                            ),
                            Text('Актуальная версия: ${sel.stocktakeId} (V${sel.revision})', softWrap: true),
                            Text('Кворум комиссии: ${sel.attestedMembers.length}/${sel.quorum} (${sel.quorumMet ? "собран" : "не собран"})', softWrap: true),
                            Text('Подтвердили: ${sel.attestedMembers.isEmpty ? "—" : sel.attestedMembers.join(", ")}', softWrap: true),
                            if (sel.previousStocktakeId != null)
                              Text('Предыдущая версия: ${sel.previousStocktakeId}', softWrap: true),
                            if (sel.returnReason != null || sel.previousReturnReason != null)
                              Text('Основание возврата: ${sel.returnReason ?? sel.previousReturnReason}', softWrap: true),
                          ],
                        ),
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
