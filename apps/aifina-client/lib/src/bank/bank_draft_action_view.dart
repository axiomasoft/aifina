/// Thin `aifina_ui` action strip for B35b accounting draft link creation and lookup.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'bank_draft_action_controller.dart';
import 'bank_history_models.dart';

class BankDraftActionSection extends StatelessWidget {
  const BankDraftActionSection({
    super.key,
    required this.controller,
    required this.movement,
    required this.onCreateDraft,
    required this.onRereadLink,
    this.onOpenDraft,
  });

  final BankDraftActionController controller;
  final BankHistoryMovement movement;
  final VoidCallback onCreateDraft;
  final VoidCallback onRereadLink;
  final ValueChanged<BankDraftLink>? onOpenDraft;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final link = c.linkFor(movement.id) ?? movement.draftLink;
    final showCreate = c.allowDraftCreation && c.canCreateForRole && link == null;

    return AfCard(
      key: ValueKey('bank_draft_section_${movement.id}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Учётный черновик (B30)'),
          if (!c.allowDraftCreation)
            const Text(
              'Создание черновика из строки отключено (режим возврата). Существующие ссылки доступны.',
              key: ValueKey('bank_draft_rollback_notice'),
              softWrap: true,
            ),
          if (c.hasPendingOutcome && c.pendingTxId == movement.id) ...[
            Text(
              'Результат создания неизвестен. Ключ попытки: ${c.pendingDraftIntentKey}',
              key: const ValueKey('bank_draft_pending_notice'),
            ),
          ],
          if (c.versionConflict)
            const AfBadge(
              'Конфликт версий — проверьте подтверждённую версию',
              key: ValueKey('bank_draft_version_conflict_badge'),
              role: 'tax.urgent',
            ),
          if (c.errorMessage.isNotEmpty)
            Text(c.errorMessage, key: const ValueKey('bank_draft_error'), softWrap: true),
          if (link != null) ...[
            Text(
              'Ссылка на черновик: ${link.draftId} (${link.status}, v${link.revision})',
              key: ValueKey('bank_draft_link_${movement.id}'),
            ),
            if (link.accountCode != null) Text('Статья черновика: ${link.accountCode}'),
          ] else
            Text(
              'Учётный черновик для строки ${movement.id} отсутствует.',
              key: ValueKey('bank_draft_absent_${movement.id}'),
            ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (showCreate)
                AfButton(
                  key: ValueKey('bank_draft_create_btn_${movement.id}'),
                  primary: true,
                  onPressed: c.busy || c.isPeriodClosedFor(movement.id) ? null : onCreateDraft,
                  child: const Text('Создать учётный черновик'),
                ),
              if (link != null && onOpenDraft != null)
                AfButton(
                  key: ValueKey('bank_draft_open_btn_${movement.id}'),
                  onPressed: () => onOpenDraft!(link),
                  child: const Text('Открыть черновик'),
                ),
              AfButton(
                key: ValueKey('bank_draft_reread_btn_${movement.id}'),
                onPressed: c.busy ? null : onRereadLink,
                child: const Text('Перечитать ссылки'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
