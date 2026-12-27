/// Thin Flutter view for treasury payment request approval, limit check,
/// escalation handling, replacement comparison, and recovery (B48a).
///
/// Built strictly with `aifina_ui` primitives (zero Material/Cupertino, zero business logic,
/// zero `double`/`num` for money). State lives in [PaymentApprovalController] outside this
/// widget so resize, collapse, and narrow-screen back navigation preserve drafts and keys.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'af_payment_approval_sections.dart';
import 'payment_approval_controller.dart';

const double _kWideApprovalBreakpointPx = 1366;

class AfPaymentApprovalPanel extends StatefulWidget {
  const AfPaymentApprovalPanel({
    super.key,
    required this.controller,
    required this.onRefresh,
    required this.onApprove,
    required this.onReject,
    required this.onReReview,
    required this.onSubmitReplacement,
    required this.onRecoverByKey,
    this.onBackToCalendar,
    this.keyPrefix = 'pay_approval',
  });

  final PaymentApprovalController controller;
  final VoidCallback onRefresh;
  final VoidCallback onApprove;
  final VoidCallback onReject;
  final VoidCallback onReReview;
  final VoidCallback onSubmitReplacement;
  final VoidCallback onRecoverByKey;
  final VoidCallback? onBackToCalendar;
  final String keyPrefix;

  @override
  State<AfPaymentApprovalPanel> createState() => _AfPaymentApprovalPanelState();
}

class _AfPaymentApprovalPanelState extends State<AfPaymentApprovalPanel> {
  late final TextEditingController _rejectReasonCtrl;
  late final TextEditingController _replaceAmountCtrl;
  late final TextEditingController _replacePayeeIdCtrl;
  late final TextEditingController _replaceAccountCtrl;
  late final TextEditingController _replaceReasonCtrl;
  final Map<String, FocusNode> _rowFocusNodes = <String, FocusNode>{};

  FocusNode _rowFocus(String requestId) =>
      _rowFocusNodes.putIfAbsent(requestId, () => FocusNode(debugLabel: 'pay_row_$requestId'));

  @override
  void initState() {
    super.initState();
    final c = widget.controller;
    _rejectReasonCtrl = TextEditingController(text: c.draftRejectionReason);
    _replaceAmountCtrl = TextEditingController(text: c.draftReplacementAmountMinor);
    _replacePayeeIdCtrl = TextEditingController(text: c.draftReplacementPayeeId);
    _replaceAccountCtrl = TextEditingController(text: c.draftReplacementPayeeAccount);
    _replaceReasonCtrl = TextEditingController(text: c.draftReplacementReason);
  }

  @override
  void didUpdateWidget(covariant AfPaymentApprovalPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    _syncControllers();
  }

  void _syncControllers() {
    final c = widget.controller;
    _syncCtrl(_rejectReasonCtrl, c.draftRejectionReason);
    _syncCtrl(_replaceAmountCtrl, c.draftReplacementAmountMinor);
    _syncCtrl(_replacePayeeIdCtrl, c.draftReplacementPayeeId);
    _syncCtrl(_replaceAccountCtrl, c.draftReplacementPayeeAccount);
    _syncCtrl(_replaceReasonCtrl, c.draftReplacementReason);
  }

  void _syncCtrl(TextEditingController ctrl, String target) {
    if (ctrl.text != target) {
      ctrl.value = TextEditingValue(
        text: target,
        selection: TextSelection.collapsed(offset: target.length),
      );
    }
  }

  @override
  void dispose() {
    _rejectReasonCtrl.dispose();
    _replaceAmountCtrl.dispose();
    _replacePayeeIdCtrl.dispose();
    _replaceAccountCtrl.dispose();
    _replaceReasonCtrl.dispose();
    for (final node in _rowFocusNodes.values) {
      node.dispose();
    }
    _rowFocusNodes.clear();
    super.dispose();
  }

  bool _isTextInputFocused() {
    final ctx = FocusManager.instance.primaryFocus?.context;
    if (ctx == null) return false;
    if (ctx.widget is EditableText) return true;
    return ctx.findAncestorWidgetOfExactType<EditableText>() != null;
  }

  void _moveSelection(int delta) {
    if (_isTextInputFocused()) return;
    final list = widget.controller.requests;
    if (list.isEmpty) return;
    final idx = list.indexWhere((r) => r.requestId == widget.controller.selectedRequestId);
    final nextIdx = idx < 0 ? 0 : (idx + delta).clamp(0, list.length - 1);
    final target = list[nextIdx].requestId;
    widget.controller.selectRequest(target, openDetail: false);
    _rowFocus(target).requestFocus();
  }

  void _restoreRowFocus() {
    final id = widget.controller.returnFocusRequestId;
    if (id.isEmpty) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _rowFocus(id).requestFocus();
    });
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.controller;
    final p = widget.keyPrefix;
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        _syncControllers();
        return LayoutBuilder(
          builder: (context, constraints) {
            final isWide = constraints.maxWidth >= _kWideApprovalBreakpointPx;
            return Shortcuts(
              shortcuts: const <ShortcutActivator, Intent>{
                SingleActivator(LogicalKeyboardKey.arrowDown): _NextRowIntent(),
                SingleActivator(LogicalKeyboardKey.arrowUp): _PrevRowIntent(),
                SingleActivator(LogicalKeyboardKey.escape): _BackIntent(),
              },
              child: Actions(
                actions: <Type, Action<Intent>>{
                  _NextRowIntent: CallbackAction<_NextRowIntent>(
                    onInvoke: (_) {
                      _moveSelection(1);
                      return null;
                    },
                  ),
                  _PrevRowIntent: CallbackAction<_PrevRowIntent>(
                    onInvoke: (_) {
                      _moveSelection(-1);
                      return null;
                    },
                  ),
                  _BackIntent: CallbackAction<_BackIntent>(
                    onInvoke: (_) {
                      if (_isTextInputFocused()) return null;
                      if (c.stage == ApprovalPanelStage.replacementCompare) {
                        c.backToDetail();
                      } else if (c.stage != ApprovalPanelStage.queue) {
                        c.backToQueue();
                        _restoreRowFocus();
                      }
                      return null;
                    },
                  ),
                },
                child: AfCard(
                  key: ValueKey('${p}_panel'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 10,
                    children: [
                      _buildHeader(c, p, isWide),
                      buildApprovalStatusBanners(c, p, onRecoverByKey: widget.onRecoverByKey),
                      if (c.protectedViewLocked)
                        buildApprovalLockedCard(c, p, onRecoverByKey: widget.onRecoverByKey)
                      else if (isWide)
                        _buildWideBody(c, p)
                      else
                        _buildNarrowBody(c, p),
                    ],
                  ),
                ),
              ),
            );
          },
        );
      },
    );
  }

  Widget _buildHeader(PaymentApprovalController c, String p, bool isWide) => Wrap(
    spacing: 8,
    runSpacing: 6,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      const Text(
        'Казначейство → Разобрать день → Заявка → Согласования → Проверить лимит',
        softWrap: true,
      ),
      Text(
        'Права: p${c.policyEpoch} · Лимит: v${c.activeBudgetRevisionNo} · Роль: ${c.role}',
        key: ValueKey('${p}_meta'),
        softWrap: true,
      ),
      if (widget.onBackToCalendar != null)
        AfButton(
          key: ValueKey('${p}_back_calendar'),
          onPressed: widget.onBackToCalendar,
          child: const Text('К календарю'),
        ),
      AfButton(
        key: ValueKey('${p}_refresh'),
        busy: c.busy,
        onPressed: c.busy ? null : widget.onRefresh,
        child: const Text('Обновить'),
      ),
      AfFilterChip(
        key: ValueKey('${p}_tab_queue'),
        label: Text('Очередь (${c.requests.length})'),
        selected: c.stage == ApprovalPanelStage.queue || c.stage == ApprovalPanelStage.detail,
        onSelected: (_) => c.backToQueue(),
      ),
      AfFilterChip(
        key: ValueKey('${p}_tab_history'),
        label: Text('История (${c.history.length})'),
        selected: c.stage == ApprovalPanelStage.history,
        onSelected: (_) => c.openHistory(),
      ),
      if (isWide && c.selectedRequest != null)
        AfFilterChip(
          key: ValueKey('${p}_tab_replace'),
          label: const Text('Сравнение замены'),
          selected: c.stage == ApprovalPanelStage.replacementCompare,
          onSelected: (_) => c.openReplacementCompare(),
        ),
    ],
  );

  Widget _buildWideBody(PaymentApprovalController c, String p) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 12,
    children: [
      Expanded(
        flex: 2,
        child: c.stage == ApprovalPanelStage.history || c.requests.isEmpty
            ? buildApprovalHistoryList(c, p)
            : _buildQueueList(c, p),
      ),
      Expanded(
        flex: 3,
        child: c.stage == ApprovalPanelStage.replacementCompare
            ? _replaceCompare(c, p)
            : c.selectedRequest != null
                ? _buildDetail(c, p, c.selectedRequest!, showBackButton: false)
                : buildApprovalHistoryList(c, p),
      ),
    ],
  );

  Widget _buildNarrowBody(PaymentApprovalController c, String p) => switch (c.stage) {
    ApprovalPanelStage.queue =>
      c.requests.isEmpty ? buildApprovalHistoryList(c, p) : _buildQueueList(c, p),
    ApprovalPanelStage.detail => c.selectedRequest != null
        ? _buildDetail(c, p, c.selectedRequest!, showBackButton: true)
        : buildApprovalHistoryList(c, p),
    ApprovalPanelStage.replacementCompare => _replaceCompare(c, p),
    ApprovalPanelStage.history => buildApprovalHistoryList(c, p),
  };

  Widget _replaceCompare(PaymentApprovalController c, String p) => buildApprovalReplacementCompare(
    c,
    p,
    showBackButton: true,
    amountCtrl: _replaceAmountCtrl,
    payeeIdCtrl: _replacePayeeIdCtrl,
    accountCtrl: _replaceAccountCtrl,
    reasonCtrl: _replaceReasonCtrl,
    onSubmitReplacement: widget.onSubmitReplacement,
  );

  Widget _buildQueueList(PaymentApprovalController c, String p) => AfCard(
    key: ValueKey('${p}_queue_list'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('Заявки на проверку лимита', softWrap: true),
        for (final req in c.requests)
          AfButton(
            key: ValueKey('${p}_row_${req.requestId}'),
            focusNode: _rowFocus(req.requestId),
            selected: req.requestId == c.selectedRequestId,
            onPressed: () => c.selectRequest(req.requestId),
            child: AfListTile(
              title: Text('${req.requestId} · ${req.payeeName}', softWrap: true),
              subtitle: Text(
                '${req.amount.formatDisplay()} · ${req.state.disposition.label} · ${req.policy.wire}',
                softWrap: true,
              ),
              trailing: Text('v${req.budgetRevisionNo}', softWrap: true),
            ),
          ),
      ],
    ),
  );

  Widget _buildDetail(
    PaymentApprovalController c,
    String p,
    PaymentRequestItemDto req, {
    required bool showBackButton,
  }) => AfCard(
    key: ValueKey('${p}_detail'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (showBackButton)
          AfButton(
            key: ValueKey('${p}_back_to_row'),
            onPressed: () {
              c.backToQueue();
              _restoreRowFocus();
            },
            child: const Text('Назад к заявке'),
          ),
        Text('${req.requestId} · ${req.state.disposition.label}', softWrap: true),
        Text('Статус: ${req.state.label}', softWrap: true),
        Text('Получатель: ${req.payeeName} (${req.payeeId})', softWrap: true),
        Text(
          'Счёт: ${req.maskedAccount} · Проверка BEC: ${req.payeeVerified ? "подтверждена" : "не подтверждена"}',
          softWrap: true,
        ),
        Text('Политика: ${req.policy.label}', softWrap: true),
        Text(
          'Версия лимита: v${req.budgetRevisionNo} (активна v${c.activeBudgetRevisionNo}) · Версия заявки: v${req.requestRevisionNo}',
          softWrap: true,
        ),
        Text('Лимит: ${req.limitAmount.formatDisplay()}', softWrap: true),
        Text('Резерв до решения: ${req.reservedBefore.formatDisplay()}', softWrap: true),
        Text('Доступно до решения: ${req.availableBefore.formatDisplay()}', softWrap: true),
        Text('Сумма заявки: ${req.amount.formatDisplay()}', softWrap: true),
        Text('Превышение: ${req.overrunAmount.formatDisplay()}', softWrap: true),
        Text('Последствия: ${req.consequencesSummary}', softWrap: true),
        Text('Поручение: ${req.orderState} · Оплата/списание: ${req.paymentState}', softWrap: true),
        if (req.holdReason.isNotEmpty) Text('Причина удержания: ${req.holdReason}', softWrap: true),
        if (req.rejectionReason.isNotEmpty)
          Text('Причина отказа: ${req.rejectionReason}', softWrap: true),
        if (req.nextApproverRole.isNotEmpty ||
            req.approverContact.isNotEmpty ||
            c.approverContact.isNotEmpty)
          Text(
            'Следующий сотрудник: ${req.nextApproverRole.isEmpty ? "cfo" : req.nextApproverRole} · контакт: ${req.approverContact.isNotEmpty ? req.approverContact : c.approverContact}',
            softWrap: true,
          ),
        if (req.lastAttemptKey.isNotEmpty || req.lastConfirmedVersion.isNotEmpty)
          Text(
            'Ключ попытки: ${req.lastAttemptKey.isEmpty ? c.activeAttemptKey : req.lastAttemptKey} · Последняя подтверждённая версия: ${req.lastConfirmedVersion.isEmpty ? c.lastConfirmedVersion : req.lastConfirmedVersion}',
            softWrap: true,
          ),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (c.allowConfirm)
              AfButton(
                key: ValueKey('${p}_approve_btn'),
                primary: true,
                disabled: c.busy || c.pendingUnknownOutcome || req.hasCurrencyMismatch,
                reason: c.pendingUnknownOutcome
                    ? 'Сначала сверьте прошлый ключ'
                    : req.hasCurrencyMismatch
                        ? 'Несовпадение валют'
                        : null,
                onPressed: (c.busy || c.pendingUnknownOutcome || req.hasCurrencyMismatch)
                    ? null
                    : widget.onApprove,
                child: const Text('Одобрить'),
              )
            else
              Text(
                'Подтверждение скрыто (откат). История и контакт согласующего доступны.',
                key: ValueKey('${p}_confirm_hidden_notice'),
                softWrap: true,
              ),
            if (c.allowConfirm && c.activeBudgetRevisionNo > req.budgetRevisionNo)
              AfButton(
                key: ValueKey('${p}_rereview_btn'),
                disabled: c.busy || c.pendingUnknownOutcome,
                onPressed: (c.busy || c.pendingUnknownOutcome) ? null : widget.onReReview,
                child: Text('Повторно проверить на v${c.activeBudgetRevisionNo}'),
              ),
            AfButton(
              key: ValueKey('${p}_open_replace_btn'),
              onPressed: () => c.openReplacementCompare(),
              child: const Text('Открыть замену'),
            ),
          ],
        ),
        AfTextField(
          key: ValueKey('${p}_reject_reason_input'),
          label: 'Причина отказа',
          controller: _rejectReasonCtrl,
          onChanged: c.updateDraftRejectionReason,
        ),
        AfButton(
          key: ValueKey('${p}_reject_btn'),
          disabled: c.busy || c.pendingUnknownOutcome,
          onPressed: (c.busy || c.pendingUnknownOutcome) ? null : widget.onReject,
          child: const Text('Отклонить с причиной'),
        ),
      ],
    ),
  );
}

class _NextRowIntent extends Intent {
  const _NextRowIntent();
}

class _PrevRowIntent extends Intent {
  const _PrevRowIntent();
}

class _BackIntent extends Intent {
  const _BackIntent();
}
