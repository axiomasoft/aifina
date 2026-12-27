/// Thin Flutter view for «Отчётность → Квитанции» (`J30a`).
///
/// Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
/// Wide (`>= 1366 px`): results list and stage detail side-by-side.
/// Narrow (`< 1366 px`): detail switch with explicit visible «Назад» button and `Escape`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'tax_return_receipts_controller.dart';

class TaxReturnReceiptsView extends StatelessWidget {
  const TaxReturnReceiptsView({
    super.key,
    required this.controller,
    required this.queryController,
    required this.isWide,
    required this.onSearchByKey,
    required this.onLoadOutboxPage,
    required this.onLoadMoreOutbox,
    required this.onSelectItem,
    required this.onBack,
    this.onOpenReturn,
    this.onCreateAmendment,
    this.focusNode,
  });

  final TaxReturnReceiptsController controller;
  final TextEditingController queryController;
  final bool isWide;
  final VoidCallback onSearchByKey;
  final VoidCallback onLoadOutboxPage;
  final VoidCallback onLoadMoreOutbox;
  final ValueChanged<String> onSelectItem;
  final VoidCallback onBack;
  final ValueChanged<String>? onOpenReturn;
  final ValueChanged<TaxReceiptHistoryItem>? onCreateAmendment;
  final FocusNode? focusNode;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final detail = c.selectedHistoryItem;
    return Focus(
      focusNode: focusNode,
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            event.logicalKey == LogicalKeyboardKey.escape &&
            (detail != null || c.panelOpen)) {
          onBack();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: AfCard(
        key: const ValueKey('tax_return_receipts_panel'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  'Отчётность · Квитанции (только чтение'
                  '${c.checkedAtMs != null ? ' · проверено: ${c.checkedAtMs}' : ''})',
                  key: const ValueKey('tax_return_receipts_header'),
                  softWrap: true,
                ),
                AfButton(
                  key: const ValueKey('tax_receipts_search_btn'),
                  primary: true,
                  onPressed: onSearchByKey,
                  child: const Text('Найти по Q2 / S2 / R2'),
                ),
                AfButton(
                  key: const ValueKey('tax_receipts_outbox_btn'),
                  onPressed: onLoadOutboxPage,
                  child: const Text('Исходящие (страницы)'),
                ),
                if (c.panelOpen || detail != null)
                  AfButton(
                    key: const ValueKey('tax_receipts_back_btn'),
                    onPressed: onBack,
                    child: const Text('Назад'),
                  ),
              ],
            ),
            AfTextField(
              key: const ValueKey('tax_receipts_query_input'),
              controller: queryController,
              label: 'Ключ Q2, submissionId S2 или returnId R2',
            ),
            if (c.errorMessage.isNotEmpty)
              AfCard(
                key: const ValueKey('tax_receipts_error'),
                child: Text(
                  '${c.errorCode}: ${c.errorMessage}'
                  '${c.supportRef.isNotEmpty ? ' (код обращения: ${c.supportRef})' : ''}',
                  softWrap: true,
                ),
              ),
            if (c.status == TaxReceiptsStatus.ok && c.historyItems.isNotEmpty)
              isWide
                  ? Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 12,
                      children: [
                        Expanded(child: _historyList(c)),
                        Expanded(child: detail != null ? _detailCard(detail) : const SizedBox.shrink()),
                      ],
                    )
                  : (detail != null ? _detailCard(detail) : _historyList(c)),
            if (c.outboxItems.isNotEmpty) _outboxCard(c),
          ],
        ),
      ),
    );
  }

  Widget _historyList(TaxReturnReceiptsController c) => Column(
    key: const ValueKey('tax_receipts_history_list'),
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 6,
    children: [
      for (final item in c.historyItems)
        AfCard(
          key: ValueKey('tax_receipt_row_${item.submissionId}'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 4,
            children: [
              Text(
                '${item.returnId} · S: ${item.submissionId} · Q: ${item.attemptKey} · '
                '${item.confirmedTerminalStage ?? item.rawState} · ${item.evidenceStatus}',
                softWrap: true,
              ),
              Text(
                '${item.channelNotice.labelRu} · Ответственный: ${item.responsibleLabel}',
                softWrap: true,
              ),
              Wrap(
                spacing: 6,
                children: [
                  AfButton(
                    key: ValueKey('tax_receipt_open_${item.submissionId}'),
                    onPressed: () => onSelectItem(item.submissionId),
                    child: const Text('Стадии'),
                  ),
                  if (onOpenReturn != null)
                    AfButton(
                      key: ValueKey('tax_receipt_open_return_${item.submissionId}'),
                      onPressed: () => onOpenReturn!(item.returnId),
                      child: const Text('К отчёту'),
                    ),
                  if (item.isRejected && onCreateAmendment != null)
                    AfButton(
                      key: ValueKey('tax_receipt_amend_${item.submissionId}'),
                      primary: true,
                      onPressed: () => onCreateAmendment!(item),
                      child: const Text('Создать исправление'),
                    ),
                ],
              ),
            ],
          ),
        ),
    ],
  );

  Widget _detailCard(TaxReceiptHistoryItem item) => AfCard(
    key: ValueKey('tax_receipt_detail_${item.submissionId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          'Цепочка ${item.returnId} → ${item.submissionId} (Q: ${item.attemptKey})',
          softWrap: true,
        ),
        Text(
          'Оператор: ${item.operatorName} · Docflow: ${item.operatorDocflowId} · '
          'Итог: ${item.confirmedTerminalStage ?? 'открыт'}',
          softWrap: true,
        ),
        if (item.hasConflict)
          Text(
            '$kTaxReceiptsMsgConflict (расхождений: ${item.discrepancyCount})',
            key: const ValueKey('tax_receipt_conflict_banner'),
            softWrap: true,
          ),
        for (final ev in item.events)
          Text(
            '• ${ev.stage} (${ev.evidenceStatus})'
            '${ev.reasonCode.isNotEmpty ? ' · причина: ${ev.reasonCode}' : ''}'
            '${ev.occurredAtMs != null ? ' · t=${ev.occurredAtMs}' : ''}',
            softWrap: true,
          ),
        for (final d in item.discrepancies)
          Text(
            '⚠ ${d.discrepancyKind}: ${d.existingTerminalStage} vs ${d.incomingStage} (${d.detail})',
            softWrap: true,
          ),
      ],
    ),
  );

  Widget _outboxCard(TaxReturnReceiptsController c) => AfCard(
    key: const ValueKey('tax_receipts_outbox_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          'Уникальных исходящих: ${c.outboxItems.length}'
          '${c.tailIncomplete ? ' (НЕПОЛНО — хвост не подтверждён)' : (c.hasMore ? ' (есть ещё)' : ' (все загружены)')}',
          key: const ValueKey('tax_receipts_outbox_count'),
          softWrap: true,
        ),
        if (c.hasMore)
          AfButton(
            key: const ValueKey('tax_receipts_load_more_btn'),
            onPressed: onLoadMoreOutbox,
            child: const Text('Загрузить следующую страницу'),
          ),
      ],
    ),
  );
}
