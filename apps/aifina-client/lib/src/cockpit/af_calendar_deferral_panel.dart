/// Thin Flutter view for calendar payment deferral requests & treasurer decisions (B50a).
///
/// Built strictly with `aifina_ui` primitives (zero Material/Cupertino, zero business logic,
/// zero `double`/`num` for money). State lives in [CalendarDeferralController] outside this
/// widget so resize, collapse, and narrow-screen back navigation preserve drafts and attempt keys.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'af_owner_cockpit_view.dart';
import 'calendar_deferral_controller.dart';

class AfCalendarDeferralPanel extends StatefulWidget {
  const AfCalendarDeferralPanel({
    super.key,
    required this.controller,
    required this.onSubmitRequest,
    required this.onRecoverByKey,
    this.onRequestAccess,
    this.onRefreshSeries,
    this.onTreasurerApprove,
    this.onTreasurerReject,
    this.onBackToRow,
    this.canActAsTreasurer = false,
    this.keyPrefix = 'deferral',
  });

  final CalendarDeferralController controller;
  final VoidCallback onSubmitRequest;
  final VoidCallback onRecoverByKey;
  final VoidCallback? onRequestAccess;
  final VoidCallback? onRefreshSeries;
  final VoidCallback? onTreasurerApprove;
  final VoidCallback? onTreasurerReject;
  final VoidCallback? onBackToRow;
  final bool canActAsTreasurer;
  final String keyPrefix;

  @override
  State<AfCalendarDeferralPanel> createState() => _AfCalendarDeferralPanelState();
}

class _AfCalendarDeferralPanelState extends State<AfCalendarDeferralPanel> {
  late final TextEditingController _targetDayCtrl;
  late final TextEditingController _reasonCtrl;
  late final TextEditingController _decisionReasonCtrl;

  @override
  void initState() {
    super.initState();
    _targetDayCtrl = TextEditingController(text: widget.controller.draftRequestedDay);
    _reasonCtrl = TextEditingController(text: widget.controller.draftReason);
    _decisionReasonCtrl = TextEditingController(text: widget.controller.draftDecisionReason);
  }

  @override
  void didUpdateWidget(covariant AfCalendarDeferralPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_targetDayCtrl.text != widget.controller.draftRequestedDay) {
      _targetDayCtrl.text = widget.controller.draftRequestedDay;
    }
    if (_reasonCtrl.text != widget.controller.draftReason) {
      _reasonCtrl.text = widget.controller.draftReason;
    }
    if (_decisionReasonCtrl.text != widget.controller.draftDecisionReason) {
      _decisionReasonCtrl.text = widget.controller.draftDecisionReason;
    }
  }

  @override
  void dispose() {
    _targetDayCtrl.dispose();
    _reasonCtrl.dispose();
    _decisionReasonCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.controller;
    final p = widget.keyPrefix;
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        if (!c.panelOpen && c.history.isEmpty && !c.hasPendingOutcome) {
          return const SizedBox.shrink();
        }
        return AfCard(
          key: ValueKey('${p}_panel'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 8,
            children: [
              if (c.incompatibleReadOnly || c.compatibility.blocksWrite)
                AfCard(
                  key: ValueKey('${p}_compat_banner'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const AfBadge('Режим только чтения (несовместимая версия клиента)', role: 'tax.urgent'),
                      Text(c.compatibilityPrompt ?? kIncompatibleClientVersionPrompt, softWrap: true),
                    ],
                  ),
                ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  const Text('Перенос срока платежа', softWrap: true),
                  if (c.role.isNotEmpty)
                    AfBadge('Роль: ${c.role}', key: ValueKey('${p}_role_badge')),
                  if (c.lastConfirmedVersion.isNotEmpty)
                    Text(
                      'Последняя подтверждённая версия: ${c.lastConfirmedVersion}',
                      key: ValueKey('${p}_last_confirmed_version'),
                      softWrap: true,
                    ),
                ],
              ),
              if (!c.basisLinkConfirmed && !c.isForbidden)
                Text(
                  'Датированный расчёт без обещания: связь с основанием не подтверждена.',
                  key: ValueKey('${p}_unconfirmed_basis_note'),
                  softWrap: true,
                ),
              if (!c.allowNewRequest)
                Text(
                  'Режим возврата: новый запрос переноса скрыт. История решений и датированный ряд сохранены.',
                  key: ValueKey('${p}_rollback_banner'),
                  softWrap: true,
                ),
              if (c.attemptKey.isNotEmpty)
                Text(
                  'Ключ попытки: ${c.attemptKey}',
                  key: ValueKey('${p}_attempt_key'),
                  softWrap: true,
                ),
              if (c.stage == DeferralPanelStage.loading)
                Text('Обработка запроса…', key: ValueKey('${p}_loading'), softWrap: true),
              if (c.stage == DeferralPanelStage.forbidden) _buildForbidden(c, p),
              if (c.stage == DeferralPanelStage.conflict) _buildConflict(c, p),
              if (c.stage == DeferralPanelStage.pendingUnknown) _buildPendingUnknown(c, p),
              if (c.stage == DeferralPanelStage.error) _buildError(c, p),
              if (c.stage == DeferralPanelStage.drafting && c.allowNewRequest) _buildDraft(c, p),
              if (c.activeRequest != null && !c.isForbidden) _buildActiveRecord(c, p),
              if (c.updatedSeries != null && !c.isForbidden) _buildSeriesComparison(c, p),
              if (c.history.isNotEmpty && !c.isForbidden) _buildHistory(c, p),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (widget.onBackToRow != null)
                    AfButton(
                      key: ValueKey('${p}_back_btn'),
                      onPressed: () {
                        c.closePanel();
                        widget.onBackToRow!();
                      },
                      child: const Text('Назад', softWrap: true),
                    ),
                ],
              ),
            ],
          ),
        );
      },
    );
  }

  Widget _buildForbidden(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_forbidden_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.errorCode.isNotEmpty)
        Text('Код отказа: ${c.errorCode}', key: ValueKey('${p}_error_code'), softWrap: true),
      if (c.supportRef.isNotEmpty)
        Text('Код обращения: ${c.supportRef}', key: ValueKey('${p}_support_ref'), softWrap: true),
      if (c.accessRequestSubmitted)
        Text(
          'Обращение к казначею отправлено.',
          key: ValueKey('${p}_access_requested_notice'),
          softWrap: true,
        )
      else if (widget.onRequestAccess != null)
        AfButton(
          key: ValueKey('${p}_request_access_btn'),
          primary: true,
          onPressed: () {
            c.markAccessRequested();
            widget.onRequestAccess!();
          },
          child: const Text('Обратиться к казначею', softWrap: true),
        ),
    ],
  );

  Widget _buildConflict(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_conflict_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.errorCode.isNotEmpty)
        Text('Код конфликта: ${c.errorCode}', key: ValueKey('${p}_error_code'), softWrap: true),
      const Text('Сумма и срок не перезаписаны.', softWrap: true),
      if (widget.onRefreshSeries != null)
        AfButton(
          key: ValueKey('${p}_refresh_series_btn'),
          primary: true,
          onPressed: widget.onRefreshSeries,
          child: const Text('Обновить весь ряд', softWrap: true),
        ),
    ],
  );

  Widget _buildPendingUnknown(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_pending_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.draftRequestedDay.isNotEmpty)
        Text(
          'Сохранённый черновик даты: ${c.draftRequestedDay}',
          key: ValueKey('${p}_preserved_draft_day'),
          softWrap: true,
        ),
      AfButton(
        key: ValueKey('${p}_recover_btn'),
        primary: true,
        onPressed: c.busy ? null : widget.onRecoverByKey,
        child: const Text('Проверить результат', softWrap: true),
      ),
    ],
  );

  Widget _buildError(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_error_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.errorCode.isNotEmpty)
        Text('Код: ${c.errorCode}', key: ValueKey('${p}_error_code'), softWrap: true),
      if (!c.missingObligationBlocked && c.attemptKey.isNotEmpty)
        AfButton(
          key: ValueKey('${p}_retry_lookup_btn'),
          onPressed: c.busy ? null : widget.onRecoverByKey,
          child: const Text('Проверить историю', softWrap: true),
        ),
    ],
  );

  Widget _buildDraft(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_draft_form'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text('Обязательство: ${c.activeObligationId}', softWrap: true),
      Text('Текущая дата: ${formatDayShortRu(c.sourceDay)} (${c.sourceDay})', softWrap: true),
      if (c.requestedRemainder != null)
        Text(
          'Актуальный остаток: ${c.requestedRemainder!.formatDisplay()}',
          key: ValueKey('${p}_draft_remainder'),
          softWrap: true,
        ),
      AfTextField(
        key: ValueKey('${p}_target_day_input'),
        label: 'Желаемая дата (YYYY-MM-DD)',
        controller: _targetDayCtrl,
        onChanged: c.setDraftRequestedDay,
      ),
      AfTextField(
        key: ValueKey('${p}_reason_input'),
        label: 'Причина переноса',
        controller: _reasonCtrl,
        onChanged: c.setDraftReason,
      ),
      const Text(
        'Запрос не сдвигает срок до решения казначея.',
        softWrap: true,
      ),
      AfButton(
        key: ValueKey('${p}_submit_btn'),
        primary: true,
        onPressed: c.busy || c.hasPendingOutcome ? null : widget.onSubmitRequest,
        child: const Text('Отправить запрос переноса', softWrap: true),
      ),
    ],
  );

  Widget _buildActiveRecord(CalendarDeferralController c, String p) {
    final rec = c.activeRequest!;
    return AfCard(
      key: ValueKey('${p}_record_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text(
            'Статус: ${rec.status.label}',
            key: ValueKey('${p}_status'),
            softWrap: true,
          ),
          Text('ID запроса: ${rec.deferralId}', key: ValueKey('${p}_id'), softWrap: true),
          Text(
            'Исходная дата: ${rec.originalDay} · Запрошено: ${rec.requestedDay} · Действует: ${rec.effectiveDay}',
            key: ValueKey('${p}_dates'),
            softWrap: true,
          ),
          Text(
            'Остаток: ${rec.requestedRemainder.formatDisplay()}',
            key: ValueKey('${p}_record_remainder'),
            softWrap: true,
          ),
          Text('Причина запроса: ${rec.reason}', softWrap: true),
          if (rec.decisionReason.isNotEmpty)
            Text(
              'Причина решения: ${rec.decisionReason}',
              key: ValueKey('${p}_decision_reason'),
              softWrap: true,
            ),
          if (c.recoveryElapsedMs != null)
            Text(
              'Восстановление: ${(c.recoveryElapsedMs! / 1000).toStringAsFixed(3)} с',
              key: ValueKey('${p}_recovery_time'),
              softWrap: true,
            ),
          if (widget.canActAsTreasurer && rec.status == DeferralStatus.pendingTreasurer) ...[
            AfTextField(
              key: ValueKey('${p}_decision_reason_input'),
              label: 'Причина решения казначея',
              controller: _decisionReasonCtrl,
              onChanged: c.setDraftDecisionReason,
            ),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                if (widget.onTreasurerReject != null)
                  AfButton(
                    key: ValueKey('${p}_reject_btn'),
                    onPressed: c.busy ? null : widget.onTreasurerReject,
                    child: const Text('Отклонить', softWrap: true),
                  ),
                if (widget.onTreasurerApprove != null)
                  AfButton(
                    key: ValueKey('${p}_approve_btn'),
                    primary: true,
                    onPressed: c.busy ? null : widget.onTreasurerApprove,
                    child: const Text('Принять перенос', softWrap: true),
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildSeriesComparison(CalendarDeferralController c, String p) {
    final prev = c.previousSeries;
    final next = c.updatedSeries!;
    return AfCard(
      key: ValueKey('${p}_series_comparison'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          const Text('Сравнение рядов прогноза', softWrap: true),
          if (prev != null)
            Text(
              'Прежний ряд (${prev.snapshotId}): первая нехватка ${prev.firstNegativeDay} (${prev.firstNegativeClosing.formatDisplay()}), минимум ${prev.minDay} (${prev.minClosing.formatDisplay()})',
              key: ValueKey('${p}_prev_series'),
              softWrap: true,
            ),
          Text(
            'Новый ряд (${next.snapshotId}): первая нехватка ${next.firstNegativeDay} (${next.firstNegativeClosing.formatDisplay()}), минимум ${next.minDay} (${next.minClosing.formatDisplay()})',
            key: ValueKey('${p}_next_series'),
            softWrap: true,
          ),
          if (next.paidRPreserved != null)
            Text(
              'Сохранена оплаченная часть R: ${next.paidRPreserved!.formatDisplay()}',
              key: ValueKey('${p}_preserved_r'),
              softWrap: true,
            ),
        ],
      ),
    );
  }

  Widget _buildHistory(CalendarDeferralController c, String p) => Column(
    key: ValueKey('${p}_history'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 4,
    children: [
      Text('История решений (${c.history.length})', softWrap: true),
      for (final item in c.history)
        Text(
          '${item.deferralId} · ${item.status.label} · ${item.originalDay} → ${item.effectiveDay} (ред. ${item.revision})',
          softWrap: true,
        ),
    ],
  );
}
