/// Thin Flutter view for «Бюджет денег → Разобрать отклонение» and
/// «История версий» (B47a).
///
/// Built strictly with `package:aifina_ui/aifina_ui.dart` (0 Material/Cupertino,
/// 0 `double`/`num` for money, 0 business logic). State lives in [BudgetPlanFactController]
/// outside this widget tree so resize (`1366 <-> narrow`), panel close/reopen, and route
/// changes preserve `activeAttemptKey`, `pendingOutcome`, and draft inputs.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'budget_plan_fact_controller.dart';

class BudgetPlanFactView extends StatelessWidget {
  const BudgetPlanFactView({
    super.key,
    required this.controller,
    required this.isWide,
    required this.rowFocusNodes,
    required this.planMinorController,
    required this.basisController,
    this.periodController,
    this.executionMinorController,
    required this.onReload,
    required this.onSelectLimit,
    required this.onSelectPeriod,
    required this.onSelectRevision,
    required this.onSelectTab,
    required this.onBackToList,
    required this.onPublish,
    required this.onRecoverByKey,
    required this.onPolicyChanged,
    this.onExecutionPolicyChanged,
    this.onOpenPublishForm,
    this.onClosePublishForm,
    required this.onDraftChanged,
  });

  final BudgetPlanFactController controller;
  final bool isWide;
  final Map<String, FocusNode> rowFocusNodes;
  final TextEditingController planMinorController;
  final TextEditingController basisController;
  final TextEditingController? periodController;
  final TextEditingController? executionMinorController;
  final VoidCallback onReload;
  final ValueChanged<String> onSelectLimit;
  final ValueChanged<String> onSelectPeriod;
  final ValueChanged<BudgetPlanRevision> onSelectRevision;
  final ValueChanged<BudgetPlanFactTab> onSelectTab;
  final VoidCallback onBackToList;
  final VoidCallback onPublish;
  final VoidCallback onRecoverByKey;
  final ValueChanged<BudgetLimitPolicy> onPolicyChanged;
  final ValueChanged<BudgetLimitPolicy>? onExecutionPolicyChanged;
  final VoidCallback? onOpenPublishForm;
  final VoidCallback? onClosePublishForm;
  final VoidCallback onDraftChanged;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final showSplit = isWide;
    final showList = showSplit || !c.narrowShowingDetail;
    final showDetail = showSplit || c.narrowShowingDetail;

    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.escape): () {
          if (!isWide && c.narrowShowingDetail) {
            onBackToList();
          } else if (c.activeTab != BudgetPlanFactTab.planFact) {
            onSelectTab(BudgetPlanFactTab.planFact);
          }
        },
        const SingleActivator(LogicalKeyboardKey.arrowDown): () => _moveSelection(1),
        const SingleActivator(LogicalKeyboardKey.arrowUp): () => _moveSelection(-1),
      },
      child: Focus(
        debugLabel: 'budget_plan_fact_root',
        child: Column(
          key: const ValueKey('budget_plan_fact_root'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(c),
            if (!c.compatibility.readAllowed) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('budget_incompatible_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Несовместимая версия клиента', role: 'tax.urgent'),
                    const SizedBox(height: 6),
                    Text(
                      c.compatibility.actionPrompt ??
                          'Откройте поддерживаемый вход контракта v1.',
                      softWrap: true,
                    ),
                  ],
                ),
              ),
            ] else ...[
              if (!c.compatibility.writeAllowed) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('budget_readonly_compat_banner'),
                  child: Text(
                    c.compatibility.actionPrompt ??
                        'Чтение прежнего результата разрешено; запись отключена.',
                    softWrap: true,
                  ),
                ),
              ],
              if (!c.allowBudgetPublish) ...[
                const SizedBox(height: 8),
                const AfCard(
                  key: ValueKey('budget_rollback_banner'),
                  child: Text(
                    'Публикация новых редакций приостановлена (режим возврата). Доступно чтение прежней версии.',
                    softWrap: true,
                  ),
                ),
              ],
              if (c.hasUnknownOutcome) ...[
                const SizedBox(height: 8),
                _unknownOutcomeBanner(c),
              ],
              if (c.errorMessage.isNotEmpty && !c.hasUnknownOutcome) ...[
                const SizedBox(height: 8),
                _errorBanner(c),
              ],
              if (c.lastNotice.isNotEmpty) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('budget_notice_banner'),
                  child: Text(c.lastNotice, softWrap: true),
                ),
              ],
              const SizedBox(height: 10),
              if (c.phase == BudgetPlanFactPhase.denied)
                const AfCard(
                  key: const ValueKey('budget_denied_card'),
                  child: Text(
                    'Недостаточно прав для просмотра бюджета в выбранной организации.',
                    softWrap: true,
                  ),
                )
              else if (showSplit)
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(width: 340, child: _listPane(c)),
                    const SizedBox(width: 12),
                    Expanded(child: _detailPane(c)),
                  ],
                )
              else ...[
                if (showList) _listPane(c),
                if (showDetail) _detailPane(c),
              ],
            ],
          ],
        ),
      ),
    );
  }

  void _moveSelection(int delta) {
    final c = controller;
    if (c.activeTab == BudgetPlanFactTab.history) {
      final revs = c.history?.revisions ?? const <BudgetPlanRevision>[];
      if (revs.isEmpty) return;
      final idx = revs.indexWhere((r) => r.revisionNo == c.selectedRevisionNo);
      final next = (idx < 0 ? 0 : idx + delta).clamp(0, revs.length - 1);
      final rev = revs[next];
      onSelectRevision(rev);
      rowFocusNodes[rev.revisionId]?.requestFocus();
      return;
    }
    if (c.limits.isEmpty) return;
    final idx = c.limits.indexWhere((l) => l.limitId == c.selectedLimitId);
    final next = (idx < 0 ? 0 : idx + delta).clamp(0, c.limits.length - 1);
    final item = c.limits[next];
    onSelectLimit(item.limitId);
    rowFocusNodes[item.limitId]?.requestFocus();
  }

  Widget _header(BudgetPlanFactController c) {
    final periods = c.allowedPeriods.isNotEmpty ? c.allowedPeriods : c.publishedPeriods;
    return AfCard(
      key: const ValueKey('budget_header_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const Text(
                'Бюджет денег → Разобрать отклонение',
                key: ValueKey('budget_screen_title'),
                softWrap: true,
              ),
              const Text(
                'Экран: aifina.cfo.bdds · действие: explain_variance',
                key: ValueKey('budget_bdds_screen_meta'),
                softWrap: true,
              ),
              if (c.lastConfirmedRevisionNo != null)
                AfBadge('Подтверждена v${c.lastConfirmedRevisionNo}'),
              AfButton(
                key: const ValueKey('budget_reload_btn'),
                onPressed: c.busy ? null : onReload,
                child: const Text('Обновить'),
              ),
            ],
          ),
          if (periods.isNotEmpty) ...[
            const SizedBox(height: 8),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final p in periods)
                  AfButton(
                    key: ValueKey('budget_period_$p'),
                    primary: c.selectedPeriod == p,
                    onPressed: c.busy ? null : () => onSelectPeriod(p),
                    child: Text(p),
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _unknownOutcomeBanner(BudgetPlanFactController c) {
    final pending = c.pendingOutcome!;
    return AfCard(
      key: const ValueKey('budget_unknown_outcome_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const AfBadge('Результат публикации неизвестен', role: 'tax.urgent'),
          const SizedBox(height: 6),
          Text(pending.message, softWrap: true),
          Text(
            'Ключ попытки: ${pending.attemptKey} · Период: ${pending.periodMonth}',
            key: const ValueKey('budget_unknown_attempt_key'),
            softWrap: true,
          ),
          const SizedBox(height: 6),
          AfButton(
            key: const ValueKey('budget_recover_btn'),
            onPressed: c.busy ? null : onRecoverByKey,
            child: const Text('Проверить публикацию по ключу'),
          ),
        ],
      ),
    );
  }

  Widget _errorBanner(BudgetPlanFactController c) {
    return AfCard(
      key: const ValueKey('budget_error_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(c.errorMessage, softWrap: true),
          if (c.supportRef.isNotEmpty) Text('Код обращения: ${c.supportRef}', softWrap: true),
        ],
      ),
    );
  }

  Widget _listPane(BudgetPlanFactController c) {
    return AfCard(
      key: const ValueKey('budget_list_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('Статьи бюджета', softWrap: true),
          const SizedBox(height: 8),
          if (c.limits.isEmpty) ...[
            const Text('В текущей области нет опубликованных статей бюджета.', softWrap: true),
            const SizedBox(height: 6),
            AfButton(
              key: const ValueKey('budget_empty_select_plan_btn'),
              onPressed: c.busy ? null : onReload,
              child: const Text('Выбрать опубликованный план'),
            ),
          ]
          else
            for (final item in c.limits)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: AfButton(
                  key: ValueKey('budget_limit_row_${item.limitId}'),
                  focusNode: rowFocusNodes[item.limitId],
                  primary: item.limitId == c.selectedLimitId,
                  onPressed: () => onSelectLimit(item.limitId),
                  child: Text(
                    item.articleTitle.isNotEmpty ? item.articleTitle : item.limitId,
                    softWrap: true,
                  ),
                ),
              ),
        ],
      ),
    );
  }

  Widget _detailPane(BudgetPlanFactController c) {
    return AfCard(
      key: const ValueKey('budget_detail_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (!isWide) ...[
            Align(
              alignment: Alignment.centerLeft,
              child: AfButton(
                key: const ValueKey('budget_back_btn'),
                onPressed: onBackToList,
                child: const Text('Назад к списку'),
              ),
            ),
            const SizedBox(height: 8),
          ],
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('budget_tab_plan_fact'),
                primary: c.activeTab == BudgetPlanFactTab.planFact,
                onPressed: () => onSelectTab(BudgetPlanFactTab.planFact),
                child: const Text('Разобрать отклонение'),
              ),
              AfButton(
                key: const ValueKey('budget_tab_history'),
                primary: c.activeTab == BudgetPlanFactTab.history,
                onPressed: () => onSelectTab(BudgetPlanFactTab.history),
                child: const Text('История версий'),
              ),
            ],
          ),
          const SizedBox(height: 10),
          switch (c.activeTab) {
            BudgetPlanFactTab.planFact => _planFactTab(c),
            BudgetPlanFactTab.history => _historyTab(c),
          },
        ],
      ),
    );
  }

  Widget _planFactTab(BudgetPlanFactController c) {
    final snap = c.snapshot;
    if (snap == null || !snap.hasPublishedPlan) {
      return Column(
        key: const ValueKey('budget_empty_plan_card'),
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text(
            'До первой публикации план отсутствует.',
            softWrap: true,
          ),
          if (c.publishedPeriods.isNotEmpty) ...[
            const SizedBox(height: 6),
            const Text('Выберите опубликованный план:', softWrap: true),
            const SizedBox(height: 6),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final p in c.publishedPeriods)
                  AfButton(
                    key: ValueKey('budget_choose_published_$p'),
                    onPressed: () => onSelectPeriod(p),
                    child: Text('Открыть $p'),
                  ),
              ],
            ),
          ],
        ],
      );
    }

    final rev = snap.selectedRevision!;
    final res = snap.reserves;
    return Column(
      key: const ValueKey('budget_plan_fact_content'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfBadge('Период ${snap.periodMonth} · v${rev.revisionNo}'),
            if (snap.varianceSign != null)
              AfBadge(
                snap.varianceSign!.labelRu,
                role: snap.varianceSign == BudgetVarianceSign.overPlan ? 'tax.urgent' : 'accounting.debit',
              ),
          ],
        ),
        const SizedBox(height: 8),
        Text(
          'План: ${snap.plan != null ? formatMoneyDtoRu(snap.plan!) : 'нет данных'}',
          key: const ValueKey('budget_metric_plan'),
          softWrap: true,
        ),
        Text(
          'Факт: ${snap.fact != null ? formatMoneyDtoRu(snap.fact!) : 'нет подтверждённого факта'}',
          key: const ValueKey('budget_metric_fact'),
          softWrap: true,
        ),
        Text(
          'Отклонение (факт − план): ${snap.factMinusPlan != null ? formatMoneyDtoRu(snap.factMinusPlan!) : '—'}',
          key: const ValueKey('budget_metric_variance'),
          softWrap: true,
        ),
        const SizedBox(height: 6),
        Text('Политика заявки: ${rev.policy.labelRu}', softWrap: true),
        Text(
          'Политика исполнения: ${rev.executionPolicy?.labelRu ?? 'не задана'}',
          softWrap: true,
        ),
        const SizedBox(height: 6),
        Text(
          'Основание факта: ${snap.factBasis?.labelRu ?? snap.factStatus}',
          key: const ValueKey('budget_fact_basis'),
          softWrap: true,
        ),
        if (snap.factEvidenceRefs.isNotEmpty)
          Text(
            'Подтверждающие документы: ${snap.factEvidenceRefs.join(', ')}',
            softWrap: true,
          ),
        const SizedBox(height: 6),
        Text(
          'Резерв заявок: ${res.requestReserved != null ? formatMoneyDtoRu(res.requestReserved!) : '—'} · '
          'Резерв исполнения: ${res.executionReserved != null ? formatMoneyDtoRu(res.executionReserved!) : '—'} · '
          'Исполнено: ${res.executed != null ? formatMoneyDtoRu(res.executed!) : '—'}',
          key: const ValueKey('budget_reserves_summary'),
          softWrap: true,
        ),
        if (res.legacyUnsplitReserved != null)
          Text(
            'Неразделённый резерв (legacy): ${formatMoneyDtoRu(res.legacyUnsplitReserved!)}',
            softWrap: true,
          ),
        const SizedBox(height: 6),
        Text('Автор редакции: ${rev.authorPrincipalId}', softWrap: true),
        Text('Границы: ${rev.periodStartDay} — ${rev.periodEndDay}', softWrap: true),
        Text('Основание плана: ${rev.basisRef}', softWrap: true),
        if (c.preview != null) ...[
          const SizedBox(height: 10),
          _previewCard(c.preview!),
        ],
      ],
    );
  }

  Widget _previewCard(BudgetLimitPreview p) {
    return AfCard(
      key: const ValueKey('budget_z130_preview_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          AfBadge(
            p.blocked ? 'Блокировка лимита' : (p.warningRequired ? 'Предупреждение (Signal)' : 'В пределах лимита'),
            role: p.overrunMinor > BigInt.zero ? 'tax.urgent' : 'accounting.debit',
          ),
          const SizedBox(height: 6),
          Text('Доступно до решения: ${formatSignedMinorRu(p.availableBeforeMinor, p.currency)}', softWrap: true),
          Text('Превышение: ${formatSignedMinorRu(p.overrunMinor, p.currency)}', softWrap: true),
          Text('Резерв после: ${formatSignedMinorRu(p.projectedReservedMinor, p.currency)}', softWrap: true),
          const Text('Передачи и списания отсутствуют.', softWrap: true),
        ],
      ),
    );
  }

  Widget _historyTab(BudgetPlanFactController c) {
    final hist = c.history;
    return Column(
      key: const ValueKey('budget_history_content'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (hist == null || hist.revisions.isEmpty)
          const Text('История публикаций пуста.', softWrap: true)
        else ...[
          const Text('Редакции бюджета:', softWrap: true),
          const SizedBox(height: 6),
          for (final rev in hist.revisions)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: AfCard(
                key: ValueKey('budget_revision_row_${rev.revisionId}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    AfButton(
                      key: ValueKey('budget_select_revision_${rev.revisionNo}'),
                      focusNode: rowFocusNodes[rev.revisionId],
                      primary: c.selectedRevisionNo == rev.revisionNo,
                      onPressed: () => onSelectRevision(rev),
                      child: Text(
                        '${rev.periodMonth} · v${rev.revisionNo} · ${formatMoneyDtoRu(rev.planLimit)}',
                      ),
                    ),
                    const SizedBox(height: 4),
                    Text('Автор: ${rev.authorPrincipalId} · Границы: ${rev.periodStartDay} — ${rev.periodEndDay}', softWrap: true),
                    Text('Основание: ${rev.basisRef}', softWrap: true),
                    Text('Политика заявки: ${rev.policy.labelRu} · Исполнения: ${rev.executionPolicy?.labelRu ?? 'не задана'}', softWrap: true),
                    if (rev.attemptKey.isNotEmpty)
                      Text('Ключ попытки: ${rev.attemptKey}', softWrap: true),
                  ],
                ),
              ),
            ),
        ],
        if (hist != null && hist.operations.isNotEmpty) ...[
          const SizedBox(height: 10),
          const Text('Журнал операций:', softWrap: true),
          const SizedBox(height: 4),
          for (final op in hist.operations)
            Text(
              '${op.operationKind} · ${op.outcome} · ключ ${op.attemptKey} · автор ${op.actorPrincipalId}',
              softWrap: true,
            ),
        ],
        if (c.canShowPublishForm && !(c.publishFormOpen || c.offerRepublishForPeriod)) ...[
          const SizedBox(height: 12),
          AfButton(
            key: const ValueKey('budget_open_publish_form_btn'),
            primary: false,
            onPressed: c.busy ? null : onOpenPublishForm,
            child: const Text('Новая публикация / редакция'),
          ),
        ],
        if (c.canShowPublishForm && (c.publishFormOpen || c.offerRepublishForPeriod)) ...[
          const SizedBox(height: 12),
          AfCard(
            key: const ValueKey('budget_publish_form'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text('Опубликовать новую редакцию', softWrap: true),
                if (periodController != null) ...[
                  const SizedBox(height: 6),
                  AfTextField(
                    key: const ValueKey('budget_publish_period_field'),
                    controller: periodController,
                    enabled: !c.busy,
                    label: 'Целевой период (YYYY-MM)',
                    onChanged: (_) => onDraftChanged(),
                  ),
                ],
                const SizedBox(height: 6),
                AfTextField(
                  key: const ValueKey('budget_publish_plan_field'),
                  controller: planMinorController,
                  enabled: !c.busy,
                  label: 'Сумма плана (в минимальных единицах)',
                  onChanged: (_) => onDraftChanged(),
                ),
                const SizedBox(height: 6),
                AfTextField(
                  key: const ValueKey('budget_publish_basis_field'),
                  controller: basisController,
                  enabled: !c.busy,
                  label: 'Основание публикации',
                  onChanged: (_) => onDraftChanged(),
                ),
                const SizedBox(height: 6),
                const Text('Политика заявки:', softWrap: true),
                const SizedBox(height: 4),
                Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    AfButton(
                      key: const ValueKey('budget_policy_signal_btn'),
                      primary: c.draftPolicy == BudgetLimitPolicy.signal,
                      onPressed: () => onPolicyChanged(BudgetLimitPolicy.signal),
                      child: const Text('Сигнальный'),
                    ),
                    AfButton(
                      key: const ValueKey('budget_policy_blocking_btn'),
                      primary: c.draftPolicy == BudgetLimitPolicy.blockingEscalate,
                      onPressed: () => onPolicyChanged(BudgetLimitPolicy.blockingEscalate),
                      child: const Text('Блокирующий'),
                    ),
                  ],
                ),
                if (executionMinorController != null) ...[
                  const SizedBox(height: 6),
                  AfTextField(
                    key: const ValueKey('budget_publish_exec_minor_field'),
                    controller: executionMinorController,
                    enabled: !c.busy,
                    label: 'Лимит исполнения (необязательно, мин. ед.)',
                    onChanged: (_) => onDraftChanged(),
                  ),
                ],
                if (onExecutionPolicyChanged != null) ...[
                  const SizedBox(height: 6),
                  const Text('Политика исполнения:', softWrap: true),
                  const SizedBox(height: 4),
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('budget_exec_policy_signal_btn'),
                        primary: c.draftExecutionPolicy == BudgetLimitPolicy.signal,
                        onPressed: () => onExecutionPolicyChanged!(BudgetLimitPolicy.signal),
                        child: const Text('Исп.: сигнальный'),
                      ),
                      AfButton(
                        key: const ValueKey('budget_exec_policy_blocking_btn'),
                        primary: c.draftExecutionPolicy == BudgetLimitPolicy.blockingEscalate,
                        onPressed: () => onExecutionPolicyChanged!(BudgetLimitPolicy.blockingEscalate),
                        child: const Text('Исп.: блокирующий'),
                      ),
                    ],
                  ),
                ],
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  children: [
                    AfButton(
                      key: const ValueKey('budget_publish_submit_btn'),
                      primary: true,
                      onPressed: c.busy ? null : onPublish,
                      child: const Text('Подтвердить публикацию'),
                    ),
                    if (c.publishFormOpen && !c.offerRepublishForPeriod && onClosePublishForm != null)
                      AfButton(
                        key: const ValueKey('budget_publish_cancel_btn'),
                        primary: false,
                        onPressed: c.busy ? null : onClosePublishForm,
                        child: const Text('Скрыть'),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }
}
