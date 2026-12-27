/// Thin Flutter view for `bank_treasury_operator` payment requests (`L45a` / `Z211`).
///
/// Covers `aifina.bank_treasury_operator.requests` + `new_request` («Создать заявку»).
/// Built strictly with `package:aifina_ui/aifina_ui.dart` (0 Material/Cupertino,
/// 0 `double`/`num` for money, 0 business logic). Reads existing approval queue
/// projection (`GET /api/v1/treasury/approval-queue`) and holds draft inputs outside
/// this widget so resize, collapse, and narrow back navigation preserve state.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../treasury/payment_approval_controller.dart';

const String kBankRequestsScreenId = 'aifina.bank_treasury_operator.requests';
const String kBankRequestsActionId = 'new_request';
const String kBankRequestsEmptyStep = 'Указать статью и сумму';
const double _kWideRequestsBreakpointPx = 1366;

final class BankPaymentRequestsView extends StatelessWidget {
  const BankPaymentRequestsView({
    super.key,
    required this.controller,
    required this.articleController,
    required this.amountController,
    required this.rowFocusNodes,
    required this.showCreateDraft,
    required this.onReload,
    required this.onToggleCreateDraft,
    required this.onSelectRequest,
    required this.onBackToList,
    required this.onArticleChanged,
    required this.onAmountChanged,
    this.isWideOverride,
  });

  final PaymentApprovalController controller;
  final TextEditingController articleController;
  final TextEditingController amountController;
  final Map<String, FocusNode> rowFocusNodes;
  final bool showCreateDraft;
  final VoidCallback onReload;
  final VoidCallback onToggleCreateDraft;
  final ValueChanged<String> onSelectRequest;
  final VoidCallback onBackToList;
  final ValueChanged<String> onArticleChanged;
  final ValueChanged<String> onAmountChanged;
  final bool? isWideOverride;

  FocusNode? _focusFor(String id) => rowFocusNodes[id];

  @override
  Widget build(BuildContext context) {
    final c = controller;
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) => LayoutBuilder(
        builder: (context, constraints) {
          final isWide = isWideOverride ?? (constraints.maxWidth >= _kWideRequestsBreakpointPx);
          final showDetail = c.stage == ApprovalPanelStage.detail && c.selectedRequest != null;
          return AfCard(
            key: const ValueKey('bank_requests_view'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 8,
              children: [
                _header(c),
                const Text(
                  'Экран: $kBankRequestsScreenId · действие: $kBankRequestsActionId · '
                  'допуск: treasury.payment_request.create (решение принимает другой сотрудник)',
                  key: ValueKey('bank_requests_meta'),
                  softWrap: true,
                ),
                if (c.errorMessage.isNotEmpty)
                  AfCard(
                    key: const ValueKey('bank_requests_error'),
                    child: Text(c.errorMessage, softWrap: true),
                  ),
                if (showCreateDraft) _draftCard(),
                if (c.protectedViewLocked)
                  AfCard(
                    key: const ValueKey('bank_requests_locked'),
                    child: Text(
                      c.approverContact.isNotEmpty
                          ? 'Доступ к заявкам закрыт. Контакт согласующего: ${c.approverContact}'
                          : 'Доступ к заявкам закрыт для текущей роли.',
                      softWrap: true,
                    ),
                  )
                else if (c.requests.isEmpty)
                  AfCard(
                    key: const ValueKey('bank_requests_empty'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 6,
                      children: [
                        const Text('Мои заявки: список пуст.', softWrap: true),
                        AfButton(
                          key: const ValueKey('bank_requests_empty_step_btn'),
                          primary: true,
                          onPressed: onToggleCreateDraft,
                          child: const Text(kBankRequestsEmptyStep),
                        ),
                      ],
                    ),
                  )
                else if (isWide)
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 12,
                    children: [
                      Expanded(flex: 2, child: _list(c)),
                      Expanded(
                        flex: 3,
                        child: c.selectedRequest != null
                            ? _detail(c, c.selectedRequest!, showBack: false)
                            : const Text('Выберите заявку из списка «Мои заявки».', softWrap: true),
                      ),
                    ],
                  )
                else if (showDetail)
                  _detail(c, c.selectedRequest!, showBack: true)
                else
                  _list(c),
              ],
            ),
          );
        },
      ),
    );
  }

  Widget _header(PaymentApprovalController c) => Wrap(
    spacing: 8,
    runSpacing: 6,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      const AfHeading('Мои заявки'),
      AfButton(
        key: const ValueKey('bank_requests_new_btn'),
        primary: true,
        onPressed: onToggleCreateDraft,
        child: const Text('Создать заявку'),
      ),
      AfButton(
        key: const ValueKey('bank_requests_reload_btn'),
        busy: c.busy,
        onPressed: c.busy ? null : onReload,
        child: const Text('Обновить'),
      ),
    ],
  );

  Widget _draftCard() => AfCard(
    key: const ValueKey('bank_requests_draft_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const AfBadge('Статус: черновик (отправка на сервер не выполняется)'),
        const Text(
          'Следующий согласующий: cfo (самоодобрение запрещено даже под второй ролью).',
          key: ValueKey('bank_requests_draft_next_approver'),
          softWrap: true,
        ),
        AfTextField(
          key: const ValueKey('bank_requests_article_input'),
          label: 'Статья бюджета',
          controller: articleController,
          onChanged: onArticleChanged,
        ),
        AfTextField(
          key: const ValueKey('bank_requests_amount_input'),
          label: 'Сумма (младшие единицы)',
          controller: amountController,
          onChanged: onAmountChanged,
        ),
        const Text(
          'Создание новой записи требует отдельной подтверждённой команды ядра.',
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _list(PaymentApprovalController c) => AfCard(
    key: const ValueKey('bank_requests_list'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        const Text('Мои заявки и маршрут согласования', softWrap: true),
        for (final req in c.requests)
          AfButton(
            key: ValueKey('bank_requests_row_${req.requestId}'),
            focusNode: _focusFor(req.requestId),
            selected: req.requestId == c.selectedRequestId,
            onPressed: () => onSelectRequest(req.requestId),
            child: AfListTile(
              title: Text('${req.requestId} · ${req.payeeName}', softWrap: true),
              subtitle: Text(
                '${req.amount.formatDisplay()} · ${req.state.label} · '
                'далее: ${req.nextApproverRole.isEmpty ? 'cfo' : req.nextApproverRole}',
                softWrap: true,
              ),
              trailing: Text('v${req.requestRevisionNo}', softWrap: true),
            ),
          ),
      ],
    ),
  );

  Widget _detail(
    PaymentApprovalController c,
    PaymentRequestItemDto req, {
    required bool showBack,
  }) => AfCard(
    key: const ValueKey('bank_requests_detail'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        if (showBack)
          AfButton(
            key: const ValueKey('bank_requests_back_btn'),
            onPressed: onBackToList,
            child: const Text('Назад к заявкам'),
          ),
        Text('${req.requestId} · ${req.state.label}', softWrap: true),
        Text('Политика: ${req.policy.label}', softWrap: true),
        Text(
          'Следующий исполнитель: ${req.nextApproverRole.isEmpty ? 'cfo' : req.nextApproverRole}',
          softWrap: true,
        ),
        Text(
          'Версия заявки: v${req.requestRevisionNo} · Версия лимита: v${req.budgetRevisionNo}',
          softWrap: true,
        ),
        Text('Сумма: ${req.amount.formatDisplay()}', softWrap: true),
        Text('Резерв до решения: ${req.reservedBefore.formatDisplay()}', softWrap: true),
        Text('Превышение: ${req.overrunAmount.formatDisplay()}', softWrap: true),
        Text('Поручение: ${req.orderState} · Оплата: ${req.paymentState}', softWrap: true),
        if (req.holdReason.isNotEmpty) Text('Причина удержания: ${req.holdReason}', softWrap: true),
        if (req.rejectionReason.isNotEmpty)
          Text('Причина отказа: ${req.rejectionReason}', softWrap: true),
        if (c.missingSelectedRequest)
          Text(
            'Заявка ${c.missingRequestId} больше недоступна. Автоподмена отключена.',
            key: const ValueKey('bank_requests_missing_banner'),
            softWrap: true,
          ),
        const Text(
          'Самоодобрение запрещено. Любое изменение суммы или получателя требует нового рассмотрения.',
          softWrap: true,
        ),
      ],
    ),
  );
}
