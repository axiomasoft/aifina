/// Thin `aifina_ui` renderer for B57a confirmed batch posting outcome and recovery
/// («Ожидают подтверждения → Результат массового проведения»).
///
/// Zero Material/Cupertino, zero `double`/`num` for money, zero business logic.
/// Narrow windows (`!isWide`) show sequential detail with `PopScope`, `Escape`, and
/// back button restoring focus to the row's `FocusNode`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'batch_posting_controller.dart';

class BatchPostingView extends StatelessWidget {
  const BatchPostingView({
    super.key,
    required this.controller,
    required this.rowFocusFor,
    required this.intentController,
    required this.onReadHistory,
    required this.onPostBatch,
    required this.onFilterChanged,
    required this.onSelectRow,
    required this.onCloseDetail,
    this.onOpenPostingGroup,
    this.onRequestAccess,
    this.queueIntentController,
    this.onLoadQueue,
    this.onReconfirmUpdatedQueue,
    this.isWide = true,
  });

  final BatchPostingController controller;
  final FocusNode Function(String txId) rowFocusFor;
  final TextEditingController intentController;
  final TextEditingController? queueIntentController;
  final ValueChanged<String> onReadHistory;
  final ValueChanged<String>? onLoadQueue;
  final VoidCallback? onReconfirmUpdatedQueue;
  final VoidCallback onPostBatch;
  final ValueChanged<BatchRowFilter> onFilterChanged;
  final ValueChanged<String> onSelectRow;
  final VoidCallback onCloseDetail;
  final ValueChanged<String>? onOpenPostingGroup;
  final VoidCallback? onRequestAccess;
  final bool isWide;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final focused = c.focusedRow;
    final showNarrowDetail = !isWide && focused != null && !c.accessDenied;

    Widget content = Column(
      key: const ValueKey('batch_posting_root'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildHeader(c),
        const SizedBox(height: 8),
        const AfCard(
          key: ValueKey('batch_posting_consequences_banner'),
          child: Text(
            'Последствия: повторное открытие журнала ничего не проводит. Проведение требует отдельной команды doc.primary.post и не создаёт банковских переводов.',
            softWrap: true,
          ),
        ),
        if (!c.postingEnabled) ...[
          const SizedBox(height: 8),
          const AfCard(
            key: ValueKey('batch_posting_rollback_banner'),
            child: AfBadge(
              'Массовая команда отключена — ссылки на принятые группы сохранены',
              role: 'tax.urgent',
            ),
          ),
        ],
        if (c.incompatibleReadOnly || c.compatibility.blocksWrite) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('batch_posting_compat_banner'),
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
              key: const ValueKey('batch_posting_error_banner'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (c.consentMismatchRejected)
                    const AfBadge('Перенос согласия или подмена отвергнуты', role: 'status.danger'),
                  Text(c.errorMessage, softWrap: true),
                  if (c.errorCode.isNotEmpty)
                    Text('Код: ${c.errorCode}', key: const ValueKey('batch_posting_error_code')),
                ],
              ),
            ),
          ],
          if (c.pendingUnknownOutcome) ...[
            const SizedBox(height: 8),
            AfCard(
              key: const ValueKey('batch_posting_pending_banner'),
              child: Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    'Проверяем результат. Ключ попытки: ${c.pendingBatchIntentKey}',
                    key: const ValueKey('batch_posting_pending_key'),
                  ),
                  AfButton(
                    key: const ValueKey('batch_posting_recover_btn'),
                    onPressed: c.busy ? null : () => onReadHistory(c.pendingBatchIntentKey),
                    child: const Text('Запросить журнал'),
                  ),
                ],
              ),
            ),
          ],
          const SizedBox(height: 8),
          _buildLookupAndActions(c),
          if (c.pendingQueueRecord != null) ...[
            const SizedBox(height: 8),
            _buildQueuePreview(c),
          ],
          if (c.batchRecord != null) ...[
            const SizedBox(height: 8),
            _buildSummary(c.batchRecord!),
            const SizedBox(height: 8),
            _buildFilterBar(c),
          ],
          const SizedBox(height: 8),
          if (showNarrowDetail)
            _buildDetailPanel(focused, showBackButton: true)
          else if (isWide && focused != null)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: _buildRowsList(c)),
                const SizedBox(width: 12),
                Expanded(child: _buildDetailPanel(focused, showBackButton: false)),
              ],
            )
          else
            _buildRowsList(c),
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
            key: ValueKey('batch_posting_narrow_scope_${focused.txId}'),
            autofocus: true,
            child: Focus(autofocus: true, child: content),
          ),
        ),
      );
    }

    return content;
  }

  Widget _buildHeader(BatchPostingController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          const AfHeading('Ожидают подтверждения → Результат массового проведения'),
          if (c.lastConfirmedVersion > 0)
            AfBadge(
              'Подтверждённая версия: v${c.lastConfirmedVersion}',
              key: const ValueKey('batch_posting_confirmed_version'),
              role: 'accounting.debit',
            ),
        ],
      );

  Widget _buildLookupAndActions(BatchPostingController c) => Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (queueIntentController != null && onLoadQueue != null) ...[
            SizedBox(
              width: 240,
              child: AfTextField(
                key: const ValueKey('batch_posting_queue_input'),
                controller: queueIntentController!,
                label: 'Ключ очереди проведения',
              ),
            ),
            AfButton(
              key: const ValueKey('batch_posting_load_queue_btn'),
              onPressed: c.busy
                  ? null
                  : () {
                      final key = queueIntentController!.text.trim();
                      if (key.isNotEmpty) onLoadQueue!(key);
                    },
              child: const Text('Загрузить состав очереди'),
            ),
          ],
          SizedBox(
            width: 240,
            child: AfTextField(
              key: const ValueKey('batch_posting_intent_input'),
              controller: intentController,
              label: 'Ключ пакета проведения',
            ),
          ),
          AfButton(
            key: const ValueKey('batch_posting_read_history_btn'),
            onPressed: c.busy
                ? null
                : () {
                    final key = intentController.text.trim();
                    if (key.isNotEmpty) onReadHistory(key);
                  },
            child: const Text('Открыть журнал'),
          ),
          if (c.canPostForRole)
            AfButton(
              key: const ValueKey('batch_posting_execute_btn'),
              primary: true,
              onPressed: c.canExecuteBatchPost ? onPostBatch : null,
              child: const Text('Провести подтверждённый список'),
            ),
          if (c.canPostForRole &&
              c.postingEnabled &&
              c.batchRecord != null &&
              c.batchRecord!.refusedCount > 0 &&
              onReconfirmUpdatedQueue != null)
            AfButton(
              key: const ValueKey('batch_posting_reconfirm_btn'),
              onPressed: c.busy ? null : onReconfirmUpdatedQueue,
              child: const Text('Обновить список для нового подтверждения'),
            ),
        ],
      );

  Widget _buildQueuePreview(BatchPostingController c) {
    final queue = c.pendingQueueRecord!;
    final digestPreview = c.pendingConfirmedDigest.length > 12
        ? '${c.pendingConfirmedDigest.substring(0, 12)}…'
        : c.pendingConfirmedDigest;
    return AfCard(
      key: const ValueKey('batch_posting_queue_preview'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                'Состав очереди: ${queue.intentKey} · черновиков ${c.pendingConfirmedItems.length} · открыто ${queue.openCount} · дайджест $digestPreview',
                key: const ValueKey('batch_posting_queue_summary'),
              ),
              if (c.pendingPriorBatchIntentKey != null)
                AfBadge(
                  'Новое подтверждение (исходный пакет: ${c.pendingPriorBatchIntentKey})',
                  key: const ValueKey('batch_posting_prior_intent_badge'),
                  role: 'tax.urgent',
                ),
            ],
          ),
          const SizedBox(height: 6),
          for (final item in c.pendingConfirmedItems.take(5))
            Text(
              '${item.txId} → ${item.draftId} · v${item.expectedRevision} · счёт ${item.accountCode}',
              key: ValueKey('batch_posting_queue_item_${item.txId}'),
            ),
          if (c.pendingConfirmedItems.length > 5)
            Text('… и ещё ${c.pendingConfirmedItems.length - 5} строк в подтверждаемом списке.'),
        ],
      ),
    );
  }

  Widget _buildSummary(PostingBatchRecord rec) => AfCard(
        key: const ValueKey('batch_posting_summary'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              'Принято (групп): ${rec.postedGroupCount} · Отказы: ${rec.refusedCount} · Открыто: ${rec.openCount} · Денежных команд: ${rec.paymentOrdersCreated}',
              key: const ValueKey('batch_posting_counts'),
            ),
            if (rec.lastRefusalReason != null)
              Text(
                'Последний отказ: ${rec.lastRefusalReason}',
                key: const ValueKey('batch_posting_last_refusal'),
                softWrap: true,
              ),
          ],
        ),
      );

  Widget _buildFilterBar(BatchPostingController c) => Wrap(
        spacing: 6,
        runSpacing: 6,
        children: [
          for (final f in BatchRowFilter.values)
            AfButton(
              key: ValueKey('batch_posting_filter_${f.wire}'),
              selected: c.activeFilter == f,
              onPressed: () => onFilterChanged(f),
              child: Text(f.label),
            ),
        ],
      );

  Widget _buildRowsList(BatchPostingController c) {
    final rows = c.filteredRows;
    if (rows.isEmpty) {
      return const AfCard(
        key: ValueKey('batch_posting_empty_rows'),
        child: Text('Нет строк по выбранному фильтру.'),
      );
    }
    return Column(
      key: const ValueKey('batch_posting_rows_list'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final row in rows)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: Focus(
              focusNode: rowFocusFor(row.txId),
              child: AfCard(
                key: ValueKey('batch_posting_row_${row.txId}'),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text('${row.postingDate} · ${row.amountMinor} ${row.currency}'),
                    AfBadge(
                      row.outcome.kind.label,
                      role: row.outcome.isPosted
                          ? 'accounting.debit'
                          : (row.outcome.isRefused ? 'status.danger' : 'tax.urgent'),
                    ),
                    Text(row.outcome.describe(), softWrap: true),
                    AfButton(
                      key: ValueKey('batch_posting_open_${row.txId}'),
                      selected: c.focusedTxId == row.txId,
                      onPressed: () => onSelectRow(row.txId),
                      child: const Text('Детали'),
                    ),
                    if (row.outcome.postingGroupId != null && onOpenPostingGroup != null)
                      AfButton(
                        key: ValueKey('batch_posting_group_${row.txId}'),
                        onPressed: () => onOpenPostingGroup!(row.outcome.postingGroupId!),
                        child: Text('Группа ${row.outcome.postingGroupId}'),
                      ),
                  ],
                ),
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildDetailPanel(PostingBatchRow row, {required bool showBackButton}) => AfCard(
        key: ValueKey('batch_posting_detail_${row.txId}'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                if (showBackButton)
                  AfButton(
                    key: const ValueKey('batch_posting_back_btn'),
                    onPressed: onCloseDetail,
                    child: const Text('Назад к списку'),
                  ),
                AfHeading('Строка ${row.txId}'),
              ],
            ),
            const SizedBox(height: 6),
            Text('Черновик: ${row.draftId} · v${row.expectedRevision} · счёт ${row.accountCode}'),
            Text('Сумма: ${row.amountMinor} ${row.currency} · дата ${row.postingDate}'),
            Text('Исход: ${row.outcome.describe()}', softWrap: true),
            if (row.outcome.postingGroupId != null && onOpenPostingGroup != null) ...[
              const SizedBox(height: 6),
              AfButton(
                key: ValueKey('batch_posting_detail_group_${row.txId}'),
                onPressed: () => onOpenPostingGroup!(row.outcome.postingGroupId!),
                child: Text('Открыть группу ${row.outcome.postingGroupId}'),
              ),
            ],
          ],
        ),
      );

  Widget _buildForbidden(BatchPostingController c) => AfCard(
        key: const ValueKey('batch_posting_forbidden_stage'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Доступ ограничен', role: 'status.danger'),
            const SizedBox(height: 6),
            Text(c.errorMessage, softWrap: true),
            if (c.contactHint.isNotEmpty)
              Text(c.contactHint, key: const ValueKey('batch_posting_contact_hint')),
            if (onRequestAccess != null) ...[
              const SizedBox(height: 8),
              AfButton(
                key: const ValueKey('batch_posting_request_access_btn'),
                onPressed: onRequestAccess,
                child: const Text('Запросить доступ'),
              ),
            ],
          ],
        ),
      );
}
