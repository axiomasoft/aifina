/// Thin Flutter view for month-close readiness inspection and drill-down (`J09a`).
///
/// - Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
/// - Wide (`>= 1366 px`): findings list and drill-down detail side-by-side.
/// - Narrow (`< 1366 px`): master/detail switch with explicit visible «Назад» button.
/// - Preserves filter, selected row, and keyboard `FocusNode` on return from drill-down.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'month_close_readiness_controller.dart';

const double _kWideReadinessPx = 1366;

class MonthCloseReadinessView extends StatelessWidget {
  const MonthCloseReadinessView({
    super.key,
    required this.controller,
    required this.filterController,
    required this.rowFocusFor,
    required this.onCheckReadiness,
    required this.onSelectBook,
    required this.onFilterChanged,
    required this.onSourceFilterChanged,
    required this.onOpenFinding,
    required this.onSelectCandidate,
    required this.onBackFromDrilldown,
    required this.onExport,
    required this.onReconcilePending,
    required this.onOpenHelp,
    this.onSelectPeriod,
    this.onOpenDecision,
    this.isWideOverride,
  });

  final MonthCloseReadinessController controller;
  final TextEditingController filterController;
  final FocusNode Function(String findingKey) rowFocusFor;
  final VoidCallback onCheckReadiness;
  final void Function(String code, String title) onSelectBook;
  final ValueChanged<String> onFilterChanged;
  final ValueChanged<McSourceFilter> onSourceFilterChanged;
  final ValueChanged<McFindingItem> onOpenFinding;
  final void Function(McFindingItem finding, String candidateId) onSelectCandidate;
  final VoidCallback onBackFromDrilldown;
  final ValueChanged<String> onExport;
  final VoidCallback onReconcilePending;
  final VoidCallback onOpenHelp;
  final VoidCallback? onSelectPeriod;
  final void Function(McFindingItem finding, McDrilldownDetail? detail)? onOpenDecision;
  final bool? isWideOverride;

  @override
  Widget build(BuildContext context) {
    final snap = controller.snapshot;
    final hasOpenDetail = controller.drilldownStatus != McDrilldownStatus.none;
    final isWide = isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideReadinessPx;
    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            event.logicalKey == LogicalKeyboardKey.escape &&
            hasOpenDetail) {
          onBackFromDrilldown();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        key: const ValueKey('mc_readiness_view'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          _headerCard(snap),
          if (controller.status == McReadinessStatus.unconfigured)
            AfCard(
              key: const ValueKey('mc_unconfigured_card'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (controller.status == McReadinessStatus.loading)
            const Text(
              'Проверка готовности месяца…',
              key: ValueKey('mc_loading_text'),
              softWrap: true,
            ),
          if (controller.status == McReadinessStatus.forbidden ||
              controller.status == McReadinessStatus.error)
            _errorCard(),
          if (snap != null && snap.sourceErrors.isNotEmpty)
            for (final err in snap.sourceErrors) _sourceErrorCard(err),
          if (controller.pendingRun != null) _pendingRunCard(controller.pendingRun!),
          if (controller.exportOutcome != null) _exportCard(controller.exportOutcome!),
          if (controller.lastRemovedKeys.isNotEmpty)
            AfCard(
              key: const ValueKey('mc_removed_notice'),
              child: Text(
                'Сняты только исправленные причины: ${controller.lastRemovedKeys.length}. Период ${controller.postingPeriod} и книга ${controller.bookTitle} сохранены.',
                softWrap: true,
              ),
            ),
          if (snap != null) _summaryBar(snap),
          if (hasOpenDetail && !isWide)
            _detailPanel(isNarrow: true)
          else if (isWide && snap != null)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 12,
              children: [
                Expanded(flex: 3, child: _listSection(snap)),
                Expanded(flex: 2, child: _detailPanel(isNarrow: false)),
              ],
            )
          else if (snap != null)
            _listSection(snap),
        ],
      ),
    );
  }

  Widget _headerCard(McReadinessSnapshot? snap) => AfCard(
    key: const ValueKey('mc_header_card'),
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
              'Закрытие месяца · ${controller.postingPeriod} · ${controller.bookTitle} (${controller.bookCode})',
              key: const ValueKey('mc_context_heading'),
              softWrap: true,
            ),
            AfButton(
              key: const ValueKey('mc_book_rsbu_btn'),
              primary: controller.bookCode == 'RSBU',
              onPressed: () => onSelectBook('RSBU', 'РСБУ'),
              child: const Text('РСБУ'),
            ),
            AfButton(
              key: const ValueKey('mc_book_mgmt_btn'),
              primary: controller.bookCode == 'MGMT',
              onPressed: () => onSelectBook('MGMT', 'Управленческая'),
              child: const Text('Управленческая'),
            ),
            AfButton(
              key: const ValueKey('mc_check_readiness_btn'),
              primary: true,
              onPressed: onCheckReadiness,
              child: Text(snap == null ? 'Проверить готовность' : 'Обновить'),
            ),
            AfButton(
              key: const ValueKey('mc_export_pdf_btn'),
              onPressed: controller.exporting || snap == null ? null : () => onExport('pdf'),
              child: const Text('PDF'),
            ),
            AfButton(
              key: const ValueKey('mc_export_xlsx_btn'),
              onPressed: controller.exporting || snap == null ? null : () => onExport('xlsx'),
              child: const Text('XLSX'),
            ),
            AfButton(
              key: const ValueKey('mc_help_btn'),
              onPressed: onOpenHelp,
              child: const Text('Помощь'),
            ),
          ],
        ),
        AfTextField(
          key: const ValueKey('mc_filter_input'),
          controller: filterController,
          label: 'Фильтр причин (код, объект, исполнитель)',
          onChanged: onFilterChanged,
        ),
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final filter in const [
              (McSourceFilter.all, 'Все'),
              (McSourceFilter.ledger, 'Книга L1'),
              (McSourceFilter.copilot, 'Помощник A1'),
              (McSourceFilter.unmapped, 'Без пары'),
            ])
              AfButton(
                key: ValueKey('mc_source_filter_${filter.$1.name}'),
                primary: controller.sourceFilter == filter.$1,
                onPressed: () => onSourceFilterChanged(filter.$1),
                child: Text(filter.$2),
              ),
          ],
        ),
      ],
    ),
  );

  Widget _errorCard() => AfCard(
    key: const ValueKey('mc_error_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(controller.errorMessage, softWrap: true),
        if (controller.errorCode.isNotEmpty)
          Text('Код ошибки · ${controller.errorCode}', softWrap: true),
        if (controller.supportRef.isNotEmpty)
          Text('Код обращения · ${controller.supportRef}', softWrap: true),
        AfButton(
          key: const ValueKey('mc_retry_btn'),
          onPressed: onCheckReadiness,
          child: const Text('Повторить'),
        ),
      ],
    ),
  );

  Widget _sourceErrorCard(McSourceError err) => AfCard(
    key: ValueKey('mc_source_error_${err.sourceKey}'),
    child: Text(
      'Ошибка источника «${err.sourceKey}» (${err.code}): ${err.message}'
      '${err.blocksClose ? ' · Недоступность не равна нулю, закрытие запрещено.' : ''}',
      softWrap: true,
    ),
  );

  Widget _pendingRunCard(McPendingRunOutcome pending) => AfCard(
    key: const ValueKey('mc_pending_run_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          'Прерванное действие · ключ ${pending.intentKey} · статус ${pending.status}'
          ' · отправок ${pending.sendCount}'
          '${pending.errorCode.isNotEmpty ? ' · ${pending.errorCode}' : ''}',
          softWrap: true,
        ),
        if (pending.note.isNotEmpty) Text(pending.note, softWrap: true),
        if (pending.recheckRequired)
          const Text('Готовность перепроверяется отдельно; повторных проводок нет.', softWrap: true),
        AfButton(
          key: const ValueKey('mc_reconcile_key_btn'),
          onPressed: controller.reconciling ? null : onReconcilePending,
          child: const Text('Сверить исход по ключу'),
        ),
      ],
    ),
  );

  Widget _exportCard(McExportOutcome out) => AfCard(
    key: ValueKey('mc_export_${out.format}_card'),
    child: Text(
      out.complete
          ? 'Экспорт ${out.format.toUpperCase()} завершён: строк ${out.rowCount}'
                '${out.lastRowId.isNotEmpty ? ', последняя ${out.lastRowId}' : ''}.'
          : 'Экспорт ${out.format.toUpperCase()} прерван (${out.errorCode}): ${out.errorMessage}',
      softWrap: true,
    ),
  );

  Widget _summaryBar(McReadinessSnapshot snap) => AfCard(
    key: const ValueKey('mc_summary_bar'),
    child: Wrap(
      spacing: 12,
      runSpacing: 6,
      children: [
        Text('Проверок: ${snap.checksEvaluated}', softWrap: true),
        Text('Всего причин: ${snap.allFindings.length}', softWrap: true),
        Text('Блокирующих: ${snap.blockingCount}', softWrap: true),
        Text('Предупреждений: ${snap.warningCount}', softWrap: true),
        Text('Без пары A1: ${snap.unmappedLedgerBlockers.length}', softWrap: true),
        if (snap.reconciliationVersion.isNotEmpty)
          Text('Сверка: ${snap.reconciliationVersion}', softWrap: true),
        if (snap.factSliceLabel.isNotEmpty)
          Text('Срез фактов: ${snap.factSliceLabel}', softWrap: true),
        if (controller.savedPositionIndex != null)
          Text(
            'Позиция: ${controller.savedPositionIndex}',
            key: const ValueKey('mc_saved_position'),
            softWrap: true,
          ),
        Text(
          snap.closeAllowed ? 'Готово к подтверждению' : 'Закрытие недоступно',
          key: const ValueKey('mc_close_allowed_label'),
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _listSection(McReadinessSnapshot snap) {
    final items = controller.filteredFindings;
    if (items.isEmpty) {
      final isFilteredEmpty =
          controller.filterQuery.isNotEmpty || controller.sourceFilter != McSourceFilter.all;
      return AfCard(
        key: const ValueKey('mc_empty_findings'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 6,
          children: [
            Text(
              isFilteredEmpty
                  ? 'По фильтру причин нет.'
                  : (snap.sourceErrors.isNotEmpty
                        ? kMcSourceUnavailableEmptyMsg
                        : 'Активных причин не найдено.'),
              softWrap: true,
            ),
            if (!isFilteredEmpty && snap.sourceErrors.isEmpty)
              AfButton(
                key: const ValueKey('mc_select_period_btn'),
                onPressed: onSelectPeriod ?? onCheckReadiness,
                child: const Text('Выбрать период'),
              ),
          ],
        ),
      );
    }
    final unmapped = items.where((i) => i.isUnmappedBlocker).toList(growable: false);
    final regular = items.where((i) => !i.isUnmappedBlocker).toList(growable: false);
    return Column(
      key: const ValueKey('mc_findings_list'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        for (final item in regular) _findingRow(item),
        if (unmapped.isNotEmpty) ...[
          const Text(
            'Блокировки книги без пары в помощнике (сохраняются):',
            key: ValueKey('mc_unmapped_header'),
            softWrap: true,
          ),
          for (final item in unmapped) _findingRow(item),
        ],
      ],
    );
  }

  Widget _findingRow(McFindingItem item) {
    final node = rowFocusFor(item.findingKey);
    final selected = controller.selectedFindingKey == item.findingKey;
    return Focus(
      focusNode: node,
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            (event.logicalKey == LogicalKeyboardKey.enter ||
                event.logicalKey == LogicalKeyboardKey.space)) {
          onOpenFinding(item);
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: AfCard(
        key: ValueKey('mc_row_${item.findingKey}'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 4,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  '${selected ? '▸ ' : ''}${item.displayPairLabel}',
                  softWrap: true,
                ),
                Text('Источник: ${item.sourceLabel}', softWrap: true),
                Text('Исполнитель: ${item.ownerRole}', softWrap: true),
                Text('Кол-во: ${item.count}', softWrap: true),
                Text(
                  item.severity == McFindingSeverity.blocking ? 'Блокировка' : 'Предупреждение',
                  softWrap: true,
                ),
                if (item.coverageSummary.isNotEmpty) Text(item.coverageSummary, softWrap: true),
              ],
            ),
            Text('${item.objectRef} · ${item.message}', softWrap: true),
            if (item.refreshRequired)
              Text(
                item.unknownRevision
                    ? 'Только чтение · незнакомая редакция, исправление наугад запрещено'
                    : 'Только чтение · происхождение не подтверждено, требуется обновление',
                key: ValueKey('mc_readonly_badge_${item.findingKey}'),
                softWrap: true,
              ),
            AfButton(
              key: ValueKey('mc_open_${item.findingKey}'),
              onPressed: () => onOpenFinding(item),
              child: Text(item.canDrillDown ? 'Открыть основание' : 'Просмотреть (только чтение)'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _detailPanel({required bool isNarrow}) {
    final status = controller.drilldownStatus;
    if (status == McDrilldownStatus.none) {
      return const AfCard(
        key: ValueKey('mc_detail_empty'),
        child: Text('Выберите причину проверки, чтобы открыть основание.', softWrap: true),
      );
    }
    final activeFinding = controller.snapshot?.allFindings
        .where((f) => f.findingKey == controller.selectedFindingKey)
        .firstOrNull;
    final detail = controller.drilldown;
    return AfCard(
      key: const ValueKey('mc_detail_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              AfButton(
                key: const ValueKey('mc_back_btn'),
                onPressed: onBackFromDrilldown,
                child: const Text('Назад'),
              ),
              if (isNarrow) const Text('Узкое окно · возврат к списку', softWrap: true),
            ],
          ),
          if (status == McDrilldownStatus.loading)
            const Text('Загрузка основания…', softWrap: true),
          if (status == McDrilldownStatus.missing)
            Text(
              controller.drilldownError,
              key: const ValueKey('mc_detail_missing'),
              softWrap: true,
            ),
          if (status == McDrilldownStatus.forbidden || status == McDrilldownStatus.error) ...[
            Text(
              controller.drilldownError,
              key: const ValueKey('mc_detail_error'),
              softWrap: true,
            ),
            if (controller.drilldownErrorCode.isNotEmpty)
              Text(
                'Код ошибки · ${controller.drilldownErrorCode}',
                key: const ValueKey('mc_detail_error_code'),
                softWrap: true,
              ),
            if (controller.drilldownSupportRef.isNotEmpty)
              Text(
                'Код обращения · ${controller.drilldownSupportRef}',
                key: const ValueKey('mc_detail_support_ref'),
                softWrap: true,
              ),
          ],
          if (status == McDrilldownStatus.open && detail == null && controller.drilldownError.isNotEmpty)
            Text(
              controller.drilldownError,
              key: const ValueKey('mc_detail_readonly_note'),
              softWrap: true,
            ),
          if (detail != null) ...[
            Text(detail.title, key: const ValueKey('mc_detail_title'), softWrap: true),
            Text('Маршрут: ${detail.route}', key: const ValueKey('mc_detail_route'), softWrap: true),
            if ((detail.ownerRole.isNotEmpty ? detail.ownerRole : (activeFinding?.ownerRole ?? ''))
                    .isNotEmpty ||
                (detail.itemCount ?? activeFinding?.count) != null)
              Text(
                [
                  if ((detail.ownerRole.isNotEmpty
                          ? detail.ownerRole
                          : (activeFinding?.ownerRole ?? ''))
                      .isNotEmpty)
                    'Ответственный: ${detail.ownerRole.isNotEmpty ? detail.ownerRole : activeFinding!.ownerRole}',
                  if ((detail.itemCount ?? activeFinding?.count) != null)
                    'Количество: ${detail.itemCount ?? activeFinding!.count}',
                ].join(' · '),
                key: const ValueKey('mc_detail_meta'),
                softWrap: true,
              ),
            if (detail.accountCode.isNotEmpty)
              Text('Счёт: ${detail.accountCode}', softWrap: true),
            if (detail.documentId.isNotEmpty)
              Text('Документ: ${detail.documentId}', softWrap: true),
            if (detail.originalVersion.isNotEmpty)
              Text(
                'Версия оригинала: ${detail.originalVersion}',
                key: const ValueKey('mc_detail_original_version'),
                softWrap: true,
              ),
            if (detail.linkedPartKey.isNotEmpty || detail.linkedDecisionId.isNotEmpty)
              Text(
                [
                  if (detail.linkedPartKey.isNotEmpty) 'Часть: ${detail.linkedPartKey}',
                  if (detail.linkedDecisionId.isNotEmpty) 'Решение D1: ${detail.linkedDecisionId}',
                ].join(' · '),
                key: const ValueKey('mc_detail_decision_link'),
                softWrap: true,
              ),
            if (detail.positionIndex != null)
              Text(
                'Позиция ${detail.positionIndex} из ${detail.totalRows}',
                key: const ValueKey('mc_detail_position'),
                softWrap: true,
              ),
            if (detail.amountMinor.isNotEmpty)
              Text(
                'Сумма: ${detail.amountMinor} ${detail.currency}',
                key: const ValueKey('mc_detail_amount'),
                softWrap: true,
              ),
            if (detail.balanceMinor.isNotEmpty)
              Text(
                'Отклонение: ${detail.balanceMinor} ${detail.currency}',
                key: const ValueKey('mc_detail_balance'),
                softWrap: true,
              ),
            if (detail.note.isNotEmpty) Text(detail.note, softWrap: true),
            if (onOpenDecision != null && activeFinding != null && status == McDrilldownStatus.open)
              AfButton(
                key: const ValueKey('mc_open_decision_link_btn'),
                onPressed: () => onOpenDecision!(activeFinding, detail),
                child: const Text('Открыть решение / две версии'),
              ),
            if (detail.candidates.isNotEmpty && activeFinding != null) ...[
              const Text('Кандидаты / версии (выбор вручную):', softWrap: true),
              for (final cand in detail.candidates)
                AfButton(
                  key: ValueKey('mc_candidate_${cand.id}'),
                  primary: controller.selectedCandidateId == cand.id,
                  onPressed: () => onSelectCandidate(activeFinding, cand.id),
                  child: Text(
                    '${cand.label}'
                    '${cand.versionTag.isNotEmpty ? ' · версия ${cand.versionTag}' : ''}'
                    '${cand.amountMinor.isNotEmpty ? ' · ${cand.amountMinor} ${cand.currency}' : ''}',
                    softWrap: true,
                  ),
                ),
            ],
          ],
        ],
      ),
    );
  }
}
