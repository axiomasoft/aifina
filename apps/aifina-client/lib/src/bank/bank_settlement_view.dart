/// Thin `aifina_ui` renderer for B35e debit settlement offset against approved payment requests.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'bank_history_models.dart';
import 'bank_settlement_controller.dart';

class BankSettlementSection extends StatelessWidget {
  const BankSettlementSection({
    super.key,
    required this.controller,
    required this.movement,
    required this.onSettle,
    required this.onRecover,
    this.onSelectRequest,
    this.onOpenCalendar,
  });

  final BankSettlementController controller;
  final BankHistoryMovement movement;
  final ValueChanged<BankPaymentRequestSummary> onSettle;
  final VoidCallback onRecover;
  final ValueChanged<String>? onSelectRequest;
  final ValueChanged<BankPaymentRequestSummary>? onOpenCalendar;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final alloc = c.allocationsByTx[movement.id];
    final req = c.selectedRequest;

    return AfCard(
      key: ValueKey('bank_settlement_section_${movement.id}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Сопоставить с заявкой (B31)'),
          if (!c.allowNewMatching)
            const Text(
              'Новые сопоставления отключены (режим возврата). Расшифровка заявки и история доступны.',
              key: ValueKey('bank_settlement_rollback_notice'),
              softWrap: true,
            ),
          if (movement.basisLabel.isNotEmpty)
            Text(
              'Основание движения: ${movement.basisLabel}',
              key: ValueKey('bank_settlement_basis_${movement.id}'),
            )
          else if (!movement.basisAvailable)
            const AfBadge(
              'Основание услуги отсутствует — погашение остановлено',
              key: ValueKey('bank_settlement_missing_basis'),
              role: 'tax.urgent',
            ),
          if (c.basisWarningBlocked && c.warningMessage.isNotEmpty)
            Text(c.warningMessage, key: const ValueKey('bank_settlement_warning'), softWrap: true),
          if (c.lastReplayedNote.isNotEmpty)
            Text(c.lastReplayedNote, key: const ValueKey('bank_settlement_replay_note')),
          if (c.hasPendingOutcome)
            Text(
              'Ответ B31 потерян. Ключ: ${c.pendingIntentKey}',
              key: const ValueKey('bank_settlement_pending_notice'),
            ),
          if (c.versionConflict)
            AfCard(
              key: const ValueKey('bank_settlement_version_conflict'),
              child: Text(
                c.conflictConfirmedRequest != null
                    ? 'Конфликт версий заявки: отправлено v${c.conflictAttemptedVersion ?? "?"}, подтверждено ядром v${c.conflictConfirmedRequest!.version} (остаток ${c.conflictConfirmedRequest!.reserveRemaining.minor}).'
                    : 'Конфликт версий заявки (409): отправлено v${c.conflictAttemptedVersion ?? "?"}.',
                softWrap: true,
              ),
            ),
          if (c.errorMessage.isNotEmpty)
            Text(c.errorMessage, key: const ValueKey('bank_settlement_error'), softWrap: true),
          if (!c.accessDenied && c.requests.length > 1 && onSelectRequest != null) ...[
            const SizedBox(height: 4),
            Wrap(
              spacing: 6,
              runSpacing: 4,
              children: [
                for (final candidate in c.requests)
                  AfButton(
                    key: ValueKey('bank_settlement_select_req_${candidate.requestId}'),
                    selected: candidate.requestId == c.selectedRequestId,
                    onPressed: c.busy ? null : () => onSelectRequest!(candidate.requestId),
                    child: Text(candidate.title),
                  ),
              ],
            ),
          ],
          if (!c.accessDenied && req != null) ...[
            const SizedBox(height: 4),
            Text(
              'Заявка: ${req.title} · Сумма: ${req.amount.minor} · Оплачено: ${req.paid.minor} · Остаток заявки/резерва: ${req.reserveRemaining.minor} · Использовано: ${req.usedAmount.minor}',
              key: ValueKey('bank_settlement_req_${req.requestId}'),
              softWrap: true,
            ),
          ],
          if (alloc != null)
            Text(
              'Принято распределение: ${alloc.settledAmount.minor} (${alloc.settledAmount.currency}) → ${alloc.requestId}',
              key: ValueKey('bank_settlement_alloc_${movement.id}'),
            ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (!c.accessDenied && c.allowNewMatching && c.canSettleForRole && req != null)
                AfButton(
                  key: ValueKey('bank_settlement_match_btn_${movement.id}'),
                  onPressed: c.busy ? null : () => onSettle(req),
                  child: const Text('Сопоставить с заявкой'),
                ),
              if (c.hasPendingOutcome)
                AfButton(
                  key: const ValueKey('bank_settlement_recover_btn'),
                  onPressed: c.busy ? null : onRecover,
                  child: const Text('Найти распределение по ключу'),
                ),
              if (!c.accessDenied && req != null && onOpenCalendar != null)
                AfButton(
                  key: ValueKey('bank_settlement_calendar_btn_${req.requestId}'),
                  onPressed: () => onOpenCalendar!(req),
                  child: const Text('Открыть остаток в календаре'),
                ),
            ],
          ),
        ],
      ),
    );
  }
}
