/// Read-only marketplace seller report & payout reconciliation view for `warehouse_marketplace`.
///
/// Covers `L53a` (`Z219`, `aifina.warehouse_marketplace.sellers` + `compare_sales`).
/// - Requires an explicitly injected [WarehouseSellersDataSource]; otherwise stays fail-closed.
/// - Viewing requires `sellers.report.read`; `sellers.report.ingest_stage` and `sellers.report.post`
///   are reported separately and never invoked here.
/// - Report status (`postingStatus`) is strictly separated from payout status (`payout.status`).
/// - Transfer of goods to a marketplace warehouse is never recognized as a sale.
/// - All money and quantities use canonical decimal strings (zero `double`/`num`).
/// - Epoch-fenced dropping of late responses from a previous org or permission version.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'warehouse_stock_view.dart' show WarehouseMoney;

const String kWarehouseSellersScreenId = 'aifina.warehouse_marketplace.sellers';
const String kWarehouseSellersActionId = 'compare_sales';
const String kWarehouseSellersUnconfiguredMsg =
    'Источник отчётов площадок не подключён. Действие «Сверить отчёт» закрыто до подтверждения источника.';
const String kWarehouseSellersForbiddenMsg =
    'Доступ к отчётам и выплатам продавца закрыт (требуется sellers.report.read). Данные очищены.';
const String kWarehouseSellersEmptyLabel = 'Выбрать площадку и загрузить отчёт';
const String kWarehouseSellersEmptyNoAccessMsg =
    'Нет отчётов площадок. Шаг «Выбрать площадку и загрузить отчёт» закрыт без права sellers.report.read.';
const String kWarehouseSellersTransferNote =
    'Статус отчёта отделён от выплаты. Передача товара на склад площадки не признаётся продажей.';
const String kWarehouseSellersIncompletePageMsg =
    'Последняя страница отчёта не подтверждена: сверка не считается окончательной.';
const String kWarehouseSellersReturnBasisNote =
    'Основание возврата и сверка выплаты открыты без повторного проведения.';

enum WarehouseSellersStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class SellerCabinetRef {
  const SellerCabinetRef({required this.id, required this.label});

  final String id;
  final String label;
}

final class SellerReportListItem {
  const SellerReportListItem({
    required this.aggregateId,
    required this.orgId,
    required this.cabinetId,
    required this.cabinetLabel,
    required this.externalReportId,
    required this.postingStatus,
    required this.payoutStatus,
    required this.periodStart,
    required this.periodEnd,
  });

  final String aggregateId;
  final String orgId;
  final String cabinetId;
  final String cabinetLabel;
  final String externalReportId;
  final String postingStatus;
  final String payoutStatus;
  final String periodStart;
  final String periodEnd;
}

final class SellerReportLine {
  const SellerReportLine({
    required this.id,
    required this.fingerprint,
    required this.operation,
    required this.qtyMicro,
    required this.netForPay,
    this.originLineId = '',
    this.buyerSegment = '',
    this.paymentStatus = '',
    this.bankOrderDate = '',
  });

  final String id;
  final String fingerprint;
  final String operation;
  final String qtyMicro;
  final WarehouseMoney netForPay;
  final String originLineId;
  final String buyerSegment;
  final String paymentStatus;
  final String bankOrderDate;

  bool get isReturn => operation == 'RETURN';
  bool get isTransfer => operation == 'TRANSFER' || operation == 'STOCK_TRANSFER';
}

final class SellerPayoutSummary {
  const SellerPayoutSummary({
    required this.expected,
    required this.settled,
    required this.residual,
    required this.status,
    required this.evidenceCount,
  });

  final WarehouseMoney expected;
  final WarehouseMoney settled;
  final WarehouseMoney residual;
  final String status;
  final int evidenceCount;
}

final class SellerReportListResponse {
  const SellerReportListResponse({
    required this.orgId,
    required this.canRead,
    required this.canIngestStage,
    required this.canPost,
    required this.allowedCabinets,
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final bool canRead;
  final bool canIngestStage;
  final bool canPost;
  final List<SellerCabinetRef> allowedCabinets;
  final bool complete;
  final String? nextCursor;
  final List<SellerReportListItem> items;
}

final class SellerReportDetailResponse {
  const SellerReportDetailResponse({
    required this.orgId,
    required this.aggregateId,
    required this.cabinetId,
    required this.externalReportId,
    required this.postingStatus,
    required this.controlForPay,
    required this.calculatedLinesNet,
    required this.reconciliationDelta,
    required this.periodStart,
    required this.periodEnd,
    required this.pageAcknowledged,
    required this.complete,
    required this.canRead,
    required this.canIngestStage,
    required this.canPost,
    required this.lines,
    required this.payout,
    this.permissionsVersion = '',
    this.documentId = '',
    this.journalEntryId = '',
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final String aggregateId;
  final String cabinetId;
  final String externalReportId;
  final String postingStatus;
  final WarehouseMoney controlForPay;
  final WarehouseMoney calculatedLinesNet;
  final WarehouseMoney reconciliationDelta;
  final String documentId;
  final String journalEntryId;
  final String periodStart;
  final String periodEnd;
  final bool pageAcknowledged;
  final String? nextCursor;
  final bool complete;
  final bool canRead;
  final bool canIngestStage;
  final bool canPost;
  final List<SellerReportLine> lines;
  final SellerPayoutSummary payout;
}

abstract interface class WarehouseSellersDataSource {
  Future<SellerReportListResponse> listReports({
    required String orgId,
    String cabinetId = '',
    String? cursor,
    int limit = 50,
  });

  Future<SellerReportDetailResponse> getReport({
    required String orgId,
    required String cabinetId,
    required String externalReportId,
  });
}

final class WarehouseSellersController extends ChangeNotifier {
  WarehouseSellersStatus status = WarehouseSellersStatus.idle;
  WarehouseSellersStatus detailStatus = WarehouseSellersStatus.idle;
  String activeOrgId = '';
  String activePermissionsVersion = '';
  String selectedCabinetId = '';
  String selectedAggregateId = '';
  String selectedExternalReportId = '';
  String selectedLineId = '';
  bool canRead = false;
  bool canIngestStage = false;
  bool canPost = false;
  bool complete = true;
  String? nextCursor;
  List<SellerCabinetRef> allowedCabinets = const [];
  List<SellerReportListItem> items = const [];
  SellerReportDetailResponse? detail;
  bool basisOpen = false;
  bool basisDenied = false;
  String errorMessage = '';
  String detailErrorMessage = '';
  String supportRef = '';
  int _contextEpoch = 0;
  int _listReqSeq = 0;
  int _detailReqSeq = 0;

  bool get hasDetailOpen => selectedAggregateId.isNotEmpty || detail != null;
  bool get hasBasisOpen => basisOpen && selectedLineId.isNotEmpty;
  bool get canSelectCabinet => canRead;

  SellerReportLine? get selectedLine {
    final d = detail;
    if (d == null || selectedLineId.isEmpty) return null;
    for (final line in d.lines) {
      if (line.id == selectedLineId) return line;
    }
    return null;
  }

  void _emit(VoidCallback? onChanged) {
    notifyListeners();
    onChanged?.call();
  }

  void markUnconfigured({VoidCallback? onChanged}) {
    _contextEpoch++;
    _wipeAll();
    status = WarehouseSellersStatus.unconfigured;
    errorMessage = kWarehouseSellersUnconfiguredMsg;
    _emit(onChanged);
  }

  void _wipeAll() {
    items = const [];
    allowedCabinets = const [];
    detail = null;
    selectedCabinetId = '';
    selectedAggregateId = '';
    selectedExternalReportId = '';
    selectedLineId = '';
    basisOpen = false;
    basisDenied = false;
    canRead = false;
    canIngestStage = false;
    canPost = false;
    complete = true;
    nextCursor = null;
    detailStatus = WarehouseSellersStatus.idle;
    detailErrorMessage = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
    VoidCallback? onChanged,
  }) {
    _contextEpoch++;
    activeOrgId = orgId;
    activePermissionsVersion = permissionsVersion;
    _wipeAll();
    status = WarehouseSellersStatus.idle;
    errorMessage = '';
    supportRef = '';
    _emit(onChanged);
  }

  void clearOnRevocation({
    String message = kWarehouseSellersForbiddenMsg,
    String traceId = '',
    VoidCallback? onChanged,
  }) {
    _contextEpoch++;
    _wipeAll();
    status = WarehouseSellersStatus.forbidden;
    errorMessage = message;
    supportRef = traceId;
    _emit(onChanged);
  }

  void closeReturnBasis({VoidCallback? onChanged}) {
    basisOpen = false;
    basisDenied = false;
    selectedLineId = '';
    _emit(onChanged);
  }

  void closeDetail({VoidCallback? onChanged}) {
    _detailReqSeq++;
    detail = null;
    selectedAggregateId = '';
    selectedExternalReportId = '';
    selectedLineId = '';
    basisOpen = false;
    basisDenied = false;
    detailStatus = WarehouseSellersStatus.idle;
    detailErrorMessage = '';
    _emit(onChanged);
  }

  void openReturnBasis(
    SellerReportLine line, {
    bool allowBasis = true,
    VoidCallback? onChanged,
  }) {
    selectedLineId = line.id;
    basisOpen = true;
    basisDenied = !allowBasis;
    _emit(onChanged);
  }

  Future<void> loadReports(
    WarehouseSellersDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    String cabinetId = '',
    bool loadMore = false,
    VoidCallback? onChanged,
  }) async {
    if (source == null) {
      markUnconfigured(onChanged: onChanged);
      return;
    }
    if (activeOrgId != orgId ||
        (activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            activePermissionsVersion != permissionsVersion)) {
      clearOnContextChange(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
      );
    } else if (permissionsVersion.isNotEmpty) {
      activePermissionsVersion = permissionsVersion;
    }
    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;
    final epoch = _contextEpoch;
    final seq = ++_listReqSeq;
    status = loadMore
        ? WarehouseSellersStatus.loadingMore
        : WarehouseSellersStatus.loading;
    errorMessage = '';
    _emit(onChanged);

    try {
      final resp = await source.listReports(
        orgId: orgId,
        cabinetId: cabinetId,
        cursor: cursor,
      );
      if (epoch != _contextEpoch || seq != _listReqSeq || activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnRevocation(
          message: 'Ответ по отчётам площадки относится к другой организации и отклонён.',
          onChanged: onChanged,
        );
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != activePermissionsVersion) {
        clearOnRevocation(onChanged: onChanged);
        return;
      }
      if (!resp.canRead) {
        clearOnRevocation(onChanged: onChanged);
        return;
      }
      final byId = <String, SellerReportListItem>{
        if (loadMore)
          for (final prev in items) prev.aggregateId: prev,
      };
      for (final row in resp.items) {
        if (row.orgId == orgId) byId[row.aggregateId] = row;
      }
      items = byId.values.toList(growable: false);
      allowedCabinets = List.unmodifiable(resp.allowedCabinets);
      canRead = resp.canRead;
      canIngestStage = resp.canIngestStage;
      canPost = resp.canPost;
      complete = resp.complete;
      nextCursor = resp.nextCursor;
      selectedCabinetId = cabinetId;
      status = items.isEmpty && complete
          ? WarehouseSellersStatus.empty
          : WarehouseSellersStatus.ok;
      errorMessage = '';
      supportRef = '';
      _emit(onChanged);
    } catch (e) {
      if (epoch != _contextEpoch || seq != _listReqSeq || activeOrgId != orgId) {
        return;
      }
      if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
        clearOnRevocation(traceId: e.traceId, onChanged: onChanged);
        return;
      }
      status = WarehouseSellersStatus.error;
      errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось загрузить отчёты площадок.';
      supportRef = e is ProblemDetails ? e.traceId : '';
      _emit(onChanged);
    }
  }

  Future<void> selectReport(
    WarehouseSellersDataSource? source, {
    required SellerReportListItem item,
    required String orgId,
    required String permissionsVersion,
    VoidCallback? onChanged,
  }) async {
    if (source == null) {
      markUnconfigured(onChanged: onChanged);
      return;
    }
    if (activeOrgId != orgId) {
      clearOnContextChange(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
      );
    }
    final epoch = _contextEpoch;
    final seq = ++_detailReqSeq;
    selectedAggregateId = item.aggregateId;
    selectedCabinetId = item.cabinetId;
    selectedExternalReportId = item.externalReportId;
    basisOpen = false;
    basisDenied = false;
    selectedLineId = '';
    detail = null;
    detailStatus = WarehouseSellersStatus.loading;
    detailErrorMessage = '';
    _emit(onChanged);

    try {
      final resp = await source.getReport(
        orgId: orgId,
        cabinetId: item.cabinetId,
        externalReportId: item.externalReportId,
      );
      if (epoch != _contextEpoch ||
          seq != _detailReqSeq ||
          activeOrgId != orgId ||
          selectedAggregateId != item.aggregateId) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnRevocation(
          message: 'Детали отчёта относятся к другой организации и отклонены.',
          onChanged: onChanged,
        );
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != activePermissionsVersion) {
        clearOnRevocation(onChanged: onChanged);
        return;
      }
      if (!resp.canRead) {
        clearOnRevocation(onChanged: onChanged);
        return;
      }
      detail = resp;
      canIngestStage = resp.canIngestStage;
      canPost = resp.canPost;
      detailStatus = WarehouseSellersStatus.ok;
      detailErrorMessage = '';
      _emit(onChanged);
    } catch (e) {
      if (epoch != _contextEpoch || seq != _detailReqSeq || activeOrgId != orgId) {
        return;
      }
      if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
        clearOnRevocation(traceId: e.traceId, onChanged: onChanged);
        return;
      }
      detailStatus = WarehouseSellersStatus.error;
      detailErrorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось загрузить детали отчёта. Сверка остановлена.';
      supportRef = e is ProblemDetails ? e.traceId : '';
      _emit(onChanged);
    }
  }
}

final class WarehouseSellersView extends StatelessWidget {
  const WarehouseSellersView({
    super.key,
    required this.controller,
    required this.onReload,
    required this.onLoadMore,
    required this.onSelectCabinet,
    required this.onCompareReport,
    required this.onCloseDetail,
    required this.onOpenReturnBasis,
    required this.onCloseReturnBasis,
    required this.onOpenStockSection,
    this.rowFocusFor,
  });

  final WarehouseSellersController controller;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onSelectCabinet;
  final ValueChanged<SellerReportListItem> onCompareReport;
  final VoidCallback onCloseDetail;
  final ValueChanged<SellerReportLine> onOpenReturnBasis;
  final VoidCallback onCloseReturnBasis;
  final VoidCallback onOpenStockSection;
  final FocusNode Function(String aggregateId)? rowFocusFor;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final st = controller.status;
        return AfCard(
          key: const ValueKey('warehouse_section_sellers'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 8,
            children: [
              const Text(
                'Площадки · Сверить отчёт',
                key: ValueKey('warehouse_sellers_heading'),
                softWrap: true,
              ),
              const Text(kWarehouseSellersTransferNote, softWrap: true),
              Text(
                'Допуск: sellers.report.read — ${controller.canRead ? 'да' : 'нет'}'
                ' · sellers.report.ingest_stage — ${controller.canIngestStage ? 'да' : 'нет'}'
                ' · sellers.report.post — ${controller.canPost ? 'да' : 'нет'}',
                key: const ValueKey('warehouse_sellers_abilities'),
                softWrap: true,
              ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  AfButton(
                    key: const ValueKey('warehouse_sellers_reload_btn'),
                    onPressed: onReload,
                    child: const Text('Обновить отчёты'),
                  ),
                  AfButton(
                    key: const ValueKey('warehouse_go_stock_btn'),
                    onPressed: onOpenStockSection,
                    child: const Text('Перейти к «Остатки»'),
                  ),
                ],
              ),
              if (st == WarehouseSellersStatus.unconfigured)
                Text(
                  controller.errorMessage,
                  key: const ValueKey('warehouse_sellers_unconfigured'),
                  softWrap: true,
                ),
              if (st == WarehouseSellersStatus.loading ||
                  st == WarehouseSellersStatus.loadingMore)
                const Text(
                  'Загрузка отчётов площадок…',
                  key: ValueKey('warehouse_sellers_loading'),
                  softWrap: true,
                ),
              if (st == WarehouseSellersStatus.forbidden ||
                  st == WarehouseSellersStatus.error)
                AfCard(
                  key: const ValueKey('warehouse_sellers_error'),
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
              if (st == WarehouseSellersStatus.empty)
                AfCard(
                  key: const ValueKey('warehouse_sellers_empty'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 6,
                    children: [
                      Text(
                        controller.canSelectCabinet
                            ? 'Отчёты продавца не загружены.'
                            : kWarehouseSellersEmptyNoAccessMsg,
                        softWrap: true,
                      ),
                      AfButton(
                        key: const ValueKey('warehouse_sellers_select_cabinet_btn'),
                        onPressed: controller.canSelectCabinet ? onSelectCabinet : null,
                        child: const Text(kWarehouseSellersEmptyLabel),
                      ),
                    ],
                  ),
                ),
              if (st != WarehouseSellersStatus.forbidden) ...[
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('warehouse_seller_row_${item.aggregateId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${item.cabinetLabel} · ${item.externalReportId} · ${item.periodStart}–${item.periodEnd}',
                          softWrap: true,
                        ),
                        Text(
                          'Статус отчёта: ${item.postingStatus} · Статус выплаты: ${item.payoutStatus}',
                          softWrap: true,
                        ),
                        AfButton(
                          key: ValueKey('warehouse_seller_compare_${item.aggregateId}'),
                          focusNode: rowFocusFor?.call(item.aggregateId),
                          onPressed: () => onCompareReport(item),
                          child: const Text('Сверить отчёт'),
                        ),
                      ],
                    ),
                  ),
                if (controller.nextCursor != null &&
                    st != WarehouseSellersStatus.loading &&
                    st != WarehouseSellersStatus.loadingMore)
                  AfButton(
                    key: const ValueKey('warehouse_sellers_load_more_btn'),
                    onPressed: onLoadMore,
                    child: const Text('Показать ещё отчёты'),
                  ),
                if (controller.hasDetailOpen) _detailCard(),
              ],
            ],
          ),
        );
      },
    );
  }

  Widget _detailCard() {
    final d = controller.detail;
    return AfCard(
      key: ValueKey('warehouse_seller_detail_${controller.selectedAggregateId}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              Text(
                'Отчёт ${controller.selectedExternalReportId}',
                key: const ValueKey('warehouse_seller_detail_heading'),
                softWrap: true,
              ),
              AfButton(
                key: const ValueKey('warehouse_seller_close_detail_btn'),
                onPressed: onCloseDetail,
                child: const Text('Закрыть отчёт'),
              ),
            ],
          ),
          if (controller.detailStatus == WarehouseSellersStatus.loading)
            const Text('Загрузка строк отчёта…', softWrap: true),
          if (controller.detailStatus == WarehouseSellersStatus.error)
            Text(
              controller.detailErrorMessage,
              key: const ValueKey('warehouse_seller_detail_error'),
              softWrap: true,
            ),
          if (d != null) ...[
            if (!d.complete || d.nextCursor != null)
              const Text(
                kWarehouseSellersIncompletePageMsg,
                key: ValueKey('warehouse_seller_incomplete_warning'),
                softWrap: true,
              ),
            Text('Статус отчёта: ${d.postingStatus}', softWrap: true),
            Text('Итог отчёта: ${d.controlForPay.display}', key: const ValueKey('warehouse_seller_control_total'), softWrap: true),
            Text('По строкам: ${d.calculatedLinesNet.display}', softWrap: true),
            Text('Расхождение отчёта: ${d.reconciliationDelta.display}', softWrap: true),
            AfCard(
              key: const ValueKey('warehouse_seller_payout_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 2,
                children: [
                  Text('Статус выплаты: ${d.payout.status}', softWrap: true),
                  Text('Ожидалось к выплате: ${d.payout.expected.display}', softWrap: true),
                  Text('Подтверждено выплатой: ${d.payout.settled.display}', key: const ValueKey('warehouse_seller_payout_settled'), softWrap: true),
                  Text('Остаток выплаты: ${d.payout.residual.display}', key: const ValueKey('warehouse_seller_payout_residual'), softWrap: true),
                ],
              ),
            ),
            for (final line in d.lines)
              AfCard(
                key: ValueKey('warehouse_seller_line_${line.id}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 2,
                  children: [
                    Text(
                      '${line.operation} · ${line.netForPay.display} · qty ${line.qtyMicro}',
                      softWrap: true,
                    ),
                    if (line.isTransfer)
                      const Text(
                        'Передача на склад площадки — не признана продажей.',
                        softWrap: true,
                      ),
                    if (line.isReturn)
                      AfButton(
                        key: ValueKey('warehouse_seller_open_return_${line.id}'),
                        onPressed: () => onOpenReturnBasis(line),
                        child: const Text('Открыть основание возврата'),
                      ),
                  ],
                ),
              ),
            if (controller.hasBasisOpen) _returnBasisCard(d),
          ],
        ],
      ),
    );
  }

  Widget _returnBasisCard(SellerReportDetailResponse d) {
    final line = controller.selectedLine;
    return AfCard(
      key: const ValueKey('warehouse_seller_return_basis_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          AfButton(
            key: const ValueKey('warehouse_seller_return_basis_back_btn'),
            onPressed: onCloseReturnBasis,
            child: const Text('Назад к отчёту'),
          ),
          const Text(kWarehouseSellersReturnBasisNote, softWrap: true),
          if (controller.basisDenied)
            const Text(
              'Доступ к основанию возврата закрыт. Показаны только разрешённые поля отчёта.',
              key: ValueKey('warehouse_seller_return_basis_denied'),
              softWrap: true,
            )
          else if (line != null) ...[
            Text('Исходная строка: ${line.originLineId.isEmpty ? 'не указана' : line.originLineId}', softWrap: true),
            Text('Кабинет: ${d.cabinetId} · Выплата: ${d.payout.settled.display} / остаток ${d.payout.residual.display}', softWrap: true),
          ],
        ],
      ),
    );
  }
}
