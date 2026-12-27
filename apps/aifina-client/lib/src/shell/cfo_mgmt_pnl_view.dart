/// Thin view widget for `cfo` management P&L (`L27a` / `Z193`).
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'cfo_mgmt_pnl_controller.dart';

final class CfoMgmtPnlView extends StatelessWidget {
  const CfoMgmtPnlView({
    super.key,
    required this.controller,
    required this.periodController,
    required this.rowFocusFor,
    required this.onPeriodChanged,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenPeriodPanel,
    required this.onOpenArticle,
    required this.onClosePanel,
    required this.onResetFilter,
    required this.onOpenHelp,
  });

  final CfoMgmtPnlController controller;
  final TextEditingController periodController;
  final FocusNode Function(String articleId) rowFocusFor;
  final ValueChanged<String> onPeriodChanged;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenPeriodPanel;
  final ValueChanged<CfoMgmtPnlArticleRow> onOpenArticle;
  final VoidCallback onClosePanel;
  final VoidCallback onResetFilter;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final visible = status == CfoMgmtPnlStatus.forbidden
        ? const <CfoMgmtPnlArticleRow>[]
        : controller.visibleItems;

    return AfCard(
      key: const ValueKey('cfo_mgmt_pnl_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Доходы и расходы',
            key: ValueKey('cfo_mgmt_pnl_heading'),
            softWrap: true,
          ),
          Text(
            'Допуск: report.mgmt.read — ${controller.canReadMgmt ? 'да' : 'нет'} · '
            'Режим периметра: ${controller.restrictedScope ? 'ограничен направлением' : 'полный'}',
            key: const ValueKey('cfo_mgmt_pnl_abilities'),
            softWrap: true,
          ),
          if (controller.visibleGrandTotal != null)
            Text(
              'Общий итог: ${controller.visibleGrandTotal} коп.',
              key: const ValueKey('cfo_mgmt_pnl_grand_total'),
              softWrap: true,
            ),
          if (controller.visibleExportRef != null)
            Text(
              'Выгрузка: ${controller.visibleExportRef}',
              key: const ValueKey('cfo_mgmt_pnl_export_ref'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('cfo_mgmt_pnl_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить отчёт'),
              ),
              AfButton(
                key: const ValueKey('cfo_mgmt_pnl_reset_btn'),
                onPressed: onResetFilter,
                child: const Text('Сбросить фильтр'),
              ),
              AfButton(
                key: const ValueKey('cfo_mgmt_pnl_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == CfoMgmtPnlStatus.unconfigured)
            AfCard(
              key: const ValueKey('cfo_mgmt_pnl_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('cfo_mgmt_pnl_incomplete_banner'),
              child: Text(kCfoMgmtPnlIncompleteNote, softWrap: true),
            ),
          if (status == CfoMgmtPnlStatus.forbidden || status == CfoMgmtPnlStatus.error)
            AfCard(
              key: const ValueKey('cfo_mgmt_pnl_error'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (controller.detailMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('cfo_mgmt_pnl_detail_message'),
              child: Text(controller.detailMessage, softWrap: true),
            ),
          if (status == CfoMgmtPnlStatus.empty)
            AfCard(
              key: const ValueKey('cfo_mgmt_pnl_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('За выбранный период статей нет.', softWrap: true),
                  AfButton(
                    key: const ValueKey('cfo_mgmt_pnl_change_period_btn'),
                    onPressed: controller.canReadMgmt ? onOpenPeriodPanel : null,
                    child: const Text(kCfoMgmtPnlEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (visible.isNotEmpty)
            Column(
              key: const ValueKey('cfo_mgmt_pnl_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in visible)
                  AfCard(
                    key: ValueKey('cfo_pnl_row_${item.articleId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${item.title} · направление ${item.directionLabel} · период ${item.period}',
                          softWrap: true,
                        ),
                        Text(
                          'Сумма: ${item.amountRubMinor} коп. · доля: ${formatBpsPercentRu(item.shareBps)}',
                          softWrap: true,
                        ),
                        AfButton(
                          key: ValueKey('cfo_open_article_${item.articleId}'),
                          focusNode: rowFocusFor(item.articleId),
                          onPressed: () => onOpenArticle(item),
                          child: const Text('Раскрыть статью'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != CfoMgmtPnlStatus.loading &&
              status != CfoMgmtPnlStatus.loadingMore &&
              status != CfoMgmtPnlStatus.forbidden)
            AfButton(
              key: const ValueKey('cfo_mgmt_pnl_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.showPeriodPanel && status != CfoMgmtPnlStatus.forbidden)
            AfCard(
              key: const ValueKey('cfo_mgmt_pnl_period_panel'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  AfTextField(
                    key: const ValueKey('cfo_mgmt_pnl_period_field'),
                    controller: periodController,
                    label: 'Период (ГГГГ-ММ)',
                    onChanged: onPeriodChanged,
                  ),
                  Wrap(
                    spacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('cfo_mgmt_pnl_apply_period_btn'),
                        primary: true,
                        onPressed: onReload,
                        child: const Text('Показать период'),
                      ),
                      AfButton(
                        key: const ValueKey('cfo_mgmt_pnl_panel_close_btn'),
                        onPressed: onClosePanel,
                        child: const Text('Закрыть'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          if (controller.openedArticle != null && status != CfoMgmtPnlStatus.forbidden)
            _articleDetail(controller.openedArticle!),
        ],
      ),
    );
  }

  Widget _articleDetail(CfoMgmtPnlArticleRow row) => AfCard(
    key: ValueKey('cfo_pnl_detail_${row.articleId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            Expanded(
              child: Text('${row.title} (${row.directionLabel})', softWrap: true),
            ),
            AfButton(
              key: const ValueKey('cfo_mgmt_pnl_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        Text(
          'Период: ${row.period} · Сумма: ${row.amountRubMinor} коп. · Доля: ${formatBpsPercentRu(row.shareBps)}',
          softWrap: true,
        ),
        if (!row.basisAllowed)
          const Text(kCfoMgmtPnlBasisDeniedMsg, softWrap: true)
        else if (row.basisSummary.isNotEmpty)
          Text('Основание: ${row.basisSummary}', softWrap: true),
      ],
    ),
  );
}
