export type OwnerRouteKey = 'cockpit' | 'cash' | 'taxes' | 'pnl' | 'approvals';

export interface OwnerNavPrimary {
  readonly actionId: string;
  readonly label: string;
  readonly scope: 'view_or_prepare';
}

export interface OwnerNavItem {
  readonly routeKey: OwnerRouteKey;
  readonly screenId: string;
  readonly label: string;
  readonly content: string;
  readonly sourceLabel: string;
  readonly sourceBindings: readonly string[];
  readonly primary: OwnerNavPrimary;
  readonly expected: string;
  readonly whenEmpty: string;
}

export interface OwnerSearchEntry {
  readonly id: string;
  readonly label: string;
  readonly routeKey: OwnerRouteKey;
  readonly filter: string;
  readonly keywords: readonly string[];
}

export interface OwnerRouteState {
  readonly section: string;
  readonly filter: string;
  readonly row: string;
}

/**
 * Mirrors contracts/aifina-navigation.draft.json (role: "owner", runtimePolicy: "deny_unresolved").
 */
export const OWNER_NAV_ITEMS: readonly OwnerNavItem[] = [
  {
    routeKey: 'cockpit',
    screenId: 'aifina.owner.cockpit',
    label: 'Обзор',
    content: 'Деньги на 30 дней, ближайшее решение, пять сигналов',
    sourceLabel: 'studio.owner_cockpit · прогноз и пять сигналов',
    sourceBindings: ['narrative', 'free_cash', 'tax_reserve', 'profit_mtd', 'forecast_minimum', 'overdue_receivables'],
    primary: {
      actionId: 'open_risk',
      label: 'Показать причину',
      scope: 'view_or_prepare',
    },
    expected: 'Дата риска и состав суммы совпадают с прогнозом',
    whenEmpty: 'Проверить источники данных',
  },
  {
    routeKey: 'cash',
    screenId: 'aifina.owner.cash',
    label: 'Деньги',
    content: 'Остатки, календарь и платежи по дням',
    sourceLabel: 'studio.owner_cockpit · остатки, минимум прогноза, дебиторская задолженность',
    sourceBindings: ['free_cash', 'forecast_minimum', 'overdue_receivables'],
    primary: {
      actionId: 'open_due',
      label: 'Показать платежи на 28 декабря',
      scope: 'view_or_prepare',
    },
    expected: 'Платежи раскрыты на выбранный день и снимок',
    whenEmpty: 'Показать, как подключить данные банка',
  },
  {
    routeKey: 'taxes',
    screenId: 'aifina.owner.taxes',
    label: 'Налоги',
    content: 'Резерв, что надо сделать и к какой дате',
    sourceLabel: 'studio.owner_cockpit · резерв ЕНС',
    sourceBindings: ['tax_reserve'],
    primary: {
      actionId: 'open_deadline',
      label: 'Открыть ближайший срок',
      scope: 'view_or_prepare',
    },
    expected: 'Видны обязательство, основание и покрытие',
    whenEmpty: 'Проверить настройку календаря с бухгалтером',
  },
  {
    routeKey: 'pnl',
    screenId: 'aifina.owner.pnl',
    label: 'Прибыль',
    content: 'Изменение результата, статьи и вклад направлений',
    sourceLabel: 'studio.owner_cockpit · прибыль MTD',
    sourceBindings: ['profit_mtd'],
    primary: {
      actionId: 'explain_change',
      label: 'Разобрать изменение',
      scope: 'view_or_prepare',
    },
    expected: 'Состав отклонения и источник доступны с учётом роли',
    whenEmpty: 'Выбрать другой период',
  },
  {
    routeKey: 'approvals',
    screenId: 'aifina.owner.approvals',
    label: 'Согласования',
    content: 'Мои решения с суммой, автором и сроком, отдельно исключения',
    sourceLabel: 'page.approvals · очередь согласований',
    sourceBindings: [],
    primary: {
      actionId: 'review',
      label: 'Рассмотреть',
      scope: 'view_or_prepare',
    },
    expected: 'Карточка объясняет последствия и историю решения',
    whenEmpty: 'Открыть историю',
  },
];

export const OWNER_NAV_BY_KEY: Record<OwnerRouteKey, OwnerNavItem> = {
  cockpit: OWNER_NAV_ITEMS[0]!,
  cash: OWNER_NAV_ITEMS[1]!,
  taxes: OWNER_NAV_ITEMS[2]!,
  pnl: OWNER_NAV_ITEMS[3]!,
  approvals: OWNER_NAV_ITEMS[4]!,
};

export const OWNER_FILTER_LABELS: Record<string, string> = {
  sales: 'Продажи',
  balance: 'Баланс',
  logistics: 'Логистика',
  receivables: 'Долги',
  calendar: 'Календарь',
  forecast_minimum: 'Причина минимума прогноза',
  pending_payments: 'Платежи к согласованию',
  due: 'Платежи по сроку',
  urgent: 'Срочно',
  review: 'На проверке',
  correction: 'Исправления',
};

export const OWNER_SEARCH_ENTRIES: readonly OwnerSearchEntry[] = [
  {id: 'search_sales', label: 'Продажи', routeKey: 'pnl', filter: 'sales', keywords: ['продажи', 'выручка', 'sales']},
  {id: 'search_debts', label: 'Долги', routeKey: 'cash', filter: 'receivables', keywords: ['долги', 'дебитор', 'задолженность', 'receivables', 'debt']},
  {id: 'search_balance', label: 'Баланс', routeKey: 'pnl', filter: 'balance', keywords: ['баланс', 'balance']},
  {id: 'search_logistics', label: 'Логистика', routeKey: 'pnl', filter: 'logistics', keywords: ['логистика', 'доставка', 'logistics']},
  {id: 'search_calendar', label: 'Календарь', routeKey: 'cash', filter: 'calendar', keywords: ['календарь', 'сроки', 'calendar']},
  {id: 'search_pending_payments', label: 'Платежи к согласованию', routeKey: 'approvals', filter: 'pending_payments', keywords: ['платежи к согласованию', 'согласования', 'платежи', 'approvals']},
  ...OWNER_NAV_ITEMS.map(item => ({
    id: `nav_${item.routeKey}`,
    label: item.label,
    routeKey: item.routeKey,
    filter: '',
    keywords: [item.label.toLowerCase(), item.routeKey],
  })),
];

const LEGACY_ALIASES: Record<string, {routeKey: OwnerRouteKey; filter: string}> = {
  cockpit: {routeKey: 'cockpit', filter: ''},
  overview: {routeKey: 'cockpit', filter: ''},
  dashboard: {routeKey: 'cockpit', filter: ''},
  home: {routeKey: 'cockpit', filter: ''},
  'studio.owner_cockpit': {routeKey: 'cockpit', filter: ''},
  'aifina.owner.cockpit': {routeKey: 'cockpit', filter: ''},
  cash: {routeKey: 'cash', filter: ''},
  money: {routeKey: 'cash', filter: ''},
  bank: {routeKey: 'cash', filter: ''},
  treasury: {routeKey: 'cash', filter: ''},
  calendar: {routeKey: 'cash', filter: 'calendar'},
  receivables: {routeKey: 'cash', filter: 'receivables'},
  debts: {routeKey: 'cash', filter: 'receivables'},
  debt: {routeKey: 'cash', filter: 'receivables'},
  'aifina.owner.cash': {routeKey: 'cash', filter: ''},
  taxes: {routeKey: 'taxes', filter: ''},
  tax: {routeKey: 'taxes', filter: ''},
  enp: {routeKey: 'taxes', filter: ''},
  ens: {routeKey: 'taxes', filter: ''},
  'aifina.owner.taxes': {routeKey: 'taxes', filter: ''},
  pnl: {routeKey: 'pnl', filter: ''},
  profit: {routeKey: 'pnl', filter: ''},
  income: {routeKey: 'pnl', filter: ''},
  mgmt_pnl: {routeKey: 'pnl', filter: ''},
  sales: {routeKey: 'pnl', filter: 'sales'},
  balance: {routeKey: 'pnl', filter: 'balance'},
  'aifina.owner.pnl': {routeKey: 'pnl', filter: ''},
  approvals: {routeKey: 'approvals', filter: ''},
  review: {routeKey: 'approvals', filter: ''},
  inbox: {routeKey: 'approvals', filter: ''},
  pending_payments: {routeKey: 'approvals', filter: 'pending_payments'},
  payments_approval: {routeKey: 'approvals', filter: 'pending_payments'},
  'aifina.owner.approvals': {routeKey: 'approvals', filter: ''},
};

export function isOwnerRouteKey(key: string): key is OwnerRouteKey {
  return key === 'cockpit' || key === 'cash' || key === 'taxes' || key === 'pnl' || key === 'approvals';
}

export function resolveOwnerRoute(rawKey: string): {ok: true; routeKey: OwnerRouteKey; filter: string} | {ok: false; rawKey: string} {
  const normalized = rawKey.trim().toLowerCase();
  if (!normalized) return {ok: false, rawKey};
  const hit = LEGACY_ALIASES[normalized];
  if (!hit) return {ok: false, rawKey};
  return {ok: true, routeKey: hit.routeKey, filter: hit.filter};
}

export function searchOwnerNav(query: string, allowedKeys: readonly string[]): OwnerSearchEntry[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const allowed = new Set(allowedKeys);
  return OWNER_SEARCH_ENTRIES.filter(entry =>
    allowed.has(entry.routeKey)
    && (entry.label.toLowerCase().includes(q) || entry.keywords.some(k => k.includes(q))),
  );
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._-]{1,80}$/;

export function readOwnerRoute(search = window.location.search): OwnerRouteState {
  if (typeof window === 'undefined') return {section: '', filter: '', row: ''};
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? params.get('route') ?? '').trim();
  const rawFilter = (params.get('navFilter') ?? '').trim();
  const rawRow = (params.get('row') ?? '').trim();
  return {
    section: SAFE_TOKEN_RE.test(rawSection) ? rawSection : '',
    filter: SAFE_TOKEN_RE.test(rawFilter) ? rawFilter : '',
    row: SAFE_TOKEN_RE.test(rawRow) ? rawRow : '',
  };
}

export function writeOwnerRoute(
  next: {section?: string; filter?: string; row?: string},
  mode: 'push' | 'replace' = 'replace',
  stateMeta?: Record<string, unknown>,
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  if ('section' in next) {
    const val = next.section && SAFE_TOKEN_RE.test(next.section) ? next.section : '';
    const prev = url.searchParams.get('section') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('section', val);
      else url.searchParams.delete('section');
      changed = true;
    }
    if (url.searchParams.has('route')) {
      url.searchParams.delete('route');
      changed = true;
    }
  }
  if ('filter' in next) {
    const val = next.filter && SAFE_TOKEN_RE.test(next.filter) ? next.filter : '';
    const prev = url.searchParams.get('navFilter') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('navFilter', val);
      else url.searchParams.delete('navFilter');
      changed = true;
    }
  }
  if ('row' in next) {
    const val = next.row && SAFE_TOKEN_RE.test(next.row) ? next.row : '';
    const prev = url.searchParams.get('row') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('row', val);
      else url.searchParams.delete('row');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const currentState = (typeof window.history.state === 'object' && window.history.state !== null)
      ? (window.history.state as Record<string, unknown>)
      : {};
    if (mode === 'push') {
      window.history.pushState(
        {
          afOwnerSection: next.section ?? '',
          afOwnerFilter: next.filter ?? '',
          afOwnerRow: next.row ?? '',
          ...(stateMeta ?? {}),
        },
        '',
        target,
      );
    } else {
      window.history.replaceState(stateMeta ? {...currentState, ...stateMeta} : window.history.state, '', target);
    }
  } else if (stateMeta) {
    const currentState = (typeof window.history.state === 'object' && window.history.state !== null)
      ? (window.history.state as Record<string, unknown>)
      : {};
    window.history.replaceState({...currentState, ...stateMeta}, '', window.location.href);
  }
}
