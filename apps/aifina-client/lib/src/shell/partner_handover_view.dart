/// Ultra-thin Flutter panel view for «Организация → Обслуживающая фирма» (`I43c`, Z96/Z97/Z98/Z100).
///
/// Mirrors accepted `I43b` (`PartnerHandoverPanel.vue`) behavior:
/// - Zero business logic, zero Material/Cupertino imports, zero `double`/`num` for money.
/// - Shows representative, scope, payer, consequences, and owner-only confirmation (I38).
/// - Separates MChD external revocation, direct license basis, archive export (I36), and support.
/// - Hides unsupported handover command on critical 503/pause while keeping status read available.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'partner_handover_controller.dart';

class PartnerHandoverView extends StatelessWidget {
  const PartnerHandoverView({
    super.key,
    required this.controller,
    required this.hasSource,
    required this.isLocalMode,
    required this.onRefresh,
    required this.onSubmit,
    required this.onToggleConfirm,
    required this.onCollapse,
    required this.onOpenArchive,
    required this.onOpenHelp,
    this.supportChannel = '',
    this.refreshFocusNode,
  });

  final PartnerHandoverController controller;
  final bool hasSource;
  final bool isLocalMode;
  final String supportChannel;
  final FocusNode? refreshFocusNode;
  final VoidCallback onRefresh;
  final VoidCallback onSubmit;
  final ValueChanged<bool> onToggleConfirm;
  final VoidCallback onCollapse;
  final VoidCallback onOpenArchive;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final statusData = controller.statusData;
    final problem = controller.problem;
    final saved = controller.savedAttempt;
    final busy = controller.busy;
    final canOwner = controller.canOwnerRole;
    final effSupport = controller.effectiveSupportChannel(supportChannel);
    final noSla = controller.hasNoSlaNotice(supportChannel);
    final lastOp = controller.lastConfirmedSummary;
    final criticalUnavailable = controller.hasCriticalUnavailable;

    return Semantics(
      container: true,
      label: 'Обслуживающая фирма и передача доступа',
      child: AfCard(
        key: const ValueKey('partner_handover_panel'),
        child: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 8,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  const Text('Организация → Обслуживающая фирма', softWrap: true),
                  AfButton(
                    key: const ValueKey('partner_handover_close_btn'),
                    onPressed: onCollapse,
                    child: const Text('Свернуть'),
                  ),
                ],
              ),
              if (saved != null && saved.phase != HandoverAttemptPhase.rejected)
                AfCard(
                  key: const ValueKey('partner_handover_saved_badge'),
                  child: Text(
                    'Есть сохранённая операция: ${saved.handoverId.isNotEmpty ? saved.handoverId : saved.idempotencyKey}',
                    softWrap: true,
                  ),
                ),
              if (!hasSource)
                AfCard(
                  key: const ValueKey('partner_handover_no_source'),
                  child: Text(
                    isLocalMode
                        ? kPartnerHandoverLocalLimitationMsg
                        : 'Сетевая служба передачи обслуживания (/api/v1/partner/clients/{clientOrgId}/handover) не подключена.',
                    softWrap: true,
                  ),
                ),
              if (problem != null)
                AfCard(
                  key: const ValueKey('partner_handover_error'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 4,
                    children: [
                      Text(
                        problem.detail,
                        key: const ValueKey('partner_handover_error_detail'),
                        softWrap: true,
                      ),
                      Text(
                        'Код · ${problem.code}',
                        key: const ValueKey('partner_handover_error_code'),
                        softWrap: true,
                      ),
                      if (problem.traceId.isNotEmpty)
                        Text('Код обращения · ${problem.traceId}', softWrap: true),
                      if (lastOp.isNotEmpty)
                        Text(
                          'Последняя подтверждённая операция: $lastOp',
                          key: const ValueKey('partner_handover_last_op'),
                          softWrap: true,
                        ),
                      if (problem.code == 'aifina.partner.handover_binding_stale')
                        const Text(
                          'Фирма или версия делегирования изменились. Выполните новый просмотр перед подтверждением.',
                          key: ValueKey('partner_handover_stale'),
                          softWrap: true,
                        ),
                      Text(
                        effSupport.isNotEmpty
                            ? 'Поддержка: $effSupport'
                            : kPartnerHandoverNoSlaMsg,
                        key: const ValueKey('partner_handover_support'),
                        softWrap: true,
                      ),
                    ],
                  ),
                ),
              if (!canOwner)
                const AfCard(
                  key: ValueKey('partner_handover_role_denied'),
                  child: Text(
                    'Начать передачу и подтвердить прекращение может только владелец организации (после серверной проверки ЕИО).',
                    softWrap: true,
                  ),
                ),
              if (saved != null && saved.phase == HandoverAttemptPhase.unknownOutcome)
                AfCard(
                  key: const ValueKey('partner_handover_unknown'),
                  child: Text(
                    'Исход операции ${saved.idempotencyKey} неизвестен. Повторное подтверждение отключено — запросите фактическое состояние.',
                    softWrap: true,
                  ),
                ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  AfButton(
                    key: const ValueKey('partner_handover_refresh_btn'),
                    focusNode: refreshFocusNode,
                    onPressed: (!busy && hasSource) ? onRefresh : null,
                    child: const Text('Проверить состояние передачи'),
                  ),
                  AfButton(
                    key: const ValueKey('partner_handover_help_btn'),
                    onPressed: onOpenHelp,
                    child: const Text('Справка и поддержка'),
                  ),
                ],
              ),
              if (statusData != null) ...[
                if (statusData.unavailableSteps.isNotEmpty)
                  AfCard(
                    key: const ValueKey('partner_handover_unavailable'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        const Text('Недоступные шаги:', softWrap: true),
                        for (final item in statusData.unavailableSteps)
                          Text('${item.step}: ${item.detail}', softWrap: true),
                        if (noSla)
                          const Text(
                            'Запасной канал обслуживания не назначен — срок не обещан.',
                            key: ValueKey('partner_handover_no_sla'),
                            softWrap: true,
                          )
                        else
                          Text(
                            'Канал поддержки: $effSupport',
                            key: const ValueKey('partner_handover_support_channel'),
                            softWrap: true,
                          ),
                      ],
                    ),
                  ),
                if (statusData.activeEngagement case final ActiveEngagementView active)
                  _ActiveEngagementCard(
                    active: active,
                    canOwner: canOwner,
                    criticalUnavailable: criticalUnavailable,
                    problemStatus: problem?.status,
                    ownerConfirmed: controller.ownerConfirmed,
                    canSubmit: controller.canSubmitHandover && hasSource,
                    onToggleConfirm: onToggleConfirm,
                    onSubmit: onSubmit,
                  ),
                if (statusData.handover case final HandoverProgressView handover)
                  _HandoverProgressCard(
                    handover: handover,
                    steps: statusData.steps,
                    lastOp: lastOp,
                  ),
                if (statusData.mchdRevocation case final MchdRevocationView mchd)
                  AfCard(
                    key: const ValueKey('partner_handover_mchd'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        const Text('Отзыв доверенности (МЧД)', softWrap: true),
                        Text(
                          'Задача ${mchd.taskId}: '
                          '${mchd.externalConfirmed ? 'подтверждён внешней квитанцией' : 'ожидает внешнего подтверждения'}.',
                          softWrap: true,
                        ),
                      ],
                    ),
                  ),
                if (statusData.licenseBasis case final HandoverLicenseBasisView license)
                  _LicenseBasisCard(license: license),
                if (statusData.archiveAccessSeparate)
                  AfCard(
                    key: const ValueKey('partner_handover_archive'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 6,
                      children: [
                        const Text('Архив организации', softWrap: true),
                        Text(
                          'Выгрузка архива (${statusData.archivePath}) является отдельным правом и не возобновляет запись или продажи.',
                          softWrap: true,
                        ),
                        AfButton(
                          key: const ValueKey('partner_handover_open_archive_btn'),
                          onPressed: onOpenArchive,
                          child: const Text('Открыть «Данные организации → Получить архив»'),
                        ),
                      ],
                    ),
                  ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _ActiveEngagementCard extends StatelessWidget {
  const _ActiveEngagementCard({
    required this.active,
    required this.canOwner,
    required this.criticalUnavailable,
    required this.problemStatus,
    required this.ownerConfirmed,
    required this.canSubmit,
    required this.onToggleConfirm,
    required this.onSubmit,
  });

  final ActiveEngagementView active;
  final bool canOwner;
  final bool criticalUnavailable;
  final int? problemStatus;
  final bool ownerConfirmed;
  final bool canSubmit;
  final ValueChanged<bool> onToggleConfirm;
  final VoidCallback onSubmit;

  @override
  Widget build(BuildContext context) {
    final showConfirmBox = canOwner && !criticalUnavailable && problemStatus != 503;
    return AfCard(
      key: const ValueKey('partner_handover_active'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          const Text('Текущий представитель', softWrap: true),
          Text('Фирма: ${active.partnerTitle ?? active.partnerFirmId}', softWrap: true),
          Text(
            'Область / назначение: ${active.scopeSummary ?? active.grantId} (версия ${active.engagementEpoch})',
            softWrap: true,
          ),
          Text(
            'Плательщик: ${active.payerLabel ?? 'Не указан (отдельно от владельца данных)'}',
            softWrap: true,
          ),
          const Text(
            'Последствия: доступ текущей фирмы будет прекращён, версия делегирования повышена, автономные поручения отозваны, создана задача на отзыв доверенности. Долги, архив и перенос узла этим подтверждением не меняются.',
            key: ValueKey('partner_handover_consequences'),
            softWrap: true,
          ),
          if (showConfirmBox)
            Column(
              key: const ValueKey('partner_handover_confirm_box'),
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 6,
              children: [
                const Text(
                  'Подтверждаю прекращение обслуживания указанной фирмой (сервер проверит владельца и ЕИО).',
                  softWrap: true,
                ),
                AfCheckbox(
                  'Лично подтверждаю',
                  ownerConfirmed,
                  onToggleConfirm,
                  key: const ValueKey('partner_handover_confirm_check'),
                ),
                AfButton(
                  key: const ValueKey('partner_handover_submit_btn'),
                  primary: true,
                  onPressed: canSubmit ? onSubmit : null,
                  child: const Text('Начать передачу'),
                ),
              ],
            )
          else if (criticalUnavailable)
            const Text(
              'Команда новой передачи скрыта до восстановления недоступной службы. Чтение состояния собственной операции сохранено.',
              key: ValueKey('partner_handover_command_hidden'),
              softWrap: true,
            ),
        ],
      ),
    );
  }
}

class _HandoverProgressCard extends StatelessWidget {
  const _HandoverProgressCard({
    required this.handover,
    required this.steps,
    required this.lastOp,
  });

  final HandoverProgressView handover;
  final List<HandoverStepView> steps;
  final String lastOp;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('partner_handover_progress'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text('Ход передачи ${handover.handoverId}', softWrap: true),
        if (handover.isHistoricalOnly)
          Text(
            'Показана историческая запись для фирмы ${handover.partnerFirmId} — она не подтверждает новую передачу.',
            key: const ValueKey('partner_handover_historical'),
            softWrap: true,
          ),
        if (handover.legacyStatusNote != null)
          const Text(
            'Старая отметка «COMPLETED» не закрывает внешние шаги: ожидаются подтверждения исполнителей.',
            key: ValueKey('partner_handover_legacy_pending'),
            softWrap: true,
          ),
        if (lastOp.isNotEmpty)
          Text(
            'Последняя подтверждённая операция: $lastOp',
            key: const ValueKey('partner_handover_progress_last_op'),
            softWrap: true,
          ),
        for (final step in steps)
          Text(
            '${handoverStepLabelRu(step.stepName)}: '
            '${handoverEffectiveStatusLabelRu(step.effectiveStatus)}'
            '${step.detail != null ? ' — ${step.detail}' : ''}',
            key: ValueKey('partner_handover_step_${step.stepName}'),
            softWrap: true,
          ),
      ],
    ),
  );
}

class _LicenseBasisCard extends StatelessWidget {
  const _LicenseBasisCard({required this.license});

  final HandoverLicenseBasisView license;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('partner_handover_license'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        const Text('Прямой доступ и срок', softWrap: true),
        Text(
          'Статус основания: ${handoverEffectiveStatusLabelRu(license.graceBasisStatus)}',
          softWrap: true,
        ),
        if (license.directAxlicId != null)
          Text('Документ: ${license.directAxlicId}', softWrap: true),
        Text('Льгота до: ${formatHandoverUtcSecs(license.graceUntilSecs)}', softWrap: true),
        Text(
          'Оплаченный период до: ${formatHandoverUtcSecs(license.paidThroughSecs)}',
          softWrap: true,
        ),
        if (license.grantGraceMismatch)
          const Text(
            'Расхождение границы срока между передачей и записью назначения — требуется проверка.',
            key: ValueKey('partner_handover_term_mismatch'),
            softWrap: true,
          ),
      ],
    ),
  );
}
