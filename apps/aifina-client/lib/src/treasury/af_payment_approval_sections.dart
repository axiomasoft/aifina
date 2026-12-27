/// Shared `aifina_ui` section builders for [AfPaymentApprovalPanel] (B48a).
/// Zero Material/Cupertino imports, zero business logic.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'payment_approval_controller.dart';

Widget buildApprovalStatusBanners(
  PaymentApprovalController c,
  String p, {
  required VoidCallback onRecoverByKey,
}) => Column(
  crossAxisAlignment: CrossAxisAlignment.start,
  spacing: 6,
  children: [
    if (c.pendingUnknownOutcome)
      AfCard(
        key: ValueKey('${p}_unknown_banner'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 6,
          children: [
            Text('Результат неизвестен · ключ ${c.activeAttemptKey}', softWrap: true),
            const Text(
              'Повторная отправка и отмена заблокированы до сверки записи и локального поручения.',
              softWrap: true,
            ),
            AfButton(
              key: ValueKey('${p}_recover_btn'),
              primary: true,
              busy: c.busy,
              onPressed: c.busy ? null : onRecoverByKey,
              child: const Text('Сверить по ключу'),
            ),
          ],
        ),
      ),
    if (c.errorMessage.isNotEmpty)
      AfCard(
        key: ValueKey('${p}_error_banner'),
        child: Text(c.errorMessage, softWrap: true),
      ),
    if (c.notice.isNotEmpty)
      AfCard(
        key: ValueKey('${p}_notice_banner'),
        child: Text(c.notice, softWrap: true),
      ),
    if (c.missingSelectedRequest)
      AfCard(
        key: ValueKey('${p}_missing_banner'),
        child: Text(
          'Заявка ${c.missingRequestId} больше недоступна в очереди. Автоподмена отключена.',
          softWrap: true,
        ),
      ),
    if (c.lastRecovery != null)
      AfCard(
        key: ValueKey('${p}_recovery_card'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 2,
          children: [
            Text(
              'Последняя сверка: ключ ${c.lastRecovery!.attemptKey} · версия ${c.lastRecovery!.sourceRevision}',
              softWrap: true,
            ),
            Text(
              'Итог: ${c.lastRecovery!.result} · поручение: ${c.lastRecovery!.orderState} · списание: ${c.lastRecovery!.paymentState} · эффектов: ${c.lastRecovery!.effects}',
              softWrap: true,
            ),
            if (c.lastRecovery!.warning.isNotEmpty)
              Text('Предупреждение: ${c.lastRecovery!.warning}', softWrap: true),
          ],
        ),
      ),
    if (c.lastApproveResult != null)
      AfCard(
        key: ValueKey('${p}_last_result_card'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 2,
          children: [
            Text(
              '${c.lastApproveResult!.status.disposition.label} · ${c.lastApproveResult!.status.label}',
              softWrap: true,
            ),
            Text(
              'Доступно до: ${c.lastApproveResult!.availableBefore.formatDisplay()} · Превышение: ${c.lastApproveResult!.overAmount.formatDisplay()} · Резерв после: ${c.lastApproveResult!.reservedAfter.formatDisplay()}',
              softWrap: true,
            ),
            Text(
              'Поручение: ${c.lastApproveResult!.order} · Оплата: ${c.lastApproveResult!.payment} · Ключ: ${c.lastApproveResult!.attemptKey}',
              softWrap: true,
            ),
            if (c.lastApproveResult!.warning.isNotEmpty)
              Text('Предупреждение: ${c.lastApproveResult!.warning}', softWrap: true),
            if (c.lastApproveResult!.nextApproverRole.isNotEmpty)
              Text(
                'Следующий согласующий: ${c.lastApproveResult!.nextApproverRole}',
                softWrap: true,
              ),
          ],
        ),
      ),
  ],
);

Widget buildApprovalLockedCard(
  PaymentApprovalController c,
  String p, {
  required VoidCallback onRecoverByKey,
}) => AfCard(
  key: ValueKey('${p}_locked_card'),
  child: Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      const Text('Доступ к деталям заявки закрыт.', softWrap: true),
      if (c.approverContact.isNotEmpty)
        Text('Контакт согласующего: ${c.approverContact}', softWrap: true),
      if (c.activeAttemptKey.isNotEmpty)
        AfButton(
          key: ValueKey('${p}_locked_recover'),
          onPressed: c.busy ? null : onRecoverByKey,
          child: const Text('Сверить по сохранённому ключу'),
        ),
    ],
  ),
);

Widget buildApprovalReplacementCompare(
  PaymentApprovalController c,
  String p, {
  required bool showBackButton,
  required TextEditingController amountCtrl,
  required TextEditingController payeeIdCtrl,
  required TextEditingController accountCtrl,
  required TextEditingController reasonCtrl,
  required VoidCallback onSubmitReplacement,
}) {
  final req = c.selectedRequest;
  return AfCard(
    key: ValueKey('${p}_replace_compare'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (showBackButton)
          AfButton(
            key: ValueKey('${p}_replace_back'),
            onPressed: c.backToDetail,
            child: const Text('Назад к проверке лимита'),
          ),
        const Text('Сравнение замены заявки (старое согласие непригодно)', softWrap: true),
        if (req != null)
          Text(
            'Было: ${req.amount.formatDisplay()} · ${req.payeeName} (${req.maskedAccount}) · v${req.requestRevisionNo}',
            softWrap: true,
          ),
        AfTextField(
          key: ValueKey('${p}_replace_amount_input'),
          label: 'Новая сумма (младшие единицы)',
          controller: amountCtrl,
          onChanged: (v) => c.updateDraftReplacement(amountMinor: v),
        ),
        AfTextField(
          key: ValueKey('${p}_replace_payee_input'),
          label: 'Новый получатель (ID)',
          controller: payeeIdCtrl,
          onChanged: (v) => c.updateDraftReplacement(payeeId: v),
        ),
        AfTextField(
          key: ValueKey('${p}_replace_account_input'),
          label: 'Новый счёт получателя',
          controller: accountCtrl,
          onChanged: (v) => c.updateDraftReplacement(payeeAccount: v),
        ),
        AfTextField(
          key: ValueKey('${p}_replace_reason_input'),
          label: 'Основание замены',
          controller: reasonCtrl,
          onChanged: (v) => c.updateDraftReplacement(reason: v),
        ),
        AfFilterChip(
          key: ValueKey('${p}_replace_verified_chip'),
          label: const Text('Реквизиты получателя проверены (BEC)'),
          selected: c.draftReplacementPayeeVerified,
          onSelected: (v) => c.updateDraftReplacement(payeeVerified: v),
        ),
        AfButton(
          key: ValueKey('${p}_replace_submit_btn'),
          primary: true,
          disabled: c.busy || c.pendingUnknownOutcome || req == null,
          onPressed: (c.busy || c.pendingUnknownOutcome || req == null)
              ? null
              : onSubmitReplacement,
          child: const Text('Отменить старую и создать замену'),
        ),
      ],
    ),
  );
}

Widget buildApprovalHistoryList(PaymentApprovalController c, String p) => AfCard(
  key: ValueKey('${p}_history_list'),
  child: Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(
        c.requests.isEmpty ? 'Очередь пуста — история решений' : 'История попыток и решений',
        softWrap: true,
      ),
      if (c.approverContact.isNotEmpty)
        Text('Контакт согласующего: ${c.approverContact}', softWrap: true),
      if (c.history.isEmpty)
        const Text('Записей в истории нет.', softWrap: true)
      else
        for (final item in c.history)
          AfCard(
            key: ValueKey('${p}_history_${item.attemptKey}'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 4,
              children: [
                Text(
                  '${item.requestId} · ${item.action} · ${item.outcome.disposition.label}',
                  softWrap: true,
                ),
                Text(
                  'Ключ: ${item.attemptKey}${item.priorAttemptKey.isNotEmpty ? " ← ${item.priorAttemptKey}" : ""} · v${item.budgetRevisionNo} · p${item.policyEpoch}',
                  softWrap: true,
                ),
                Text(
                  'Превышение: ${item.overrun.formatDisplay()} · Δрезерва: ${item.reservedDelta.formatDisplay()} · Поручение: ${item.orderState} · Оплата: ${item.paymentState}',
                  softWrap: true,
                ),
                if (item.reason.isNotEmpty) Text('Причина: ${item.reason}', softWrap: true),
                if (item.warning.isNotEmpty)
                  Text('Предупреждение: ${item.warning}', softWrap: true),
                AfButton(
                  key: ValueKey('${p}_history_replace_${item.attemptKey}'),
                  onPressed: () =>
                      c.openReplacementCompare(fromHistoryRequestId: item.requestId),
                  child: const Text('Сравнить замену'),
                ),
              ],
            ),
          ),
    ],
  ),
);
