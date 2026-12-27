/// Thin `aifina_ui` renderer for B56a bulk statement decision review (`Выписки →
/// Сверить операции → Предложения`).
///
/// Zero Material/Cupertino, zero `double`/`num` for money, zero business logic.
/// Narrow windows (`!isWide`) show sequential detail view with `PopScope`, `Escape`,
/// and back button restoring focus to the row's `FocusNode`. Wide windows (`>= 1366px`)
/// render list and inspector side by side with keyboard navigation.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'bulk_decision_controller.dart';

String _formatBucketSummary(Map<String, CurrencyBucketTotals> buckets) {
  if (buckets.isEmpty) return '0 (0)';
  return buckets.entries
      .map((e) => '${e.key}: ${e.value.count} шт., расход ${e.value.outflowMinor}, приход ${e.value.inflowMinor}')
      .join(' · ');
}

class BulkDecisionView extends StatelessWidget {
  const BulkDecisionView({
    super.key,
    required this.controller,
    required this.rowFocusFor,
    required this.onToggleRow,
    required this.onSelectRow,
    required this.onCloseDetail,
    required this.onSwitchView,
    required this.onCompare,
    required this.onReselectUnchanged,
    required this.onConfirm,
    required this.onHandoffQueue,
    required this.onRereadQueue,
    required this.onRestoreAccept,
    this.onReviewDriftedRow,
    this.onCreateReview,
    this.onRequestAccess,
    this.criterionController,
    this.acceptIntentController,
    this.queueIntentController,
    this.isWide = true,
  });

  final BulkDecisionController controller;
  final FocusNode Function(String txId) rowFocusFor;
  final ValueChanged<String> onToggleRow;
  final ValueChanged<String> onSelectRow;
  final VoidCallback onCloseDetail;
  final ValueChanged<BulkDecisionSubView> onSwitchView;
  final VoidCallback onCompare;
  final VoidCallback onReselectUnchanged;
  final VoidCallback onConfirm;
  final VoidCallback onHandoffQueue;
  final ValueChanged<String> onRereadQueue;
  final ValueChanged<String> onRestoreAccept;
  final ValueChanged<DriftedCandidate>? onReviewDriftedRow;
  final VoidCallback? onCreateReview;
  final VoidCallback? onRequestAccess;
  final TextEditingController? criterionController;
  final TextEditingController? acceptIntentController;
  final TextEditingController? queueIntentController;
  final bool isWide;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final focusedTx = c.focusedTxId;
    final showNarrowDetail = !isWide && focusedTx.isNotEmpty && !c.accessDenied;

    Widget content = Column(
      key: const ValueKey('bulk_decision_root'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildHeader(c),
        const SizedBox(height: 8),
        const AfCard(
          key: ValueKey('bulk_decision_consequences_banner'),
          child: Text(
            'Последствия: подтверждение предложения фиксирует выбор по неизменным строкам. Оно НЕ создаёт черновики, НЕ проводит документы и НЕ переводит деньги.',
            softWrap: true,
          ),
        ),
        if (c.incompatibleReadOnly || c.compatibility.blocksWrite) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('bulk_decision_compat_banner'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const AfBadge('Режим только чтения (несовместимая версия клиента)', role: 'tax.urgent'),
                Text(c.compatibilityPrompt ?? kIncompatibleClientVersionPrompt, softWrap: true),
              ],
            ),
          ),
        ],
        if (c.accessDenied) ...[
          const SizedBox(height: 8),
          _buildForbidden(c),
        ] else ...[
          if (c.errorMessage.isNotEmpty) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('bulk_decision_error_banner'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (c.tamperRejected)
                    const AfBadge('Подмена или конфликт отвергнуты', role: 'status.danger'),
                  Text(c.errorMessage, softWrap: true),
                  if (c.errorCode.isNotEmpty)
                    Text('Код: ${c.errorCode}', key: const ValueKey('bulk_decision_error_code')),
                ],
              ),
            ),
          ],
          if (c.driftBlocksConfirmation) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('bulk_decision_drift_banner'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  AfBadge(
                    'Состав изменился (${c.comparison?.drifted.length ?? 0} изменённых строк) — старое подтверждение запрещено',
                    role: 'tax.urgent',
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('bulk_decision_reselect_unchanged_btn'),
                        primary: true,
                        onPressed: c.busy ? null : onReselectUnchanged,
                        child: Text(
                          'Явно выбрать неизменные заново (${c.comparison?.unchanged.length ?? 0})',
                        ),
                      ),
                      if (onReviewDriftedRow != null &&
                          (c.comparison?.drifted.isNotEmpty ?? false))
                        for (final d in c.comparison!.drifted)
                          AfButton(
                            key: ValueKey('bulk_decision_review_drifted_${d.txId}'),
                            onPressed: c.busy ? null : () => onReviewDriftedRow!(d),
                            child: Text('Проверить изменённую строку ${d.txId}'),
                          ),
                    ],
                  ),
                ],
              ),
            ),
          ],
          if (c.pendingAcceptUnknownOutcome || c.pendingQueueUnknownOutcome) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('bulk_decision_pending_banner'),
              child: Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (c.pendingAcceptUnknownOutcome)
                    Text(
                      'Ключ попытки решения: ${c.pendingAcceptIntentKey}',
                      key: const ValueKey('bulk_decision_pending_accept_key'),
                    ),
                  if (c.pendingQueueUnknownOutcome) ...[
                    Text(
                      'Ключ попытки очереди: ${c.pendingQueueIntentKey}',
                      key: const ValueKey('bulk_decision_pending_queue_key'),
                    ),
                    AfButton(
                      key: const ValueKey('bulk_decision_reread_queue_btn'),
                      onPressed: c.busy ? null : () => onRereadQueue(c.pendingQueueIntentKey),
                      child: const Text('Сверить очередь'),
                    ),
                    if (c.canQueueForRole)
                      AfButton(
                        key: const ValueKey('bulk_decision_resume_queue_btn'),
                        onPressed: c.busy ? null : onHandoffQueue,
                        child: const Text('Довести недостающие в очередь'),
                      ),
                  ],
                ],
              ),
            ),
          ],
          const SizedBox(height: 8),
          _buildSummary(c),
          const SizedBox(height: 8),
          _buildActions(c),
          const SizedBox(height: 8),
          if (showNarrowDetail)
            _buildDetailPanel(c, focusedTx, showBackButton: true)
          else if (c.activeView == BulkDecisionSubView.exclusions)
            _buildExclusionsList(c)
          else if (c.activeView == BulkDecisionSubView.history)
            _buildHistoryPanel(c)
          else if (isWide && focusedTx.isNotEmpty)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: _buildCandidatesList(c)),
                const SizedBox(width: 12),
                Expanded(child: _buildDetailPanel(c, focusedTx, showBackButton: false)),
              ],
            )
          else
            _buildCandidatesList(c),
        ],
      ],
    );

    if (showNarrowDetail) {
      content = PopScope<Object?>(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (!didPop) onCloseDetail();
        },
        child: CallbackShortcuts(
          bindings: <ShortcutActivator, VoidCallback>{
            const SingleActivator(LogicalKeyboardKey.escape): onCloseDetail,
          },
          child: FocusScope(
            key: ValueKey('bulk_decision_narrow_scope_$focusedTx'),
            autofocus: true,
            child: Focus(autofocus: true, child: content),
          ),
        ),
      );
    }

    return content;
  }

  Widget _buildHeader(BulkDecisionController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          const AfHeading('Выписки → Сверить операции → Предложения'),
          if (c.lastConfirmedVersion > 0)
            AfBadge(
              'Подтверждённая версия: v${c.lastConfirmedVersion}',
              key: const ValueKey('bulk_decision_confirmed_version'),
              role: 'accounting.debit',
            ),
          if (c.snapshot != null)
            AfBadge(
              'Критерий: ${c.snapshot!.criterion}',
              key: const ValueKey('bulk_decision_criterion'),
            ),
          AfButton(
            key: const ValueKey('bulk_decision_tab_proposals'),
            selected: c.activeView == BulkDecisionSubView.proposals,
            onPressed: () => onSwitchView(BulkDecisionSubView.proposals),
            child: Text('Предложения (${c.snapshot?.candidates.length ?? 0})'),
          ),
          AfButton(
            key: const ValueKey('bulk_decision_tab_exclusions'),
            selected: c.activeView == BulkDecisionSubView.exclusions,
            onPressed: () => onSwitchView(BulkDecisionSubView.exclusions),
            child: Text(
              'Исключения (${c.snapshot?.exclusions.length ?? c.acceptRecord?.originalExclusions.length ?? 0})',
            ),
          ),
          AfButton(
            key: const ValueKey('bulk_decision_tab_history'),
            selected: c.activeView == BulkDecisionSubView.history,
            onPressed: () => onSwitchView(BulkDecisionSubView.history),
            child: const Text('История решений'),
          ),
        ],
      );

  Widget _buildSummary(BulkDecisionController c) {
    final acc = c.acceptRecord;
    final queue = c.queueRecord;
    return AfCard(
      key: const ValueKey('bulk_decision_summary'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            'Выбрано: ${c.selectedTxIds.length} · ${_formatBucketSummary(c.selectedTotalsByCurrency)}',
            key: const ValueKey('bulk_decision_selected_totals'),
          ),
          Text(
            'Вне отбора (исключения): ${(c.snapshot?.exclusions.length ?? acc?.originalExclusions.length ?? 0)} · ${_formatBucketSummary(c.excludedTotalsByCurrency)}',
            key: const ValueKey('bulk_decision_excluded_totals'),
          ),
          if (acc != null)
            Text(
              'Решение (${acc.intentKey}): принято ${acc.acceptedCount} · ${_formatBucketSummary(acc.acceptedByCurrency)} · ждёт просмотра: ${acc.staleCount} · не начато: ${acc.notStartedCount}',
              key: const ValueKey('bulk_decision_accept_summary'),
            ),
          if (queue != null)
            Text(
              'Очередь проведения (${queue.intentKey}): ссылок на черновики ${queue.linkedCount} · открыто ${queue.openCount} · проведено групп ${queue.journalGroupsCreated}',
              key: const ValueKey('bulk_decision_queue_summary'),
            ),
        ],
      ),
    );
  }

  Widget _buildActions(BulkDecisionController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (criterionController != null)
            SizedBox(
              width: 220,
              child: AfTextField(
                key: const ValueKey('bulk_decision_criterion_input'),
                controller: criterionController!,
                label: 'Критерий отбора',
              ),
            ),
          if (onCreateReview != null)
            AfButton(
              key: const ValueKey('bulk_decision_create_review_btn'),
              primary: c.snapshot == null,
              onPressed: c.busy || c.accessDenied || !c.canDecideForRole
                  ? null
                  : onCreateReview,
              child: const Text('Сформировать предложения'),
            ),
          AfButton(
            key: const ValueKey('bulk_decision_compare_btn'),
            onPressed: c.busy || c.snapshot == null ? null : onCompare,
            child: const Text('Сравнить состав'),
          ),
          AfButton(
            key: const ValueKey('bulk_decision_confirm_btn'),
            primary: c.snapshot != null,
            onPressed: c.canSubmitConfirmation ? onConfirm : null,
            child: Text('Подтвердить выбранные (${c.selectedTxIds.length})'),
          ),
          if (c.canQueueForRole)
            AfButton(
              key: const ValueKey('bulk_decision_handoff_queue_btn'),
              onPressed: c.canEnqueueToPostingQueue ? onHandoffQueue : null,
              child: const Text('Передать принятые в очередь проведения'),
            ),
        ],
      );

  Widget _buildCandidatesList(BulkDecisionController c) {
    final cands = c.snapshot?.candidates ?? const <SnapshotCandidate>[];
    if (cands.isEmpty) {
      return AfCard(
        key: const ValueKey('bulk_decision_empty_candidates'),
        child: Text(
          onCreateReview != null
              ? 'Нет сохранённого снимка предложений. Нажмите «Сформировать предложения» для загрузки из выписки или откройте историю.'
              : 'Нет сохранённого снимка предложений. Загрузите выписку или откройте историю.',
          softWrap: true,
        ),
      );
    }
    return Column(
      key: const ValueKey('bulk_decision_candidates_list'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final cand in cands)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: Focus(
              focusNode: rowFocusFor(cand.txId),
              child: AfCard(
                key: ValueKey('bulk_decision_row_${cand.txId}'),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    AfButton(
                      key: ValueKey('bulk_decision_toggle_${cand.txId}'),
                      selected: c.selectedTxIds.contains(cand.txId),
                      onPressed: c.busy ? null : () => onToggleRow(cand.txId),
                      child: Text(c.selectedTxIds.contains(cand.txId) ? 'Выбрано' : 'Снято'),
                    ),
                    Text('${cand.bookingDate} · ${cand.amountMinor} ${cand.currency}'),
                    AfBadge('Статья: ${cand.proposedArticle}'),
                    Text(c.explainRowStatus(cand.txId)),
                    AfButton(
                      key: ValueKey('bulk_decision_open_${cand.txId}'),
                      selected: c.focusedTxId == cand.txId,
                      onPressed: () => onSelectRow(cand.txId),
                      child: const Text('Детали'),
                    ),
                  ],
                ),
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildExclusionsList(BulkDecisionController c) {
    final excls =
        c.snapshot?.exclusions ?? c.acceptRecord?.originalExclusions ?? const <SnapshotExclusion>[];
    return Column(
      key: const ValueKey('bulk_decision_exclusions_list'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (excls.isEmpty)
          const AfCard(child: Text('Исключений нет.'))
        else
          for (final ex in excls)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: AfCard(
                key: ValueKey('bulk_decision_excl_${ex.txId}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('${ex.txId} · ${ex.bookingDate} · ${ex.amountMinor} ${ex.currency}'),
                    AfBadge('Вне отбора: ${ex.reason}', role: 'tax.urgent'),
                  ],
                ),
              ),
            ),
      ],
    );
  }

  Widget _buildHistoryPanel(BulkDecisionController c) => AfCard(
        key: const ValueKey('bulk_decision_history_panel'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Восстановить решение или очередь по ключу попытки'),
            const SizedBox(height: 6),
            if (acceptIntentController != null)
              Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  SizedBox(
                    width: 240,
                    child: AfTextField(
                      key: const ValueKey('bulk_decision_accept_key_input'),
                      controller: acceptIntentController!,
                      label: 'Ключ попытки решения',
                    ),
                  ),
                  AfButton(
                    key: const ValueKey('bulk_decision_restore_accept_btn'),
                    onPressed: c.busy
                        ? null
                        : () {
                            final key = acceptIntentController!.text.trim();
                            if (key.isNotEmpty) onRestoreAccept(key);
                          },
                    child: const Text('Восстановить решение'),
                  ),
                ],
              ),
            if (queueIntentController != null) ...[
              const SizedBox(height: 6),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  SizedBox(
                    width: 240,
                    child: AfTextField(
                      key: const ValueKey('bulk_decision_queue_key_input'),
                      controller: queueIntentController!,
                      label: 'Ключ попытки очереди',
                    ),
                  ),
                  AfButton(
                    key: const ValueKey('bulk_decision_restore_queue_btn'),
                    onPressed: c.busy
                        ? null
                        : () {
                            final key = queueIntentController!.text.trim();
                            if (key.isNotEmpty) onRereadQueue(key);
                          },
                    child: const Text('Сверить очередь'),
                  ),
                ],
              ),
            ],
            if (c.acceptRecord != null) ...[
              const SizedBox(height: 8),
              Text('Решений в журнале: ${c.acceptRecord!.items.length}'),
              for (final item in c.acceptRecord!.items)
                Text(
                  '${item.txId}: ${item.outcome.label}${item.reason != null ? " (${item.reason})" : ""} · v${item.snapshotRowVersion}',
                  key: ValueKey('bulk_decision_hist_item_${item.txId}'),
                ),
            ],
          ],
        ),
      );

  Widget _buildDetailPanel(
    BulkDecisionController c,
    String txId, {
    required bool showBackButton,
  }) {
    SnapshotCandidate? cand;
    for (final item in c.snapshot?.candidates ?? const <SnapshotCandidate>[]) {
      if (item.txId == txId) {
        cand = item;
        break;
      }
    }
    return AfCard(
      key: ValueKey('bulk_decision_detail_$txId'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (showBackButton)
                AfButton(
                  key: const ValueKey('bulk_decision_back_btn'),
                  onPressed: onCloseDetail,
                  child: const Text('Назад к списку'),
                ),
              AfHeading('Строка $txId'),
            ],
          ),
          const SizedBox(height: 6),
          Text('Статус: ${c.explainRowStatus(txId)}'),
          if (cand != null) ...[
            Text('Дата: ${cand.bookingDate} · Сумма: ${cand.amountMinor} ${cand.currency}'),
            Text('Статья: ${cand.proposedArticle} · Версия строки: v${cand.rowVersion}'),
            Text('Ключ предложения: ${cand.suggestionKey}'),
          ],
        ],
      ),
    );
  }

  Widget _buildForbidden(BulkDecisionController c) => AfCard(
        key: const ValueKey('bulk_decision_forbidden_stage'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Доступ ограничен', role: 'status.danger'),
            const SizedBox(height: 6),
            Text(c.errorMessage, softWrap: true),
            if (c.contactHint.isNotEmpty)
              Text(c.contactHint, key: const ValueKey('bulk_decision_contact_hint')),
            if (onRequestAccess != null) ...[
              const SizedBox(height: 8),
              AfButton(
                key: const ValueKey('bulk_decision_request_access_btn'),
                onPressed: onRequestAccess,
                child: const Text('Запросить доступ'),
              ),
            ],
          ],
        ),
      );
}
