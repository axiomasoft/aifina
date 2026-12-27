/// Thin Flutter view for Treasury → Review Request & draft handoff (B49a).
///
/// Built strictly with `package:aifina_ui/aifina_ui.dart` (0 Material/Cupertino,
/// 0 `double`/`num` for money, 0 business logic). Stateful intent tracking lives inside
/// [PaymentOrderHandoffController] outside this widget tree so resize (`1366 <-> narrow`),
/// panel collapse, and navigation preserve `activeAttemptKey` and `pendingUnknownOutcome`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'payment_order_handoff_controller.dart';

class PaymentOrderHandoffView extends StatelessWidget {
  const PaymentOrderHandoffView({
    super.key,
    required this.controller,
    required this.isWide,
    required this.rowFocusNodes,
    required this.proofController,
    required this.onReloadOrders,
    required this.onSelectOrder,
    required this.onBackToList,
    required this.onPushDraft,
    required this.onAttemptCancel,
    required this.onReconcile,
    required this.onSelectTab,
    required this.onProofChanged,
    this.unconfirmedDebits = const <PaymentOrderMatchedDebit>[],
  });

  final PaymentOrderHandoffController controller;
  final bool isWide;
  final Map<String, FocusNode> rowFocusNodes;
  final TextEditingController proofController;
  final VoidCallback onReloadOrders;
  final ValueChanged<String> onSelectOrder;
  final VoidCallback onBackToList;
  final VoidCallback onPushDraft;
  final VoidCallback onAttemptCancel;
  final VoidCallback onReconcile;
  final ValueChanged<PaymentOrderDetailTab> onSelectTab;
  final ValueChanged<String> onProofChanged;

  /// Optional non-settled/pending debits from the bank statement feed for explicit separation.
  final List<PaymentOrderMatchedDebit> unconfirmedDebits;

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
          } else if (c.activeTab != PaymentOrderDetailTab.overview) {
            onSelectTab(PaymentOrderDetailTab.overview);
          }
        },
        const SingleActivator(LogicalKeyboardKey.arrowDown): () => _moveSelection(1),
        const SingleActivator(LogicalKeyboardKey.arrowUp): () => _moveSelection(-1),
      },
      child: Focus(
        debugLabel: 'payment_handoff_root',
        child: Column(
          key: const ValueKey('payment_handoff_root'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(c),
            if (!c.allowDraftHandoff) ...[
              const SizedBox(height: 8),
              const AfCard(
                key: ValueKey('payment_handoff_rollback_banner'),
                child: Text(
                  'Передача черновиков приостановлена (режим возврата). Доступны проверка поручения, история передачи и обращение в банк.',
                  softWrap: true,
                ),
              ),
            ],
            if (c.incompatibleReadOnly || c.compatibility.blocksWrite) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('payment_handoff_compat_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Режим только чтения (несовместимая версия клиента)', role: 'tax.urgent'),
                    Text(c.compatibilityPrompt ?? kIncompatibleClientVersionPrompt, softWrap: true),
                  ],
                ),
              ),
            ],
            if (c.errorMessage.isNotEmpty) ...[
              const SizedBox(height: 8),
              _errorCard(c),
            ],
            if (c.lastNotice.isNotEmpty) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('payment_handoff_notice'),
                child: Text(c.lastNotice, softWrap: true),
              ),
            ],
            const SizedBox(height: 10),
            if (showSplit)
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SizedBox(width: 360, child: _orderListPane(c)),
                  const SizedBox(width: 12),
                  Expanded(child: _detailPane(c)),
                ],
              )
            else ...[
              if (showList) _orderListPane(c),
              if (showDetail) _detailPane(c),
            ],
          ],
        ),
      ),
    );
  }

  void _moveSelection(int delta) {
    final orders = controller.orders;
    if (orders.isEmpty) return;
    final currentIdx = orders.indexWhere((o) => o.orderId == controller.selectedOrderId);
    final nextIdx = currentIdx < 0
        ? 0
        : (currentIdx + delta).clamp(0, orders.length - 1);
    final nextId = orders[nextIdx].orderId;
    rowFocusNodes[nextId]?.requestFocus();
  }

  Widget _header(PaymentOrderHandoffController c) {
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        const AfHeading('Казначейство → Рассмотреть заявку'),
        if (c.activeRole == 'bank_treasury_operator')
          const Text(
            'Экран: aifina.bank_treasury_operator.payment_drafts · действие: new_payment '
            '(Подготовить платёж · bank.draft.create / bank.draft.push_unsigned)',
            key: ValueKey('payment_handoff_screen_meta'),
            softWrap: true,
          ),
        if (c.activeRole.isNotEmpty)
          AfBadge(
            c.isAssistantActor ? 'Роль: помощник (только просмотр)' : 'Роль: ${c.activeRole}',
            key: const ValueKey('payment_handoff_role_badge'),
          ),
        if (c.lastConfirmedVersion.isNotEmpty)
          AfBadge(
            'Подтверждённая версия: ${c.lastConfirmedVersion}',
            key: const ValueKey('payment_handoff_confirmed_version'),
            role: 'accounting.debit',
          ),
        if (c.activeAttemptKey.isNotEmpty)
          AfBadge(
            'Ключ попытки: ${c.activeAttemptKey}',
            key: const ValueKey('payment_handoff_attempt_key'),
          ),
        AfButton(
          key: const ValueKey('payment_handoff_reload_btn'),
          onPressed: c.busy ? null : onReloadOrders,
          child: const Text('Обновить'),
        ),
      ],
    );
  }

  Widget _errorCard(PaymentOrderHandoffController c) {
    return AfCard(
      key: const ValueKey('payment_handoff_error_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(c.errorMessage, softWrap: true),
          if (c.errorCode.isNotEmpty)
            Text('Код: ${c.errorCode}', key: const ValueKey('payment_handoff_error_code')),
          if (c.supportRef.isNotEmpty)
            Text(
              'Код обращения: ${c.supportRef}',
              key: const ValueKey('payment_handoff_support_ref'),
            ),
          const SizedBox(height: 6),
          AfButton(
            key: const ValueKey('payment_handoff_retry_read_btn'),
            onPressed: c.busy ? null : onReloadOrders,
            child: const Text('Повторить чтение'),
          ),
        ],
      ),
    );
  }

  Widget _orderListPane(PaymentOrderHandoffController c) {
    return AfCard(
      key: const ValueKey('payment_handoff_list_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('Поручения к рассмотрению', softWrap: true),
          const SizedBox(height: 8),
          if (c.accessDenied)
            const Text('Доступ к списку поручений закрыт для текущей роли.', softWrap: true)
          else if (c.orders.isEmpty) ...[
            const Text('Нет доступных поручений.', softWrap: true),
            AfButton(
              key: const ValueKey('payment_handoff_empty_basis_btn'),
              onPressed: c.busy ? null : onReloadOrders,
              child: const Text('Выбрать основание'),
            ),
          ]
          else
            for (final item in c.orders) ...[
              AfButton(
                key: ValueKey('payment_handoff_row_${item.orderId}'),
                focusNode: rowFocusNodes[item.orderId],
                primary: item.orderId == c.selectedOrderId,
                selected: item.orderId == c.selectedOrderId,
                onPressed: c.busy ? null : () => onSelectOrder(item.orderId),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '№ ${item.documentNumber} · ${item.documentDate}',
                      softWrap: true,
                    ),
                    Text(item.payeeName, softWrap: true),
                    Text(
                      '${item.amount.formatDisplay()} · ${item.statusLabel}',
                      softWrap: true,
                    ),
                    if (item.hasUnknownOutcome)
                      const AfBadge(
                        'Неизвестный результат — требуется сверка',
                        role: 'tax.urgent',
                      ),
                  ],
                ),
              ),
              const SizedBox(height: 6),
            ],
        ],
      ),
    );
  }

  Widget _detailPane(PaymentOrderHandoffController c) {
    final detail = c.detail;
    return AfCard(
      key: const ValueKey('payment_handoff_detail_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (!isWide) ...[
            Align(
              alignment: Alignment.centerLeft,
              child: AfButton(
                key: const ValueKey('payment_handoff_back_btn'),
                onPressed: onBackToList,
                child: const Text('Назад к списку'),
              ),
            ),
            const SizedBox(height: 8),
          ],
          if (c.objectMissing)
            const Text(
              'Поручение не найдено или было удалено. Автоподмена другого объекта запрещена.',
              key: ValueKey('payment_handoff_missing_banner'),
              softWrap: true,
            )
          else if (detail == null)
            const Text('Выберите поручение, чтобы открыть детали и остаток исполнения.', softWrap: true)
          else ...[
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                AfButton(
                  key: const ValueKey('payment_handoff_tab_overview'),
                  primary: c.activeTab == PaymentOrderDetailTab.overview,
                  onPressed: () => onSelectTab(PaymentOrderDetailTab.overview),
                  child: const Text('Поручение'),
                ),
                AfButton(
                  key: const ValueKey('payment_handoff_tab_history'),
                  primary: c.activeTab == PaymentOrderDetailTab.history,
                  onPressed: () => onSelectTab(PaymentOrderDetailTab.history),
                  child: const Text('История передачи'),
                ),
                AfButton(
                  key: const ValueKey('payment_handoff_tab_debits'),
                  primary: c.activeTab == PaymentOrderDetailTab.debits,
                  onPressed: () => onSelectTab(PaymentOrderDetailTab.debits),
                  child: const Text('Сопоставленный дебет и остаток'),
                ),
              ],
            ),
            const SizedBox(height: 10),
            if (c.hasUnknownOutcome) _unknownOutcomeBanner(c),
            if (detail.handoff?.isTerminalRejected ?? false) _terminalRejectionBanner(c, detail.handoff!),
            switch (c.activeTab) {
              PaymentOrderDetailTab.overview => _overviewTab(c, detail),
              PaymentOrderDetailTab.history => _historyTab(c, detail),
              PaymentOrderDetailTab.debits => _debitsTab(c, detail),
            },
          ],
        ],
      ),
    );
  }

  Widget _unknownOutcomeBanner(PaymentOrderHandoffController c) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: AfCard(
        key: const ValueKey('payment_handoff_unknown_banner'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Неизвестный результат передачи', role: 'tax.urgent'),
            const SizedBox(height: 6),
            const Text(
              'До завершения сверки отмена и повторная передача черновика закрыты.',
              softWrap: true,
            ),
            Text(
              'Ключ попытки: ${c.activeAttemptKey} · Версия: ${c.lastConfirmedVersion}',
              softWrap: true,
            ),
            const SizedBox(height: 6),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                if (c.isHumanCapable)
                  AfButton(
                    key: const ValueKey('payment_handoff_reconcile_btn'),
                    onPressed: c.busy ? null : onReconcile,
                    child: const Text('Сверить статус'),
                  ),
                AfButton(
                  key: const ValueKey('payment_handoff_open_history_btn'),
                  onPressed: () => onSelectTab(PaymentOrderDetailTab.history),
                  child: const Text('История передачи'),
                ),
                const AfButton(
                  key: ValueKey('payment_handoff_cancel_blocked_btn'),
                  onPressed: null,
                  child: Text('Отмена закрыта до сверки'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _terminalRejectionBanner(
    PaymentOrderHandoffController c,
    PaymentOrderHandoffState handoff,
  ) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: AfCard(
        key: const ValueKey('payment_handoff_rejected_banner'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const AfBadge('Окончательный отказ банка', role: 'tax.urgent'),
            const SizedBox(height: 6),
            Text(
              'Причина отказа: ${handoff.reason ?? 'не указана'}',
              key: const ValueKey('payment_handoff_reject_reason'),
              softWrap: true,
            ),
            if (handoff.reserveOwnerNotified)
              const Text(
                'Резерв исполнения освобождён однократно; владелец резерва уведомлён. Списаний нет.',
                softWrap: true,
              ),
            const SizedBox(height: 6),
            if (c.isHumanCapable)
              AfButton(
                key: const ValueKey('payment_handoff_reconcile_reserve_btn'),
                onPressed: c.busy ? null : onReconcile,
                child: const Text('Сверить резерв'),
              ),
          ],
        ),
      ),
    );
  }

  Widget _overviewTab(PaymentOrderHandoffController c, PaymentOrderDetail detail) {
    final b = detail.budgetBalances;
    final h = detail.handoff;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AfIdentifier(detail.orderId),
        const SizedBox(height: 4),
        Text('Поручение № ${detail.documentNumber} от ${detail.documentDate}', softWrap: true),
        Text('Получатель: ${detail.payeeName}', softWrap: true),
        Text('Сумма: ${detail.amount.formatDisplay()} · Версия: v${detail.orderVersion}', softWrap: true),
        Text('Статус поручения: ${detail.status}', softWrap: true),
        if (h != null) ...[
          Text('Состояние передачи: ${h.outcome.labelRu}', softWrap: true),
          Text('Ответ банка: ${h.statusKind.labelRu}', softWrap: true),
          if (h.jobId != null && h.jobId!.isNotEmpty) Text('Задание очереди: ${h.jobId}', softWrap: true),
          if (h.externalRef != null && h.externalRef!.isNotEmpty)
            Text('Внешний номер банка: ${h.externalRef}', softWrap: true),
        ],
        const SizedBox(height: 8),
        if (b != null) _budgetSummaryCard(b),
        const SizedBox(height: 10),
        // Separate explicit human action: NEVER built for assistant/AI actors, NEVER shown while unknown.
        if (c.canShowPushAction) ...[
          const Text(
            'Передача неподписанного черновика требует отдельного подтверждения человека.',
            softWrap: true,
          ),
          const SizedBox(height: 6),
          AfTextField(
            key: const ValueKey('payment_handoff_proof_field'),
            controller: proofController,
            enabled: !c.busy,
            obscureText: true,
            label: 'Подтверждение человека (MFA токен)',
            onChanged: onProofChanged,
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('payment_handoff_push_btn'),
                primary: true,
                onPressed: c.busy ? null : onPushDraft,
                child: const Text('Передать черновик'),
              ),
              if (c.canCancelHandoff)
                AfButton(
                  key: const ValueKey('payment_handoff_cancel_btn'),
                  onPressed: c.busy ? null : onAttemptCancel,
                  child: const Text('Отменить до передачи'),
                ),
            ],
          ),
        ] else if (c.isAssistantActor || !c.isHumanCapable) ...[
          const Text(
            'Действие «Передать черновик» недоступно для помощника.',
            key: ValueKey('payment_handoff_assistant_notice'),
            softWrap: true,
          ),
        ] else if (c.canReconcile && !c.hasUnknownOutcome && !(h?.isTerminalRejected ?? false)) ...[
          AfButton(
            key: const ValueKey('payment_handoff_reconcile_btn'),
            onPressed: c.busy ? null : onReconcile,
            child: const Text('Сверить статус'),
          ),
        ],
      ],
    );
  }

  Widget _budgetSummaryCard(PaymentOrderBudgetSnapshot b) {
    return AfCard(
      key: const ValueKey('payment_handoff_budget_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            'Режим исполнения: ${b.executionPolicy.labelRu}',
            softWrap: true,
          ),
          Text('Резерв заявок: ${b.requestReserved.formatDisplay()} / лимит ${b.requestLimit.formatDisplay()}'),
          Text(
            'Резерв исполнения: ${b.executionReserved.formatDisplay()} / исполнено ${b.executed.formatDisplay()} / лимит ${b.executionLimit.formatDisplay()}',
            softWrap: true,
          ),
          if (b.hasOverrun)
            AfBadge(
              'Превышение: ${b.overrun.formatDisplay()}',
              key: const ValueKey('payment_handoff_overrun_badge'),
              role: 'tax.urgent',
            ),
          Text('Оплачено по Q: ${b.paid.formatDisplay()} · Остаток по Q: ${b.openAmount.formatDisplay()}'),
        ],
      ),
    );
  }

  Widget _historyTab(PaymentOrderHandoffController c, PaymentOrderDetail detail) {
    final h = detail.handoff;
    return Column(
      key: const ValueKey('payment_handoff_history_pane'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('История передачи', softWrap: true),
        if (c.activeAttemptKey.isNotEmpty)
          Text('Ключ попытки: ${c.activeAttemptKey}', softWrap: true),
        if (c.lastConfirmedVersion.isNotEmpty)
          Text('Последняя подтверждённая версия: ${c.lastConfirmedVersion}', softWrap: true),
        if (h?.jobId != null && h!.jobId!.isNotEmpty) Text('Задание очереди: ${h.jobId}'),
        if (h?.externalRef != null && h!.externalRef!.isNotEmpty)
          Text('Внешний номер банка: ${h.externalRef}'),
        const SizedBox(height: 8),
        if (h == null || h.eventLog.isEmpty)
          const Text('Событий ответа банка пока нет.', softWrap: true)
        else
          for (final ev in h.eventLog) ...[
            AfCard(
              key: ValueKey('payment_handoff_event_${ev.eventId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('${ev.kind.labelRu} · v${ev.orderVersion}', softWrap: true),
                  Text('Событие: ${ev.eventId} · Попытка: ${ev.attemptKey}', softWrap: true),
                  if (ev.externalRef != null && ev.externalRef!.isNotEmpty)
                    Text('Внешний номер: ${ev.externalRef}', softWrap: true),
                  if (ev.reason != null && ev.reason!.isNotEmpty)
                    Text('Причина: ${ev.reason}', softWrap: true),
                ],
              ),
            ),
            const SizedBox(height: 6),
          ],
        const SizedBox(height: 6),
        AfButton(
          key: const ValueKey('payment_handoff_open_debits_btn'),
          onPressed: () => onSelectTab(PaymentOrderDetailTab.debits),
          child: const Text('Сопоставленный дебет и остаток'),
        ),
      ],
    );
  }

  Widget _debitsTab(PaymentOrderHandoffController c, PaymentOrderDetail detail) {
    final b = detail.budgetBalances;
    final confirmedDebits = b?.matchedDebits ?? const <PaymentOrderMatchedDebit>[];
    return Column(
      key: const ValueKey('payment_handoff_debits_pane'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('Сопоставленный дебет и остаток', softWrap: true),
        Text(
          'Оплачено по Q: ${detail.effectivePaid.formatDisplay()}',
          key: const ValueKey('payment_handoff_paid_value'),
        ),
        Text(
          'Остаток по Q: ${detail.effectiveOpenAmount.formatDisplay()}',
          key: const ValueKey('payment_handoff_open_value'),
        ),
        if (b != null) ...[
          const SizedBox(height: 6),
          _budgetSummaryCard(b),
        ],
        const SizedBox(height: 8),
        if (confirmedDebits.isEmpty)
          const Text(
            'Подтверждённых дебетов нет: по принятому черновику оплачено по Q ноль.',
            key: ValueKey('payment_handoff_zero_debit_notice'),
            softWrap: true,
          )
        else
          for (final d in confirmedDebits) ...[
            AfCard(
              key: ValueKey('payment_handoff_debit_${d.statementRowId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('${d.amount.formatDisplay()} · Подтверждён (${d.status})', softWrap: true),
                  Text('Источник факта: ${d.statementRowId}', softWrap: true),
                ],
              ),
            ),
            const SizedBox(height: 6),
          ],
        if (unconfirmedDebits.isNotEmpty) ...[
          const SizedBox(height: 8),
          const Text('Неподтверждённые движения (не гасят остаток):', softWrap: true),
          for (final d in unconfirmedDebits) ...[
            AfCard(
              key: ValueKey('payment_handoff_unconfirmed_${d.statementRowId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('${d.amount.formatDisplay()} · Неподтверждённый статус (${d.status})', softWrap: true),
                  Text('Источник: ${d.statementRowId}', softWrap: true),
                ],
              ),
            ),
            const SizedBox(height: 6),
          ],
        ],
      ],
    );
  }
}
