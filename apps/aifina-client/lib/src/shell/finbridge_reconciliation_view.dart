/// Thin Flutter view for FinBridge three-way reconciliation (`H14b`).
///
/// - Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
/// - Wide (`>= 1366 px`): reconciliation panel and fact detail side-by-side.
/// - Narrow (`< 1366 px`): master/detail switch with explicit visible «← Назад к сверке».
/// - Preserves stream, currency, cutoff H, tab, filters, draft assignment,
///   pending/unknown_outcome state, and keyboard `FocusNode` on return from detail.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'finbridge_reconciliation_controller.dart';

const double _kWideFinBridgePx = 1366;

class FinBridgeReconciliationView extends StatelessWidget {
  const FinBridgeReconciliationView({
    super.key,
    required this.controller,
    required this.streamController,
    required this.cursorController,
    required this.searchController,
    required this.assigneeController,
    required this.noteController,
    required this.rowFocusFor,
    required this.onRereadSlice,
    required this.onOpenCutoff,
    required this.onSelectCurrency,
    required this.onSelectTab,
    required this.onSelectReason,
    required this.onSearchChanged,
    required this.onResetFilters,
    required this.onSelectReceipt,
    required this.onOpenDiffFact,
    required this.onOpenOpeningFact,
    required this.onCloseFact,
    required this.onDraftChanged,
    required this.onAssignCase,
    required this.onCheckOutcome,
    required this.onBackToExchange,
    this.isWideOverride,
  });

  final FinBridgeReconciliationController controller;
  final TextEditingController streamController;
  final TextEditingController cursorController;
  final TextEditingController searchController;
  final TextEditingController assigneeController;
  final TextEditingController noteController;
  final FocusNode Function(String factRef) rowFocusFor;
  final VoidCallback onRereadSlice;
  final ValueChanged<String> onOpenCutoff;
  final ValueChanged<String> onSelectCurrency;
  final ValueChanged<FbTab> onSelectTab;
  final ValueChanged<String> onSelectReason;
  final ValueChanged<String> onSearchChanged;
  final VoidCallback onResetFilters;
  final ValueChanged<FbThreeWayReceipt> onSelectReceipt;
  final ValueChanged<FbExposureDiff> onOpenDiffFact;
  final ValueChanged<FbOpeningItem> onOpenOpeningFact;
  final VoidCallback onCloseFact;
  final void Function({String? assignee, String? note}) onDraftChanged;
  final VoidCallback onAssignCase;
  final ValueChanged<String> onCheckOutcome;
  final VoidCallback onBackToExchange;
  final bool? isWideOverride;

  @override
  Widget build(BuildContext context) {
    final snap = controller.effectiveSnapshot;
    final selectedFact = controller.selectedFact;
    final isWide =
        isWideOverride ?? MediaQuery.sizeOf(context).width >= _kWideFinBridgePx;
    final hideProtected = controller.status == FbLoadStatus.forbidden;

    return Focus(
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            event.logicalKey == LogicalKeyboardKey.escape &&
            selectedFact != null) {
          onCloseFact();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        key: const ValueKey('fb_recon_view'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          _headerCard(),
          _controlsCard(),
          if (controller.noticeMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('fb_notice_card'),
              child: Text(controller.noticeMessage, softWrap: true),
            ),
          if (controller.status == FbLoadStatus.unconfigured)
            const AfCard(
              key: ValueKey('fb_unconfigured_card'),
              child: Text(kFbUnconfiguredMessage, softWrap: true),
            ),
          if (controller.status == FbLoadStatus.loading)
            const Text(
              'Загрузка сверки с Billium…',
              key: ValueKey('fb_loading_text'),
              softWrap: true,
            ),
          if (controller.status == FbLoadStatus.forbidden) _forbiddenCard(),
          if (controller.status == FbLoadStatus.error) _errorCard(),
          if (controller.status == FbLoadStatus.empty)
            const AfCard(
              key: ValueKey('fb_empty_card'),
              child: Text(kFbEmptyMessage, softWrap: true),
            ),
          if (controller.missingFactRef.isNotEmpty && !hideProtected)
            AfCard(
              key: ValueKey('fb_missing_fact_${controller.missingFactRef}'),
              child: const Text(kFbMissingFactMessage, softWrap: true),
            ),
          if (snap != null && !hideProtected) ...[
            _progressCard(snap),
            if (snap.correctiveFactsAfterCutoff.isNotEmpty) _afterCutoffCard(snap),
            if (selectedFact != null && !isWide)
              _factDetailCard(selectedFact, isNarrow: true)
            else if (isWide && selectedFact != null)
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 12,
                children: [
                  Expanded(flex: 3, child: _workspaceCard(snap)),
                  Expanded(
                    flex: 2,
                    child: _factDetailCard(selectedFact, isNarrow: false),
                  ),
                ],
              )
            else
              _workspaceCard(snap),
          ],
        ],
      ),
    );
  }

  Widget _headerCard() => AfCard(
    key: const ValueKey('fb_header_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            AfButton(
              key: const ValueKey('fb_back_exchange_btn'),
              onPressed: onBackToExchange,
              child: const Text('← Обмен'),
            ),
            const Text(
              'Обмен → Сверка с Billium',
              key: ValueKey('fb_heading'),
              softWrap: true,
            ),
            const AfBadge('B3 · Только чтение', role: 'accent'),
          ],
        ),
        const Text(
          kFbB3ReadOnlyNotice,
          key: ValueKey('fb_b3_banner'),
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _controlsCard() => AfCard(
    key: const ValueKey('fb_controls_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            for (final cur in const <String>['RUB', 'EUR', 'USD'])
              AfButton(
                key: ValueKey('fb_currency_$cur'),
                primary: controller.currency == cur,
                selected: controller.currency == cur,
                onPressed: () => onSelectCurrency(cur),
                child: Text(cur),
              ),
            AfButton(
              key: const ValueKey('fb_reread_btn'),
              primary: true,
              onPressed: onRereadSlice,
              child: const Text('Сверить повторно'),
            ),
          ],
        ),
        AfTextField(
          key: const ValueKey('fb_stream_input'),
          controller: streamController,
          label: 'Подписка',
          onChanged: controller.setStreamId,
        ),
        AfTextField(
          key: const ValueKey('fb_cursor_input'),
          controller: cursorController,
          label: 'Срез H (пусто — последний)',
          onChanged: controller.setCursor,
        ),
      ],
    ),
  );

  Widget _forbiddenCard() => AfCard(
    key: const ValueKey('fb_forbidden_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          controller.errorMessage.isNotEmpty
              ? controller.errorMessage
              : kFbForbiddenMessage,
          softWrap: true,
        ),
        if (controller.errorCode.isNotEmpty)
          Text('Код ошибки · ${controller.errorCode}', softWrap: true),
        if (controller.supportRef.isNotEmpty)
          Text('Код обращения · ${controller.supportRef}', softWrap: true),
      ],
    ),
  );

  Widget _errorCard() => AfCard(
    key: const ValueKey('fb_error_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          controller.errorMessage.isNotEmpty
              ? controller.errorMessage
              : kFbServiceUnavailableMessage,
          softWrap: true,
        ),
        if (controller.errorCode.isNotEmpty)
          Text('Код ошибки · ${controller.errorCode}', softWrap: true),
        if (controller.supportRef.isNotEmpty)
          Text('Код обращения · ${controller.supportRef}', softWrap: true),
        AfButton(
          key: const ValueKey('fb_retry_btn'),
          onPressed: onRereadSlice,
          child: const Text('Повторить чтение'),
        ),
      ],
    ),
  );

  Widget _progressCard(FbEffectsSnapshot snap) {
    final verdict = evaluateFbVerdict(snap);
    return AfCard(
      key: const ValueKey('fb_progress_card'),
      child: Wrap(
        spacing: 12,
        runSpacing: 6,
        children: [
          Text('Подписка: ${snap.streamId}', softWrap: true),
          Text('Валюта: ${snap.currency}', softWrap: true),
          Text(
            'Срез H=${snap.cutoffCursor}',
            key: const ValueKey('fb_cutoff_label'),
            softWrap: true,
          ),
          Text('Сохранено до: ${snap.processed}', softWrap: true),
          Text('Подтверждено: ${snap.confirmed}', softWrap: true),
          Text('Ожидает ACK: ${snap.pending}', softWrap: true),
          Text('Отставание: ${snap.lag}', softWrap: true),
          Text(
            'ACK отправлено: ${snap.acksSent}',
            key: const ValueKey('fb_acks_sent'),
            softWrap: true,
          ),
          Text(
            'Записей: ${snap.workingWrites}',
            key: const ValueKey('fb_writes_sent'),
            softWrap: true,
          ),
          Text(
            'Спорных: ${verdict.disputedCount}',
            key: const ValueKey('fb_disputed_count'),
            softWrap: true,
          ),
        ],
      ),
    );
  }

  Widget _afterCutoffCard(FbEffectsSnapshot snap) => AfCard(
    key: const ValueKey('fb_after_cutoff_card'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          'Доступен корректирующий факт после H=${snap.cutoffCursor}:',
          softWrap: true,
        ),
        for (final cf in snap.correctiveFactsAfterCutoff)
          AfButton(
            key: ValueKey('fb_open_cutoff_${cf.cursor}'),
            onPressed: () => onOpenCutoff(cf.cursor),
            child: Text('Открыть срез H=${cf.cursor} (${cf.sourceFactRef})'),
          ),
      ],
    ),
  );

  Widget _workspaceCard(FbEffectsSnapshot snap) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 8,
    children: [
      Wrap(
        spacing: 6,
        runSpacing: 6,
        children: [
          for (final tab in const <(FbTab, String)>[
            (FbTab.overview, 'Тройная сверка'),
            (FbTab.exposures, 'Спорные основания (76)'),
            (FbTab.openings, 'Карантин и дела'),
            (FbTab.receipts, 'История квитанций'),
          ])
            AfButton(
              key: ValueKey('fb_tab_${tab.$1.name}'),
              primary: controller.activeTab == tab.$1,
              selected: controller.activeTab == tab.$1,
              onPressed: () => onSelectTab(tab.$1),
              child: Text(tab.$2),
            ),
        ],
      ),
      switch (controller.activeTab) {
        FbTab.overview => _overviewTab(snap),
        FbTab.exposures => _exposuresTab(snap),
        FbTab.openings => _openingsTab(snap),
        FbTab.receipts => _receiptsTab(snap),
      },
    ],
  );

  Widget _overviewTab(FbEffectsSnapshot snap) {
    final tw = snap.threeWay;
    final cp = snap.checkpoint;
    if (tw == null) {
      return const AfCard(
        key: ValueKey('fb_no_receipt_card'),
        child: Text(kFbEmptyMessage, softWrap: true),
      );
    }
    final cur = tw.currency.isNotEmpty ? tw.currency : snap.currency;
    final verdict = evaluateFbVerdict(snap);
    final badgeRole = verdict.kind == FbVerdictKind.verified
        ? 'accent'
        : 'status.danger';

    return AfCard(
      key: const ValueKey('fb_three_way_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfBadge(
                verdict.label,
                key: const ValueKey('fb_verdict_badge'),
                role: badgeRole,
              ),
              Text('Версия правила: ${tw.ruleVersion}', softWrap: true),
              Text('Версия расчёта: ${tw.effectVersion}', softWrap: true),
              Text(
                'Методолог: ${tw.methodologistApproved ? 'утверждено' : 'ожидает утверждения'}',
                softWrap: true,
              ),
              Text(
                verdict.cutoverAllowed ? 'Переход разрешён' : 'Передача остановлена',
                key: const ValueKey('fb_cutover_label'),
                softWrap: true,
              ),
            ],
          ),
          if (tw.legacyTwoOfThree)
            const AfCard(
              key: ValueKey('fb_legacy_banner'),
              child: Text(kFbOldClientReadOnlyMessage, softWrap: true),
            ),
          _pairRow(
            keyName: 'receivables',
            label: 'Долг (62.01)',
            localText: cp != null ? formatFbSignedMinor(cp.glAr, cur) : '—',
            donorText: cp != null ? formatFbSignedMinor(cp.openAr, cur) : '—',
            deltaText: '${formatFbSignedKopecks(tw.deltaReceivables)} коп.',
          ),
          _pairRow(
            keyName: 'cash',
            label: 'Нераспределённая оплата (62.02)',
            localText: cp != null ? formatFbSignedMinor(cp.glCash, cur) : '—',
            donorText: cp != null ? formatFbSignedMinor(cp.unappliedCash, cur) : '—',
            deltaText: '${formatFbSignedKopecks(tw.deltaUnappliedCash)} коп.',
          ),
          _pairRow(
            keyName: 'exposures',
            label: 'Открытые расхождения (openExposuresMinor, 76)',
            localText: formatFbSignedMinor(tw.localOpenExposuresTotal, cur),
            donorText: tw.donorOpenExposuresTotal != null
                ? formatFbSignedMinor(tw.donorOpenExposuresTotal!, cur)
                : '—',
            deltaText: tw.deltaExposures == null
                ? 'не проверено (2/3)'
                : '${formatFbSignedKopecks(tw.deltaExposures!)} коп.',
          ),
          if (tw.adjustments.isNotEmpty) ...[
            const AfDivider(),
            const Text('Объяснённые поправки 62 ↔ 76', softWrap: true),
            for (final adj in tw.adjustments)
              Text(
                '${adj.sourceFactRef} · Дт ${adj.debitAccount} Кт ${adj.creditAccount}'
                ' · ${formatFbSignedMinor(adj.amount, cur)}'
                ' · ${kFbExposureKindLabels[adj.exposureKind] ?? adj.exposureKind}',
                softWrap: true,
              ),
          ],
          if (tw.exposureDiffs.isNotEmpty) ...[
            const AfDivider(),
            Text(
              'Расхождения по основаниям (${tw.exposureDiffs.length})',
              softWrap: true,
            ),
            for (final diff in tw.exposureDiffs) _diffRowCard(diff, prefix: 'preview'),
          ],
        ],
      ),
    );
  }

  Widget _pairRow({
    required String keyName,
    required String label,
    required String localText,
    required String donorText,
    required String deltaText,
  }) => AfCard(
    key: ValueKey('fb_pair_$keyName'),
    child: Wrap(
      spacing: 12,
      runSpacing: 4,
      children: [
        Text(label, softWrap: true),
        Text('Локально: $localText', softWrap: true),
        Text('Billium: $donorText', softWrap: true),
        Text(
          'Дельта: $deltaText',
          key: ValueKey('fb_delta_$keyName'),
          softWrap: true,
        ),
      ],
    ),
  );

  Widget _exposuresTab(FbEffectsSnapshot snap) {
    final tw = snap.threeWay;
    final filtered = tw != null
        ? filterFbDiffs(tw.exposureDiffs, controller.searchQuery)
        : const <FbExposureDiff>[];
    return Column(
      key: const ValueKey('fb_exposures_tab'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        AfTextField(
          key: const ValueKey('fb_search_input'),
          controller: searchController,
          label: 'Поиск по основанию или виду',
          onChanged: onSearchChanged,
        ),
        if (filtered.isEmpty)
          const AfCard(
            child: Text(
              'По текущему фильтру построчных расхождений не найдено.',
              softWrap: true,
            ),
          )
        else
          for (final diff in filtered) _diffRowCard(diff, prefix: 'list'),
      ],
    );
  }

  Widget _diffRowCard(FbExposureDiff diff, {required String prefix}) => AfCard(
    key: ValueKey('fb_diff_${prefix}_${diff.sourceFactRef}_${diff.kind}'),
    child: Wrap(
      spacing: 10,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          '${diff.sourceFactRef} · ${kFbExposureKindLabels[diff.kind] ?? diff.kind}'
          ' · лок. ${diff.localAmount} / ист. ${diff.donorAmount}'
          ' / дельта ${formatFbSignedKopecks(diff.delta)} коп.',
          softWrap: true,
        ),
        AfButton(
          key: ValueKey('fb_open_diff_${prefix}_${diff.sourceFactRef}'),
          focusNode: rowFocusFor(diff.sourceFactRef),
          primary: controller.selectedFactRef == diff.sourceFactRef,
          onPressed: () => onOpenDiffFact(diff),
          child: const Text('К основанию'),
        ),
      ],
    ),
  );

  Widget _openingsTab(FbEffectsSnapshot snap) {
    final filtered = filterFbOpenings(
      snap.openings,
      controller.reasonFilter,
      controller.searchQuery,
    );
    return Column(
      key: const ValueKey('fb_openings_tab'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        AfCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 8,
            children: [
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: [
                  AfButton(
                    key: const ValueKey('fb_reason_all'),
                    primary: controller.reasonFilter == 'all',
                    onPressed: () => onSelectReason('all'),
                    child: const Text('Все причины'),
                  ),
                  for (final code in kFbQuarantineReasons)
                    AfButton(
                      key: ValueKey('fb_reason_$code'),
                      primary: controller.reasonFilter == code,
                      onPressed: () => onSelectReason(code),
                      child: Text(kFbQuarantineReasonLabels[code] ?? code),
                    ),
                  AfButton(
                    key: const ValueKey('fb_reset_filters_btn'),
                    onPressed: onResetFilters,
                    child: const Text('Сбросить фильтры'),
                  ),
                ],
              ),
              AfTextField(
                key: const ValueKey('fb_openings_search_input'),
                controller: searchController,
                label: 'Поиск (fact ref, причина, позиция)',
                onChanged: onSearchChanged,
              ),
            ],
          ),
        ),
        if (filtered.isEmpty)
          const AfCard(
            child: Text('По выбранным фильтрам дел в карантине нет.', softWrap: true),
          )
        else
          for (final item in filtered)
            AfCard(
              key: ValueKey('fb_opening_${item.sourceFactRef}'),
              child: Wrap(
                spacing: 10,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    '${item.sourceFactRef} · H=${item.cursor}'
                    ' · ${kFbQuarantineReasonLabels[item.quarantineReasonCode] ?? item.quarantineReasonCode}'
                    ' · ${kFbResponsibleRoleLabels[item.responsibleRole] ?? item.responsibleRole}'
                    ' · ${item.assignedTo.isNotEmpty ? 'Назначено: ${item.assignedTo}' : 'Не назначено'}',
                    softWrap: true,
                  ),
                  AfButton(
                    key: ValueKey('fb_open_opening_${item.sourceFactRef}'),
                    focusNode: rowFocusFor(item.sourceFactRef),
                    primary: controller.selectedFactRef == item.sourceFactRef,
                    onPressed: () => onOpenOpeningFact(item),
                    child: const Text('К основанию'),
                  ),
                ],
              ),
            ),
      ],
    );
  }

  Widget _receiptsTab(FbEffectsSnapshot snap) => Column(
    key: const ValueKey('fb_receipts_tab'),
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 6,
    children: [
      if (snap.receipts.isEmpty)
        const AfCard(
          child: Text('Сохранённых квитанций для выбранного среза нет.', softWrap: true),
        )
      else
        for (var i = 0; i < snap.receipts.length; i++)
          Builder(
            builder: (_) {
              final rec = snap.receipts[i];
              final tag = rec.legacyTwoOfThree ? 'legacy' : 'v1';
              return AfCard(
                key: ValueKey('fb_receipt_${rec.cutoffCursor}_${rec.effectVersion}_$tag'),
                child: Wrap(
                  spacing: 10,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      '${rec.completenessLabel} · H=${rec.cutoffCursor}'
                      ' · v${rec.effectVersion} · правило ${rec.ruleVersion}'
                      ' · переход: ${rec.cutoverAllowed ? 'разрешён' : 'запрещён'}',
                      softWrap: true,
                    ),
                    AfButton(
                      key: ValueKey(
                        'fb_select_receipt_${rec.cutoffCursor}_${rec.effectVersion}_$tag',
                      ),
                      onPressed: () => onSelectReceipt(rec),
                      child: const Text('Открыть квитанцию'),
                    ),
                  ],
                ),
              );
            },
          ),
    ],
  );

  Widget _factDetailCard(FbSelectedFact fact, {required bool isNarrow}) {
    final attempt = controller.attemptFor(fact.factRef);
    final lockNewSubmit =
        controller.assignBusy ||
        attempt?.status == FbAttemptStatus.submitting ||
        attempt?.status == FbAttemptStatus.unknownOutcome;
    final draft = controller.draftFor(fact.factRef);

    return AfCard(
      key: ValueKey('fb_fact_detail_${fact.factRef}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfButton(
                key: const ValueKey('fb_back_from_fact_btn'),
                onPressed: onCloseFact,
                child: Text(isNarrow ? '← Назад к сверке' : 'Закрыть'),
              ),
              Text('Основание: ${fact.factRef}', softWrap: true),
            ],
          ),
          if (fact is FbSelectedDiff) ...[
            Text(
              'Вид: ${kFbExposureKindLabels[fact.item.kind] ?? fact.item.kind}',
              softWrap: true,
            ),
            Text('Локальная сумма: ${fact.item.localAmount} коп.', softWrap: true),
            Text('Сумма Billium: ${fact.item.donorAmount} коп.', softWrap: true),
            Text(
              'Дельта (локально − Billium): ${formatFbSignedKopecks(fact.item.delta)} коп.',
              softWrap: true,
            ),
          ] else if (fact is FbSelectedOpening) ...[
            Text('Позиция: ${fact.item.cursor}', softWrap: true),
            Text(
              'Причина: ${kFbQuarantineReasonLabels[fact.item.quarantineReasonCode] ?? fact.item.quarantineReasonCode}',
              softWrap: true,
            ),
            Text(
              'Ответственная роль: ${kFbResponsibleRoleLabels[fact.item.responsibleRole] ?? fact.item.responsibleRole}',
              softWrap: true,
            ),
            Text(
              'Влияние 62.01 / 62.02: ${fact.item.arDeltaMinor} / ${fact.item.cashDeltaMinor} коп.',
              softWrap: true,
            ),
            if (fact.item.assignedTo.isNotEmpty)
              Text(
                'Назначено: ${fact.item.assignedTo}',
                key: const ValueKey('fb_assigned_to'),
                softWrap: true,
              ),
            if (fact.item.caseId.isNotEmpty)
              Text(
                'Дело: ${fact.item.caseId}',
                key: const ValueKey('fb_case_id'),
                softWrap: true,
              ),
          ],
          const AfDivider(),
          const Text('Назначить на разбор', softWrap: true),
          if (!controller.canManage)
            const Text(
              kFbAssignForbiddenMessage,
              key: ValueKey('fb_assign_forbidden'),
              softWrap: true,
            )
          else ...[
            AfTextField(
              key: const ValueKey('fb_assignee_input'),
              controller: assigneeController,
              enabled: !lockNewSubmit,
              label: 'Ответственный',
              onChanged: (v) => onDraftChanged(assignee: v),
            ),
            AfTextField(
              key: const ValueKey('fb_note_input'),
              controller: noteController,
              enabled: !lockNewSubmit,
              label: 'Комментарий',
              onChanged: (v) => onDraftChanged(note: v),
            ),
            AfButton(
              key: const ValueKey('fb_assign_submit_btn'),
              primary: true,
              onPressed: lockNewSubmit || draft.assignee.trim().isEmpty
                  ? null
                  : onAssignCase,
              child: Text(
                controller.assignBusy ? 'Назначение…' : 'Назначить на разбор',
              ),
            ),
          ],
          if (attempt != null)
            AfCard(
              key: ValueKey('fb_attempt_${attempt.status.name}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    attempt.status == FbAttemptStatus.unknownOutcome
                        ? kFbUnknownOutcomeMessage
                        : attempt.message,
                    softWrap: true,
                  ),
                  Text('Ключ попытки: ${attempt.idempotencyKey}', softWrap: true),
                  if (attempt.caseId.isNotEmpty)
                    Text(
                      'Дело: ${attempt.caseId}',
                      key: const ValueKey('fb_receipt_case_id'),
                      softWrap: true,
                    ),
                  if (attempt.cmdReceiptId.isNotEmpty)
                    Text(
                      'Квитанция: ${attempt.cmdReceiptId}',
                      key: const ValueKey('fb_receipt_id'),
                      softWrap: true,
                    ),
                  if (attempt.effects.isNotEmpty)
                    Text(
                      'Эффектов: ${attempt.effects}',
                      key: const ValueKey('fb_receipt_effects'),
                      softWrap: true,
                    ),
                  if (attempt.status == FbAttemptStatus.unknownOutcome)
                    AfButton(
                      key: const ValueKey('fb_check_outcome_btn'),
                      onPressed: controller.checkingOutcome
                          ? null
                          : () => onCheckOutcome(fact.factRef),
                      child: const Text('Проверить исход команды'),
                    ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
