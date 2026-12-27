/// Thin `aifina_ui` renderer for B35a bank history, source lineage, FX valuation,
/// unprocessed exceptions, and two-device conflict comparison.
///
/// Zero Material/Cupertino, zero `double`/`num` for money, zero business logic.
/// On narrow windows (< 720px), the inspector supports system back (`PopScope`)
/// and keyboard `Escape`, restoring focus to the row's `FocusNode`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'bank_history_controller.dart';

class BankHistoryView extends StatelessWidget {
  const BankHistoryView({
    super.key,
    required this.controller,
    required this.attemptSearchController,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onSelectRow,
    required this.onCloseInspector,
    required this.onSwitchTab,
    required this.onSearchChanged,
    required this.onRereadMovement,
    required this.onDecideDispute,
    this.isWide = true,
    this.onOpenMoneyMovements,
    this.onRequestAccess,
    this.extraInspectorActions,
    this.articleCodeController,
    this.articleLabelController,
    this.articleReasonController,
    this.disputeTargetTxController,
    this.disputeEvidenceController,
    this.onSaveArticleRevision,
    this.onStageLocalProposal,
  });

  final BankHistoryController controller;
  final TextEditingController attemptSearchController;
  final FocusNode Function(String txId) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<String> onSelectRow;
  final VoidCallback onCloseInspector;
  final ValueChanged<BankHistoryTab> onSwitchTab;
  final ValueChanged<String> onSearchChanged;
  final ValueChanged<String> onRereadMovement;
  final void Function(
    BankHistoryMovement movement,
    String decisionKind,
    String? evidenceRef, {
    String? targetTxId,
  }) onDecideDispute;
  final bool isWide;
  final VoidCallback? onOpenMoneyMovements;
  final VoidCallback? onRequestAccess;
  final Widget Function(BankHistoryMovement movement)? extraInspectorActions;
  final TextEditingController? articleCodeController;
  final TextEditingController? articleLabelController;
  final TextEditingController? articleReasonController;
  final TextEditingController? disputeTargetTxController;
  final TextEditingController? disputeEvidenceController;
  final void Function(
    BankHistoryMovement movement,
    String articleCode,
    String articleLabel,
    String reason,
  )? onSaveArticleRevision;
  final void Function(
    BankHistoryMovement movement,
    String proposedArticle,
    String proposedPurpose,
    String proposedAmountMinor,
  )? onStageLocalProposal;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final selected = c.selectedMovement;
    final showNarrowInspector = !isWide && selected != null && !c.accessDenied;

    Widget content = Column(
      key: const ValueKey('bank_history_root'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildHeader(c),
        const SizedBox(height: 8),
        _buildFilters(c),
        if (!c.allowHistoryEditing) ...[
          const SizedBox(height: 8),
          const AfCard(
            key: ValueKey('bank_history_readonly_mode_banner'),
            child: Text(
              'Режим возврата: редактирование отключено. Список и поиск по ключу попытки доступны.',
              softWrap: true,
            ),
          ),
        ],
        if (c.periodClosed) ...[
          const SizedBox(height: 8),
          const AfCard(
            key: ValueKey('bank_history_period_closed_banner'),
            child: AfBadge('Период закрыт — правки запрещены', role: 'status.danger'),
          ),
        ],
        if (c.pendingUnknownOutcome) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('bank_history_pending_banner'),
            child: Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                Text(
                  'Ответ потерян. Ключ попытки: ${c.pendingDisputeIntentKey}',
                  key: const ValueKey('bank_history_pending_key'),
                ),
                if (selected != null)
                  AfButton(
                    key: const ValueKey('bank_history_reread_decision_btn'),
                    onPressed: c.loading ? null : () => onRereadMovement(selected.id),
                    child: const Text('Перечитать решение'),
                  ),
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
              key: const ValueKey('bank_history_error_banner'),
              child: Text(c.errorMessage, softWrap: true),
            ),
          ],
          const SizedBox(height: 8),
          _buildTotalsAndCounts(c),
          const SizedBox(height: 8),
          if (showNarrowInspector)
            _buildInspector(c, selected, showBackButton: true)
          else if (c.activeTab == BankHistoryTab.exceptions)
            _buildExceptionsList(c)
          else if (isWide && selected != null)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: _buildMovementsList(c)),
                const SizedBox(width: 12),
                Expanded(child: _buildInspector(c, selected, showBackButton: false)),
              ],
            )
          else
            _buildMovementsList(c),
        ],
      ],
    );

    if (showNarrowInspector) {
      content = PopScope<Object?>(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (!didPop) onCloseInspector();
        },
        child: CallbackShortcuts(
          bindings: <ShortcutActivator, VoidCallback>{
            const SingleActivator(LogicalKeyboardKey.escape): onCloseInspector,
          },
          child: FocusScope(
            key: ValueKey('bank_history_narrow_scope_${selected.id}'),
            autofocus: true,
            child: Focus(autofocus: true, child: content),
          ),
        ),
      );
    }

    return content;
  }

  Widget _buildHeader(BankHistoryController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          const AfHeading('Выписки → История'),
          if (c.lastConfirmedVersion > 0)
            AfBadge(
              'Подтверждённая версия: v${c.lastConfirmedVersion}',
              key: const ValueKey('bank_history_confirmed_version'),
              role: 'accounting.debit',
            ),
          AfButton(
            key: const ValueKey('bank_history_tab_movements'),
            selected: c.activeTab == BankHistoryTab.movements,
            onPressed: () => onSwitchTab(BankHistoryTab.movements),
            child: const Text('Движения'),
          ),
          AfButton(
            key: const ValueKey('bank_history_tab_exceptions'),
            selected: c.activeTab == BankHistoryTab.exceptions,
            onPressed: () => onSwitchTab(BankHistoryTab.exceptions),
            child: Text('Отчёт об исключениях (${c.unprocessed.length})'),
          ),
          if (onOpenMoneyMovements != null)
            AfButton(
              key: const ValueKey('bank_history_open_money_btn'),
              onPressed: onOpenMoneyMovements,
              child: const Text('Деньги → Движения'),
            ),
        ],
      );

  Widget _buildFilters(BankHistoryController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (c.bookingDate.isNotEmpty)
            AfBadge('Дата: ${c.bookingDate}', key: const ValueKey('bank_history_date_badge')),
          SizedBox(
            width: 240,
            child: AfTextField(
              key: const ValueKey('bank_history_attempt_search'),
              controller: attemptSearchController,
              label: 'Поиск по ключу попытки',
              onChanged: onSearchChanged,
            ),
          ),
          AfButton(
            key: const ValueKey('bank_history_reload_btn'),
            onPressed: c.loading ? null : onReload,
            child: const Text('Обновить'),
          ),
        ],
      );

  Widget _buildTotalsAndCounts(BankHistoryController c) {
    final totals = c.totalsByCurrency;
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      children: [
        AfBadge(
          'Добавлено: ${c.addedCount} · Повтор: ${c.duplicateCount} · Ожидают: ${c.pendingCount} · Отклонено: ${c.rejectedCount}',
          key: const ValueKey('bank_history_counts_badge'),
        ),
        if (c.disputedDaysOpen)
          const AfBadge(
            'Полнота спорных дней открыта',
            key: ValueKey('bank_history_disputed_days_open'),
            role: 'tax.urgent',
          ),
        for (final e in totals.entries)
          AfBadge(
            'Итого ${e.key}: ${e.value.minor} коп.',
            key: ValueKey('bank_history_total_${e.key}'),
          ),
      ],
    );
  }

  Widget _buildMovementsList(BankHistoryController c) => Column(
        key: const ValueKey('bank_history_movements_list'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (c.items.isEmpty)
            const AfCard(child: Text('Движений за выбранный период нет.'))
          else
            for (final m in c.items)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Focus(
                  focusNode: rowFocusFor(m.id),
                  child: AfCard(
                    key: ValueKey('bank_history_row_${m.id}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Wrap(
                          spacing: 8,
                          runSpacing: 4,
                          children: [
                            Text(
                              '${m.bookingDate} · ${m.amount.minor} (${m.amount.currency})',
                              key: ValueKey('bank_history_row_amount_${m.id}'),
                            ),
                            AfBadge(m.disposition.label),
                            if (m.draftLink != null)
                              AfBadge(
                                'Черновик: ${m.draftLink!.draftId}',
                                key: ValueKey('bank_history_row_draft_${m.id}'),
                                role: 'accounting.debit',
                              ),
                          ],
                        ),
                        Text(m.purpose, softWrap: true),
                        if (m.pendingReason.isNotEmpty)
                          Text('Причина ожидания: ${m.pendingReason}'),
                        const SizedBox(height: 4),
                        AfButton(
                          key: ValueKey('bank_history_open_row_${m.id}'),
                          selected: c.focusedTxId == m.id,
                          onPressed: () => onSelectRow(m.id),
                          child: const Text('Сверить строку'),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
          if (c.hasMore)
            AfButton(
              key: const ValueKey('bank_history_load_more_btn'),
              onPressed: c.loading ? null : onLoadMore,
              child: const Text('Показать следующую страницу'),
            ),
        ],
      );

  Widget _buildExceptionsList(BankHistoryController c) => Column(
        key: const ValueKey('bank_history_exceptions_panel'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (c.unprocessed.isEmpty)
            const AfCard(child: Text('Необработанных позиций нет.'))
          else
            for (final item in c.unprocessed)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: AfCard(
                  key: ValueKey('bank_history_exception_${item.lineIndex}'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text('Позиция ${item.lineIndex} · ${item.disposition.label}'),
                      Text(item.purpose, softWrap: true),
                      Text('Причина: ${item.reasonCode}'),
                      Text('Действие: ${item.availableAction}'),
                    ],
                  ),
                ),
              ),
        ],
      );

  Widget _buildInspector(
    BankHistoryController c,
    BankHistoryMovement m, {
    required bool showBackButton,
  }) {
    final fx = c.fxValuationFor(m);
    return AfCard(
      key: ValueKey('bank_history_inspector_${m.id}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (showBackButton)
                AfButton(
                  key: const ValueKey('bank_history_back_to_list_btn'),
                  onPressed: onCloseInspector,
                  child: const Text('Назад к списку'),
                ),
              AfHeading('Строка ${m.id}'),
              AfBadge('v${m.version}'),
            ],
          ),
          const SizedBox(height: 6),
          Text(
            'Исходная сумма банка (неизменна): ${m.amount.minor} (${m.amount.currency})',
            key: const ValueKey('bank_history_raw_amount'),
          ),
          if (fx != null)
            Text(
              'Эквивалент RUB: ${fx.convertedAmount.minor} коп. (дата ${fx.rateDate}, источник ${fx.source}, правило ${fx.ruleSummary})',
              key: const ValueKey('bank_history_fx_equiv'),
            )
          else if (m.amount.currency != 'RUB')
            const Text(
              'Курс на дату недоступен — рублёвый эквивалент отсутствует.',
              key: ValueKey('bank_history_fx_missing'),
            ),
          const SizedBox(height: 6),
          const Text('Источники:'),
          if (m.sources.isEmpty)
            const Text('Ссылки на источник отсутствуют.')
          else
            for (var i = 0; i < m.sources.length; i++)
              Text(
                '${m.sources[i].sourceKind} · ref=${m.sources[i].sourceRefId} · строка=${m.sources[i].lineIndex} · ext=${m.sources[i].externalEntryId}${m.sources[i].replay ? " (повтор)" : ""}',
                key: ValueKey('bank_history_source_${m.id}_$i'),
              ),
          const SizedBox(height: 6),
          const Text('Редакции статьи:'),
          if (m.articleRevisions.isEmpty)
            const Text('Статья не назначена.')
          else
            for (final rev in m.articleRevisions)
              Text(
                'v${rev.version}: ${rev.articleCode} (${rev.articleLabel}) · автор ${rev.authorId} · ${rev.confirmedByCore ? "подтверждено ядром" : "локальное предложение"}',
                key: ValueKey('bank_history_article_${m.id}_v${rev.version}'),
              ),
          if (c.conflictVisible && c.conflictDiffs.isNotEmpty) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('bank_history_conflict_diff'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const AfBadge(
                    'Конфликт версий: сравнение подтверждённого решения и предложения',
                    role: 'tax.urgent',
                  ),
                  for (final d in c.conflictDiffs)
                    Text(
                      '${d.fieldLabel}: ядро="${d.confirmedValue}" vs предложение="${d.localProposalValue}"${d.immutable ? " (неизменно)" : ""}',
                      softWrap: true,
                    ),
                ],
              ),
            ),
          ],
          if (c.allowHistoryEditing &&
              !c.periodClosed &&
              (onSaveArticleRevision != null || onStageLocalProposal != null)) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('bank_history_article_editor'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text('Исправление статьи'),
                  const SizedBox(height: 4),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      if (articleCodeController != null)
                        SizedBox(
                          width: 120,
                          child: AfTextField(
                            key: const ValueKey('bank_history_article_code_field'),
                            controller: articleCodeController!,
                            label: 'Код статьи',
                          ),
                        ),
                      if (articleLabelController != null)
                        SizedBox(
                          width: 180,
                          child: AfTextField(
                            key: const ValueKey('bank_history_article_label_field'),
                            controller: articleLabelController!,
                            label: 'Название статьи',
                          ),
                        ),
                      if (articleReasonController != null)
                        SizedBox(
                          width: 200,
                          child: AfTextField(
                            key: const ValueKey('bank_history_article_reason_field'),
                            controller: articleReasonController!,
                            label: 'Основание правки',
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      if (onSaveArticleRevision != null)
                        AfButton(
                          key: const ValueKey('bank_history_article_save_btn'),
                          primary: true,
                          onPressed: c.loading
                              ? null
                              : () {
                                  final code = articleCodeController?.text.trim() ?? '';
                                  if (code.isEmpty) return;
                                  final label = articleLabelController?.text.trim() ?? '';
                                  final reason = articleReasonController?.text.trim() ?? '';
                                  onSaveArticleRevision!(
                                    m,
                                    code,
                                    label.isNotEmpty ? label : code,
                                    reason.isNotEmpty ? reason : 'Исправление статьи из истории',
                                  );
                                },
                          child: const Text('Сохранить статью'),
                        ),
                      if (onStageLocalProposal != null)
                        AfButton(
                          key: const ValueKey('bank_history_stage_proposal_btn'),
                          onPressed: c.loading
                              ? null
                              : () {
                                  final code = articleCodeController?.text.trim() ?? '';
                                  if (code.isEmpty) return;
                                  onStageLocalProposal!(
                                    m,
                                    code,
                                    m.purpose,
                                    m.amount.minor,
                                  );
                                },
                          child: const Text('Сохранить предложение'),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ],
          if (m.disputeId != null) ...[
            const SizedBox(height: 8),
            Text(
              'Разбор исключения: ${m.disputeKind?.label ?? ""} · ${m.disputeStatus?.label ?? ""}',
              key: const ValueKey('bank_history_dispute_status'),
            ),
            if (c.allowHistoryEditing && !c.periodClosed) ...[
              const SizedBox(height: 4),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (disputeTargetTxController != null)
                    SizedBox(
                      width: 180,
                      child: AfTextField(
                        key: const ValueKey('bank_history_dispute_target_tx_field'),
                        controller: disputeTargetTxController!,
                        label: 'ID исходного движения',
                      ),
                    ),
                  if (disputeEvidenceController != null)
                    SizedBox(
                      width: 220,
                      child: AfTextField(
                        key: const ValueKey('bank_history_dispute_evidence_field'),
                        controller: disputeEvidenceController!,
                        label: 'Подтверждение банка (ссылка)',
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 4),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  AfButton(
                    key: const ValueKey('bank_history_dispute_link_existing_btn'),
                    onPressed: c.loading
                        ? null
                        : () => onDecideDispute(
                              m,
                              'LINK_EXISTING',
                              disputeEvidenceController?.text.trim(),
                              targetTxId: disputeTargetTxController?.text.trim(),
                            ),
                    child: const Text('Привязать как повтор'),
                  ),
                  AfButton(
                    key: const ValueKey('bank_history_dispute_confirm_separate_btn'),
                    onPressed: c.loading
                        ? null
                        : () => onDecideDispute(
                              m,
                              'CONFIRM_SEPARATE',
                              disputeEvidenceController?.text.trim(),
                            ),
                    child: const Text('Подтвердить отдельно'),
                  ),
                  AfButton(
                    key: const ValueKey('bank_history_dispute_leave_open_btn'),
                    onPressed: c.loading
                        ? null
                        : () => onDecideDispute(m, 'LEAVE_PENDING', null),
                    child: const Text('Оставить открытой'),
                  ),
                  AfButton(
                    key: const ValueKey('bank_history_reread_btn'),
                    onPressed: c.loading ? null : () => onRereadMovement(m.id),
                    child: const Text('Перечитать решение'),
                  ),
                ],
              ),
            ],
          ],
          if (extraInspectorActions != null) ...[
            const SizedBox(height: 8),
            extraInspectorActions!(m),
          ],
        ],
      ),
    );
  }

  Widget _buildForbidden(BankHistoryController c) => AfCard(
        key: const ValueKey('bank_history_forbidden_stage'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Доступ ограничен', role: 'status.danger'),
            const SizedBox(height: 6),
            Text(c.errorMessage, softWrap: true),
            if (c.contactHint.isNotEmpty)
              Text(c.contactHint, key: const ValueKey('bank_history_contact_hint')),
            if (onRequestAccess != null) ...[
              const SizedBox(height: 8),
              AfButton(
                key: const ValueKey('bank_history_request_access_btn'),
                onPressed: onRequestAccess,
                child: const Text('Запросить доступ'),
              ),
            ],
          ],
        ),
      );
}
