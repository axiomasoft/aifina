/// Thin Flutter view for «Налоги → Проверить расчёт» drill-down and versioned export (`J28a`).
///
/// - Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
/// - Wide (`>= 1366 px`): snapshot list and drill-down detail side-by-side.
/// - Narrow (`< 1366 px`): master/detail switch with explicit visible «Назад» button.
/// - Preserves filter query, selected row, pending attempt key, and keyboard `FocusNode`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'tax_return_export_controller.dart';

const double _kWideTaxReturnPx = 1366;

class TaxReturnExportView extends StatelessWidget {
  const TaxReturnExportView({
    super.key,
    required this.controller,
    required this.filterController,
    required this.rowFocusFor,
    required this.onRefresh,
    required this.onFilterChanged,
    required this.onSelectReturn,
    required this.onOpenRegister,
    required this.onOpenOperation,
    required this.onOpenErrors,
    required this.onExportSelected,
    required this.onReconcilePending,
    required this.onOpenArchive,
    required this.onBack,
    this.onSelectModePeriod,
    this.isWideOverride,
    this.filingSlot,
    this.receiptsSlot,
  });

  final TaxReturnExportController controller;
  final TextEditingController filterController;
  final FocusNode Function(String returnId) rowFocusFor;
  final VoidCallback onRefresh;
  final ValueChanged<String> onFilterChanged;
  final ValueChanged<String> onSelectReturn;
  final void Function(TaxReturnSnapshotItem item, TaxReturnRegisterLink reg) onOpenRegister;
  final ValueChanged<TaxReturnRegisterLink> onOpenOperation;
  final ValueChanged<TaxReturnSnapshotItem> onOpenErrors;
  final VoidCallback onExportSelected;
  final VoidCallback onReconcilePending;
  final VoidCallback onOpenArchive;
  final VoidCallback onBack;
  final VoidCallback? onSelectModePeriod;
  final bool? isWideOverride;
  final Widget? filingSlot;
  final Widget? receiptsSlot;

  @override
  Widget build(BuildContext context) {
    final isWide = isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideTaxReturnPx;
    final hasDetail = controller.detailPanel != TaxReturnDetailPanel.none;
    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            event.logicalKey == LogicalKeyboardKey.escape &&
            hasDetail) {
          onBack();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        key: const ValueKey('tax_return_export_view'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          _headerCard(),
          if (controller.errorMessage.isNotEmpty) _errorBanner(),
          if (controller.pendingExport != null) _pendingBanner(controller.pendingExport!),
          if (controller.activeExport != null) _exportBanner(controller.activeExport!),
          if (hasDetail && !isWide)
            _detailPanel(isNarrow: true)
          else if (isWide)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 12,
              children: [
                Expanded(flex: 3, child: _listSection()),
                Expanded(flex: 2, child: _detailPanel(isNarrow: false)),
              ],
            )
          else
            _listSection(),
          if (filingSlot != null) filingSlot!,
          if (receiptsSlot != null) receiptsSlot!,
        ],
      ),
    );
  }

  Widget _headerCard() {
    final sel = controller.selectedSnapshot;
    return AfCard(
      key: const ValueKey('tax_return_header_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                sel == null
                    ? 'Налоги · Проверить расчёт · срез не выбран'
                    : 'Налоги · ${sel.label} · ${sel.reportingPeriod} · ${sel.monthSlice} · '
                        '${sel.ruleRevision} · ${sel.taxAmount.display}',
                key: const ValueKey('tax_return_header_summary'),
                softWrap: true,
              ),
              if (sel != null)
                Text(
                  'Отпечаток заголовка: ${sel.contentSha256}',
                  key: const ValueKey('tax_return_header_digest'),
                  softWrap: true,
                ),
            ],
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('tax_return_refresh_btn'),
                onPressed: onRefresh,
                child: const Text('Обновить список'),
              ),
              AfButton(
                key: const ValueKey('tax_return_export_btn'),
                primary: true,
                onPressed: sel == null || controller.exporting ? null : onExportSelected,
                child: Text(sel?.isHistorical == true ? 'Скачать историю' : 'Выгрузить файл'),
              ),
              AfButton(
                key: const ValueKey('tax_return_archive_btn'),
                onPressed: onOpenArchive,
                child: const Text('Путь к архиву'),
              ),
            ],
          ),
          AfTextField(
            key: const ValueKey('tax_return_filter_input'),
            controller: filterController,
            label: 'Фильтр версий (R1, R2, срез, правило)',
            onChanged: onFilterChanged,
          ),
        ],
      ),
    );
  }

  Widget _errorBanner() => AfCard(
    key: const ValueKey('tax_return_error_banner'),
    child: Text(
      '${controller.errorCode}: ${controller.errorMessage}'
      '${controller.supportRef.isNotEmpty ? ' (код обращения: ${controller.supportRef})' : ''}',
      softWrap: true,
    ),
  );

  Widget _pendingBanner(TaxReturnPendingExport pending) => AfCard(
    key: const ValueKey('tax_return_pending_banner'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          'Исход выгрузки не подтверждён (${pending.errorCode}). Ключ: ${pending.attemptKey}',
          softWrap: true,
        ),
        AfButton(
          key: const ValueKey('tax_return_reconcile_btn'),
          onPressed: controller.exporting ? null : onReconcilePending,
          child: const Text('Сверить по ключу'),
        ),
      ],
    ),
  );

  Widget _exportBanner(TaxReturnExportArtifact artifact) => AfCard(
    key: const ValueKey('tax_return_export_banner'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          artifact.historical
              ? 'Исторический файл ${artifact.aggregateId} (${artifact.status.wire}) — '
                  'только чтение, без подготовки подписи.'
              : 'Файл ${artifact.aggregateId} (${artifact.status.wire}) — '
                  'скачивание не даёт права подписи и не открывает архив.',
          softWrap: true,
        ),
        Text(
          'Отпечаток файла: ${artifact.contentSha256}',
          key: const ValueKey('tax_return_export_digest'),
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _listSection() {
    final rows = controller.filteredSnapshots;
    if (rows.isEmpty) {
      final isForbidden = controller.status == TaxReturnViewStatus.forbidden;
      final isFilteredEmpty = !isForbidden && controller.filterQuery.trim().isNotEmpty;
      return AfCard(
        key: const ValueKey('tax_return_empty_card'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 6,
          children: [
            Text(
              isForbidden
                  ? kTaxReturnForbiddenMsg
                  : (isFilteredEmpty
                        ? 'По фильтру снимки расчёта не найдены.'
                        : 'Снимки расчёта не найдены.'),
              softWrap: true,
            ),
            if (!isForbidden && !isFilteredEmpty)
              AfButton(
                key: const ValueKey('tax_return_select_mode_period_btn'),
                onPressed: onSelectModePeriod ?? onRefresh,
                child: const Text('Выбрать режим и период'),
              ),
          ],
        ),
      );
    }
    return Column(
      key: const ValueKey('tax_return_list'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [for (final item in rows) _rowCard(item)],
    );
  }

  Widget _rowCard(TaxReturnSnapshotItem item) {
    final selected = controller.selectedReturnId == item.returnId;
    final firstReg = item.registers.isEmpty ? null : item.registers.first;
    return Focus(
      focusNode: rowFocusFor(item.returnId),
      child: AfCard(
        key: ValueKey('tax_return_row_${item.returnId}'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 4,
          children: [
            Text(
              '${selected ? '▸ ' : ''}${item.label} · ${item.status.wire} · '
              'База: ${item.baseAmount.display} · Налог: ${item.taxAmount.display}'
              '${item.deltaFromPrevious != null ? ' · Дельта: ${item.deltaFromPrevious!.display}' : ''}',
              softWrap: true,
            ),
            Text(
              'Срез: ${item.monthSlice} · Правило: ${item.ruleRevision}'
              '${item.receiptId.isNotEmpty ? ' · Квитанция: ${item.receiptId}' : ''}',
              softWrap: true,
            ),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                AfButton(
                  key: ValueKey('tax_return_select_${item.returnId}'),
                  primary: selected,
                  onPressed: () => onSelectReturn(item.returnId),
                  child: const Text('Выбрать'),
                ),
                if (firstReg != null)
                  AfButton(
                    key: ValueKey('tax_return_register_btn_${item.returnId}'),
                    onPressed: () => onOpenRegister(item, firstReg),
                    child: const Text('К регистру'),
                  ),
                if (item.issues.isNotEmpty)
                  AfButton(
                    key: ValueKey('tax_return_errors_btn_${item.returnId}'),
                    onPressed: () => onOpenErrors(item),
                    child: Text('Ошибки (${item.issues.length})'),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _detailPanel({required bool isNarrow}) {
    final backBtn = AfButton(
      key: const ValueKey('tax_return_back_btn'),
      onPressed: onBack,
      child: const Text('Назад'),
    );
    switch (controller.detailPanel) {
      case TaxReturnDetailPanel.none:
        return const AfCard(
          key: ValueKey('tax_return_detail_placeholder'),
          child: Text('Выберите версию расчёта, регистр, ошибки или путь к архиву.', softWrap: true),
        );
      case TaxReturnDetailPanel.register:
        final reg = controller.selectedRegister;
        if (reg == null) return AfCard(child: backBtn);
        return AfCard(
          key: const ValueKey('tax_return_register_panel'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              if (isNarrow) backBtn,
              Text('Регистр: ${reg.title} (${reg.registerId})', softWrap: true),
              Text('Правило: ${reg.ruleCode} · Интервал: ${reg.periodSlice}', softWrap: true),
              Text('База: ${reg.baseAmount.display} · Налог: ${reg.taxAmount.display}', softWrap: true),
              Wrap(
                spacing: 8,
                children: [
                  AfButton(
                    key: const ValueKey('tax_return_operation_btn'),
                    primary: true,
                    onPressed: () => onOpenOperation(reg),
                    child: const Text('К операции'),
                  ),
                  if (!isNarrow) backBtn,
                ],
              ),
            ],
          ),
        );
      case TaxReturnDetailPanel.operation:
        final reg = controller.selectedRegister;
        if (reg == null) return AfCard(child: backBtn);
        if (controller.operationDenied || !reg.operationAccessible) {
          return AfCard(
            key: const ValueKey('tax_return_operation_panel'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 6,
              children: [
                backBtn,
                const Text(
                  'Доступ к первичному документу закрыт. Показан только разрешённый уровень регистра.',
                  key: ValueKey('tax_return_operation_denied'),
                  softWrap: true,
                ),
              ],
            ),
          );
        }
        return AfCard(
          key: const ValueKey('tax_return_operation_panel'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              backBtn,
              Text('Операция: ${reg.operationLabel} (${reg.operationId})', softWrap: true),
              Text('Регистр-источник: ${reg.registerId} · Сумма: ${reg.baseAmount.display}', softWrap: true),
            ],
          ),
        );
      case TaxReturnDetailPanel.errors:
        final sel = controller.selectedSnapshot;
        return AfCard(
          key: const ValueKey('tax_return_errors_panel'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              backBtn,
              const Text('Ошибки формирования и контроля', softWrap: true),
              if (sel != null)
                for (final issue in sel.issues)
                  Text(
                    '[${issue.kind.name}] ${issue.code} (${issue.section}): ${issue.message}',
                    key: ValueKey('tax_return_issue_${issue.code}'),
                    softWrap: true,
                  ),
              if (controller.errorMessage.isNotEmpty)
                Text('${controller.errorCode}: ${controller.errorMessage}', softWrap: true),
            ],
          ),
        );
      case TaxReturnDetailPanel.archive:
        final summary = controller.archiveSummary;
        return AfCard(
          key: const ValueKey('tax_return_archive_panel'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              backBtn,
              const Text('Отдельный путь к архиву (doc.archive.export_93nk)', softWrap: true),
              if (summary != null)
                Text(
                  'Архив ${summary.archiveId}: оригиналов ${summary.originalCount}, '
                  '${summary.totalMinor.isEmpty ? 'сумма не указана' : 'итого ${summary.totalMinor} коп. ${summary.currency}'}',
                  key: const ValueKey('tax_return_archive_summary'),
                  softWrap: true,
                ),
              if (controller.archiveErrorMessage.isNotEmpty)
                Text(
                  '${controller.archiveErrorCode}: ${controller.archiveErrorMessage}',
                  key: const ValueKey('tax_return_archive_error'),
                  softWrap: true,
                ),
            ],
          ),
        );
    }
  }
}
