/// Owner five-section thin renderer for Flutter.
///
/// Registry, route parsing, and `deny_unresolved` resolution live in
/// `owner_navigation_registry.dart` (re-exported here for callers).
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../cockpit/af_owner_cockpit_view.dart';
import '../transport/aifina_transport.dart';
import 'owner_navigation_registry.dart';

export 'owner_navigation_registry.dart';

String _formatMoneySafe(Object? raw) {
  if (raw is! PersonaJson) return '';
  try {
    return MoneyDto.fromJson(raw).formatDisplay();
  } catch (_) {
    return '';
  }
}

final class _BoundSignal {
  const _BoundSignal({
    required this.key,
    required this.label,
    required this.value,
    required this.comparison,
    required this.scheduledDays,
    required this.intent,
  });

  final String key;
  final String label;
  final String value;
  final String comparison;
  final List<Object?> scheduledDays;
  final String intent;
}

List<_BoundSignal> _extractOwnerSignals(PersonaJson screen, OwnerNavItem item) {
  final document = screen['document'] as PersonaJson?;
  final schema = document?['schemaJson'] as PersonaJson?;
  final root = schema?['root'] as PersonaJson?;
  final bindings = screen['bindings'] as PersonaJson? ?? const <String, Object?>{};
  final labels = <String, String>{};
  if (root != null) {
    for (final node in screenNodes(root)) {
      final id = node['id'];
      final label = node['label'];
      if (id is String && label is String && label.isNotEmpty) {
        labels[id] = label;
      }
    }
  }
  final out = <_BoundSignal>[];
  for (final key in item.sourceBindings) {
    final raw = bindings[key];
    if (raw is! PersonaJson || raw['kind'] != 'AxfSignalData') continue;
    final days = raw['scheduledDays'];
    out.add(
      _BoundSignal(
        key: key,
        label: labels[key] ?? key,
        value: _formatMoneySafe(raw['value']),
        comparison: _formatMoneySafe(raw['comparison']),
        scheduledDays: days is List<Object?> ? days : const <Object?>[],
        intent: raw['intent'] is String ? raw['intent'] as String : 'neutral',
      ),
    );
  }
  return out;
}

List<_BoundSignal> _filterSignals(OwnerRouteKey routeKey, String filter, List<_BoundSignal> items) {
  if (routeKey == OwnerRouteKey.cash) {
    if (filter == 'receivables') {
      return items.where((s) => s.key == 'overdue_receivables').toList(growable: false);
    }
    if (filter == 'forecast_minimum' || filter == 'first_gap') {
      return items
          .where((s) => s.key == 'forecast_minimum' || s.key == 'free_cash')
          .toList(growable: false);
    }
  }
  return items;
}

/// Thin renderer for the five owner sections bound to `kOwnerNavItems`.
class AfOwnerSectionView extends StatelessWidget {
  const AfOwnerSectionView({
    super.key,
    required this.screen,
    required this.approvals,
    required this.activeKey,
    required this.filter,
    required this.activeDay,
    required this.searchController,
    required this.searchQuery,
    required this.searchResults,
    required this.navNotice,
    required this.canGoBack,
    required this.onSearchChanged,
    required this.onSearchSubmit,
    required this.onSelectSearch,
    required this.onBack,
    required this.onClearFilter,
    required this.onPrimary,
    required this.onRecover,
    this.headingFocus,
    this.primaryButtonFocus,
    this.snapshotId = '',
    this.asOfDay = '',
    this.currency = '',
    this.horizonDays = 30,
    this.permissionsVersion = '',
    this.onOpenDay,
    this.selectedDayTarget,
    this.daySnapshot,
    this.dayLoading = false,
    this.dayError = '',
    this.dayErrorSupportRef = '',
    this.daySnapshotMismatch = false,
    this.daySnapshotMissing = false,
    this.dayMissingInSnapshot = false,
    this.dayAuthDenied = false,
    this.dayReconciliationBasis,
    this.dayShowBreakdown = true,
    this.dayLastConfirmedVersion = '',
    this.onOpenDayBasis,
    this.onRequestDayAccess,
    this.originPeriod = '',
    this.signalFocusNodes,
    this.highlightedSignalId = '',
    this.selectedRowId = '',
    this.onSelectRow,
    this.rowFocusNodes,
    this.onRefreshDay,
    this.onRefreshAll,
    this.onBackToSignal,
    this.reconciliationBasis,
    this.lastConfirmedVersion = '',
    this.allowDeferralRequest = false,
    this.onOpenBasis,
    this.onRequestDeferral,
    this.deferralRowFocusNodes,
    this.deferralSlot,
    this.taxesSlot,
    this.approvalsState = OwnerApprovalsSourceState.available,
    this.approvalsError = '',
    this.approvalsSupportRef = '',
    this.onRetryApprovals,
    this.pendingRefusedRoute = '',
    this.onRetryRoute,
  });

  final PersonaJson screen;
  final List<PersonaJson> approvals;
  final OwnerRouteKey activeKey;
  final String filter;
  final String activeDay;
  final TextEditingController searchController;
  final String searchQuery;
  final List<OwnerSearchEntry> searchResults;
  final String navNotice;
  final bool canGoBack;
  final ValueChanged<String> onSearchChanged;
  final VoidCallback onSearchSubmit;
  final ValueChanged<OwnerSearchEntry> onSelectSearch;
  final VoidCallback onBack;
  final VoidCallback onClearFilter;
  final VoidCallback onPrimary;
  final VoidCallback onRecover;
  final FocusNode? headingFocus;
  final FocusNode? primaryButtonFocus;
  final String snapshotId;
  final String asOfDay;
  final String currency;
  final int horizonDays;
  final String permissionsVersion;
  final ValueChanged<OwnerDayDrilldownTarget>? onOpenDay;
  final OwnerDayDrilldownTarget? selectedDayTarget;
  final OwnerCashDaySnapshot? daySnapshot;
  final bool dayLoading;
  final String dayError;
  final String dayErrorSupportRef;
  final bool daySnapshotMismatch;
  final bool daySnapshotMissing;
  final bool dayMissingInSnapshot;
  final bool dayAuthDenied;
  final OwnerBankReconciliationBasis? dayReconciliationBasis;
  final bool dayShowBreakdown;
  final String dayLastConfirmedVersion;
  final ValueChanged<OwnerDayFlowLine>? onOpenDayBasis;
  final VoidCallback? onRequestDayAccess;
  final String originPeriod;
  final Map<String, FocusNode>? signalFocusNodes;
  final String highlightedSignalId;
  final String selectedRowId;
  final ValueChanged<String>? onSelectRow;
  final Map<String, FocusNode>? rowFocusNodes;
  final VoidCallback? onRefreshDay;
  final VoidCallback? onRefreshAll;
  final VoidCallback? onBackToSignal;
  final OwnerBankReconciliationBasis? reconciliationBasis;
  final String lastConfirmedVersion;
  final bool allowDeferralRequest;
  final ValueChanged<OwnerDayFlowLine>? onOpenBasis;
  final ValueChanged<OwnerDayFlowLine>? onRequestDeferral;
  final Map<String, FocusNode>? deferralRowFocusNodes;
  final Widget? deferralSlot;
  final Widget? taxesSlot;
  final OwnerApprovalsSourceState approvalsState;
  final String approvalsError;
  final String approvalsSupportRef;
  final VoidCallback? onRetryApprovals;
  final String pendingRefusedRoute;
  final VoidCallback? onRetryRoute;

  Widget _signalCard(_BoundSignal sig) {
    final isSelected = selectedRowId.isNotEmpty && selectedRowId == sig.key;
    final focusNode = rowFocusNodes?[sig.key];
    return Semantics(
      selected: isSelected,
      label: isSelected ? '${sig.intent} · Выбрано' : sig.intent,
      child: AfCard(
        key: ValueKey('owner_signal_${sig.key}'),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final title = Text(sig.label, softWrap: true);
            final value = Text(sig.value.isNotEmpty ? sig.value : '—', softWrap: true);
            final subtitle = Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (isSelected)
                  Text(
                    'Выбранная строка: ${sig.label}',
                    key: ValueKey('owner_selected_badge_${sig.key}'),
                    softWrap: true,
                  ),
                if (sig.comparison.isNotEmpty)
                  Text('База сравнения: ${sig.comparison}', softWrap: true),
                if (activeKey == OwnerRouteKey.taxes && sig.scheduledDays.isNotEmpty)
                  Text(
                    'Справочные дни: ${sig.scheduledDays.join(' / ')} '
                    '(подтверждённый календарь компании не подключён).',
                    key: const ValueKey('owner_tax_days'),
                    softWrap: true,
                  ),
                if (onSelectRow != null)
                  AfButton(
                    key: ValueKey('owner_select_row_${sig.key}'),
                    focusNode: focusNode,
                    selected: isSelected,
                    onPressed: () => onSelectRow!(sig.key),
                    child: Text(isSelected ? 'Выбрано' : 'Выбрать строку', softWrap: true),
                  ),
              ],
            );
            final stacked =
                constraints.maxWidth < 400 || MediaQuery.textScalerOf(context).scale(14) > 18;
            if (stacked) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [title, value, subtitle],
              );
            }
            return AfListTile(title: title, subtitle: subtitle, trailing: value);
          },
        ),
      ),
    );
  }

  Widget _approvalCard(PersonaJson item, int idx) {
    final proposal = item['proposal'] as PersonaJson? ?? const <String, Object?>{};
    final targetId = proposal['targetId']?.toString() ?? 'approval_$idx';
    final state = item['requestState']?.toString() ?? 'pending';
    final bucket = item['bucket']?.toString() ?? '';
    final preview = proposal['preview'] as PersonaJson?;
    final before = preview == null ? '' : _formatMoneySafe(preview['before']);
    final after = preview == null ? '' : _formatMoneySafe(preview['after']);
    final isSelected = selectedRowId.isNotEmpty && selectedRowId == targetId;
    final focusNode = rowFocusNodes?[targetId];
    return Semantics(
      selected: isSelected,
      child: AfCard(
        key: ValueKey('owner_approval_$targetId'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 4,
          children: [
            Text(targetId, softWrap: true),
            if (isSelected)
              Text(
                'Выбранная строка: $targetId',
                key: ValueKey('owner_selected_badge_$targetId'),
                softWrap: true,
              ),
            Text(bucket.isEmpty ? 'Состояние: $state' : 'Состояние: $state · $bucket', softWrap: true),
            if (before.isNotEmpty || after.isNotEmpty)
              Text('Было: $before · Станет: $after', softWrap: true),
            if (onSelectRow != null)
              AfButton(
                key: ValueKey('owner_select_row_$targetId'),
                focusNode: focusNode,
                selected: isSelected,
                onPressed: () => onSelectRow!(targetId),
                child: Text(isSelected ? 'Выбрано' : 'Выбрать заявку', softWrap: true),
              ),
          ],
        ),
      ),
    );
  }

  bool _isSelectedRowVisible(List<_BoundSignal> visibleSignals) {
    if (selectedRowId.isEmpty) return true;
    if (activeKey == OwnerRouteKey.cockpit) return true;
    if (activeKey == OwnerRouteKey.approvals) {
      if (approvalsState != OwnerApprovalsSourceState.available) return true;
      for (var i = 0; i < approvals.length; i++) {
        final proposal = approvals[i]['proposal'] as PersonaJson? ?? const <String, Object?>{};
        final targetId = proposal['targetId']?.toString() ?? 'approval_$i';
        if (targetId == selectedRowId) return true;
      }
      return false;
    }
    if (activeKey == OwnerRouteKey.pnl && (filter == 'sales' || filter == 'balance')) {
      return true;
    }
    return visibleSignals.any((s) => s.key == selectedRowId);
  }

  @override
  Widget build(BuildContext context) {
    final item = ownerNavByKey(activeKey);
    final rawSignals = _extractOwnerSignals(screen, item);
    final visibleSignals = _filterSignals(activeKey, filter, rawSignals);
    final trimmedQuery = searchQuery.trim();
    final isUnavailablePnlSlice =
        activeKey == OwnerRouteKey.pnl && (filter == 'sales' || filter == 'balance');
    return Semantics(
      container: true,
      label: '${item.label} (${item.screenId})',
      child: Column(
        key: ValueKey('owner_section_${item.routeKey.key}'),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          AfCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                AfTextField(
                  key: const ValueKey('owner_search_field'),
                  controller: searchController,
                  label: 'Поиск разделов владельца',
                  onChanged: onSearchChanged,
                  onEditingComplete: onSearchSubmit,
                ),
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  children: [
                    AfButton(
                      key: const ValueKey('owner_search_submit'),
                      onPressed: onSearchSubmit,
                      child: const Text('Перейти', softWrap: true),
                    ),
                  ],
                ),
                if (trimmedQuery.isNotEmpty && searchResults.isNotEmpty)
                  Wrap(
                    key: const ValueKey('owner_search_results'),
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      for (final entry in searchResults)
                        AfButton(
                          key: ValueKey('owner_search_pick_${entry.id}'),
                          onPressed: () => onSelectSearch(entry),
                          child: Text(
                            '${entry.label} · ${ownerNavByKey(entry.routeKey).label}',
                            softWrap: true,
                          ),
                        ),
                    ],
                  )
                else if (trimmedQuery.isNotEmpty)
                  Text(
                    'Нет доступного раздела по запросу «$trimmedQuery».',
                    key: const ValueKey('owner_search_empty'),
                    softWrap: true,
                  ),
              ],
            ),
          ),
          if (navNotice.isNotEmpty)
            AfCard(
              key: const ValueKey('owner_route_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(navNotice, softWrap: true),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('owner_route_recover'),
                        onPressed: onRecover,
                        child: Text('Вернуться к «${item.label}»', softWrap: true),
                      ),
                      if (pendingRefusedRoute.isNotEmpty && onRetryRoute != null)
                        AfButton(
                          key: const ValueKey('owner_route_retry'),
                          onPressed: onRetryRoute,
                          child: const Text('Повторить исходную ссылку', softWrap: true),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          AfCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 6,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    if (canGoBack)
                      AfButton(
                        key: const ValueKey('owner_back_btn'),
                        onPressed: onBack,
                        child: const Text('Назад', softWrap: true),
                      ),
                    if (headingFocus != null)
                      ListenableBuilder(
                        listenable: headingFocus!,
                        builder: (context, child) => AfFocusRing(
                          key: const ValueKey('owner_heading_focus_ring'),
                          focused: headingFocus!.hasPrimaryFocus,
                          child: child!,
                        ),
                        child: Focus(
                          focusNode: headingFocus,
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
                            child: Text(
                              item.label,
                              key: const ValueKey('owner_heading'),
                              softWrap: true,
                            ),
                          ),
                        ),
                      )
                    else
                      Text(
                        item.label,
                        key: const ValueKey('owner_heading'),
                        softWrap: true,
                      ),
                  ],
                ),
                Text('Экран: ${item.screenId}', key: const ValueKey('owner_screen_id'), softWrap: true),
                Text('Источник: ${item.sourceLabel}', key: const ValueKey('owner_source'), softWrap: true),
                if (filter.isNotEmpty)
                  Wrap(
                    key: const ValueKey('owner_filter_bar'),
                    spacing: 8,
                    runSpacing: 6,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text('Фильтр: ${ownerFilterLabel(filter)}', softWrap: true),
                      AfButton(
                        key: const ValueKey('owner_filter_clear'),
                        onPressed: onClearFilter,
                        child: const Text('Сбросить фильтр', softWrap: true),
                      ),
                    ],
                  ),
                Text(item.content, softWrap: true),
                AfButton(
                  key: ValueKey('owner_primary_${item.primary.actionId}'),
                  focusNode: primaryButtonFocus,
                  primary: true,
                  onPressed: onPrimary,
                  child: Text(ownerPrimaryLabel(item, activeDay), softWrap: true),
                ),
              ],
            ),
          ),
          if (selectedRowId.isNotEmpty && !_isSelectedRowVisible(visibleSignals))
            AfCard(
              key: const ValueKey('owner_missing_row_notice'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    'Выбранная строка «$selectedRowId» больше не отображается. Автоподмена не выполнялась.',
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('owner_missing_row_reset_filter'),
                    onPressed: onClearFilter,
                    child: const Text('Сбросить фильтр', softWrap: true),
                  ),
                ],
              ),
            ),
          if (activeKey == OwnerRouteKey.cockpit) ...[
            AfOwnerCockpitView(
              screen: screen,
              snapshotId: snapshotId,
              asOfDay: asOfDay,
              currency: currency,
              horizonDays: horizonDays,
              permissionsVersion: permissionsVersion,
              onOpenDay: onOpenDay,
              signalFocusNodes: signalFocusNodes,
              highlightedSignalId: highlightedSignalId,
            ),
            if (rawSignals.isEmpty)
              if (onRefreshAll != null)
                AfButton(
                  key: const ValueKey('owner_empty_check_sources'),
                  onPressed: onRefreshAll,
                  child: Text(item.whenEmpty, softWrap: true),
                )
              else
                Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.cash) ...[
            if (filter == 'calendar')
              const Text(
                'Календарь платежей на основе подтверждённых источников. '
                'Справочные дни резерва требуют проверки календаря.',
                key: ValueKey('owner_calendar_note'),
                softWrap: true,
              ),
            if (onOpenDay != null)
              Builder(
                builder: (_) {
                  final targets = extractOwnerDayTargets(
                    screen,
                    fallbackSnapshotId: snapshotId,
                    fallbackAsOfDay: asOfDay,
                    fallbackCurrency: currency,
                    fallbackHorizonDays: horizonDays,
                    fallbackPermissionsVersion: permissionsVersion,
                  )['forecast_minimum'];
                  if (targets == null || targets.isEmpty) return const SizedBox.shrink();
                  return Wrap(
                    key: const ValueKey('owner_cash_day_switches'),
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      for (final target in targets)
                        AfButton(
                          key: ValueKey('owner_cash_pick_${target.kind}_${target.day}'),
                          primary: activeDay == target.day,
                          onPressed: () => onOpenDay!(target),
                          child: Text(target.buttonLabel, softWrap: true),
                        ),
                    ],
                  );
                },
              ),
            if (selectedDayTarget != null || dayLoading || dayError.isNotEmpty || daySnapshot != null)
              AfOwnerDayPaymentsView(
                selectedDay: activeDay,
                target: selectedDayTarget,
                snapshot: daySnapshot,
                loading: dayLoading,
                error: dayError,
                errorSupportRef: dayErrorSupportRef,
                snapshotMismatch: daySnapshotMismatch,
                snapshotMissing: daySnapshotMissing,
                dayMissing: dayMissingInSnapshot,
                authDenied: dayAuthDenied,
                reconciliationBasis: dayReconciliationBasis ?? reconciliationBasis,
                showBreakdown: dayShowBreakdown,
                lastConfirmedVersion: dayLastConfirmedVersion.isNotEmpty
                    ? dayLastConfirmedVersion
                    : lastConfirmedVersion,
                onOpenBasis: onOpenDayBasis ?? onOpenBasis,
                onRequestAccess: onRequestDayAccess,
                originPeriod: originPeriod,
                allowDeferralRequest: allowDeferralRequest,
                onRequestDeferral: onRequestDeferral,
                rowFocusNodes: deferralRowFocusNodes,
                deferralSlot: deferralSlot,
                onRefreshDay: onRefreshDay,
                onRefreshAll: onRefreshAll,
                onBackToSignal: onBackToSignal,
              ),
            for (final sig in visibleSignals) _signalCard(sig),
            if (visibleSignals.isEmpty) Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.taxes) ...[
            if (taxesSlot != null) taxesSlot!,
            for (final sig in rawSignals) _signalCard(sig),
            if (rawSignals.isEmpty && taxesSlot == null)
              if (onRefreshAll != null)
                AfButton(
                  key: const ValueKey('owner_empty_check_calendar'),
                  onPressed: onRefreshAll,
                  child: Text(item.whenEmpty, softWrap: true),
                )
              else
                Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.pnl) ...[
            if (isUnavailablePnlSlice)
              AfCard(
                key: const ValueKey('owner_pnl_note'),
                child: Column(
                  key: const ValueKey('owner_filter_unavailable'),
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    Text(
                      'Источник для среза «${ownerFilterLabel(filter)}» недоступен в текущем профиле. '
                      'Показатель «Прибыль MTD» не подменяет данные по '
                      '${filter == 'sales' ? 'продажам' : 'балансу'}.',
                      softWrap: true,
                    ),
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        AfButton(
                          key: const ValueKey('owner_filter_unavailable_clear'),
                          onPressed: onClearFilter,
                          child: const Text('Вернуться к «Прибыль»', softWrap: true),
                        ),
                        if (canGoBack)
                          AfButton(
                            onPressed: onBack,
                            child: const Text('Назад', softWrap: true),
                          ),
                      ],
                    ),
                  ],
                ),
              )
            else ...[
              for (final sig in rawSignals) _signalCard(sig),
              if (rawSignals.isEmpty)
                if (onRefreshAll != null)
                  AfButton(
                    key: const ValueKey('owner_empty_change_period'),
                    onPressed: onRefreshAll,
                    child: Text(item.whenEmpty, softWrap: true),
                  )
                else
                  Text(item.whenEmpty, softWrap: true),
            ],
          ] else if (activeKey == OwnerRouteKey.approvals) ...[
            if (approvalsState == OwnerApprovalsSourceState.unavailable)
              AfCard(
                key: const ValueKey('owner_approvals_unavailable'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    Text(
                      approvalsError.isNotEmpty
                          ? 'Получатель очереди согласований недоступен ($approvalsError). Пустая очередь не подставляется.'
                          : 'Получатель очереди согласований не подключён в текущем ответе (GET /api/v1/personas/approvals). Пустая очередь не подставляется.',
                      softWrap: true,
                    ),
                    if (approvalsSupportRef.isNotEmpty)
                      Text('Код обращения · $approvalsSupportRef', softWrap: true),
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        if (onRetryApprovals != null)
                          AfButton(
                            key: const ValueKey('owner_approvals_retry'),
                            onPressed: onRetryApprovals,
                            child: const Text('Повторить загрузку', softWrap: true),
                          ),
                        if (canGoBack)
                          AfButton(
                            onPressed: onBack,
                            child: const Text('Назад', softWrap: true),
                          ),
                      ],
                    ),
                  ],
                ),
              )
            else if (approvalsState == OwnerApprovalsSourceState.denied)
              AfCard(
                key: const ValueKey('owner_approvals_denied'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    Text(
                      approvalsError.isNotEmpty
                          ? 'Доступ к очереди согласований отклонён ($approvalsError).'
                          : 'Доступ к очереди согласований отклонён для текущей роли.',
                      softWrap: true,
                    ),
                    if (approvalsSupportRef.isNotEmpty)
                      Text('Код обращения · $approvalsSupportRef', softWrap: true),
                    if (canGoBack)
                      AfButton(
                        onPressed: onBack,
                        child: const Text('Назад', softWrap: true),
                      ),
                  ],
                ),
              )
            else if (approvalsState == OwnerApprovalsSourceState.unknown)
              const Text('Загрузка очереди согласований…', softWrap: true)
            else ...[
              for (var i = 0; i < approvals.length; i++) _approvalCard(approvals[i], i),
              if (approvals.isEmpty) Text(item.whenEmpty, softWrap: true),
            ],
          ],
        ],
      ),
    );
  }
}

/// Explicit closed state rendered when `navSections` is empty or contains only unknown keys.
class OwnerNoAllowedSectionsCard extends StatelessWidget {
  const OwnerNoAllowedSectionsCard({
    super.key,
    required this.notice,
    required this.onRetry,
    required this.onOpenHelp,
    this.pendingRefusedRoute = '',
    this.onRetryRoute,
  });

  final String notice;
  final VoidCallback onRetry;
  final VoidCallback onOpenHelp;
  final String pendingRefusedRoute;
  final VoidCallback? onRetryRoute;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('owner_no_allowed_sections'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('Разделы руководителя недоступны', softWrap: true),
        Text(notice, key: const ValueKey('owner_route_error'), softWrap: true),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('owner_no_sections_retry'),
              onPressed: onRetry,
              child: const Text('Повторить', softWrap: true),
            ),
            if (pendingRefusedRoute.isNotEmpty && onRetryRoute != null)
              AfButton(
                key: const ValueKey('owner_route_retry'),
                onPressed: onRetryRoute,
                child: const Text('Повторить исходную ссылку', softWrap: true),
              ),
            AfButton(
              key: const ValueKey('owner_no_sections_help'),
              onPressed: onOpenHelp,
              child: const Text('Локальная помощь', softWrap: true),
            ),
          ],
        ),
      ],
    ),
  );
}

/// Explicit unavailability notice rendered inside the side panel when a section's
/// primary command has no live recipient in the current profile.
class OwnerActionUnavailableCard extends StatelessWidget {
  const OwnerActionUnavailableCard({
    super.key,
    required this.actionLabel,
    required this.reason,
    required this.returnLabel,
    required this.onReturn,
  });

  final String actionLabel;
  final String reason;
  final String returnLabel;
  final VoidCallback onReturn;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('owner_action_unavailable'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text('Команда «$actionLabel» недоступна', softWrap: true),
        Text(reason, softWrap: true),
        AfButton(
          key: const ValueKey('owner_action_unavailable_back'),
          onPressed: onReturn,
          child: Text(returnLabel, softWrap: true),
        ),
      ],
    ),
  );
}

/// Read-only approval review drawer for the owner section.
class OwnerApprovalReviewCard extends StatelessWidget {
  const OwnerApprovalReviewCard({
    super.key,
    required this.approvals,
    required this.whenEmpty,
    this.approvalsState = OwnerApprovalsSourceState.available,
    this.approvalsError = '',
    this.approvalsSupportRef = '',
    this.onRetryApprovals,
    this.onReturn,
  });

  final List<PersonaJson> approvals;
  final String whenEmpty;
  final OwnerApprovalsSourceState approvalsState;
  final String approvalsError;
  final String approvalsSupportRef;
  final VoidCallback? onRetryApprovals;
  final VoidCallback? onReturn;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('owner_review_panel'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('Согласования (только просмотр)', softWrap: true),
        if (approvalsState == OwnerApprovalsSourceState.unavailable ||
            approvalsState == OwnerApprovalsSourceState.denied) ...[
          Text(
            approvalsState == OwnerApprovalsSourceState.denied
                ? 'Доступ к очереди согласований отклонён${approvalsError.isNotEmpty ? ' ($approvalsError)' : ''}.'
                : 'Получатель очереди согласований недоступен${approvalsError.isNotEmpty ? ' ($approvalsError)' : ''}. Пустая очередь не подставляется.',
            key: ValueKey(
              approvalsState == OwnerApprovalsSourceState.denied
                  ? 'owner_review_denied'
                  : 'owner_review_unavailable',
            ),
            softWrap: true,
          ),
          if (approvalsSupportRef.isNotEmpty)
            Text('Код обращения · $approvalsSupportRef', softWrap: true),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (approvalsState == OwnerApprovalsSourceState.unavailable && onRetryApprovals != null)
                AfButton(
                  key: const ValueKey('owner_review_retry'),
                  onPressed: onRetryApprovals,
                  child: const Text('Повторить загрузку', softWrap: true),
                ),
              if (onReturn != null)
                AfButton(
                  key: const ValueKey('owner_review_back'),
                  onPressed: onReturn,
                  child: const Text('Вернуться к «Согласования»', softWrap: true),
                ),
            ],
          ),
        ] else if (approvalsState == OwnerApprovalsSourceState.unknown)
          const Text('Загрузка очереди согласований…', softWrap: true)
        else if (approvals.isEmpty)
          Text(whenEmpty, softWrap: true)
        else
          for (var i = 0; i < approvals.length; i++)
            Builder(
              builder: (_) {
                final item = approvals[i];
                final proposal = item['proposal'] as PersonaJson? ?? const <String, Object?>{};
                final targetId = proposal['targetId']?.toString() ?? 'approval_$i';
                final state = item['requestState']?.toString() ?? 'pending';
                final bucket = item['bucket']?.toString() ?? '';
                final preview = proposal['preview'] as PersonaJson?;
                final before = preview == null ? '' : _formatMoneySafe(preview['before']);
                final after = preview == null ? '' : _formatMoneySafe(preview['after']);
                return AfCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 4,
                    children: [
                      Text(targetId, softWrap: true),
                      Text(
                        bucket.isEmpty ? 'Состояние: $state' : 'Состояние: $state · $bucket',
                        softWrap: true,
                      ),
                      if (before.isNotEmpty || after.isNotEmpty)
                        Text('Было: $before · Станет: $after', softWrap: true),
                    ],
                  ),
                );
              },
            ),
      ],
    ),
  );
}
