/// Ultra-thin Flutter panel view for «Данные организации → Получить архив» (`I36c`, Z92/Z94).
///
/// Strictly separated from filtered report exports (OSV).
/// Zero business logic, zero Material/Cupertino imports, zero `double`/`num` for money.
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'org_archive_controller.dart';

class OrgArchiveView extends StatelessWidget {
  const OrgArchiveView({
    super.key,
    required this.controller,
    required this.hasSource,
    required this.isLocalMode,
    required this.nowUtcSecs,
    required this.onRequestArchive,
    required this.onReverify,
    required this.onDownloadPart,
    required this.onCloseExport,
    required this.onLoadHistory,
    required this.onCollapse,
    required this.onOpenOsvReport,
    required this.onOpenHelp,
    required this.onDraftChanged,
    this.assignmentValidToSecs,
    this.serviceTerminated = false,
    this.supportChannel = '',
    this.reverifyFocusNode,
  });

  final OrgArchiveController controller;
  final bool hasSource;
  final bool isLocalMode;
  final int nowUtcSecs;
  final int? assignmentValidToSecs;
  final bool serviceTerminated;
  final String supportChannel;
  final FocusNode? reverifyFocusNode;
  final VoidCallback onRequestArchive;
  final VoidCallback onReverify;
  final ValueChanged<int> onDownloadPart;
  final VoidCallback onCloseExport;
  final VoidCallback onLoadHistory;
  final VoidCallback onCollapse;
  final VoidCallback onOpenOsvReport;
  final VoidCallback onOpenHelp;
  final VoidCallback onDraftChanged;

  @override
  Widget build(BuildContext context) {
    final task = controller.task;
    final history = controller.history;
    final busy = controller.busy;
    final downloadsAllowed = controller.downloadsAllowed(
      nowUtcSecs,
      assignmentValidToSecs: assignmentValidToSecs,
    );
    final canOwnerAct = isArchiveOwnerRole(controller.role);
    final supportText = supportChannel.trim().isNotEmpty
        ? 'Проверенный канал поддержки: ${supportChannel.trim()}. Не передавайте архив через обращение.'
        : kOrgArchiveNoSupportChannelMsg;

    return Semantics(
      container: true,
      label: 'Полный архив организации',
      child: AfCard(
        key: const ValueKey('org_archive_panel'),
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
                  const Text('Полный архив организации', softWrap: true),
                  AfButton(
                    key: const ValueKey('org_archive_collapse_btn'),
                    onPressed: onCollapse,
                    child: const Text('Свернуть'),
                  ),
                ],
              ),
              AfCard(
                key: const ValueKey('org_archive_vs_osv'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    const Text(
                      'Выгрузка отчёта (ОСВ) ограничена выбранным периодом и направлением и не является полным архивом организации.',
                      softWrap: true,
                    ),
                    AfButton(
                      key: const ValueKey('org_archive_goto_osv_btn'),
                      onPressed: onOpenOsvReport,
                      child: const Text('Перейти к выгрузке ОСВ'),
                    ),
                  ],
                ),
              ),
              if (serviceTerminated)
                const AfCard(
                  key: ValueKey('org_archive_terminated_badge'),
                  child: Text(
                    'Обслуживание отключено. Требуется отдельное разрешение E60. Выдача архива не активирует продажи и запись.',
                    softWrap: true,
                  ),
                ),
              if (!hasSource)
                AfCard(
                  key: const ValueKey('org_archive_no_source'),
                  child: Text(
                    isLocalMode
                        ? kOrgArchiveLocalLimitationMsg
                        : 'Сетевая служба архива (/api/v1/org/archive/exports) не подключена.',
                    softWrap: true,
                  ),
                ),
              if (controller.errorText.isNotEmpty)
                AfCard(
                  key: const ValueKey('org_archive_error'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 6,
                    children: [
                      Text(
                        controller.errorText,
                        key: const ValueKey('org_archive_error_text'),
                        softWrap: true,
                      ),
                      if (controller.errorCode.isNotEmpty)
                        Text(
                          'Код · ${controller.errorCode}',
                          key: const ValueKey('org_archive_error_code'),
                          softWrap: true,
                        ),
                      if (controller.errorSupportRef.isNotEmpty)
                        Text('Код обращения · ${controller.errorSupportRef}', softWrap: true),
                      if (controller.lastConfirmedOp case final ArchiveLastConfirmedOp op)
                        Text(
                          'Последняя подтверждённая операция: ${op.opId} (позиция ${op.position}).',
                          key: const ValueKey('org_archive_last_op'),
                          softWrap: true,
                        ),
                      Text(
                        supportText,
                        key: const ValueKey('org_archive_support'),
                        softWrap: true,
                      ),
                      Wrap(
                        spacing: 8,
                        runSpacing: 6,
                        children: [
                          AfButton(
                            key: const ValueKey('org_archive_reverify_btn'),
                            focusNode: reverifyFocusNode,
                            onPressed: (!busy && hasSource) ? onReverify : null,
                            child: const Text('Повторить проверку права'),
                          ),
                          AfButton(
                            key: const ValueKey('org_archive_help_btn'),
                            onPressed: onOpenHelp,
                            child: const Text('Помощь'),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              AfCard(
                key: const ValueKey('org_archive_request_form'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 6,
                  children: [
                    AfTextField(
                      key: const ValueKey('org_archive_position_input'),
                      controller: controller.snapshotPositionController,
                      label: 'Позиция снимка',
                      enabled: !busy && hasSource,
                      onChanged: (_) => onDraftChanged(),
                    ),
                    AfTextField(
                      key: const ValueKey('org_archive_e60_input'),
                      controller: controller.postTerminationAuthRefController,
                      label: 'Код разрешения E60 (после отключения)',
                      enabled: !busy && hasSource,
                      onChanged: (_) => onDraftChanged(),
                    ),
                    AfButton(
                      key: const ValueKey('org_archive_request_btn'),
                      primary: true,
                      onPressed: (!busy && hasSource) ? onRequestArchive : null,
                      child: const Text('Запросить полный архив'),
                    ),
                  ],
                ),
              ),
              if (task != null) _TaskCard(
                task: task,
                controller: controller,
                nowUtcSecs: nowUtcSecs,
                assignmentValidToSecs: assignmentValidToSecs,
                downloadsAllowed: downloadsAllowed,
                canOwnerAct: canOwnerAct,
                busy: busy,
                onDownloadPart: onDownloadPart,
                onReverify: onReverify,
                onLoadHistory: onLoadHistory,
                onCloseExport: onCloseExport,
                history: history,
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _TaskCard extends StatelessWidget {
  const _TaskCard({
    required this.task,
    required this.controller,
    required this.nowUtcSecs,
    required this.assignmentValidToSecs,
    required this.downloadsAllowed,
    required this.canOwnerAct,
    required this.busy,
    required this.onDownloadPart,
    required this.onReverify,
    required this.onLoadHistory,
    required this.onCloseExport,
    required this.history,
  });

  final ArchiveExportSummary task;
  final OrgArchiveController controller;
  final int nowUtcSecs;
  final int? assignmentValidToSecs;
  final bool downloadsAllowed;
  final bool canOwnerAct;
  final bool busy;
  final ValueChanged<int> onDownloadPart;
  final VoidCallback onReverify;
  final VoidCallback onLoadHistory;
  final VoidCallback onCloseExport;
  final ArchiveExportHistory? history;

  @override
  Widget build(BuildContext context) {
    final createdText = task.createdAtUtc != null
        ? '${formatArchiveUtcSecs(task.createdAtUtc!)} (поз. ${task.snapshotPosition})'
        : 'позиция ${task.snapshotPosition}';
    final sizeParts = <String>[
      if (task.archiveSizeBytes != null) '${task.archiveSizeBytes} байт',
      'частей: ${task.partCount}',
      if (task.documentCount != null) 'документов: ${task.documentCount}',
      if (task.artifactCount != null) 'оригиналов: ${task.artifactCount}',
    ];
    final completenessParts = <String>[
      task.completeness == 'incomplete' ? 'Неполный комплект' : 'Полный комплект',
      if (task.controlTotalMinor != null)
        'сумма: ${formatArchiveMinorMoney(task.controlTotalMinor!, task.currency ?? 'RUB')}',
      if (task.pendingQueueCount != null) 'очередь: ${task.pendingQueueCount}',
    ];

    return AfCard(
      key: const ValueKey('org_archive_task'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text('Задача выгрузки ${task.exportId}', softWrap: true),
          Text(
            'Состояние задачи · ${controller.statusLabel(nowUtcSecs, assignmentValidToSecs: assignmentValidToSecs)}',
            key: const ValueKey('org_archive_status'),
            softWrap: true,
          ),
          Text('Версия комплекта · ${task.bundleVersion}', key: const ValueKey('org_archive_version'), softWrap: true),
          Text('Дата и позиция · $createdText', key: const ValueKey('org_archive_date'), softWrap: true),
          Text(
            'Срок получения · ${formatArchiveUtcSecs(task.expiresAtUtc)}',
            key: const ValueKey('org_archive_expiry'),
            softWrap: true,
          ),
          Text('Объём · ${sizeParts.join(' · ')}', key: const ValueKey('org_archive_size'), softWrap: true),
          Text(
            'Полнота · ${completenessParts.join(' · ')}',
            key: const ValueKey('org_archive_completeness'),
            softWrap: true,
          ),
          Text(
            'Способ получения · ${task.retrievalMode ?? 'portable_verified_originals (по частям)'}',
            key: const ValueKey('org_archive_mode'),
            softWrap: true,
          ),
          Text(
            'Проверка файла · ${controller.fileCheckLabel()}',
            key: const ValueKey('org_archive_check'),
            softWrap: true,
          ),
          Text(
            'Контрольная сумма описи (BLAKE3) · ${task.manifestBlake3Hex}',
            key: const ValueKey('org_archive_digest'),
            softWrap: true,
          ),
          Text(
            'Продажи · ${task.salesActivated ? 'Активированы' : 'Не активированы'}',
            key: const ValueKey('org_archive_sales'),
            softWrap: true,
          ),
          if (downloadsAllowed)
            Wrap(
              key: const ValueKey('org_archive_parts'),
              spacing: 8,
              runSpacing: 6,
              children: [
                for (int idx = 0; idx < task.partCount; idx++)
                  AfButton(
                    key: ValueKey('org_archive_part_$idx'),
                    onPressed: busy ? null : () => onDownloadPart(idx),
                    child: Text('Получить часть $idx'),
                  ),
              ],
            )
          else
            const Text(
              'Загрузка оставшихся частей заблокирована.',
              key: ValueKey('org_archive_downloads_blocked'),
              softWrap: true,
            ),
          Wrap(
            key: const ValueKey('org_archive_actions'),
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('org_archive_refresh_btn'),
                onPressed: busy ? null : onReverify,
                child: const Text('Обновить статус'),
              ),
              AfButton(
                key: const ValueKey('org_archive_history_btn'),
                onPressed: busy ? null : onLoadHistory,
                child: const Text('История без содержимого'),
              ),
              if (canOwnerAct && !task.closed)
                AfButton(
                  key: const ValueKey('org_archive_close_btn'),
                  onPressed: busy ? null : onCloseExport,
                  child: const Text('Закрыть выдачу'),
                ),
            ],
          ),
          if (history != null)
            Column(
              key: const ValueKey('org_archive_history'),
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 2,
              children: [
                for (final ev in history!.events)
                  Text(
                    '${ev.action} · ${ev.outcome} · ${ev.reasonCode} · роль ${ev.roleId}',
                    softWrap: true,
                  ),
              ],
            ),
        ],
      ),
    );
  }
}
