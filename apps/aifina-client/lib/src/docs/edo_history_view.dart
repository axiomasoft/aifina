/// Thin Flutter view for «Электронные документы → Сопоставить» and
/// exchange history (B64a).
///
/// Built strictly with `package:aifina_ui/aifina_ui.dart` (0 Material/Cupertino,
/// 0 `double`/`num`, 0 business logic). State lives in [EdoHistoryController]
/// outside this widget tree so resize (`1366 <-> narrow`), panel close/reopen,
/// and route changes preserve `pendingDelivery`, `selectedEnvelopeId`, and focus return.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'edo_history_controller.dart';

class EdoHistoryView extends StatelessWidget {
  const EdoHistoryView({
    super.key,
    required this.controller,
    required this.isWide,
    required this.rowFocusNodes,
    required this.onReload,
    required this.onCheckConnection,
    required this.onSelectEnvelope,
    required this.onSelectTab,
    required this.onBackToList,
    required this.onOpenArtifact,
    required this.onCheckQueue,
    required this.onOpenCorrection,
    this.replyReasonController,
    this.onReplyReasonChanged,
    this.onSendReply,
  });

  final EdoHistoryController controller;
  final bool isWide;
  final Map<String, FocusNode> rowFocusNodes;
  final VoidCallback onReload;
  final VoidCallback onCheckConnection;
  final ValueChanged<String> onSelectEnvelope;
  final ValueChanged<EdoHistoryTab> onSelectTab;
  final VoidCallback onBackToList;
  final ValueChanged<EdoArtifactKind> onOpenArtifact;
  final VoidCallback onCheckQueue;
  final VoidCallback onOpenCorrection;
  final TextEditingController? replyReasonController;
  final ValueChanged<String>? onReplyReasonChanged;
  final VoidCallback? onSendReply;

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
          } else if (c.activeTab != EdoHistoryTab.titlesAndEvents) {
            onSelectTab(EdoHistoryTab.titlesAndEvents);
          }
        },
        const SingleActivator(LogicalKeyboardKey.arrowDown): () => _moveSelection(1),
        const SingleActivator(LogicalKeyboardKey.arrowUp): () => _moveSelection(-1),
      },
      child: Focus(
        debugLabel: 'edo_history_root',
        child: Column(
          key: const ValueKey('edo_history_root'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(c),
            if (!c.allowEdoSend) ...[
              const SizedBox(height: 8),
              const AfCard(
                key: ValueKey('edo_rollback_banner'),
                child: Text(
                  'Отправка ответов выключена (режим возврата). Проверка обмена по ящику остаётся доступной.',
                  softWrap: true,
                ),
              ),
            ],
            if (c.incompatibleReadOnly || c.compatibility.blocksWrite) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('edo_compat_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Режим только чтения (несовместимая версия клиента)', role: 'tax.urgent'),
                    Text(c.compatibilityPrompt ?? kIncompatibleClientVersionPrompt, softWrap: true),
                  ],
                ),
              ),
            ],
            if (c.status == EdoViewStatus.gatewayUnavailable) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('edo_gateway_unavailable_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Шлюз ЭДО недоступен', role: 'tax.urgent'),
                    const SizedBox(height: 4),
                    Text(
                      'Причина: ${c.gatewayReason.isNotEmpty ? c.gatewayReason : 'gateway_unavailable'} · '
                      'Последний обмен: ${c.lastExchangeAt.isNotEmpty ? c.lastExchangeAt : 'не выполнялся'}',
                      softWrap: true,
                    ),
                    const SizedBox(height: 6),
                    AfButton(
                      key: const ValueKey('edo_retry_connection_btn'),
                      onPressed: c.busy ? null : onCheckConnection,
                      child: const Text('Проверить подключение'),
                    ),
                  ],
                ),
              ),
            ],
            if (c.hasPendingQueueCheck) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('edo_pending_queue_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Ожидается проверка очереди', role: 'tax.urgent'),
                    Text(
                      'Ключ доставки: ${c.pendingDelivery!.deliveryKey} · '
                      'Версия: ${c.pendingDelivery!.lastConfirmedVersion}',
                      softWrap: true,
                    ),
                    const SizedBox(height: 6),
                    AfButton(
                      key: const ValueKey('edo_check_queue_btn'),
                      onPressed: c.busy ? null : onCheckQueue,
                      child: const Text('Проверить очередь'),
                    ),
                  ],
                ),
              ),
            ],
            if (c.errorMessage.isNotEmpty &&
                c.status != EdoViewStatus.gatewayUnavailable &&
                !c.hasPendingQueueCheck) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('edo_error_banner'),
                child: Text(c.errorMessage, softWrap: true),
              ),
            ],
            if (c.lastNotice.isNotEmpty) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('edo_notice_banner'),
                child: Text(c.lastNotice, softWrap: true),
              ),
            ],
            const SizedBox(height: 10),
            if (c.status == EdoViewStatus.forbidden)
              const AfCard(
                key: ValueKey('edo_forbidden_card'),
                child: Text('Детали обмена скрыты: полномочие отозвано.', softWrap: true),
              )
            else if (showSplit)
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SizedBox(width: 320, child: _listPane(c)),
                  const SizedBox(width: 12),
                  Expanded(child: _detailPane(c)),
                ],
              )
            else ...[
              if (showList) _listPane(c),
              if (showDetail) _detailPane(c),
            ],
          ],
        ),
      ),
    );
  }

  void _moveSelection(int delta) {
    final c = controller;
    if (c.envelopes.isEmpty) return;
    final idx = c.envelopes.indexWhere((e) => e.envelopeId == c.selectedEnvelopeId);
    final next = (idx < 0 ? 0 : idx + delta).clamp(0, c.envelopes.length - 1);
    final item = c.envelopes[next];
    onSelectEnvelope(item.envelopeId);
    rowFocusNodes[item.envelopeId]?.requestFocus();
  }

  Widget _header(EdoHistoryController c) {
    return AfCard(
      key: const ValueKey('edo_header_card'),
      child: Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          const Text('Электронные документы → Сопоставить', softWrap: true),
          if (c.lastExchangeAt.isNotEmpty) AfBadge('Синхр.: ${c.lastExchangeAt}'),
          AfButton(
            key: const ValueKey('edo_reload_btn'),
            onPressed: c.busy ? null : onReload,
            child: const Text('Обновить историю'),
          ),
          AfButton(
            key: const ValueKey('edo_check_connection_header_btn'),
            onPressed: c.busy ? null : onCheckConnection,
            child: const Text('Проверить подключение'),
          ),
        ],
      ),
    );
  }

  Widget _listPane(EdoHistoryController c) {
    return AfCard(
      key: const ValueKey('edo_list_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('Ящик ЭДО', softWrap: true),
          const SizedBox(height: 8),
          if (c.envelopes.isEmpty) ...[
            const Text('Ящик пуст.', key: ValueKey('edo_empty_mailbox'), softWrap: true),
            const SizedBox(height: 6),
            AfButton(
              key: const ValueKey('edo_empty_check_conn_btn'),
              onPressed: c.busy ? null : onCheckConnection,
              child: const Text('Проверить подключение'),
            ),
          ] else
            for (final env in c.envelopes)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: AfButton(
                  key: ValueKey('edo_env_row_${env.envelopeId}'),
                  focusNode: rowFocusNodes[env.envelopeId],
                  primary: env.envelopeId == c.selectedEnvelopeId,
                  onPressed: () => onSelectEnvelope(env.envelopeId),
                  child: Text(
                    '${env.documentDate} · ${env.recipient} · ${edoStateLabelRu(env.operatorState)}',
                    softWrap: true,
                  ),
                ),
              ),
        ],
      ),
    );
  }

  Widget _detailPane(EdoHistoryController c) {
    final env = c.selectedEnvelope;
    return AfCard(
      key: const ValueKey('edo_detail_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (!isWide) ...[
            AfButton(
              key: const ValueKey('edo_back_btn'),
              onPressed: onBackToList,
              child: const Text('Назад к списку'),
            ),
            const SizedBox(height: 8),
          ],
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('edo_tab_titles'),
                primary: c.activeTab == EdoHistoryTab.titlesAndEvents,
                onPressed: () => onSelectTab(EdoHistoryTab.titlesAndEvents),
                child: const Text('Титулы и события'),
              ),
              AfButton(
                key: const ValueKey('edo_tab_queue'),
                primary: c.activeTab == EdoHistoryTab.queueAndReceipts,
                onPressed: () => onSelectTab(EdoHistoryTab.queueAndReceipts),
                child: const Text('Очередь и квитанции'),
              ),
            ],
          ),
          const SizedBox(height: 10),
          if (env == null)
            const Text('Выберите документ, чтобы сверить титулы и историю доставки.', softWrap: true)
          else if (c.activeTab == EdoHistoryTab.titlesAndEvents)
            _titlesTab(c, env)
          else
            _queueTab(c, env),
        ],
      ),
    );
  }

  Widget _titlesTab(EdoHistoryController c, EdoExchangeEnvelope env) {
    return Column(
      key: const ValueKey('edo_titles_content'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AfBadge(
          edoStateLabelRu(env.operatorState),
          key: const ValueKey('edo_operator_state_badge'),
          role: env.isRejectedOrDiscrepant ? 'tax.urgent' : 'accounting.debit',
        ),
        const SizedBox(height: 6),
        Text('Документ: ${env.documentId} от ${env.documentDate}', softWrap: true),
        Text('Адресат: ${env.recipient} · Оператор: ${env.operatorCode}', softWrap: true),
        Text('Титул продавца: ${env.titleSeller}', softWrap: true),
        Text('Титул покупателя: ${env.titleBuyer}', softWrap: true),
        Text('Подтверждённых групп: ${env.confirmedGroupCount}', softWrap: true),
        if (env.rejectionReason.isNotEmpty)
          Text(
            'Причина отказа/расхождения: ${env.rejectionReason}',
            key: const ValueKey('edo_rejection_reason'),
            softWrap: true,
          ),
        const SizedBox(height: 8),
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('edo_open_scan_btn'),
              onPressed: () => onOpenArtifact(EdoArtifactKind.scan),
              child: const Text('Открыть скан'),
            ),
            AfButton(
              key: const ValueKey('edo_open_original_btn'),
              onPressed: () => onOpenArtifact(EdoArtifactKind.edoOriginal),
              child: const Text('Открыть оригинал ЭДО'),
            ),
            AfButton(
              key: const ValueKey('edo_open_printed_btn'),
              onPressed: () => onOpenArtifact(EdoArtifactKind.printedView),
              child: const Text('Открыть печатную форму'),
            ),
            if (env.isRejectedOrDiscrepant)
              AfButton(
                key: const ValueKey('edo_open_correction_btn'),
                primary: true,
                onPressed: onOpenCorrection,
                child: const Text('Перейти к исправлению'),
              ),
          ],
        ),
        if (env.events.isNotEmpty) ...[
          const SizedBox(height: 10),
          const Text('События:', softWrap: true),
          for (final ev in env.events)
            Text(
              '${ev.occurredAt} · ${ev.eventKind} · ${edoStateLabelRu(ev.state)} (${ev.eventId})',
              softWrap: true,
            ),
        ],
        if (c.allowEdoSend && !c.hasPendingQueueCheck && onSendReply != null) ...[
          const SizedBox(height: 12),
          AfCard(
            key: const ValueKey('edo_reply_panel'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text('Отправка ответа (отдельная команда)', softWrap: true),
                if (replyReasonController != null) ...[
                  const SizedBox(height: 6),
                  AfTextField(
                    key: const ValueKey('edo_reply_reason_field'),
                    controller: replyReasonController,
                    enabled: !c.busy,
                    label: 'Комментарий / причина к ответу',
                    onChanged: onReplyReasonChanged,
                  ),
                ],
                const SizedBox(height: 8),
                AfButton(
                  key: const ValueKey('edo_send_reply_btn'),
                  primary: true,
                  onPressed: c.busy ? null : onSendReply,
                  child: const Text('Отправить ответ'),
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }

  Widget _queueTab(EdoHistoryController c, EdoExchangeEnvelope env) {
    return Column(
      key: const ValueKey('edo_queue_content'),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (env.receiptChain.isNotEmpty)
          Text('Цепочка квитанций: ${env.receiptChain.join(' → ')}', softWrap: true),
        const SizedBox(height: 6),
        if (c.deliveries.isEmpty)
          const Text('Заданий очереди нет.', softWrap: true)
        else
          for (final d in c.deliveries)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: AfCard(
                key: ValueKey('edo_delivery_row_${d.deliveryKey}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('${d.deliveryKey} · ${edoStateLabelRu(d.operatorState)}', softWrap: true),
                    Text('Эффектов: ${d.effects} · В очереди: ${d.queued ? 'да' : 'нет'}', softWrap: true),
                    if (d.reason.isNotEmpty) Text('Причина: ${d.reason}', softWrap: true),
                  ],
                ),
              ),
            ),
      ],
    );
  }
}
