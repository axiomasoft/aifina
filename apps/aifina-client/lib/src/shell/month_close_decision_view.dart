/// Thin `aifina_ui` view for late-document `D1` decisions and `M1/M2` comparison (`J13a`).
///
/// Zero Material/Cupertino imports; zero `double`/`num` for money.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'month_close_consent_controller.dart';
import 'month_close_decision_controller.dart';

const double _kWideDecisionPx = 1366;

class MonthCloseDecisionView extends StatelessWidget {
  const MonthCloseDecisionView({
    super.key,
    required this.controller,
    required this.reasonController,
    required this.onSelectOption,
    required this.onRecordD1,
    required this.onRetryD1,
    required this.onPostByD1,
    required this.onRetryPost,
    required this.onRecalculateC2,
    required this.onRetryC2,
    required this.onReconcileStep,
    required this.onBack,
    this.isWideOverride,
  });

  final MonthCloseDecisionController controller;
  final TextEditingController reasonController;
  final ValueChanged<McLateDateOption> onSelectOption;
  final VoidCallback onRecordD1;
  final VoidCallback onRetryD1;
  final VoidCallback onPostByD1;
  final VoidCallback onRetryPost;
  final VoidCallback onRecalculateC2;
  final VoidCallback onRetryC2;
  final ValueChanged<McStepKind> onReconcileStep;
  final VoidCallback onBack;
  final bool? isWideOverride;

  @override
  Widget build(BuildContext context) {
    final isWide = isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideDecisionPx;
    final part = controller.latePart;
    final perms = controller.permissions;
    final d1 = controller.decision;
    final post = controller.posting;
    final cmp = controller.comparison;
    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent && event.logicalKey == LogicalKeyboardKey.escape) {
          onBack();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        key: const ValueKey('mc_decision_view'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          AfCard(
            key: const ValueKey('mc_decision_header'),
            child: Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                AfButton(
                  key: const ValueKey('mc_decision_back_btn'),
                  onPressed: onBack,
                  child: Text(isWide ? 'К готовности' : 'Назад'),
                ),
                Text(
                  'Решение D1 и сравнение M1/M2 · активна ${controller.activeRunId}'
                  ' · декабрь: ${controller.decemberStateLabel}',
                  key: const ValueKey('mc_decision_heading'),
                  softWrap: true,
                ),
              ],
            ),
          ),
          if (controller.errorMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('mc_decision_error_card'),
              child: Text(
                '${controller.errorCode.isNotEmpty ? '${controller.errorCode}: ' : ''}${controller.errorMessage}',
                softWrap: true,
              ),
            ),
          if (controller.sourceRevoked)
            const AfCard(
              key: ValueKey('mc_decision_revoked_banner'),
              child: Text(kMcSourceRevokedMsg, softWrap: true),
            ),
          if (part != null && !controller.sourceRevoked) _partCard(part, perms),
          if (d1 != null && !controller.sourceRevoked) _d1ReceiptCard(d1),
          if (post != null && !controller.sourceRevoked) _postReceiptCard(post),
          for (final step in McStepKind.values)
            if (controller.attemptFor(step) != null) _stepCard(controller.attemptFor(step)!),
          if (cmp != null && !controller.sourceRevoked) _comparisonCard(cmp),
        ],
      ),
    );
  }

  Widget _partCard(McLatePartDetail part, McDecisionPermissions perms) => AfCard(
    key: const ValueKey('mc_late_part_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          'Поздняя часть ${part.externalPartKey} (док. ${part.documentId}) · '
          'экономическая дата ${part.economicDate} · получена ${part.receivedOn} · '
          'сумма ${part.amount.minor} ${part.amount.currency}',
          key: const ValueKey('mc_late_part_summary'),
          softWrap: true,
        ),
        if (part.deferredComparison != null)
          Text(
            'Сравнение версий: местная ${part.deferredComparison!.localVersion}, '
            'подтверждённая ${part.deferredComparison!.confirmedVersion}, '
            'сторно=${part.deferredComparison!.stornoCreated ? 'да' : 'нет'}, '
            'дальше: ${part.deferredComparison!.allowedNextAction}',
            key: const ValueKey('mc_deferred_comparison'),
            softWrap: true,
          ),
        if (part.refusalReason.isNotEmpty)
          Text('Основание отказа: ${part.refusalReason}', softWrap: true),
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final opt in part.options)
              AfButton(
                key: ValueKey('mc_opt_${opt.resolution.name}'),
                primary: controller.selectedOption?.resolution == opt.resolution,
                onPressed: () => onSelectOption(opt),
                child: Text('${opt.label} (${opt.date})'),
              ),
          ],
        ),
        AfTextField(
          key: const ValueKey('mc_decision_reason_input'),
          controller: reasonController,
          label: 'Основание решения D1 / проведения',
        ),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (perms.canDecideDate)
              AfButton(
                key: const ValueKey('mc_record_d1_btn'),
                primary: true,
                onPressed: onRecordD1,
                child: const Text('Записать D1'),
              ),
            if (perms.canPostLateDoc)
              AfButton(
                key: const ValueKey('mc_post_p1_btn'),
                onPressed: onPostByD1,
                child: const Text('Провести S по D1'),
              ),
            if (perms.canRerunClose)
              AfButton(
                key: const ValueKey('mc_reclose_c2_btn'),
                onPressed: onRecalculateC2,
                child: const Text('Пересчитать M2 (C2)'),
              ),
          ],
        ),
      ],
    ),
  );

  Widget _d1ReceiptCard(McDateDecisionReceipt d1) => AfCard(
    key: const ValueKey('mc_d1_receipt_card'),
    child: Text(
      'D1 ${d1.decisionId} (ключ ${d1.intentKey}) · дата действия ${d1.selectedDate} · '
      'период ${d1.targetPeriod} · groupConfirmed=${d1.groupConfirmed} · причина «${d1.reason}»',
      key: const ValueKey('mc_d1_receipt_text'),
      softWrap: true,
    ),
  );

  Widget _postReceiptCard(McLatePostingReceipt post) => AfCard(
    key: const ValueKey('mc_post_receipt_card'),
    child: Text(
      'Проведение ${post.postingGroupId} (ключ ${post.postingIntentKey}) · D1 ${post.decisionId} · '
      'дата ${post.occurredOn} · сумма ${post.netAmount.minor} ${post.netAmount.currency}',
      key: const ValueKey('mc_post_receipt_text'),
      softWrap: true,
    ),
  );

  Widget _stepCard(McStepAttempt attempt) => AfCard(
    key: ValueKey('mc_step_${attempt.step.name}'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          '${attempt.step.name} · ключ ${attempt.intentKey} · статус ${attempt.status.name}'
          ' · отправок ${attempt.sendCount} · эффектов ${attempt.effects}'
          '${attempt.replayed ? ' · повтор' : ''}',
          softWrap: true,
        ),
        if (attempt.note.isNotEmpty) Text(attempt.note, softWrap: true),
        if (attempt.status == McStepStatus.unknownOutcome &&
            attempt.step == McStepKind.decisionD1)
          AfButton(
            key: const ValueKey('mc_retry_d1_btn'),
            onPressed: onRetryD1,
            child: const Text('Повторить D1'),
          ),
        if (attempt.status == McStepStatus.unknownOutcome &&
            attempt.step == McStepKind.postPart)
          AfButton(
            key: const ValueKey('mc_retry_p1_btn'),
            onPressed: onRetryPost,
            child: const Text('Повторить P1'),
          ),
        if (attempt.status == McStepStatus.unknownOutcome &&
            attempt.step == McStepKind.recloseC2)
          AfButton(
            key: const ValueKey('mc_retry_c2_btn'),
            onPressed: onRetryC2,
            child: const Text('Повторить C2'),
          ),
        if (attempt.intentKey.isNotEmpty)
          AfButton(
            key: ValueKey('mc_reconcile_${attempt.step.name}_btn'),
            onPressed: () => onReconcileStep(attempt.step),
            child: const Text('Сверить квитанцию'),
          ),
      ],
    ),
  );

  Widget _comparisonCard(McRunComparison cmp) {
    final delta = cmp.deltaRevenue();
    String moneyOrDash(McMoneyMinor? m) => m == null ? '—' : '${m.minor} ${m.currency}';
    final hasBudget =
        cmp.budgetVersion != null ||
        cmp.budgetPlan != null ||
        cmp.m1BudgetVariance != null ||
        cmp.m2BudgetVariance != null;
    return AfCard(
      key: const ValueKey('mc_comparison_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text(
            'Сравнение ${cmp.m1RunId} (${cmp.m1Status}) → ${cmp.m2RunId} (${cmp.m2Status}) · '
            'активна ${cmp.activeRunId}',
            key: const ValueKey('mc_comparison_header'),
            softWrap: true,
          ),
          Text(
            'Выручка: ${cmp.m1Revenue.minor} → ${cmp.m2Revenue.minor} ${cmp.m2Revenue.currency} · '
            'разница ${delta.minor} ${delta.currency} · часть ${cmp.linkedPartKey} · '
            'D1 ${cmp.linkedDecisionId} · автор ${cmp.diffAuthor} · дата ${cmp.effectiveDate}',
            key: const ValueKey('mc_comparison_delta'),
            softWrap: true,
          ),
          if (hasBudget)
            Text(
              'Бюджет ${cmp.budgetVersion ?? '—'} (план ${moneyOrDash(cmp.budgetPlan)}) · '
              'исходный ${cmp.m1RunId}: факт ${moneyOrDash(cmp.m1Actual)}, '
              'отклонение ${moneyOrDash(cmp.m1BudgetVariance)} → '
              'редакция ${cmp.m2RunId}: факт ${moneyOrDash(cmp.m2Actual)}, '
              'отклонение ${moneyOrDash(cmp.m2BudgetVariance)}',
              key: const ValueKey('mc_comparison_budget'),
              softWrap: true,
            ),
          Text(
            'Сторно записей M1: ${cmp.m1ReversalCount} · исходная продажа сторнирована: '
            '${cmp.sourceSaleReversed ? 'да' : 'нет'}'
            '${cmp.bankLineSecondSale != null ? ' · вторая продажа от банковской строки: ${cmp.bankLineSecondSale! ? 'да' : 'нет'}' : ''}',
            key: const ValueKey('mc_comparison_reversals'),
            softWrap: true,
          ),
        ],
      ),
    );
  }
}
