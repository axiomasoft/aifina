/// Thin `aifina_ui` view for month-close consent confirmation and attempt history (`J12a`).
///
/// Separates exceptions, budget, consequences, and explicit confirmation from readiness checks.
/// Zero Material/Cupertino imports; zero `double`/`num` for money.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'month_close_consent_controller.dart';

const double _kWideConsentPx = 1366;

class MonthCloseConsentView extends StatelessWidget {
  const MonthCloseConsentView({
    super.key,
    required this.controller,
    required this.ackReasonController,
    required this.onRefreshDraft,
    required this.onAcknowledgeWarning,
    required this.onConfirmClose,
    required this.onRetrySameKey,
    required this.onReconcileReceipt,
    required this.onOpenHistory,
    required this.onBackToReadiness,
    this.isWideOverride,
  });

  final MonthCloseConsentController controller;
  final TextEditingController ackReasonController;
  final VoidCallback onRefreshDraft;
  final ValueChanged<String> onAcknowledgeWarning;
  final VoidCallback onConfirmClose;
  final VoidCallback onRetrySameKey;
  final VoidCallback onReconcileReceipt;
  final VoidCallback onOpenHistory;
  final VoidCallback onBackToReadiness;
  final bool? isWideOverride;

  @override
  Widget build(BuildContext context) {
    final isWide = isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideConsentPx;
    final caps = controller.capabilities;
    final draft = controller.draft;
    final attempt = controller.attempt;
    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent && event.logicalKey == LogicalKeyboardKey.escape) {
          onBackToReadiness();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        key: const ValueKey('mc_consent_view'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          _headerCard(caps, isWide: isWide),
          if (controller.errorMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('mc_consent_error_card'),
              child: Text(
                '${controller.errorCode.isNotEmpty ? '${controller.errorCode}: ' : ''}${controller.errorMessage}',
                softWrap: true,
              ),
            ),
          if (controller.loading)
            const Text('Загрузка состава подтверждения…', key: ValueKey('mc_consent_loading')),
          if (attempt != null) _attemptCard(attempt),
          if (draft != null) ...[
            _budgetCard(draft),
            _exceptionsCard(draft, caps),
            _consequencesCard(draft, caps),
          ],
          if (controller.runs.isNotEmpty ||
              controller.selectedRun != null ||
              controller.historyMissingId.isNotEmpty)
            _historyCard(),
        ],
      ),
    );
  }

  Widget _headerCard(McRoleCapabilities caps, {required bool isWide}) => AfCard(
    key: const ValueKey('mc_consent_header'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        AfButton(
          key: const ValueKey('mc_consent_back_btn'),
          onPressed: onBackToReadiness,
          child: Text(isWide ? 'К готовности' : 'Назад'),
        ),
        Text(
          'Подтверждение закрытия · клиент ${controller.clientVersion}'
          '${caps.readOnlyClient ? ' (только чтение)' : ''}',
          key: const ValueKey('mc_consent_heading'),
          softWrap: true,
        ),
        Text(
          'Права: просмотр=${caps.canView ? 'да' : 'нет'}, '
          'исключения=${caps.canAckWarning ? 'да' : 'нет'}, '
          'запуск=${caps.canRunClose ? 'да' : 'нет'}',
          key: const ValueKey('mc_consent_caps'),
          softWrap: true,
        ),
        AfButton(
          key: const ValueKey('mc_consent_refresh_btn'),
          onPressed: onRefreshDraft,
          child: const Text('Обновить срез'),
        ),
        AfButton(
          key: const ValueKey('mc_consent_history_btn'),
          onPressed: caps.canReadHistory ? onOpenHistory : null,
          child: const Text('История попыток'),
        ),
      ],
    ),
  );

  Widget _budgetCard(McConsentDraft draft) {
    final variance = draft.budget.varianceAmount();
    return AfCard(
      key: const ValueKey('mc_consent_budget_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text(
            'Период ${draft.postingPeriod} · Книга ${draft.bookCode} · Политика ${draft.policyVersion}'
            '${draft.predecessorRunId != null ? ' · Предшественник ${draft.predecessorRunId}' : ''}',
            key: const ValueKey('mc_consent_scope'),
            softWrap: true,
          ),
          Text(
            'Бюджет ${draft.budget.budgetVersion}: '
            'план ${draft.budget.planAmount.minor} ${draft.budget.planAmount.currency}, '
            'расход ${draft.budget.actualAmount.minor} ${draft.budget.actualAmount.currency}, '
            'расход минус план ${variance.minor} ${variance.currency}',
            key: const ValueKey('mc_consent_variance'),
            softWrap: true,
          ),
          if (draft.nextPeriodPlanNote.isNotEmpty)
            Text(
              draft.nextPeriodPlanNote,
              key: const ValueKey('mc_consent_next_plan'),
              softWrap: true,
            ),
        ],
      ),
    );
  }

  Widget _exceptionsCard(McConsentDraft draft, McRoleCapabilities caps) => AfCard(
    key: const ValueKey('mc_consent_exceptions_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('Исключения и принятые предупреждения (отдельно от готовности):', softWrap: true),
        if (draft.exceptions.isEmpty)
          const Text('Активных исключений нет.', softWrap: true),
        for (final exc in draft.exceptions)
          AfCard(
            key: ValueKey('mc_exc_${exc.exceptionId}'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 4,
              children: [
                Text(
                  '${exc.ruleCode} · ${exc.blocking ? 'Блокировка' : 'Предупреждение'} · ${exc.message}',
                  softWrap: true,
                ),
                if (!exc.blocking && caps.canAckWarning)
                  AfButton(
                    key: ValueKey('mc_ack_btn_${exc.exceptionId}'),
                    onPressed: () => onAcknowledgeWarning(exc.exceptionId),
                    child: Text('Принять ${exc.ruleCode}'),
                  ),
              ],
            ),
          ),
        if (caps.canAckWarning && draft.exceptions.any((e) => !e.blocking))
          AfTextField(
            key: const ValueKey('mc_ack_reason_input'),
            controller: ackReasonController,
            label: 'Причина решения по предупреждению',
          ),
        for (final ack in controller.warningAcks)
          Text(
            'Решение ${ack.exceptionId}: автор ${ack.authorId}, версия ${ack.policyVersion}, '
            'причина «${ack.reason}»',
            key: ValueKey('mc_ack_summary_${ack.exceptionId}'),
            softWrap: true,
          ),
      ],
    ),
  );

  Widget _consequencesCard(McConsentDraft draft, McRoleCapabilities caps) => AfCard(
    key: const ValueKey('mc_consent_consequences_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          'Последствия: мягкое закрытие периода ${draft.postingPeriod}'
          '${draft.isYearReformation ? ' с годовой реформацией' : ' без годовой реформации'}.',
          softWrap: true,
        ),
        for (final note in draft.consequences) Text('• $note', softWrap: true),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (caps.canRunClose)
              AfButton(
                key: const ValueKey('mc_confirm_close_btn'),
                primary: true,
                onPressed: controller.submitting ? null : onConfirmClose,
                child: const Text('Подтвердить закрытие'),
              ),
          ],
        ),
      ],
    ),
  );

  Widget _attemptCard(McConsentAttempt attempt) => AfCard(
    key: const ValueKey('mc_consent_attempt_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          'Попытка ${attempt.intentKey} · статус ${attempt.status.name}'
          ' · отправок ${attempt.sendCount} · эффектов ${attempt.effects}'
          '${attempt.idempotencyReplayed ? ' · повтор без новых проводок' : ''}',
          key: const ValueKey('mc_attempt_summary'),
          softWrap: true,
        ),
        if (attempt.receiptId.isNotEmpty || attempt.closeRunId.isNotEmpty)
          Text(
            'Квитанция: ${attempt.receiptId} · Запуск: ${attempt.closeRunId}'
            '${attempt.supersededRunId.isNotEmpty ? ' · Заменён: ${attempt.supersededRunId}' : ''}',
            key: const ValueKey('mc_attempt_receipt'),
            softWrap: true,
          ),
        if (attempt.note.isNotEmpty) Text(attempt.note, softWrap: true),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (attempt.status == McAttemptStatus.unknownOutcome && attempt.frozenBody != null)
              AfButton(
                key: const ValueKey('mc_retry_same_key_btn'),
                primary: true,
                onPressed: controller.submitting ? null : onRetrySameKey,
                child: const Text('Повторить с тем же ключом'),
              ),
            if (attempt.intentKey.isNotEmpty)
              AfButton(
                key: const ValueKey('mc_check_receipt_btn'),
                onPressed: onReconcileReceipt,
                child: const Text('Проверить квитанцию'),
              ),
          ],
        ),
      ],
    ),
  );

  Widget _historyCard() => AfCard(
    key: const ValueKey('mc_consent_history_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('История запусков месяца:', softWrap: true),
        if (controller.historyMissingId.isNotEmpty)
          Text(
            'Запуск ${controller.historyMissingId} не найден (404). Активный запуск не подставлен.',
            key: const ValueKey('mc_history_missing'),
            softWrap: true,
          ),
        for (final run in controller.runs)
          Text(
            '${run.id} · ${run.status} · происхождение ${run.originStatus}'
            '${run.refreshRequired ? ' · требуется обновление (только чтение)' : ''}'
            '${run.supersededRunId != null ? ' · заменён ${run.supersededRunId}' : ''}'
            '${run.budgetVariance != null ? ' · отклонение ${run.budgetVariance!.minor} ${run.budgetVariance!.currency}' : ''}',
            key: ValueKey('mc_run_row_${run.id}'),
            softWrap: true,
          ),
        if (controller.selectedRun != null)
          Text(
            'Открыт запуск ${controller.selectedRun!.id} · квитанция ${controller.selectedRun!.intentKey ?? 'неизвестна'}',
            key: const ValueKey('mc_selected_run'),
            softWrap: true,
          ),
      ],
    ),
  );
}
