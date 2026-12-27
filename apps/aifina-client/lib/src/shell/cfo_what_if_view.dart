/// Thin view widget for `cfo` budget what-if scenarios (`L29a` / `Z195`).
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'cfo_what_if_controller.dart';

final class CfoWhatIfView extends StatelessWidget {
  const CfoWhatIfView({
    super.key,
    required this.controller,
    required this.deltaController,
    required this.makeScenarioFocus,
    required this.onDeltaChanged,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenBaseSelector,
    required this.onSelectBasePlan,
    required this.onCalculateVariant,
    required this.onRereadPending,
    required this.onClosePanel,
    required this.onOpenHelp,
  });

  final CfoWhatIfController controller;
  final TextEditingController deltaController;
  final FocusNode makeScenarioFocus;
  final ValueChanged<String> onDeltaChanged;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenBaseSelector;
  final ValueChanged<String> onSelectBasePlan;
  final VoidCallback onCalculateVariant;
  final VoidCallback onRereadPending;
  final VoidCallback onClosePanel;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final base = controller.selectedPlan;

    return AfCard(
      key: const ValueKey('cfo_what_if_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Сценарии',
            key: ValueKey('cfo_what_if_heading'),
            softWrap: true,
          ),
          Text(
            'Допуск: report.mgmt.read — ${controller.canReadMgmt ? 'да' : 'нет'}; '
            'моделирование — ${controller.canModel ? 'да' : 'нет'}',
            key: const ValueKey('cfo_what_if_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('cfo_make_scenario_btn'),
                focusNode: makeScenarioFocus,
                primary: true,
                onPressed: controller.canCalculate ? onCalculateVariant : null,
                child: const Text('Рассчитать вариант'),
              ),
              AfButton(
                key: const ValueKey('cfo_what_if_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить планы'),
              ),
              AfButton(
                key: const ValueKey('cfo_what_if_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == CfoWhatIfStatus.unconfigured)
            AfCard(
              key: const ValueKey('cfo_what_if_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('cfo_what_if_incomplete_banner'),
              child: Text(kCfoWhatIfIncompleteNote, softWrap: true),
            ),
          if (status == CfoWhatIfStatus.forbidden || status == CfoWhatIfStatus.error)
            AfCard(
              key: const ValueKey('cfo_what_if_error'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == CfoWhatIfStatus.empty)
            AfCard(
              key: const ValueKey('cfo_what_if_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('Базовые планы не найдены.', softWrap: true),
                  AfButton(
                    key: const ValueKey('cfo_what_if_select_base_btn'),
                    onPressed: controller.canReadMgmt ? onOpenBaseSelector : null,
                    child: const Text(kCfoWhatIfEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (controller.showBaseSelector && status != CfoWhatIfStatus.forbidden)
            AfCard(
              key: const ValueKey('cfo_what_if_base_selector_panel'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  Row(
                    children: [
                      const Expanded(
                        child: Text('Выбор базового плана', softWrap: true),
                      ),
                      AfButton(
                        key: const ValueKey('cfo_what_if_base_selector_close_btn'),
                        onPressed: onClosePanel,
                        child: const Text('Закрыть'),
                      ),
                    ],
                  ),
                  if (controller.plans.isEmpty)
                    const Text(
                      'Доступных версий базового плана пока нет. Обновите список после публикации плана.',
                      softWrap: true,
                    )
                  else
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final p in controller.plans)
                          AfButton(
                            key: ValueKey('cfo_what_if_selector_plan_${p.planId}'),
                            primary: p.planId == controller.selectedPlanId,
                            onPressed: () => onSelectBasePlan(p.planId),
                            child: Text(
                              p.basisAllowed
                                  ? '${p.versionLabel} (${p.period}) · ${p.baseExpenseMinor} коп.'
                                  : '${p.versionLabel} — основание скрыто',
                              softWrap: true,
                            ),
                          ),
                      ],
                    ),
                  AfButton(
                    key: const ValueKey('cfo_what_if_selector_reload_btn'),
                    onPressed: onReload,
                    child: const Text('Обновить список планов'),
                  ),
                ],
              ),
            ),
          if (status != CfoWhatIfStatus.forbidden && controller.plans.isNotEmpty)
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final p in controller.plans)
                  AfButton(
                    key: ValueKey('cfo_base_plan_${p.planId}'),
                    primary: p.planId == controller.selectedPlanId,
                    onPressed: () => onSelectBasePlan(p.planId),
                    child: Text(
                      p.basisAllowed
                          ? '${p.versionLabel} (${p.period}) · ${p.baseExpenseMinor} коп.'
                          : '${p.versionLabel} — основание скрыто',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (base != null && base.basisAllowed && status != CfoWhatIfStatus.forbidden)
            AfTextField(
              key: const ValueKey('cfo_what_if_delta_field'),
              controller: deltaController,
              label: 'Изменение расхода (копейки)',
              onChanged: onDeltaChanged,
            ),
          if (controller.nextCursor != null &&
              status != CfoWhatIfStatus.loading &&
              status != CfoWhatIfStatus.loadingMore &&
              status != CfoWhatIfStatus.forbidden)
            AfButton(
              key: const ValueKey('cfo_what_if_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.calcStatus == CfoWhatIfCalcStatus.unknownOutcome ||
              controller.calcStatus == CfoWhatIfCalcStatus.reconciling)
            AfCard(
              key: const ValueKey('cfo_what_if_unknown_outcome'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.calcMessage, softWrap: true),
                  if (controller.pendingAttemptKey.isNotEmpty)
                    Text(
                      'Ключ попытки · ${controller.pendingAttemptKey}',
                      key: const ValueKey('cfo_what_if_attempt_key'),
                      softWrap: true,
                    ),
                  AfButton(
                    key: const ValueKey('cfo_what_if_reread_btn'),
                    onPressed: controller.calcStatus == CfoWhatIfCalcStatus.reconciling
                        ? null
                        : onRereadPending,
                    child: const Text('Повторить чтение варианта'),
                  ),
                ],
              ),
            ),
          if (controller.calcMessage.isNotEmpty &&
              controller.calcStatus != CfoWhatIfCalcStatus.unknownOutcome &&
              controller.calcStatus != CfoWhatIfCalcStatus.reconciling)
            AfCard(
              key: const ValueKey('cfo_what_if_calc_status'),
              child: Text(controller.calcMessage, softWrap: true),
            ),
          if (controller.activeScenario != null && status != CfoWhatIfStatus.forbidden)
            AfCard(
              key: ValueKey('cfo_scenario_result_${controller.activeScenario!.scenarioId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          'Вариант ${controller.activeScenario!.scenarioId} (база ${controller.activeScenario!.baseVersionLabel})',
                          softWrap: true,
                        ),
                      ),
                      AfButton(
                        key: const ValueKey('cfo_what_if_panel_close_btn'),
                        onPressed: onClosePanel,
                        child: const Text('Закрыть'),
                      ),
                    ],
                  ),
                  Text(
                    'База: ${controller.activeScenario!.baseExpenseMinor} коп. · '
                    'Вариант: ${controller.activeScenario!.variantExpenseMinor} коп. · '
                    'Разница: +${controller.activeScenario!.deltaExpenseMinor} коп.',
                    softWrap: true,
                  ),
                  Text(
                    'Записей в журнал: ${controller.activeScenario!.ledgerWriteCount} · '
                    'Записей в резервы: ${controller.activeScenario!.reserveWriteCount}',
                    softWrap: true,
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
