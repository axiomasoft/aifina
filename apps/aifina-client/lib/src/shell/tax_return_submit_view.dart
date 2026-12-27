/// Thin Flutter section for confirming submission with `Q2` / `S2` and
/// reconciling unknown outcomes without re-signing (`J29c`).
///
/// Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'tax_return_filing_models.dart';
import 'tax_return_submit_controller.dart';

class TaxReturnSubmitSection extends StatelessWidget {
  const TaxReturnSubmitSection({
    super.key,
    required this.controller,
    required this.signed,
    required this.selectedReturnId,
    required this.expectedSha256,
    required this.authorityCode,
    required this.onSubmit,
    required this.onReconcileQ2,
    this.onOpenReceipts,
  });

  final TaxReturnSubmitController controller;
  final TaxReturnSignedPayload? signed;
  final String selectedReturnId;
  final String expectedSha256;
  final String authorityCode;
  final VoidCallback onSubmit;
  final VoidCallback onReconcileQ2;
  final VoidCallback? onOpenReceipts;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final allowed = c.canSubmit(
      signed,
      selectedReturnId: selectedReturnId,
      expectedSha256: expectedSha256,
      authorityCode: authorityCode,
    );
    return AfCard(
      key: const ValueKey('tax_return_submit_section'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfButton(
                key: const ValueKey('tax_return_submit_btn'),
                primary: true,
                onPressed: allowed ? onSubmit : null,
                child: const Text('Отправить'),
              ),
              if (c.pendingSubmission != null)
                AfButton(
                  key: const ValueKey('tax_return_reconcile_q2_btn'),
                  onPressed: onReconcileQ2,
                  child: const Text('Сверить по ключу Q2'),
                ),
              if (onOpenReceipts != null)
                AfButton(
                  key: const ValueKey('tax_return_open_receipts_btn'),
                  onPressed: onOpenReceipts,
                  child: const Text('Квитанции'),
                ),
            ],
          ),
          if (c.pendingSubmission != null) _pendingCard(c.pendingSubmission!),
          if (c.queuedReceipt != null) _queuedCard(c.queuedReceipt!),
          if (c.errorMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('tax_return_submit_error'),
              child: Text(
                '${c.errorCode}: ${c.errorMessage}'
                '${c.supportRef.isNotEmpty ? ' (код обращения: ${c.supportRef})' : ''}',
                softWrap: true,
              ),
            ),
          if (c.notice.isNotEmpty && c.queuedReceipt == null)
            Text(c.notice, key: const ValueKey('tax_return_submit_notice'), softWrap: true),
        ],
      ),
    );
  }

  Widget _pendingCard(TaxReturnPendingSubmission pending) => AfCard(
    key: const ValueKey('tax_return_pending_q2_banner'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          'Исход отправки неизвестен (${pending.reasonCode}). Повтор «Отправить» заблокирован.',
          softWrap: true,
        ),
        Text(
          'Ключ Q2: ${pending.attemptKey} · submissionId S2: ${pending.submissionId} · '
          'версия: ${pending.returnId}',
          key: const ValueKey('tax_return_pending_q2_keys'),
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _queuedCard(TaxReturnSubmitResult receipt) => AfCard(
    key: const ValueKey('tax_return_queued_banner'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          'Поставлено в очередь: ${receipt.status} · '
          'Внешняя передача: ${receipt.deliveryConfirmed ? 'подтверждена' : 'НЕ подтверждена'} · '
          'Оператор: ${receipt.operatorVerified ? 'подтверждён' : 'НЕ подтверждён'}',
          softWrap: true,
        ),
        Text(
          'Q2: ${receipt.attemptKey} · S2: ${receipt.aggregateId} · версия: ${receipt.returnId}'
          '${receipt.cmdReceiptId.isNotEmpty ? ' · чек: ${receipt.cmdReceiptId}' : ''}',
          key: const ValueKey('tax_return_queued_keys'),
          softWrap: true,
        ),
      ],
    ),
  );
}
