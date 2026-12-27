/// Thin view widget for `hr_payroll` payroll runs preview (`L48a` / `Z214`).
///
/// Renders `aifina.hr_payroll.payroll_runs` + `preview_payroll` using only
/// `aifina_ui` primitives (`AfCard`, `AfButton`, `AfTextField`).
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'hr_payroll_runs_controller.dart';

final class HrPayrollRunsView extends StatelessWidget {
  const HrPayrollRunsView({
    super.key,
    required this.controller,
    required this.periodController,
    required this.previewFocus,
    required this.rowFocusFor,
    required this.onPeriodChanged,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenPeriodPanel,
    required this.onOpenRow,
    required this.onOpenBasis,
    required this.onPreviewPayroll,
    required this.onRereadPending,
    required this.onClosePanel,
    required this.onOpenHelp,
    this.onOpenHrOrders,
    this.onOpenTimesheets,
    this.onOpenPiiCards,
  });

  final HrPayrollRunsController controller;
  final TextEditingController periodController;
  final FocusNode previewFocus;
  final FocusNode Function(String rowId) rowFocusFor;
  final ValueChanged<String> onPeriodChanged;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenPeriodPanel;
  final ValueChanged<HrPayrollRunRow> onOpenRow;
  final VoidCallback onOpenBasis;
  final ValueChanged<HrPayrollRunRow> onPreviewPayroll;
  final VoidCallback onRereadPending;
  final VoidCallback onClosePanel;
  final VoidCallback onOpenHelp;
  final VoidCallback? onOpenHrOrders;
  final VoidCallback? onOpenTimesheets;
  final VoidCallback? onOpenPiiCards;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final visible = status == HrPayrollRunsStatus.forbidden
        ? const <HrPayrollRunRow>[]
        : controller.visibleItems;
    final primaryRow = controller.activeRow ?? (visible.isNotEmpty ? visible.first : null);

    return KeyedSubtree(
      key: const ValueKey('hr_section_payroll_runs'),
      child: AfCard(
        key: const ValueKey('hr_payroll_runs_view'),
        child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Расчёт зарплаты',
            key: ValueKey('hr_payroll_runs_heading'),
            softWrap: true,
          ),
          const Text(
            kHrPayrollRunsReadOnlyNote,
            key: ValueKey('hr_payroll_runs_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: payroll.summary.read — ${controller.canReadSummary ? 'да' : 'нет'}; '
            'payroll.sensitive.read — ${controller.canReadSensitive ? 'да' : 'нет'}; '
            'payroll.run.calculate — ${controller.canCalculate ? 'да' : 'нет'}',
            key: const ValueKey('hr_payroll_runs_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('hr_preview_payroll_btn'),
                focusNode: previewFocus,
                primary: true,
                onPressed: controller.canPreviewPayroll && primaryRow != null
                    ? () => onPreviewPayroll(primaryRow)
                    : null,
                child: const Text('Проверить начисления'),
              ),
              AfButton(
                key: const ValueKey('hr_payroll_runs_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить расчёт'),
              ),
              if (onOpenHrOrders != null)
                AfButton(
                  key: const ValueKey('hr_go_orders_btn'),
                  onPressed: onOpenHrOrders,
                  child: const Text('Перейти к «Кадровые документы»'),
                ),
              if (onOpenTimesheets != null)
                AfButton(
                  key: const ValueKey('hr_go_timesheets_btn'),
                  onPressed: onOpenTimesheets,
                  child: const Text('Перейти к «Табели»'),
                ),
              if (onOpenPiiCards != null)
                AfButton(
                  key: const ValueKey('hr_go_pii_cards_btn'),
                  onPressed: onOpenPiiCards,
                  child: const Text('Перейти к «Сотрудники»'),
                ),
              AfButton(
                key: const ValueKey('hr_payroll_runs_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == HrPayrollRunsStatus.unconfigured)
            AfCard(
              key: const ValueKey('hr_payroll_runs_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == HrPayrollRunsStatus.loading ||
              status == HrPayrollRunsStatus.loadingMore)
            const Text(
              'Загрузка расчётов зарплаты…',
              key: ValueKey('hr_payroll_runs_loading'),
              softWrap: true,
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('hr_payroll_runs_incomplete_banner'),
              child: Text(kHrPayrollRunsIncompleteNote, softWrap: true),
            ),
          if (status == HrPayrollRunsStatus.forbidden ||
              status == HrPayrollRunsStatus.error)
            AfCard(
              key: const ValueKey('hr_payroll_runs_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.safeCode.isNotEmpty)
                    Text('Код ошибки · ${controller.safeCode}', softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == HrPayrollRunsStatus.empty)
            AfCard(
              key: const ValueKey('hr_payroll_runs_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadSummary
                        ? 'За выбранный период расчётов нет.'
                        : kHrPayrollRunsEmptyNoAccessMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('hr_payroll_runs_select_period_btn'),
                    onPressed: controller.canReadSummary ? onOpenPeriodPanel : null,
                    child: const Text(kHrPayrollRunsEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (visible.isNotEmpty)
            Column(
              key: const ValueKey('hr_payroll_runs_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in visible) _runRow(item),
              ],
            ),
          if (controller.nextCursor != null &&
              status != HrPayrollRunsStatus.loading &&
              status != HrPayrollRunsStatus.loadingMore &&
              status != HrPayrollRunsStatus.forbidden)
            AfButton(
              key: const ValueKey('hr_payroll_runs_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.previewStatus == HrPayrollPreviewStatus.unknownOutcome ||
              controller.previewStatus == HrPayrollPreviewStatus.reconciling)
            _unknownOutcomeBanner(),
          if (controller.previewMessage.isNotEmpty &&
              controller.previewStatus != HrPayrollPreviewStatus.unknownOutcome &&
              controller.previewStatus != HrPayrollPreviewStatus.reconciling)
            AfCard(
              key: const ValueKey('hr_payroll_runs_preview_status'),
              child: Text(controller.previewMessage, softWrap: true),
            ),
          if (controller.showPeriodPanel && status != HrPayrollRunsStatus.forbidden)
            _periodPanel(),
          if (controller.activeRow != null &&
              !controller.showPeriodPanel &&
              status != HrPayrollRunsStatus.forbidden)
            controller.showBasisPanel
                ? _basisPanel(controller.activeRow!)
                : _detailPanel(controller.activeRow!),
        ],
      ),
      ),
    );
  }

  Widget _runRow(HrPayrollRunRow item) => AfCard(
    key: ValueKey('hr_payroll_row_${item.rowId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          '${item.employeeLabel} · договор ${item.contractLabel} · '
          'версия ${item.runVersion} · ${item.sourcePeriod} → ${item.postingPeriod}',
          softWrap: true,
        ),
        if (!item.sensitiveAllowed || !controller.canReadSensitive)
          const Text('Детали суммы скрыты (требуется payroll.sensitive.read).', softWrap: true)
        else ...[
          Text(
            'Было: ${formatKopeksRu(item.previousAmountMinor)} → '
            'Стало: ${formatKopeksRu(item.newAmountMinor)} · '
            'Разница: ${formatKopeksRu(item.deltaAmountMinor)}',
            softWrap: true,
          ),
          Text(
            'Дни: ${formatPayrollMilliDaysRu(item.previousDaysMilli)} → '
            '${formatPayrollMilliDaysRu(item.newDaysMilli)}',
            softWrap: true,
          ),
        ],
        Text(
          '${item.awaitingDecision ? 'Ожидает решения' : 'Подтверждено'} · '
          'Удержаний: ${item.autoWithholdCount} · '
          'Повторных начислений: ${item.repeatAccrualCount} · '
          'Подписей: ${item.signatureCount}',
          softWrap: true,
        ),
        AfButton(
          key: ValueKey('hr_open_payroll_${item.rowId}'),
          focusNode: rowFocusFor(item.rowId),
          onPressed: () => onOpenRow(item),
          child: const Text('Открыть расхождение'),
        ),
      ],
    ),
  );

  Widget _unknownOutcomeBanner() => AfCard(
    key: const ValueKey('hr_payroll_runs_unknown_outcome'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(controller.previewMessage, softWrap: true),
        if (controller.pendingAttemptKey.isNotEmpty)
          Text(
            'Ключ попытки · ${controller.pendingAttemptKey}',
            key: const ValueKey('hr_payroll_runs_attempt_key'),
            softWrap: true,
          ),
        AfButton(
          key: const ValueKey('hr_payroll_runs_reread_btn'),
          onPressed: controller.previewStatus == HrPayrollPreviewStatus.reconciling
              ? null
              : onRereadPending,
          child: Text(
            controller.previewStatus == HrPayrollPreviewStatus.reconciling
                ? 'Проверяем…'
                : 'Повторить чтение расчёта',
          ),
        ),
      ],
    ),
  );

  Widget _periodPanel() => AfCard(
    key: const ValueKey('hr_payroll_runs_period_panel'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(kHrPayrollRunsEmptySelectLabel, softWrap: true),
            ),
            AfButton(
              key: const ValueKey('hr_payroll_runs_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        AfTextField(
          key: const ValueKey('hr_payroll_runs_period_field'),
          controller: periodController,
          label: 'Расчётный период (ГГГГ-ММ)',
          onChanged: onPeriodChanged,
        ),
        AfButton(
          key: const ValueKey('hr_payroll_runs_apply_period_btn'),
          primary: true,
          onPressed: onReload,
          child: const Text('Показать расчёт'),
        ),
      ],
    ),
  );

  Widget _detailPanel(HrPayrollRunRow row) => AfCard(
    key: ValueKey('hr_payroll_detail_${row.rowId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            Expanded(
              child: Text('Расчёт ${row.rowId} (${row.runVersion})', softWrap: true),
            ),
            AfButton(
              key: const ValueKey('hr_payroll_runs_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        Text(
          'Период: за ${row.sourcePeriod} в ${row.postingPeriod} · '
          '${row.employeeLabel} · договор ${row.contractLabel}',
          softWrap: true,
        ),
        if (!row.basisAllowed)
          const Text(kHrPayrollRunsBasisDeniedMsg, softWrap: true)
        else if (row.basisOrderId != null && row.basisOrderId!.isNotEmpty)
          AfButton(
            key: const ValueKey('hr_payroll_open_basis_btn'),
            onPressed: onOpenBasis,
            child: Text('Открыть основание ${row.basisOrderId}'),
          ),
      ],
    ),
  );

  Widget _basisPanel(HrPayrollRunRow row) => AfCard(
    key: ValueKey('hr_payroll_basis_${row.rowId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            Expanded(
              child: Text('Основание ${row.basisOrderId ?? '—'}', softWrap: true),
            ),
            AfButton(
              key: const ValueKey('hr_payroll_runs_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Вернуться к строке'),
            ),
          ],
        ),
        Text(
          'За ${row.sourcePeriod} в ${row.postingPeriod}: '
          '${formatPayrollMilliDaysRu(row.previousDaysMilli)} → '
          '${formatPayrollMilliDaysRu(row.newDaysMilli)}, '
          'разница ${formatKopeksRu(row.deltaAmountMinor)}.',
          softWrap: true,
        ),
        const Text(
          'Отрицательная разница ждёт решения. Автоматического удержания, повторного начисления и подписи нет.',
          softWrap: true,
        ),
      ],
    ),
  );
}
