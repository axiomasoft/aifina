/// Thin view widget for `hr_payroll` timesheets deviation review (`L47a` / `Z213`).
///
/// Renders `aifina.hr_payroll.timesheets` + `check_time` using only `aifina_ui`
/// primitives (`AfCard`, `AfButton`, `AfTextField`). All mutable state and
/// pending/unknown-outcome keys live on [HrTimesheetsController].
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'hr_timesheets_controller.dart';

final class HrTimesheetsView extends StatelessWidget {
  const HrTimesheetsView({
    super.key,
    required this.controller,
    required this.periodController,
    required this.checkTimeFocus,
    required this.rowFocusFor,
    required this.onPeriodChanged,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenSelection,
    required this.onSelectDepartment,
    required this.onOpenRow,
    required this.onRequestClarification,
    required this.onRereadPending,
    required this.onClosePanel,
    required this.onOpenHelp,
  });

  final HrTimesheetsController controller;
  final TextEditingController periodController;
  final FocusNode checkTimeFocus;
  final FocusNode Function(String rowId) rowFocusFor;
  final ValueChanged<String> onPeriodChanged;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenSelection;
  final ValueChanged<String> onSelectDepartment;
  final ValueChanged<HrTimesheetDeviationRow> onOpenRow;
  final ValueChanged<HrTimesheetDeviationRow> onRequestClarification;
  final VoidCallback onRereadPending;
  final VoidCallback onClosePanel;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final visible = status == HrTimesheetsStatus.forbidden
        ? const <HrTimesheetDeviationRow>[]
        : controller.visibleItems;
    final primaryRow = controller.activeRow ?? (visible.isNotEmpty ? visible.first : null);

    return AfCard(
      key: const ValueKey('hr_timesheets_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Табели',
            key: ValueKey('hr_timesheets_heading'),
            softWrap: true,
          ),
          const Text(
            kHrTimesheetsReadOnlyNote,
            key: ValueKey('hr_timesheets_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: hr.employee.read — ${controller.canReadEmployee ? 'да' : 'нет'}; '
            'табель подразделения — ${controller.canReadDepartmentTimesheet ? 'да' : 'нет'}',
            key: const ValueKey('hr_timesheets_abilities'),
            softWrap: true,
          ),
          if (controller.snapshotLabel.isNotEmpty)
            Text(
              'Снимок · ${controller.snapshotLabel}',
              key: const ValueKey('hr_timesheets_snapshot'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('hr_check_time_btn'),
                focusNode: checkTimeFocus,
                primary: true,
                onPressed: controller.canRequestClarification && primaryRow != null
                    ? () => onRequestClarification(primaryRow)
                    : null,
                child: const Text('Проверить отклонения'),
              ),
              AfButton(
                key: const ValueKey('hr_timesheets_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить табель'),
              ),
              AfButton(
                key: const ValueKey('hr_timesheets_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == HrTimesheetsStatus.unconfigured)
            AfCard(
              key: const ValueKey('hr_timesheets_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == HrTimesheetsStatus.loading ||
              status == HrTimesheetsStatus.loadingMore)
            const Text(
              'Загрузка отклонений табеля…',
              key: ValueKey('hr_timesheets_loading'),
              softWrap: true,
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('hr_timesheets_incomplete_banner'),
              child: Text(kHrTimesheetsIncompleteNote, softWrap: true),
            ),
          if (status == HrTimesheetsStatus.forbidden ||
              status == HrTimesheetsStatus.error)
            AfCard(
              key: const ValueKey('hr_timesheets_error'),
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
          if (status != HrTimesheetsStatus.forbidden &&
              controller.availableDepartments.isNotEmpty)
            _departmentSelector(),
          if (status == HrTimesheetsStatus.empty)
            AfCard(
              key: const ValueKey('hr_timesheets_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canSelectMonthAndDepartment
                        ? 'За выбранный период отклонений нет.'
                        : kHrTimesheetsEmptyNoAccessMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('hr_timesheets_select_period_btn'),
                    onPressed: controller.canSelectMonthAndDepartment
                        ? onOpenSelection
                        : null,
                    child: const Text(kHrTimesheetsEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (visible.isNotEmpty)
            Column(
              key: const ValueKey('hr_timesheets_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in visible) _deviationRow(item),
              ],
            ),
          if (controller.nextCursor != null &&
              status != HrTimesheetsStatus.loading &&
              status != HrTimesheetsStatus.loadingMore &&
              status != HrTimesheetsStatus.forbidden)
            AfButton(
              key: const ValueKey('hr_timesheets_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.clarifyStatus == HrTimesheetClarifyStatus.unknownOutcome ||
              controller.clarifyStatus == HrTimesheetClarifyStatus.reconciling)
            _unknownOutcomeBanner(),
          if (controller.clarifyMessage.isNotEmpty &&
              controller.clarifyStatus != HrTimesheetClarifyStatus.unknownOutcome &&
              controller.clarifyStatus != HrTimesheetClarifyStatus.reconciling)
            AfCard(
              key: const ValueKey('hr_timesheets_clarify_status'),
              child: Text(controller.clarifyMessage, softWrap: true),
            ),
          if (controller.showSelectionPanel &&
              status != HrTimesheetsStatus.forbidden)
            _selectionPanel(),
          if (controller.activeRow != null &&
              !controller.showSelectionPanel &&
              status != HrTimesheetsStatus.forbidden)
            _detailPanel(controller.activeRow!),
        ],
      ),
    );
  }

  Widget _departmentSelector() => Wrap(
    key: const ValueKey('hr_timesheets_dept_selector'),
    spacing: 6,
    runSpacing: 6,
    children: [
      for (final dept in controller.availableDepartments)
        AfButton(
          key: ValueKey('hr_dept_btn_${dept.departmentId}'),
          primary: controller.selectedDepartmentId == dept.departmentId,
          onPressed: () => onSelectDepartment(dept.departmentId),
          child: Text(dept.departmentLabel, softWrap: true),
        ),
    ],
  );

  Widget _deviationRow(HrTimesheetDeviationRow item) => AfCard(
    key: ValueKey('hr_timesheet_row_${item.rowId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          '${item.employeeLabel} · договор ${item.contractLabel} · ${item.departmentLabel} · ${item.period}',
          softWrap: true,
        ),
        Text(
          'Начало: ${formatMilliDaysRu(item.initialDaysMilli)} · '
          'Отклонение: ${formatMilliDaysRu(item.deviationDaysMilli)} · '
          'Автоначислений: ${item.autoAccrualCount}',
          softWrap: true,
        ),
        if (!item.basisAllowed) ...[
          const Text(kHrTimesheetsBasisDeniedMsg, softWrap: true),
          if (item.responsible.isNotEmpty)
            Text('Ответственный · ${item.responsible}', softWrap: true),
        ] else if (item.basisOrderId == null || item.basisOrderId!.isEmpty) ...[
          const Text('Основание отсутствует (требуется приказ)', softWrap: true),
        ] else ...[
          Text(
            'Основание: ${item.basisOrderId} · '
            'Вытеснено: ${formatMilliDaysRu(item.displacedDaysMilli ?? '0')} · '
            'Остаётся: ${formatMilliDaysRu(item.remainingDaysMilli ?? '0')}',
            key: ValueKey('hr_timesheet_linked_${item.rowId}'),
            softWrap: true,
          ),
        ],
        AfButton(
          key: ValueKey('hr_open_timesheet_${item.rowId}'),
          focusNode: rowFocusFor(item.rowId),
          onPressed: () => onOpenRow(item),
          child: const Text('Открыть отклонение'),
        ),
      ],
    ),
  );

  Widget _unknownOutcomeBanner() => AfCard(
    key: const ValueKey('hr_timesheets_unknown_outcome'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(controller.clarifyMessage, softWrap: true),
        if (controller.pendingAttemptKey.isNotEmpty)
          Text(
            'Ключ попытки · ${controller.pendingAttemptKey}',
            key: const ValueKey('hr_timesheets_attempt_key'),
            softWrap: true,
          ),
        AfButton(
          key: const ValueKey('hr_timesheets_reread_btn'),
          onPressed: controller.clarifyStatus == HrTimesheetClarifyStatus.reconciling
              ? null
              : onRereadPending,
          child: Text(
            controller.clarifyStatus == HrTimesheetClarifyStatus.reconciling
                ? 'Проверяем…'
                : 'Повторить чтение результата',
          ),
        ),
      ],
    ),
  );

  Widget _selectionPanel() => AfCard(
    key: const ValueKey('hr_timesheets_selection_panel'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(kHrTimesheetsEmptySelectLabel, softWrap: true),
            ),
            AfButton(
              key: const ValueKey('hr_timesheets_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        AfTextField(
          key: const ValueKey('hr_timesheets_period_field'),
          controller: periodController,
          label: 'Месяц (ГГГГ-ММ)',
          onChanged: onPeriodChanged,
        ),
        AfButton(
          key: const ValueKey('hr_timesheets_apply_selection_btn'),
          primary: true,
          onPressed: onReload,
          child: const Text('Показать отклонения'),
        ),
      ],
    ),
  );

  Widget _detailPanel(HrTimesheetDeviationRow row) => AfCard(
    key: ValueKey('hr_timesheet_detail_${row.rowId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                'Отклонение ${row.rowId}',
                key: const ValueKey('hr_timesheet_detail_heading'),
                softWrap: true,
              ),
            ),
            AfButton(
              key: const ValueKey('hr_timesheets_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        Text('Сотрудник · ${row.employeeLabel} · договор ${row.contractLabel}', softWrap: true),
        Text('Подразделение · ${row.departmentLabel} · месяц ${row.period}', softWrap: true),
        Text('Начало · ${formatMilliDaysRu(row.initialDaysMilli)}', softWrap: true),
        Text('Отклонение · ${formatMilliDaysRu(row.deviationDaysMilli)}', softWrap: true),
        Text('Автоматических начислений · ${row.autoAccrualCount}', softWrap: true),
        if (!row.basisAllowed)
          const Text(kHrTimesheetsBasisDeniedMsg, softWrap: true)
        else if (row.basisOrderId == null || row.basisOrderId!.isEmpty)
          AfButton(
            key: const ValueKey('hr_timesheet_detail_clarify_btn'),
            primary: true,
            onPressed: controller.canRequestClarification
                ? () => onRequestClarification(row)
                : null,
            child: const Text('Запросить уточнение'),
          )
        else ...[
          Text('Основание · ${row.basisOrderId}', softWrap: true),
          Text('Вытеснено · ${formatMilliDaysRu(row.displacedDaysMilli ?? '0')}', softWrap: true),
          Text('Остаётся · ${formatMilliDaysRu(row.remainingDaysMilli ?? '0')}', softWrap: true),
        ],
      ],
    ),
  );
}
