/// Thin Flutter view for «Группа компаний → Показать состав» (B53a).
///
/// Uses strictly `package:aifina_ui/aifina_ui.dart` (0 Material, 0 Cupertino,
/// 0 `double`/`num` for money, 0 business logic). All stateful lifecycle lives in
/// [HoldingConsolidationController] outside this widget tree.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'holding_consolidation_controller.dart';
import 'holding_consolidation_models.dart';

class HoldingConsolidationView extends StatelessWidget {
  const HoldingConsolidationView({
    super.key,
    required this.controller,
    required this.isWide,
    required this.rowFocusNodes,
    required this.onShowComposition,
    required this.onNewSnapshot,
    required this.onNextPage,
    required this.onDirectionSelected,
    required this.onPageSizeSelected,
    required this.onOpenLine,
    required this.onOpenPair,
    required this.onReturnToLine,
    required this.onBack,
    required this.onRollback,
    required this.onMoveFocus,
  });

  final HoldingConsolidationController controller;
  final bool isWide;
  final Map<String, FocusNode> rowFocusNodes;
  final VoidCallback onShowComposition;
  final VoidCallback onNewSnapshot;
  final VoidCallback onNextPage;
  final ValueChanged<String> onDirectionSelected;
  final ValueChanged<int> onPageSizeSelected;
  final ValueChanged<String> onOpenLine;
  final void Function(String pairId, String fromLineId) onOpenPair;
  final ValueChanged<String> onReturnToLine;
  final VoidCallback onBack;
  final VoidCallback onRollback;
  final ValueChanged<int> onMoveFocus;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final showSplit = isWide;
    final showList = showSplit || c.narrowPane == HoldingNarrowPane.list;
    final showRowDetail = !showSplit && c.narrowPane == HoldingNarrowPane.rowDetail;
    final showPairDetail = !showSplit && c.narrowPane == HoldingNarrowPane.pairDetail;

    return PopScope(
      canPop: showSplit || c.narrowPane == HoldingNarrowPane.list,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop && !showSplit && c.narrowPane != HoldingNarrowPane.list) {
          onBack();
        }
      },
      child: CallbackShortcuts(
        bindings: <ShortcutActivator, VoidCallback>{
          const SingleActivator(LogicalKeyboardKey.escape): () {
            if (!showSplit && c.narrowPane != HoldingNarrowPane.list) {
              onBack();
            } else if (c.activePairId.isNotEmpty) {
              onReturnToLine(c.pendingReturnLineId);
            }
          },
          const SingleActivator(LogicalKeyboardKey.arrowDown): () => onMoveFocus(1),
          const SingleActivator(LogicalKeyboardKey.arrowUp): () => onMoveFocus(-1),
        },
        child: Focus(
          debugLabel: 'holding_consolidation_root',
          child: Column(
            key: const ValueKey('holding_consolidation_root'),
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _header(context, c),
              const SizedBox(height: 8),
              _controls(c),
              if (c.notice.isNotEmpty) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('holding_notice_banner'),
                  child: Text(c.notice, softWrap: true),
                ),
              ],
              if (c.status == HoldingViewStatus.incompatible && c.failure != null) ...[
                const SizedBox(height: 8),
                _failureCard(
                  key: const ValueKey('holding_incompatible_banner'),
                  title: 'Несовместимая версия клиента',
                  failure: c.failure!,
                ),
              ] else if (c.status == HoldingViewStatus.sessionExpired && c.failure != null) ...[
                const SizedBox(height: 8),
                _failureCard(
                  key: const ValueKey('holding_session_expired_banner'),
                  title: 'Сессия истекла',
                  failure: c.failure!,
                  actionLabel: 'Повторить после входа',
                  onAction: onNewSnapshot,
                ),
              ] else if (c.status == HoldingViewStatus.error && c.failure != null) ...[
                const SizedBox(height: 8),
                _failureCard(
                  key: ValueKey(
                    c.failure!.isPerimeterUnavailable
                        ? 'holding_perimeter_unavailable_banner'
                        : c.failure!.isForbidden
                            ? 'holding_forbidden_banner'
                            : 'holding_error_banner',
                  ),
                  title: c.failure!.isPerimeterUnavailable
                      ? 'Периметр консолидации недоступен в профиле'
                      : c.failure!.isForbidden
                          ? 'Доступ запрещён или отозван'
                          : c.failure!.isCursorInvalid
                              ? 'Старое продолжение недействительно'
                              : 'Ошибка чтения состава группы',
                  failure: c.failure!,
                  actionLabel: c.failure!.isPerimeterUnavailable
                      ? null
                      : 'Запросить новый снимок',
                  onAction: c.failure!.isPerimeterUnavailable ? null : onNewSnapshot,
                ),
              ],
              if (c.status == HoldingViewStatus.loading) ...[
                const SizedBox(height: 8),
                const AfCard(
                  key: ValueKey('holding_loading_banner'),
                  child: Text('Загрузка состава группы…'),
                ),
              ],
              if (c.disclosureOpen && c.envelope != null) ...[
                const SizedBox(height: 8),
                _envelopeBanners(c.envelope!),
                const SizedBox(height: 8),
                _currencyCards(c.envelope!),
                const SizedBox(height: 8),
                _perimeterCards(c.envelope!),
                const SizedBox(height: 8),
                if (showSplit)
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Expanded(flex: 3, child: _rowsList(c, c.envelope!)),
                      const SizedBox(width: 12),
                      Expanded(flex: 2, child: _inspector(c, c.envelope!)),
                    ],
                  )
                else if (showList)
                  _rowsList(c, c.envelope!)
                else if (showRowDetail)
                  _narrowRowDetail(c, c.envelope!)
                else if (showPairDetail)
                  _narrowPairDetail(c, c.envelope!),
              ] else if (c.status == HoldingViewStatus.idle) ...[
                const SizedBox(height: 8),
                const AfCard(
                  key: ValueKey('holding_idle_prompt'),
                  child: Text(
                    'Нажмите «Показать состав», чтобы загрузить снимок группы компаний с проверкой прав.',
                    softWrap: true,
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Widget _header(BuildContext context, HoldingConsolidationController c) {
    final env = c.envelope;
    return AfCard(
      child: Wrap(
        spacing: 8,
        runSpacing: 8,
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const AfHeading('Группа компаний'),
              Text(
                'Период: ${c.postingPeriod}'
                '${c.asOfDate.isNotEmpty ? ' · Дата: ${c.asOfDate}' : ''}'
                ' · Направление: ${c.directionId.isEmpty ? 'все доступные' : c.directionId}'
                ' · Группировка: ${c.grouping}',
                key: const ValueKey('holding_scope_meta'),
                softWrap: true,
              ),
              if (c.policyEpoch > 0 || c.attemptKey.isNotEmpty || c.lastConfirmedVersion != null)
                Text(
                  'Права: p${c.policyEpoch}'
                  '${c.attemptKey.isNotEmpty ? ' · Попытка: ${c.attemptKey}' : ''}'
                  '${c.lastConfirmedVersion != null ? ' · Подтв. версия: ${c.lastConfirmedVersion}' : ''}'
                  '${c.lastRecoveryMs != null ? ' · Восст.: ${c.lastRecoveryMs} мс' : ''}',
                  key: const ValueKey('holding_version_meta'),
                  softWrap: true,
                ),
              if (env != null)
                Text(
                  'Игнорировано подытогов: ${env.ignoredSubtotalCount}'
                  ' · Уникальных пар: ${env.deduplicatedPairCount}'
                  ' · Записей (эффектов): ${c.writeEffectCount}',
                  key: const ValueKey('holding_recon_meta'),
                  softWrap: true,
                ),
            ],
          ),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              AfButton(
                key: const ValueKey('holding_show_composition_btn'),
                primary: true,
                onPressed: onShowComposition,
                child: const Text('Показать состав'),
              ),
              AfButton(
                key: const ValueKey('holding_new_snapshot_btn'),
                onPressed: onNewSnapshot,
                child: const Text('Новый снимок'),
              ),
              if (env != null)
                AfButton(
                  key: const ValueKey('holding_rollback_btn'),
                  onPressed: onRollback,
                  child: const Text('Снять итог'),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _controls(HoldingConsolidationController c) => Wrap(
    spacing: 8,
    runSpacing: 8,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      AfFilterChip(
        key: const ValueKey('holding_dir_all'),
        selected: c.directionId.isEmpty,
        label: const Text('Все доступные'),
        onSelected: (_) => onDirectionSelected(''),
      ),
      for (final dir in c.allowedDirections)
        AfFilterChip(
          key: ValueKey('holding_dir_$dir'),
          selected: c.directionId == dir,
          label: Text('Направление $dir'),
          onSelected: (_) => onDirectionSelected(dir),
        ),
      const Text('Страница:'),
      for (final size in kAllowedHoldingPageSizes)
        AfButton(
          key: ValueKey('holding_page_size_$size'),
          selected: c.pageSize == size,
          onPressed: () => onPageSizeSelected(size),
          child: Text('$size'),
        ),
    ],
  );

  Widget _failureCard({
    required Key key,
    required String title,
    required HoldingFailureInfo failure,
    String? actionLabel,
    VoidCallback? onAction,
  }) => AfCard(
    key: key,
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AfHeading(title),
        Text(failure.message, softWrap: true),
        if (failure.hint != null) Text(failure.hint!, softWrap: true),
        if (failure.supportedServerEntry != null)
          Text('Поддерживаемый вход: ${failure.supportedServerEntry}', softWrap: true),
        Text('Код: ${failure.code} (HTTP ${failure.status})', softWrap: true),
        if (actionLabel != null && onAction != null) ...[
          const SizedBox(height: 8),
          AfButton(
            key: const ValueKey('holding_failure_action_btn'),
            onPressed: onAction,
            child: Text(actionLabel),
          ),
        ],
      ],
    ),
  );

  Widget _envelopeBanners(HoldingConsolidatedEnvelope env) {
    final banners = <Widget>[];
    if (env.scope.emptyKind == HoldingEmptyKind.forbidden) {
      banners.add(
        const AfCard(
          key: ValueKey('holding_forbidden'),
          child: Text('Доступ запрещён или отозван. Состав, имена и суммы скрыты.', softWrap: true),
        ),
      );
    } else if (env.scope.emptyKind == HoldingEmptyKind.confirmedEmpty) {
      banners.add(
        const AfCard(
          key: ValueKey('holding_confirmed_empty'),
          child: Text(
            'Подтверждённая пустота: за выбранный период данных нет. Валюта не подставляется.',
            softWrap: true,
          ),
        ),
      );
    }
    if (env.isRestricted) {
      banners.add(
        const AfCard(
          key: ValueKey('holding_restricted_banner'),
          child: Text(
            'Доступный состав явно ограничен правами. Скрытые компании, суммы и разности не отображаются. Для полного состава нужен новый запрос с полными правами.',
            softWrap: true,
          ),
        ),
      );
    }
    if (env.scope.reason != null) {
      banners.add(
        AfCard(
          key: const ValueKey('holding_incomplete_banner'),
          child: Text(
            '${env.scope.reason!.labelRu}'
            '${env.hint != null ? '\n${env.hint}' : ''}',
            softWrap: true,
          ),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var i = 0; i < banners.length; i++) ...[
          if (i > 0) const SizedBox(height: 6),
          banners[i],
        ],
      ],
    );
  }

  Widget _currencyCards(HoldingConsolidatedEnvelope env) {
    if (env.currencies.isEmpty) {
      return const AfCard(
        key: ValueKey('holding_no_currencies'),
        child: Text('Валютные итоги отсутствуют — валюта по умолчанию не подставляется.'),
      );
    }
    final keys = env.currencies.keys.toList()..sort();
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      children: [
        for (final code in keys)
          _singleCurrencyCard(code, env.currencies[code]!, env.ignoredSubtotalCount),
      ],
    );
  }

  Widget _singleCurrencyCard(String code, HoldingCurrencyTotal total, int ignoredSubtotals) =>
      AfCard(
        key: ValueKey('holding_currency_card_$code'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                AfBadge(code),
                const SizedBox(width: 6),
                Text(total.complete ? 'Снимок полон' : 'Итог удержан'),
              ],
            ),
            Text('До исключения: ${formatHoldingMoney(total.preElimTotal)}'),
            Text('Исключение оборота: ${formatHoldingMoney(total.elimTotal)}'),
            Text('Итого: ${formatHoldingMoney(total.consolidatedTotal)}'),
            if (ignoredSubtotals > 0)
              Text('Подытоги не прибавлены: $ignoredSubtotals'),
            if (total.incompleteReason != null)
              Text(total.incompleteReason!.labelRu, softWrap: true),
          ],
        ),
      );

  Widget _perimeterCards(HoldingConsolidatedEnvelope env) => Wrap(
    spacing: 8,
    runSpacing: 8,
    children: [
      AfCard(
        key: const ValueKey('holding_included_companies'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Вошедшие компании'),
            if (env.includedCompanies.isEmpty)
              const Text('Нет данных')
            else
              for (final co in env.includedCompanies)
                Text('${co.title} (${co.orgId})', softWrap: true),
          ],
        ),
      ),
      AfCard(
        key: const ValueKey('holding_excluded_companies'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Разрешённые исключения из периметра'),
            if (env.explainedExclusions.isEmpty)
              const Text('Исключений нет')
            else
              for (final ex in env.explainedExclusions)
                Text('${ex.orgId}: ${ex.reasonLabelRu} (${ex.basis})', softWrap: true),
          ],
        ),
      ),
    ],
  );

  Widget _rowsList(HoldingConsolidationController c, HoldingConsolidatedEnvelope env) {
    final hasNext = env.scope.cursor != null && env.scope.cursor!.isNotEmpty && env.scope.cursorValid;
    return AfCard(
      key: const ValueKey('holding_rows_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text('Детализация (строк на странице: ${env.rows.length})'),
          const SizedBox(height: 6),
          if (env.rows.isEmpty)
            const Text('Строк для отображения нет.')
          else
            for (final row in env.rows) ...[
              _rowTile(c, row),
              const SizedBox(height: 4),
            ],
          if (hasNext) ...[
            const SizedBox(height: 8),
            AfButton(
              key: const ValueKey('holding_next_page_btn'),
              onPressed: onNextPage,
              child: const Text('Следующая страница'),
            ),
          ],
        ],
      ),
    );
  }

  Widget _rowTile(HoldingConsolidationController c, HoldingDetailRow row) {
    final node = rowFocusNodes.putIfAbsent(
      row.lineId,
      () => FocusNode(debugLabel: 'holding_row_${row.lineId}'),
    );
    final selected = c.activeLineId == row.lineId;
    final amountText = row.amount != null
        ? formatHoldingMoney(row.amount)
        : (row.currency == null ? 'Валюта неизвестна' : '—');
    return ListenableBuilder(
      listenable: node,
      builder: (context, _) => AfFocusRing(
        focused: node.hasFocus,
        child: AfCard(
          key: ValueKey('holding_row_${row.lineId}'),
          child: Wrap(
            spacing: 6,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfButton(
                key: ValueKey('holding_open_row_${row.lineId}'),
                focusNode: node,
                selected: selected,
                onPressed: () => onOpenLine(row.lineId),
                child: Text(
                  '${row.lineId}'
                  '${row.orgTitle != null ? ' · ${row.orgTitle}' : (row.orgId != null ? ' · ${row.orgId}' : '')}'
                  '${row.directionId != null ? ' · ${row.directionId}' : ''}'
                  ' · $amountText',
                  softWrap: true,
                ),
              ),
              for (final pairId in row.linkedPairIds)
                AfButton(
                  key: ValueKey('holding_open_pair_${row.lineId}_$pairId'),
                  onPressed: () => onOpenPair(pairId, row.lineId),
                  child: Text('Пара $pairId'),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _inspector(HoldingConsolidationController c, HoldingConsolidatedEnvelope env) {
    final pair = c.activePair;
    if (pair != null) {
      return _pairCard(pair);
    }
    final row = c.activeRow;
    if (row != null) {
      return _rowDetailCard(row, env);
    }
    return const AfCard(
      key: ValueKey('holding_inspector_empty'),
      child: Text('Выберите строку или пару исключения, чтобы открыть детали.'),
    );
  }

  Widget _narrowRowDetail(HoldingConsolidationController c, HoldingConsolidatedEnvelope env) {
    final row = c.activeRow;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AfButton(
          key: const ValueKey('holding_back_btn'),
          onPressed: onBack,
          child: const Text('Назад к составу'),
        ),
        const SizedBox(height: 8),
        if (row != null)
          _rowDetailCard(row, env)
        else
          const AfCard(child: Text('Выбранная строка недоступна.')),
      ],
    );
  }

  Widget _narrowPairDetail(HoldingConsolidationController c, HoldingConsolidatedEnvelope env) {
    final pair = c.activePair;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AfButton(
          key: const ValueKey('holding_back_btn'),
          onPressed: onBack,
          child: const Text('Назад к строке'),
        ),
        const SizedBox(height: 8),
        if (pair != null)
          _pairCard(pair)
        else
          const AfCard(child: Text('Выбранная пара исключения недоступна.')),
      ],
    );
  }

  Widget _rowDetailCard(HoldingDetailRow row, HoldingConsolidatedEnvelope env) => AfCard(
    key: ValueKey('holding_row_detail_${row.lineId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AfHeading('Строка ${row.lineId}'),
        if (row.orgTitle != null || row.orgId != null)
          Text('Компания: ${row.orgTitle ?? row.orgId}'),
        if (row.directionId != null) Text('Направление: ${row.directionId}'),
        if (row.account != null) Text('Счёт: ${row.account}'),
        if (row.occurredOn != null) Text('Дата: ${row.occurredOn}'),
        if (row.level != null) Text('Уровень: ${row.level}'),
        Text(
          'Сумма: ${row.amount != null ? formatHoldingMoney(row.amount) : 'Валюта неизвестна'}',
        ),
        for (final pairId in row.linkedPairIds) ...[
          const SizedBox(height: 6),
          AfButton(
            key: ValueKey('holding_detail_open_pair_$pairId'),
            onPressed: () => onOpenPair(pairId, row.lineId),
            child: Text('Открыть пару $pairId'),
          ),
        ],
        if (env.pairs.isNotEmpty && row.linkedPairIds.isEmpty) ...[
          const SizedBox(height: 6),
          const Text('Связанных пар нет.'),
        ],
      ],
    ),
  );

  Widget _pairCard(HoldingPairSummary pair) => AfCard(
    key: ValueKey('holding_pair_detail_${pair.pairId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AfHeading('Пара ${pair.pairId}'),
        Text('Участники: ${pair.memberA} ↔ ${pair.memberB}'),
        Text('Статус: ${pair.statusLabelRu}'),
        Text('Валюта: ${pair.currency.isEmpty ? 'неизвестна' : pair.currency}'),
        Text('Корректировка: ${formatHoldingMoney(pair.adjustment)}'),
        const SizedBox(height: 8),
        for (final lineId in pair.sourceLineIds) ...[
          AfButton(
            key: ValueKey('holding_pair_return_$lineId'),
            onPressed: () => onReturnToLine(lineId),
            child: Text('Вернуться к строке $lineId'),
          ),
          const SizedBox(height: 4),
        ],
      ],
    ),
  );
}
