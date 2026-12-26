/// Owner five-section navigation registry and route resolution helpers.
///
/// Mirrors `contracts/aifina-navigation.draft.json` (`role: "owner"`,
/// `runtimePolicy: "deny_unresolved"`) and `apps/aifina-web/src/shell/ownerNavigation.ts`.
/// Business decisions and authorization remain on the provider side.
library;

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

/// Distinguishes a missing/unavailable approvals endpoint from a genuinely empty queue.
enum OwnerApprovalsSourceState { unknown, available, unavailable, denied }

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
    sourceLabel: 'GET /api/v1/personas/approvals · очередь согласований',
    sourceBindings: <String>[],
    primary: OwnerNavPrimary(actionId: 'review', label: 'Рассмотреть'),
    expected: 'Карточка объясняет последствия и историю решения',
    whenEmpty: 'Открыть историю',
  ),
];

OwnerNavItem ownerNavByKey(OwnerRouteKey key) => kOwnerNavItems[key.index];

/// Returns the live button label for a section's primary action without fabricating
/// an example date when `activeDay` is unknown.
String ownerPrimaryLabel(OwnerNavItem item, String activeDay) {
  if (item.routeKey == OwnerRouteKey.cash) {
    final trimmed = activeDay.trim();
    if (trimmed.isNotEmpty) {
      return 'Показать платежи на ${formatDayShortRu(trimmed)}';
    }
    return 'Показать платежи (дата не выбрана)';
  }
  return item.primary.label;
}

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

/// Extracts a route query or bare alias from a CLI/deep-link launch argument.
/// Accepts `?section=debts`, `section=debts&navFilter=...`, `aifina://open?section=debts`,
/// or a bare alias such as `debts`. Returns `null` when empty.
String? extractOwnerRouteFromLaunchArg(String? raw) {
  if (raw == null) return null;
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  if (trimmed.contains('://')) {
    final uri = Uri.tryParse(trimmed);
    if (uri != null && uri.hasQuery) return '?${uri.query}';
    if (uri != null && uri.host.isNotEmpty && uri.pathSegments.isEmpty) {
      return uri.host;
    }
    if (uri != null && uri.pathSegments.isNotEmpty) {
      return uri.pathSegments.last;
    }
  }
  return trimmed;
}

/// Parses either a bare key/alias (`"debts"`) or a query-style route (`"?section=debts&navFilter=..."`).
({String section, String filter}) parseOwnerRouteInput(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return (section: '', filter: '');
  final normalized = extractOwnerRouteFromLaunchArg(trimmed) ?? '';
  if (normalized.isEmpty) return (section: '', filter: '');
  if (normalized.contains('=') || normalized.startsWith('?')) {
    final query = normalized.startsWith('?') ? normalized.substring(1) : normalized;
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
  return (section: _kSafeTokenRe.hasMatch(normalized) ? normalized : '', filter: '');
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

/// Resolves allowed owner route keys from server `navSections`.
///
/// Legacy compatibility: when `rawSections` is omitted (`null`) by an older server,
/// defaults strictly to `[OwnerRouteKey.cockpit]`.
/// Under `deny_unresolved`: when `rawSections` is explicitly provided as empty (`[]`)
/// or contains only unknown keys, returns an empty list so owner content stays closed.
List<OwnerRouteKey> resolveAllowedOwnerKeys(List<String>? rawSections) {
  if (rawSections == null) return const <OwnerRouteKey>[OwnerRouteKey.cockpit];
  final allowed = <OwnerRouteKey>[];
  for (final raw in rawSections) {
    final parsed = OwnerRouteKey.parse(raw);
    if (parsed != null && !allowed.contains(parsed)) allowed.add(parsed);
  }
  return allowed;
}

/// Extracts `approvals` list from either a live `SuccessEnvelope` (`{ data: { approvals: [...] } }`)
/// or a flat payload (`{ approvals: [...] }`). Returns `null` when the field is absent.
List<PersonaJson>? extractApprovalsPayload(PersonaJson raw) {
  final candidate = raw.containsKey('approvals')
      ? raw['approvals']
      : (raw['data'] is PersonaJson ? (raw['data'] as PersonaJson)['approvals'] : null);
  if (candidate is! List<Object?>) return null;
  return candidate.whereType<PersonaJson>().toList(growable: false);
}
