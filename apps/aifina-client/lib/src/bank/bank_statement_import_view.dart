/// Thin Flutter view for interactive bank statement import (B34a / v2).
///
/// Built strictly with `aifina_ui` primitives (zero Material/Cupertino, zero `double`/`num`
/// for money, zero business logic). All stateful intent tracking lives inside
/// [BankStatementImportController] outside this widget so resize, drawer collapse,
/// and pause/resume preserve `activeIntentKey` and `pendingUnknownOutcome`.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'bank_statement_import_controller.dart';

class BankStatementImportView extends StatelessWidget {
  const BankStatementImportView({
    super.key,
    required this.controller,
    required this.fileButtonFocus,
    required this.syncButtonFocus,
    required this.onReloadAccounts,
    required this.onSelectAccount,
    required this.onUploadFile,
    required this.onRequestSync,
    required this.onToggleLine,
    required this.onCancelPreview,
    required this.onAcceptSelected,
    required this.onRecoverByIntent,
    required this.onOpenUnprocessed,
    required this.onBackToAccounts,
    this.onRequestAccess,
  });

  final BankStatementImportController controller;
  final FocusNode fileButtonFocus;
  final FocusNode syncButtonFocus;
  final VoidCallback onReloadAccounts;
  final ValueChanged<BankAccountOption> onSelectAccount;
  final VoidCallback onUploadFile;
  final VoidCallback onRequestSync;
  final ValueChanged<int> onToggleLine;
  final VoidCallback onCancelPreview;
  final VoidCallback onAcceptSelected;
  final VoidCallback onRecoverByIntent;
  final VoidCallback onOpenUnprocessed;
  final VoidCallback onBackToAccounts;
  final VoidCallback? onRequestAccess;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    return Column(
      key: const ValueKey('bank_import_root'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            const AfHeading('Выписки'),
            if (c.activeRole.isNotEmpty)
              AfBadge('Роль: ${c.activeRole}', key: const ValueKey('bank_import_role_badge')),
            if (c.lastConfirmedVersion.isNotEmpty)
              AfBadge(
                'Подтверждённая версия: ${c.lastConfirmedVersion}',
                key: const ValueKey('bank_import_last_confirmed_version'),
                role: 'accounting.debit',
              ),
          ],
        ),
        if (!c.allowNewSubmission) ...[
          const SizedBox(height: 8),
          const AfCard(
            key: ValueKey('bank_import_rollback_banner'),
            child: Text(
              'Новая отправка выписок скрыта (режим возврата). Доступны просмотр истории и проверка квитанций.',
              softWrap: true,
            ),
          ),
        ],
        if (c.hasPendingOutcome) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('bank_import_pending_banner'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text(
                  'Результат отправки неизвестен — не повторяйте запись вручную.',
                  softWrap: true,
                ),
                Text('Ключ попытки: ${c.activeIntentKey}', key: const ValueKey('bank_import_intent_key')),
                const SizedBox(height: 6),
                AfButton(
                  key: const ValueKey('bank_import_recover_btn'),
                  onPressed: c.busy ? null : onRecoverByIntent,
                  child: const Text('Проверить результат по ключу'),
                ),
              ],
            ),
          ),
        ],
        if (c.fileCancelledNotice) ...[
          const SizedBox(height: 8),
          const Text('Выбор файла отменён. Роль и текущий счёт сохранены.', key: ValueKey('bank_import_cancel_notice')),
        ],
        if (c.stalePreviewRequired) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('bank_import_stale_banner'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text('Выписка изменилась. Повторите просмотр перед принятием.'),
                const SizedBox(height: 6),
                AfButton(
                  key: const ValueKey('bank_import_restage_btn'),
                  onPressed: c.busy || !c.allowNewSubmission ? null : onUploadFile,
                  child: const Text('Повторить просмотр'),
                ),
              ],
            ),
          ),
        ],
        if (c.errorMessage.isNotEmpty && c.stage != BankImportStage.forbidden) ...[
          const SizedBox(height: 8),
          AfCard(
            key: const ValueKey('bank_import_error_banner'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (c.errorCode.isNotEmpty)
                  Text(c.errorCode, key: const ValueKey('bank_import_error_code')),
                Text(c.errorMessage, softWrap: true),
              ],
            ),
          ),
        ],
        const SizedBox(height: 10),
        switch (c.stage) {
          BankImportStage.loading => const Text('Загрузка…', key: ValueKey('bank_import_loading')),
          BankImportStage.forbidden => _buildForbidden(c),
          BankImportStage.error => _buildError(c),
          BankImportStage.queuedSync => _buildQueuedSync(c),
          BankImportStage.preview => _buildPreview(c),
          BankImportStage.accepted => _buildAccepted(c),
          BankImportStage.unprocessed => _buildUnprocessed(c),
          BankImportStage.accounts => _buildAccounts(c),
        },
      ],
    );
  }

  Widget _buildAccounts(BankStatementImportController c) {
    final selected = c.selectedAccount;
    return Column(
      key: const ValueKey('bank_import_accounts_stage'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (c.accounts.isEmpty)
          AfCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text('Нет доступных счетов для импорта выписок.'),
                const SizedBox(height: 4),
                const Text(
                  'Выбрать счёт и файл',
                  key: ValueKey('bank_import_empty_cue'),
                  softWrap: true,
                ),
                const SizedBox(height: 6),
                AfButton(
                  key: const ValueKey('bank_import_reload_accounts_btn'),
                  onPressed: c.busy ? null : onReloadAccounts,
                  child: const Text('Обновить счета'),
                ),
              ],
            ),
          )
        else
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              for (final acc in c.accounts)
                AfFilterChip(
                  key: ValueKey('bank_import_account_${acc.accountId}'),
                  selected: selected?.accountId == acc.accountId,
                  onSelected: (_) => onSelectAccount(acc),
                  label: Text('${acc.label} (${acc.currency})'),
                ),
            ],
          ),
        if (selected != null) ...[
          const SizedBox(height: 10),
          AfCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  selected.account20.isNotEmpty
                      ? 'Счёт: ${selected.label} · ${selected.account20}'
                      : 'Счёт: ${selected.label}',
                  softWrap: true,
                ),
                if (selected.lastConfirmedDate.isNotEmpty)
                  Text(
                    'Прежняя подтверждённая дата: ${selected.lastConfirmedDate}',
                    key: const ValueKey('bank_import_prev_confirmed_date'),
                  ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    if (c.allowNewSubmission) ...[
                      Focus(
                        focusNode: fileButtonFocus,
                        child: AfButton(
                          key: const ValueKey('bank_import_upload_file_btn'),
                          primary: true,
                          onPressed: c.busy ? null : onUploadFile,
                          child: const Text('Загрузить выписку'),
                        ),
                      ),
                      Focus(
                        focusNode: syncButtonFocus,
                        child: AfButton(
                          key: const ValueKey('bank_import_request_sync_btn'),
                          onPressed: c.busy ? null : onRequestSync,
                          child: const Text('Запросить у банка'),
                        ),
                      ),
                    ],
                    if (c.activeIntentKey.isNotEmpty)
                      AfButton(
                        key: const ValueKey('bank_import_open_history_btn'),
                        onPressed: c.busy ? null : onRecoverByIntent,
                        child: const Text('Открыть результат по ключу'),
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

  Widget _buildQueuedSync(BankStatementImportController c) {
    final job = c.syncJob;
    return AfCard(
      key: const ValueKey('bank_import_queued_stage'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const AfBadge('Ожидает ответа банка (не движение)', role: 'tax.urgent'),
          const SizedBox(height: 6),
          Text('Статус задания: ${job?.status ?? "QUEUED"}'),
          Text('Ключ попытки: ${job?.intentKey ?? c.activeIntentKey}'),
          if (job != null && job.periodStart.isNotEmpty)
            Text('Период: ${job.periodStart} — ${job.periodEnd}'),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('bank_import_check_status_btn'),
                primary: true,
                onPressed: c.busy ? null : onRecoverByIntent,
                child: const Text('Проверить по ключу'),
              ),
              AfButton(
                key: const ValueKey('bank_import_back_to_accounts_btn'),
                onPressed: onBackToAccounts,
                child: const Text('К списку счетов'),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildPreview(BankStatementImportController c) {
    final p = c.preview!;
    final newCount = p.countBy(BankEntryDisposition.newEntry);
    final dupCount = p.countBy(BankEntryDisposition.duplicate);
    final pendingCount = p.countBy(BankEntryDisposition.pendingReview);
    final rejectedCount = p.countBy(BankEntryDisposition.rejected);
    final selectedCount = c.selectedIndices.length;
    final canAccept = c.allowNewSubmission &&
        p.coverage != BankCoverageStatus.zeroLength &&
        p.coverage != BankCoverageStatus.missingEvidence &&
        !c.busy;

    return Column(
      key: const ValueKey('bank_import_preview_stage'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AfCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  AfBadge(
                    p.coverage.label,
                    key: const ValueKey('bank_import_coverage_badge'),
                    role: p.coverage == BankCoverageStatus.zeroLength ||
                            p.coverage == BankCoverageStatus.missingEvidence
                        ? 'status.danger'
                        : 'accent',
                  ),
                  AfBadge('Версия просмотра: v${p.previewVersion}'),
                ],
              ),
              if (p.openingBalance != null && p.closingBalance != null)
                Text(
                  'Остатки: ${p.openingBalance!.minor} → ${p.closingBalance!.minor} (${p.currency})',
                  key: const ValueKey('bank_import_balance_pair'),
                ),
              if (p.previousConfirmedDate.isNotEmpty)
                Text(
                  'Прежняя дата: ${p.previousConfirmedDate}',
                  key: const ValueKey('bank_import_preview_prev_date'),
                ),
              const SizedBox(height: 6),
              Wrap(
                spacing: 12,
                runSpacing: 4,
                children: [
                  Text('Новых: $newCount', key: const ValueKey('bank_import_count_new')),
                  Text('Повторов: $dupCount', key: const ValueKey('bank_import_count_duplicate')),
                  Text('Ожидают: $pendingCount', key: const ValueKey('bank_import_count_pending')),
                  Text('Отклонённых: $rejectedCount', key: const ValueKey('bank_import_count_rejected')),
                ],
              ),
              if (p.totalsByCurrency.isNotEmpty) ...[
                const SizedBox(height: 6),
                for (final t in p.totalsByCurrency.values)
                  Text(
                    '${t.currency}: новые +${t.newInflowMinor}/−${t.newOutflowMinor} · '
                    'повторы +${t.duplicateInflowMinor}/−${t.duplicateOutflowMinor}',
                    key: ValueKey('bank_import_totals_${t.currency}'),
                    softWrap: true,
                  ),
              ],
              if (p.unknownAccounts.isNotEmpty) ...[
                const SizedBox(height: 6),
                Text(
                  'Неизвестные счета: ${p.unknownAccounts.join(", ")}',
                  key: const ValueKey('bank_import_unknown_accounts'),
                  softWrap: true,
                ),
              ],
              if (p.lineErrors.isNotEmpty) ...[
                const SizedBox(height: 6),
                Column(
                  key: const ValueKey('bank_import_line_errors'),
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    for (final err in p.lineErrors)
                      Text(
                        'Ошибка позиции${err.lineNumber > 0 ? " ${err.lineNumber}" : ""}: ${err.code}'
                        '${err.message.isNotEmpty ? " (${err.message})" : ""}',
                        softWrap: true,
                      ),
                  ],
                ),
              ],
              const SizedBox(height: 6),
              Text(
                p.coverage == BankCoverageStatus.zeroLength
                    ? 'Нулевой файл отклонён; движения и черновики не создаются.'
                    : p.coverage == BankCoverageStatus.missingEvidence
                        ? 'Отсутствует подтверждение остатков — день не подтверждён.'
                        : 'Последствие: будут записаны только выбранные новые позиции ($selectedCount). '
                            'Повторы, ожидающие и отклонённые не записываются.',
                key: const ValueKey('bank_import_consequences'),
                softWrap: true,
              ),
            ],
          ),
        ),
        const SizedBox(height: 8),
        for (final line in p.lines)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: AfCard(
              key: ValueKey('bank_import_line_${line.lineIndex}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      if (line.disposition == BankEntryDisposition.newEntry)
                        AfCheckbox(
                          'Позиция ${line.lineIndex}',
                          c.selectedIndices.contains(line.lineIndex),
                          (_) => onToggleLine(line.lineIndex),
                          key: ValueKey('bank_import_select_${line.lineIndex}'),
                        )
                      else
                        Text('Позиция ${line.lineIndex}'),
                      AfBadge(line.disposition.label),
                      Text(
                        '${line.isCredit ? "+" : "−"}${line.amount.minor} ${line.amount.currency}',
                      ),
                    ],
                  ),
                  Text(line.purpose, softWrap: true),
                  if (line.reasonCode.isNotEmpty)
                    Text('Причина: ${line.reasonCode}', softWrap: true),
                ],
              ),
            ),
          ),
        const SizedBox(height: 8),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (c.allowNewSubmission)
              AfButton(
                key: const ValueKey('bank_import_accept_btn'),
                primary: true,
                onPressed: canAccept ? onAcceptSelected : null,
                child: const Text('Принять выбранное'),
              ),
            AfButton(
              key: const ValueKey('bank_import_cancel_preview_btn'),
              onPressed: c.busy ? null : onCancelPreview,
              child: const Text('Отменить просмотр'),
            ),
          ],
        ),
      ],
    );
  }

  Widget _buildAccepted(BankStatementImportController c) {
    final rec = c.receipt!;
    return AfCard(
      key: const ValueKey('bank_import_accepted_stage'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const AfBadge('Результат импорта сохранён', role: 'accounting.debit'),
          const SizedBox(height: 6),
          Text(
            'Добавлено: ${rec.addedCount}, повтор: ${rec.duplicateCount}, '
            'ожидают: ${rec.pendingCount}, отклонена: ${rec.rejectedCount}',
            key: const ValueKey('bank_import_receipt_summary'),
          ),
          Text('Квитанция: ${rec.receiptId}'),
          Text('Ключ попытки: ${rec.intentKey}'),
          if (rec.linkedDocRefs.isNotEmpty)
            for (final entry in rec.linkedDocRefs.entries)
              Text(
                'Связь ${entry.key} → ${entry.value}',
                key: ValueKey('bank_import_doc_link_${entry.key}'),
              ),
          if (rec.replayed)
            const Text('Повтор ключа: возвращена прежняя квитанция без новой записи.'),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('bank_import_open_unprocessed_btn'),
                onPressed: c.busy ? null : onOpenUnprocessed,
                child: const Text('Проверить исключения'),
              ),
              AfButton(
                key: const ValueKey('bank_import_back_to_accounts_btn'),
                onPressed: onBackToAccounts,
                child: const Text('К списку счетов'),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildUnprocessed(BankStatementImportController c) => Column(
        key: const ValueKey('bank_import_unprocessed_stage'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const AfHeading('Необработанные позиции'),
          const SizedBox(height: 6),
          for (final item in c.unprocessedItems)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: AfCard(
                key: ValueKey('bank_import_unprocessed_${item.lineIndex}'),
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
          const SizedBox(height: 6),
          AfButton(
            key: const ValueKey('bank_import_back_to_accounts_btn'),
            onPressed: onBackToAccounts,
            child: const Text('К списку счетов'),
          ),
        ],
      );

  Widget _buildForbidden(BankStatementImportController c) => AfCard(
        key: const ValueKey('bank_import_forbidden_stage'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Доступ ограничен', role: 'status.danger'),
            const SizedBox(height: 6),
            Text(c.errorMessage, softWrap: true),
            if (c.contactHint.isNotEmpty)
              Text(c.contactHint, key: const ValueKey('bank_import_contact_hint'), softWrap: true),
            if (c.accessRequestSubmitted) ...[
              const SizedBox(height: 6),
              const Text(
                'Запрос доступа зафиксирован без изменения роли. Передайте администратору код роли и организации.',
                key: ValueKey('bank_import_access_requested_notice'),
                softWrap: true,
              ),
            ],
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                if (onRequestAccess != null)
                  AfButton(
                    key: const ValueKey('bank_import_request_access_btn'),
                    onPressed: onRequestAccess,
                    child: const Text('Запросить доступ'),
                  ),
                AfButton(
                  key: const ValueKey('bank_import_back_to_accounts_btn'),
                  onPressed: onBackToAccounts,
                  child: const Text('К списку счетов'),
                ),
              ],
            ),
          ],
        ),
      );

  Widget _buildError(BankStatementImportController c) => AfCard(
        key: const ValueKey('bank_import_error_stage'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(c.errorMessage.isNotEmpty ? c.errorMessage : 'Ошибка загрузки выписок.'),
            const SizedBox(height: 6),
            AfButton(
              key: const ValueKey('bank_import_retry_btn'),
              onPressed: c.busy ? null : onReloadAccounts,
              child: const Text('Повторить'),
            ),
          ],
        ),
      );
}
