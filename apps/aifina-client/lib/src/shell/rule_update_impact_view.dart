/// Thin Flutter view for «Обновления правил → Влияние» (`J27a`: Z169, Z170).
///
/// Uses `aifina_ui` only (zero Material/Cupertino UI imports).
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'rule_update_impact_controller.dart';

const double _kWideRuleUpdatePx = 1366;

class RuleUpdateImpactView extends StatelessWidget {
  const RuleUpdateImpactView({
    super.key,
    required this.controller,
    required this.onRefreshPreview,
    required this.onInstall,
    required this.onOpenJournal,
    required this.onBackToCalculation,
    this.isWideOverride,
    this.wrapInScrollView = true,
  });

  final RuleUpdateImpactController controller;
  final VoidCallback onRefreshPreview;
  final VoidCallback onInstall;
  final VoidCallback onOpenJournal;
  final VoidCallback onBackToCalculation;
  final bool? isWideOverride;
  final bool wrapInScrollView;

  @override
  Widget build(BuildContext context) {
    final isWide = isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideRuleUpdatePx;
    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent && event.logicalKey == LogicalKeyboardKey.escape) {
          if (controller.showJournal && !isWide) {
            controller.closeJournalView();
          } else {
            onBackToCalculation();
          }
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: () {
        final body = Column(
          key: const ValueKey('rule_update_impact_view'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            _header(isWide: isWide),
            if (controller.errorMessage.isNotEmpty)
              AfCard(
                key: const ValueKey('rule_update_error_banner'),
                child: Text('${controller.errorCode}: ${controller.errorMessage}', softWrap: true),
              ),
            if (controller.pendingInstall != null) _pendingBanner(controller.pendingInstall!),
            if (controller.lastReceipt != null) _receiptBanner(controller.lastReceipt!),
            if (!isWide && controller.showJournal)
              _journalCard(showBack: true)
            else if (isWide)
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 12,
                children: [
                  Expanded(flex: 3, child: _previewCard()),
                  Expanded(flex: 2, child: _journalCard(showBack: false)),
                ],
              )
            else
              _previewCard(),
          ],
        );
        return wrapInScrollView ? SingleChildScrollView(child: body) : body;
      }(),
    );
  }

  Widget _header({required bool isWide}) {
    final p = controller.preview;
    return AfCard(
      key: const ValueKey('rule_update_header_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(
            p == null
                ? 'Обновления правил → Влияние · пакет не выбран'
                : 'Обновления правил → Влияние · ${p.packCode} ${p.incomingSemver} · '
                    'область ${p.jurisdiction} · канал ${p.channel}',
            key: const ValueKey('rule_update_header_title'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('rule_update_back_btn'),
                onPressed: onBackToCalculation,
                child: const Text('Назад'),
              ),
              AfButton(
                key: const ValueKey('rule_update_refresh_btn'),
                onPressed: onRefreshPreview,
                child: const Text('Обновить сравнение'),
              ),
              AfButton(
                key: const ValueKey('rule_update_journal_btn'),
                onPressed: onOpenJournal,
                child: const Text('Журнал применения'),
              ),
              AfButton(
                key: const ValueKey('rule_update_install_btn'),
                primary: true,
                onPressed: controller.canPressInstall ? onInstall : null,
                child: const Text('Установить пакет'),
              ),
            ],
          ),
          if (controller.installBlockedReason.isNotEmpty)
            Text(
              controller.installBlockedReason,
              key: const ValueKey('rule_update_install_blocked_reason'),
              softWrap: true,
            ),
        ],
      ),
    );
  }

  Widget _pendingBanner(PendingRuleInstall pending) => AfCard(
    key: const ValueKey('rule_update_pending_banner'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 4,
      children: [
        Text(
          '${pending.unknownOutcome ? "Исход неизвестен" : "В обработке"} · '
          'ключ ${pending.attemptKey}',
          softWrap: true,
        ),
        Text(pending.reason, softWrap: true),
      ],
    ),
  );

  Widget _receiptBanner(ApplyBundleReceipt receipt) => AfCard(
    key: const ValueKey('rule_update_receipt_banner'),
    child: Text(
      'Применение подтверждено: ${receipt.packCode} ${receipt.semver} '
      '(ключ ${receipt.attemptKey})',
      softWrap: true,
    ),
  );

  Widget _previewCard() {
    final p = controller.preview;
    if (p == null) {
      return const AfCard(
        key: ValueKey('rule_update_empty_preview'),
        child: Text('Нет данных предпросмотра для выбранной организации.', softWrap: true),
      );
    }
    return AfCard(
      key: const ValueKey('rule_update_preview_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(
            'Применимость: ${p.applicabilityReason}',
            key: const ValueKey('rule_update_applicability_text'),
            softWrap: true,
          ),
          Text(
            'Канал обновлений: ${p.entitlementReason}',
            key: const ValueKey('rule_update_entitlement_text'),
            softWrap: true,
          ),
          Text(
            'Лицензия приложения: ${p.extendsLicense ? "изменяется" : "не продлевается"} · '
            'Сдача отчётности: ${p.confirmsFiling ? "подтверждается" : "не подтверждается"}',
            key: const ValueKey('rule_update_boundaries_text'),
            softWrap: true,
          ),
          Text(
            'Затронутых снимков: ${p.affectedDocuments.length}',
            key: const ValueKey('rule_update_affected_count'),
            softWrap: true,
          ),
          for (final item in p.ruleImpacts)
            AfCard(
              key: ValueKey('rule_impact_${item.ruleKey}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [
                  Text(
                    'Правило ${item.ruleKey} · дата знания: ${item.recordedAtDate}',
                    softWrap: true,
                  ),
                  if (item.retainedBefore != null)
                    Text(
                      'До границы: ${item.retainedBefore!.display} · источник ${item.existingSource}',
                      key: const ValueKey('rule_impact_before'),
                      softWrap: true,
                    ),
                  Text(
                    'Заменяемый интервал: ${item.replaced.display} · источник ${item.incomingSource}',
                    key: const ValueKey('rule_impact_replaced'),
                    softWrap: true,
                  ),
                  if (item.retainedAfter != null)
                    Text(
                      'После границы: ${item.retainedAfter!.display} · источник ${item.existingSource}',
                      key: const ValueKey('rule_impact_after'),
                      softWrap: true,
                    ),
                ],
              ),
            ),
          for (final doc in p.affectedDocuments)
            Text(
              'Снимок ${doc.snapshotId} · период ${doc.reportingPeriod} · '
              '${doc.isLocked ? "FILED_LOCKED (не изменяется)" : doc.status}',
              key: ValueKey('rule_affected_doc_${doc.snapshotId}'),
              softWrap: true,
            ),
        ],
      ),
    );
  }

  Widget _journalCard({required bool showBack}) => AfCard(
    key: const ValueKey('rule_update_journal_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            const Text('Журнал применения', key: ValueKey('rule_update_journal_title')),
            if (showBack)
              AfButton(
                key: const ValueKey('rule_update_journal_back_btn'),
                onPressed: controller.closeJournalView,
                child: const Text('Назад к влиянию'),
              ),
          ],
        ),
        if (controller.journal.isEmpty)
          const Text('Записей применения пока нет.', softWrap: true)
        else
          for (final entry in controller.journal)
            Text(
              '${entry.packCode} ${entry.semver} · ${entry.recordedAtDate} · '
              '${entry.goldenPassed ? "проверено" : "отклонено"}',
              key: ValueKey('rule_journal_row_${entry.entryId}'),
              softWrap: true,
            ),
      ],
    ),
  );
}
