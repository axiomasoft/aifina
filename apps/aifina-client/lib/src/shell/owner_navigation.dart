/// Owner five-section navigation registry and thin section renderer for Flutter.
///
/// Mirrors `contracts/aifina-navigation.draft.json` (`role: "owner"`,
/// `runtimePolicy: "deny_unresolved"`) and `apps/aifina-web/src/shell/ownerNavigation.ts`.
/// Business decisions and authorization remain on the provider side.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../cockpit/af_owner_cockpit_view.dart';
import '../transport/aifina_transport.dart';

enum OwnerRouteKey {
  cockpit('cockpit'),
  cash('cash'),
  taxes('taxes'),
  pnl('pnl'),
  approvals('approvals');

  const OwnerRouteKey(this.key);
  final String key;

  static OwnerRouteKey? parse(String raw) {
    final normalized = raw.trim().toLowerCase();
    for (final value in values) {
      if (value.key == normalized) return value;
    }
    return null;
  }
}

final class OwnerNavPrimary {
  const OwnerNavPrimary({
    required this.actionId,
    required this.label,
    this.scope = 'view_or_prepare',
  });

  final String actionId;
  final String label;
  final String scope;
}

final class OwnerNavItem {
  const OwnerNavItem({
    required this.routeKey,
    required this.screenId,
    required this.label,
    required this.content,
    required this.sourceLabel,
    required this.sourceBindings,
    required this.primary,
    required this.expected,
    required this.whenEmpty,
  });

  final OwnerRouteKey routeKey;
  final String screenId;
  final String label;
  final String content;
  final String sourceLabel;
  final List<String> sourceBindings;
  final OwnerNavPrimary primary;
  final String expected;
  final String whenEmpty;
}

final class OwnerSearchEntry {
  const OwnerSearchEntry({
    required this.id,
    required this.label,
    required this.routeKey,
    required this.filter,
    required this.keywords,
  });

  final String id;
  final String label;
  final OwnerRouteKey routeKey;
  final String filter;
  final List<String> keywords;
}

final class OwnerRouteResolution {
  const OwnerRouteResolution({required this.routeKey, this.filter = ''});

  final OwnerRouteKey routeKey;
  final String filter;
}

final class OwnerNavBackEntry {
  const OwnerNavBackEntry({
    required this.section,
    required this.filter,
    this.originSignalId = '',
    this.selectedDay = '',
    this.selectedRowId = '',
    this.dayTarget,
  });

  final OwnerRouteKey section;
  final String filter;
  final String originSignalId;
  final String selectedDay;
  final String selectedRowId;
  final OwnerDayDrilldownTarget? dayTarget;
}

const List<OwnerNavItem> kOwnerNavItems = <OwnerNavItem>[
  OwnerNavItem(
    routeKey: OwnerRouteKey.cockpit,
    screenId: 'aifina.owner.cockpit',
    label: 'Обзор',
    content: 'Деньги на 30 дней, ближайшее решение, пять сигналов',
    sourceLabel: 'studio.owner_cockpit · прогноз и пять сигналов',
    sourceBindings: <String>[
      'narrative',
      'free_cash',
      'tax_reserve',
      'profit_mtd',
      'forecast_minimum',
      'overdue_receivables',
    ],
    primary: OwnerNavPrimary(actionId: 'open_risk', label: 'Показать причину'),
    expected: 'Дата риска и состав суммы совпадают с прогнозом',
    whenEmpty: 'Проверить источники данных',
  ),
  OwnerNavItem(
    routeKey: OwnerRouteKey.cash,
    screenId: 'aifina.owner.cash',
    label: 'Деньги',
    content: 'Остатки, календарь и платежи по дням',
    sourceLabel: 'studio.owner_cockpit · остатки, минимум прогноза, дебиторская задолженность',
    sourceBindings: <String>['free_cash', 'forecast_minimum', 'overdue_receivables'],
    primary: OwnerNavPrimary(actionId: 'open_due', label: 'Показать платежи на 28 декабря'),
    expected: 'Платежи раскрыты на выбранный день и снимок',
    whenEmpty: 'Показать, как подключить данные банка',
  ),
  OwnerNavItem(
    routeKey: OwnerRouteKey.taxes,
    screenId: 'aifina.owner.taxes',
    label: 'Налоги',
    content: 'Резерв, что надо сделать и к какой дате',
    sourceLabel: 'studio.owner_cockpit · резерв ЕНС',
    sourceBindings: <String>['tax_reserve'],
    primary: OwnerNavPrimary(actionId: 'open_deadline', label: 'Открыть ближайший срок'),
    expected: 'Видны обязательство, основание и покрытие',
    whenEmpty: 'Проверить настройку календаря с бухгалтером',
  ),
  OwnerNavItem(
    routeKey: OwnerRouteKey.pnl,
    screenId: 'aifina.owner.pnl',
    label: 'Прибыль',
    content: 'Изменение результата, статьи и вклад направлений',
    sourceLabel: 'studio.owner_cockpit · прибыль MTD',
    sourceBindings: <String>['profit_mtd'],
    primary: OwnerNavPrimary(actionId: 'explain_change', label: 'Разобрать изменение'),
    expected: 'Состав отклонения и источник доступны с учётом роли',
    whenEmpty: 'Выбрать другой период',
  ),
  OwnerNavItem(
    routeKey: OwnerRouteKey.approvals,
    screenId: 'aifina.owner.approvals',
    label: 'Согласования',
    content: 'Мои решения с суммой, автором и сроком, отдельно исключения',
    sourceLabel: 'page.approvals · очередь согласований',
    sourceBindings: <String>[],
    primary: OwnerNavPrimary(actionId: 'review', label: 'Рассмотреть'),
    expected: 'Карточка объясняет последствия и историю решения',
    whenEmpty: 'Открыть историю',
  ),
];

OwnerNavItem ownerNavByKey(OwnerRouteKey key) => kOwnerNavItems[key.index];

const Map<String, String> kOwnerFilterLabels = <String, String>{
  'sales': 'Продажи',
  'balance': 'Баланс',
  'receivables': 'Долги',
  'calendar': 'Календарь',
  'forecast_minimum': 'Причина минимума прогноза',
  'first_gap': 'Первый дефицит прогноза',
  'pending_payments': 'Платежи к согласованию',
  'due': 'Платежи по сроку',
};

String ownerFilterLabel(String filter) => kOwnerFilterLabels[filter] ?? filter;

final List<OwnerSearchEntry> kOwnerSearchEntries = <OwnerSearchEntry>[
  const OwnerSearchEntry(
    id: 'search_sales',
    label: 'Продажи',
    routeKey: OwnerRouteKey.pnl,
    filter: 'sales',
    keywords: <String>['продажи', 'выручка', 'sales'],
  ),
  const OwnerSearchEntry(
    id: 'search_debts',
    label: 'Долги',
    routeKey: OwnerRouteKey.cash,
    filter: 'receivables',
    keywords: <String>['долги', 'дебитор', 'задолженность', 'receivables', 'debt'],
  ),
  const OwnerSearchEntry(
    id: 'search_balance',
    label: 'Баланс',
    routeKey: OwnerRouteKey.pnl,
    filter: 'balance',
    keywords: <String>['баланс', 'balance'],
  ),
  const OwnerSearchEntry(
    id: 'search_calendar',
    label: 'Календарь',
    routeKey: OwnerRouteKey.cash,
    filter: 'calendar',
    keywords: <String>['календарь', 'сроки', 'calendar'],
  ),
  const OwnerSearchEntry(
    id: 'search_pending_payments',
    label: 'Платежи к согласованию',
    routeKey: OwnerRouteKey.approvals,
    filter: 'pending_payments',
    keywords: <String>['платежи к согласованию', 'согласования', 'платежи', 'approvals'],
  ),
  for (final item in kOwnerNavItems)
    OwnerSearchEntry(
      id: 'nav_${item.routeKey.key}',
      label: item.label,
      routeKey: item.routeKey,
      filter: '',
      keywords: <String>[item.label.toLowerCase(), item.routeKey.key],
    ),
];

const Map<String, OwnerRouteResolution> _kLegacyAliases = <String, OwnerRouteResolution>{
  'cockpit': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'overview': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'dashboard': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'home': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'studio.owner_cockpit': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'aifina.owner.cockpit': OwnerRouteResolution(routeKey: OwnerRouteKey.cockpit),
  'cash': OwnerRouteResolution(routeKey: OwnerRouteKey.cash),
  'money': OwnerRouteResolution(routeKey: OwnerRouteKey.cash),
  'bank': OwnerRouteResolution(routeKey: OwnerRouteKey.cash),
  'treasury': OwnerRouteResolution(routeKey: OwnerRouteKey.cash),
  'calendar': OwnerRouteResolution(routeKey: OwnerRouteKey.cash, filter: 'calendar'),
  'receivables': OwnerRouteResolution(routeKey: OwnerRouteKey.cash, filter: 'receivables'),
  'debts': OwnerRouteResolution(routeKey: OwnerRouteKey.cash, filter: 'receivables'),
  'debt': OwnerRouteResolution(routeKey: OwnerRouteKey.cash, filter: 'receivables'),
  'aifina.owner.cash': OwnerRouteResolution(routeKey: OwnerRouteKey.cash),
  'taxes': OwnerRouteResolution(routeKey: OwnerRouteKey.taxes),
  'tax': OwnerRouteResolution(routeKey: OwnerRouteKey.taxes),
  'enp': OwnerRouteResolution(routeKey: OwnerRouteKey.taxes),
  'ens': OwnerRouteResolution(routeKey: OwnerRouteKey.taxes),
  'aifina.owner.taxes': OwnerRouteResolution(routeKey: OwnerRouteKey.taxes),
  'pnl': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl),
  'profit': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl),
  'income': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl),
  'mgmt_pnl': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl),
  'sales': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl, filter: 'sales'),
  'balance': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl, filter: 'balance'),
  'aifina.owner.pnl': OwnerRouteResolution(routeKey: OwnerRouteKey.pnl),
  'approvals': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals),
  'review': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals),
  'inbox': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals),
  'pending_payments': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals, filter: 'pending_payments'),
  'payments_approval': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals, filter: 'pending_payments'),
  'aifina.owner.approvals': OwnerRouteResolution(routeKey: OwnerRouteKey.approvals),
};

final RegExp _kSafeTokenRe = RegExp(r'^[A-Za-z0-9._-]{1,80}$');

/// Resolves a route key or legacy alias under `deny_unresolved`.
OwnerRouteResolution? resolveOwnerRoute(String rawKey) {
  final normalized = rawKey.trim().toLowerCase();
  if (normalized.isEmpty) return null;
  return _kLegacyAliases[normalized];
}

/// Parses either a bare key/alias (`"debts"`) or a query-style route (`"?section=debts&navFilter=..."`).
({String section, String filter}) parseOwnerRouteInput(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return (section: '', filter: '');
  if (trimmed.contains('=') || trimmed.startsWith('?')) {
    final query = trimmed.startsWith('?') ? trimmed.substring(1) : trimmed;
    final Map<String, String> params;
    try {
      params = Uri.splitQueryString(query);
    } on FormatException {
      return (section: '', filter: '');
    } on ArgumentError {
      return (section: '', filter: '');
    }
    final rawSection = (params['section'] ?? params['route'] ?? '').trim();
    final rawFilter = (params['navFilter'] ?? '').trim();
    return (
      section: _kSafeTokenRe.hasMatch(rawSection) ? rawSection : '',
      filter: _kSafeTokenRe.hasMatch(rawFilter) ? rawFilter : '',
    );
  }
  return (section: trimmed, filter: '');
}

/// Filters owner search entries to destinations allowed by the current role.
List<OwnerSearchEntry> searchOwnerNav(String query, Iterable<OwnerRouteKey> allowedKeys) {
  final q = query.trim().toLowerCase();
  if (q.isEmpty) return const <OwnerSearchEntry>[];
  final allowed = allowedKeys.toSet();
  return kOwnerSearchEntries
      .where(
        (entry) =>
            allowed.contains(entry.routeKey) &&
            (entry.label.toLowerCase().contains(q) || entry.keywords.any((k) => k.contains(q))),
      )
      .toList(growable: false);
}

/// Resolves allowed owner route keys from server `navSections` (defaults to `cockpit`).
List<OwnerRouteKey> resolveAllowedOwnerKeys(List<String>? rawSections) {
  if (rawSections == null) return const <OwnerRouteKey>[OwnerRouteKey.cockpit];
  final allowed = <OwnerRouteKey>[];
  for (final raw in rawSections) {
    final parsed = OwnerRouteKey.parse(raw);
    if (parsed != null && !allowed.contains(parsed)) allowed.add(parsed);
  }
  return allowed.isEmpty ? const <OwnerRouteKey>[OwnerRouteKey.cockpit] : allowed;
}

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
    this.dayMissingInSnapshot = false,
    this.dayAuthDenied = false,
    this.originPeriod = '',
    this.signalFocusNodes,
    this.highlightedSignalId = '',
    this.selectedRowId = '',
    this.onSelectRow,
    this.rowFocusNodes,
    this.onRefreshDay,
    this.onRefreshAll,
    this.onBackToSignal,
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
  final bool dayMissingInSnapshot;
  final bool dayAuthDenied;
  final String originPeriod;
  final Map<String, FocusNode>? signalFocusNodes;
  final String highlightedSignalId;
  final String selectedRowId;
  final ValueChanged<String>? onSelectRow;
  final Map<String, FocusNode>? rowFocusNodes;
  final VoidCallback? onRefreshDay;
  final VoidCallback? onRefreshAll;
  final VoidCallback? onBackToSignal;

  String _primaryLabel(OwnerNavItem item) {
    if (item.routeKey == OwnerRouteKey.cash && activeDay.isNotEmpty) {
      return 'Показать платежи на ${formatDayShortRu(activeDay)}';
    }
    return item.primary.label;
  }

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
                  Text('Выбранная строка: ${sig.label}', key: ValueKey('owner_selected_badge_${sig.key}'), softWrap: true),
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
              Text('Выбранная строка: $targetId', key: ValueKey('owner_selected_badge_$targetId'), softWrap: true),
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
      for (var i = 0; i < approvals.length; i++) {
        final proposal = approvals[i]['proposal'] as PersonaJson? ?? const <String, Object?>{};
        final targetId = proposal['targetId']?.toString() ?? 'approval_$i';
        if (targetId == selectedRowId) return true;
      }
      return false;
    }
    return visibleSignals.any((s) => s.key == selectedRowId);
  }

  @override
  Widget build(BuildContext context) {
    final item = ownerNavByKey(activeKey);
    final rawSignals = _extractOwnerSignals(screen, item);
    final visibleSignals = _filterSignals(activeKey, filter, rawSignals);
    final trimmedQuery = searchQuery.trim();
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
                  AfButton(
                    key: const ValueKey('owner_route_recover'),
                    onPressed: onRecover,
                    child: Text('Вернуться к «${item.label}»', softWrap: true),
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
                  child: Text(_primaryLabel(item), softWrap: true),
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
            if (rawSignals.isEmpty) Text(item.whenEmpty, softWrap: true),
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
                dayMissing: dayMissingInSnapshot,
                authDenied: dayAuthDenied,
                originPeriod: originPeriod,
                onRefreshDay: onRefreshDay,
                onRefreshAll: onRefreshAll,
                onBackToSignal: onBackToSignal,
              ),
            for (final sig in visibleSignals) _signalCard(sig),
            if (visibleSignals.isEmpty) Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.taxes) ...[
            for (final sig in rawSignals) _signalCard(sig),
            if (rawSignals.isEmpty) Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.pnl) ...[
            if (filter == 'sales' || filter == 'balance')
              Text(
                'Открыт срез «${ownerFilterLabel(filter)}». '
                'Детализация по статьям и балансу появится после подключения источника.',
                key: const ValueKey('owner_pnl_note'),
                softWrap: true,
              ),
            for (final sig in rawSignals) _signalCard(sig),
            if (rawSignals.isEmpty) Text(item.whenEmpty, softWrap: true),
          ] else if (activeKey == OwnerRouteKey.approvals) ...[
            for (var i = 0; i < approvals.length; i++) _approvalCard(approvals[i], i),
            if (approvals.isEmpty) Text(item.whenEmpty, softWrap: true),
          ],
        ],
      ),
    );
  }
}

/// Read-only approval review drawer for the owner section.
class OwnerApprovalReviewCard extends StatelessWidget {
  const OwnerApprovalReviewCard({super.key, required this.approvals, required this.whenEmpty});

  final List<PersonaJson> approvals;
  final String whenEmpty;

  @override
  Widget build(BuildContext context) => AfCard(
    key: const ValueKey('owner_review_panel'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        const Text('Согласования (только просмотр)', softWrap: true),
        if (approvals.isEmpty)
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
