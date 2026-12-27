import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {parseEpochSecs, safeOpaqueRef} from './accessGuard';

export type SeatLeaseSummary = {
  readonly leaseId: string;
  readonly clientKind: string;
  readonly expiresAtSecs: number;
};

export type InstanceLicensingRequest = {
  readonly installationId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type InstanceLicensingSnapshot = {
  readonly installationId: string;
  readonly permissionsVersion?: string;
  readonly serverTimeSecs?: number;
  readonly edition: string;
  readonly planeAState: string;
  readonly canReadEnvelope: boolean;
  readonly canReadSeats: boolean;
  readonly maxSeats: number | null;
  readonly pinnedCount: number | null;
  readonly pinnedSupported: boolean;
  readonly financialData: false;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly activeLeases: readonly SeatLeaseSummary[];
  readonly checkedAtSecs: number | null;
  readonly outcomeUnknown?: boolean;
};

export type InstanceLicensingStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'unknown_outcome'
  | 'error';

export const INSTANCE_LICENSING_SCREEN_ID = 'aifina.instance_admin.licensing';
export const INSTANCE_LICENSING_ACTION_ID = 'show_seats';
export const INSTANCE_LICENSING_UNCONFIGURED_MESSAGE =
  'Источник состояния лицензии и мест не подключён. Действие «Показать занятые места» закрыто до подтверждения источника.';
export const INSTANCE_LICENSING_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра лицензии и занятых мест установки (требуются lic.envelope.read и допуск к состоянию мест У).';
export const INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE =
  'Статус аренды неизвестен (потерян ответ о продлении). Перечитайте состояние у координатора и сверьте активные аренды.';
export const INSTANCE_LICENSING_MISMATCH_MESSAGE =
  'Ответ относится к другой установке или содержит финансовые данные и отклонён.';
export const INSTANCE_LICENSING_NO_MUTATE_NOTE =
  'Просмотр выполняется только на чтение: не меняет лимит, не освобождает место и не продлевает аренду.';
export const INSTANCE_LICENSING_PINNED_UNSUPPORTED_MESSAGE =
  'не подтверждено (нет источника закреплений — только плавающие места)';
export const INSTANCE_LICENSING_EMPTY_ALLOWED_MESSAGE =
  'Активных аренд нет. Можно выполнить проверку состояния лицензии (только чтение).';
export const INSTANCE_LICENSING_EMPTY_READONLY_MESSAGE =
  'Активных аренд нет. Шаг «Проверить состояние лицензии» закрыт без права lic.envelope.read.';
export const INSTANCE_LICENSING_ENVELOPE_CHECK_NOTE =
  'Состояние лицензии перечитывается только на чтение; лимит и аренды не изменяются.';
export const INSTANCE_LICENSING_MISSING_LEASE_MESSAGE =
  'Запрошенная аренда отсутствует среди активных сеансов установки.';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function cleanSafeId(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  return SAFE_ID_RE.test(trimmed) ? trimmed : '';
}

function cleanText(raw: unknown, fallback = ''): string {
  return typeof raw === 'string' && raw.trim() ? raw.trim() : fallback;
}

function cleanNonNegInt(raw: unknown): number | null {
  return typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
}

function formatUtcSecs(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isSafeInteger(secs) || secs < 0) return '—';
  return new Date(secs * 1000).toISOString().replace('.000Z', 'Z');
}

export function readLicensingLeaseParam(
  search = typeof window !== 'undefined' ? window.location.search : '',
): string {
  const raw = (new URLSearchParams(search).get('lease') ?? '').trim();
  return SAFE_ID_RE.test(raw) ? raw : '';
}

export function writeLicensingLeaseParam(
  leaseId: string,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const val = leaseId && SAFE_ID_RE.test(leaseId) ? leaseId : '';
  const prev = url.searchParams.get('lease') ?? '';
  if (val === prev) return;
  if (val) url.searchParams.set('lease', val);
  else url.searchParams.delete('lease');
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({afLease: val}, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

export function mergeSeatLeases(
  existing: readonly SeatLeaseSummary[],
  incoming: readonly SeatLeaseSummary[],
): SeatLeaseSummary[] {
  const byId = new Map<string, SeatLeaseSummary>();
  for (const item of existing) byId.set(item.leaseId, item);
  for (const item of incoming) byId.set(item.leaseId, item);
  return [...byId.values()];
}

export function parseSeatLeasesPayload(raw: unknown): {
  readonly ok: true;
  readonly leases: SeatLeaseSummary[];
  readonly financialData: false;
} | {readonly ok: false; readonly reason: 'invalid' | 'financial'} {
  let rows: unknown[] | null = null;
  if (Array.isArray(raw)) {
    rows = raw;
  } else if (raw && typeof raw === 'object') {
    const r = raw as Record<string, unknown>;
    if (r['financialData'] === true) return {ok: false, reason: 'financial'};
    if (Array.isArray(r['activeLeases'])) rows = r['activeLeases'];
    else if (Array.isArray(r['seats'])) rows = r['seats'];
    else if (Array.isArray(r['items'])) rows = r['items'];
  }
  if (!rows) return {ok: false, reason: 'invalid'};
  const leases: SeatLeaseSummary[] = [];
  for (const entry of rows) {
    if (!entry || typeof entry !== 'object') continue;
    const e = entry as Record<string, unknown>;
    if (e['financialData'] === true) return {ok: false, reason: 'financial'};
    const leaseId = cleanSafeId(e['leaseId'] ?? e['lease_id']);
    if (!leaseId) continue;
    const expiresAtSecs = parseEpochSecs(e['expiresAtSecs'] ?? e['expires_at_secs']) ?? 0;
    leases.push({
      leaseId,
      clientKind: cleanText(e['clientKind'] ?? e['client_kind'], 'unknown'),
      expiresAtSecs,
    });
  }
  return {ok: true, leases, financialData: false};
}

export function validateLicensingSnapshot(
  snap: InstanceLicensingSnapshot,
  expectedInstallationId: string,
): {readonly ok: true} | {readonly ok: false; readonly reason: 'financial' | 'scope'} {
  if ((snap.financialData as boolean) === true) return {ok: false, reason: 'financial'};
  if (expectedInstallationId && snap.installationId && snap.installationId !== expectedInstallationId) {
    return {ok: false, reason: 'scope'};
  }
  return {ok: true};
}

export function parseLicensingSnapshotFromApis(
  entitlementRaw: unknown,
  seatsRaw: unknown,
  expectedInstallationId: string,
): {readonly ok: true; readonly data: InstanceLicensingSnapshot} | {readonly ok: false; readonly reason: 'invalid' | 'financial' | 'scope'} {
  if (!entitlementRaw || typeof entitlementRaw !== 'object') return {ok: false, reason: 'invalid'};
  const ent = entitlementRaw as Record<string, unknown>;
  if (ent['financialData'] === true) return {ok: false, reason: 'financial'};
  const seatsParsed = parseSeatLeasesPayload(seatsRaw);
  if (!seatsParsed.ok) return seatsParsed;

  const instFromEnt = cleanSafeId(ent['installationId'] ?? ent['installId']);
  if (expectedInstallationId && instFromEnt && instFromEnt !== expectedInstallationId) {
    return {ok: false, reason: 'scope'};
  }
  const pinnedRaw = cleanNonNegInt(ent['pinnedCount'] ?? ent['pinnedSeats']);
  const pinnedSupported = ent['pinnedSupported'] === true || pinnedRaw !== null;
  const maxSeats = cleanNonNegInt(ent['maxSeats'] ?? ent['seatLimit']);
  const permissionsVersion = cleanText(ent['permissionsVersion']) || undefined;
  const serverTimeSecs = parseEpochSecs(ent['serverTimeSecs']) ?? undefined;

  return {
    ok: true,
    data: {
      installationId: instFromEnt || expectedInstallationId,
      ...(permissionsVersion ? {permissionsVersion} : {}),
      ...(serverTimeSecs !== undefined ? {serverTimeSecs} : {}),
      edition: cleanText(ent['edition']),
      planeAState: cleanText(ent['planeAState'] ?? ent['mode'], 'UNKNOWN'),
      canReadEnvelope: ent['canReadEnvelope'] !== false,
      canReadSeats: ent['canReadSeats'] !== false,
      maxSeats,
      pinnedCount: pinnedSupported ? pinnedRaw : null,
      pinnedSupported,
      financialData: false,
      complete: ent['complete'] !== false,
      nextCursor: typeof ent['nextCursor'] === 'string' && ent['nextCursor'].trim()
        ? ent['nextCursor'].trim()
        : null,
      activeLeases: seatsParsed.leases,
      checkedAtSecs: parseEpochSecs(ent['checkedAtSecs'] ?? ent['serverTimeSecs']),
      ...(ent['outcomeUnknown'] === true ? {outcomeUnknown: true} : {}),
    },
  };
}

export const InstanceAdminLicensingPanel = defineComponent({
  name: 'InstanceAdminLicensingPanel',
  props: {
    status: {type: String as PropType<InstanceLicensingStatus>, required: true},
    installationId: {type: String, default: ''},
    edition: {type: String, default: ''},
    planeAState: {type: String, default: ''},
    maxSeats: {type: Number as PropType<number | null>, default: null},
    pinnedCount: {type: Number as PropType<number | null>, default: null},
    pinnedSupported: {type: Boolean, required: true},
    activeLeases: {type: Array as PropType<readonly SeatLeaseSummary[]>, required: true},
    selectedLease: {type: Object as PropType<SeatLeaseSummary | null>, default: null},
    checkedAtSecs: {type: Number as PropType<number | null>, default: null},
    canReadEnvelope: {type: Boolean, required: true},
    canReadSeats: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    focusTarget: {type: String, default: ''},
    onShowSeats: {type: Function as PropType<(leaseId?: string) => void>, required: true},
    onCheckEnvelope: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const showSeatsBtn = ref<HTMLButtonElement | null>(null);
    const listRoot = ref<HTMLElement | null>(null);

    watch(
      () => props.focusTarget,
      async (target) => {
        if (!target) return;
        await nextTick();
        const btn = listRoot.value?.querySelector<HTMLElement>(
          `[data-af-seat-btn="${CSS.escape(target)}"]`,
        );
        (btn ?? showSeatsBtn.value ?? headingEl.value)?.focus();
      },
    );

    return () => {
      const safeRef = safeOpaqueRef(props.supportRef);
      const locked = props.status === 'forbidden' || props.status === 'unconfigured';
      const children = [
        h('div', {class: 'owner-section-head'}, [
          h('h2', {ref: headingEl, tabindex: '-1', 'data-af-licensing-heading': ''}, 'Лицензии и места'),
          h('p', {class: 'owner-source'}, 'Редакция, закреплённые и занятые места установки'),
          h('p', {'data-af-licensing-guard-note': ''}, INSTANCE_LICENSING_NO_MUTATE_NOTE),
          h('div', {class: 'af-error-actions'}, [
            h(
              'button',
              {
                ref: showSeatsBtn,
                type: 'button',
                'data-af-licensing-show-seats': INSTANCE_LICENSING_ACTION_ID,
                disabled: locked || !props.canReadSeats || props.status === 'loading',
                onClick: () => props.onShowSeats(props.selectedLease?.leaseId ?? props.activeLeases[0]?.leaseId),
              },
              'Показать занятые места',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-licensing-reload': '',
                disabled: props.status === 'unconfigured' || props.status === 'loading',
                onClick: () => props.onReload(),
              },
              'Перечитать у координатора',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-licensing-help': '',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-licensing-notice': ''}, props.notice));
      }

      if (props.status === 'unconfigured') {
        children.push(h('div', {role: 'alert', 'data-af-licensing-unconfigured': ''}, INSTANCE_LICENSING_UNCONFIGURED_MESSAGE));
      } else if (props.status === 'loading') {
        children.push(h('p', {'aria-busy': 'true', 'data-af-licensing-loading': ''}, 'Сверка состояния лицензии и аренд…'));
      } else if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-licensing-forbidden': ''}, [
            h('p', props.error || INSTANCE_LICENSING_FORBIDDEN_MESSAGE),
            safeRef ? h('p', {'data-af-licensing-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
          ]),
        );
      } else if (props.status === 'unknown_outcome') {
        children.push(
          h('div', {role: 'alert', 'data-af-licensing-unknown': ''}, [
            h('p', props.error || INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE),
            safeRef ? h('p', {'data-af-licensing-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
            h(
              'button',
              {type: 'button', 'data-af-licensing-reconcile': '', onClick: () => props.onReload()},
              'Сверить активные аренды',
            ),
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-licensing-error': ''}, [
            h('p', props.error || 'Не удалось получить состояние мест установки.'),
            safeRef ? h('p', {'data-af-licensing-support-ref': safeRef}, `Код обращения: ${safeRef}`) : null,
            h(
              'button',
              {type: 'button', 'data-af-licensing-retry': '', onClick: () => props.onReload()},
              'Повторить',
            ),
          ]),
        );
      }

      if (!locked && props.status !== 'idle' && props.status !== 'loading') {
        const pinnedLabel = props.pinnedSupported && props.pinnedCount !== null
          ? String(props.pinnedCount)
          : INSTANCE_LICENSING_PINNED_UNSUPPORTED_MESSAGE;
        children.push(
          h('dl', {'data-af-licensing-summary': ''}, [
            h('dt', 'Установка'),
            h('dd', {'data-af-licensing-inst': ''}, props.installationId || '—'),
            h('dt', 'Редакция'),
            h('dd', {'data-af-licensing-edition': ''}, props.edition || '—'),
            h('dt', 'Состояние конверта'),
            h('dd', {'data-af-licensing-plane-a': ''}, props.planeAState || '—'),
            h('dt', 'Лимит мест'),
            h('dd', {'data-af-licensing-max-seats': ''}, props.maxSeats !== null ? String(props.maxSeats) : '—'),
            h('dt', 'Закреплённые места'),
            h('dd', {'data-af-licensing-pinned': ''}, pinnedLabel),
            h('dt', 'Активные аренды'),
            h('dd', {'data-af-licensing-active-count': ''}, props.status === 'unknown_outcome' ? 'неизвестно' : String(props.activeLeases.length)),
            h('dt', 'Время сверки (UTC)'),
            h('dd', {'data-af-licensing-checked-at': ''}, formatUtcSecs(props.checkedAtSecs)),
          ]),
        );
      }

      if (!locked && props.status === 'empty') {
        children.push(
          h('div', {'data-af-licensing-empty': ''}, [
            h('p', props.canReadEnvelope ? INSTANCE_LICENSING_EMPTY_ALLOWED_MESSAGE : INSTANCE_LICENSING_EMPTY_READONLY_MESSAGE),
            h(
              'button',
              {
                type: 'button',
                'data-af-licensing-check-envelope': '',
                disabled: !props.canReadEnvelope,
                onClick: () => props.onCheckEnvelope(),
              },
              'Проверить состояние лицензии',
            ),
          ]),
        );
      }

      if (!locked && props.activeLeases.length > 0 && props.status !== 'unknown_outcome') {
        children.push(
          h('table', {ref: listRoot, 'data-af-licensing-table': ''}, [
            h('thead', [
              h('tr', [
                h('th', 'Аренда'),
                h('th', 'Тип клиента'),
                h('th', 'Истекает (UTC)'),
                h('th', 'Действие'),
              ]),
            ]),
            h(
              'tbody',
              props.activeLeases.map(lease =>
                h('tr', {key: lease.leaseId, 'data-af-seat-lease': lease.leaseId}, [
                  h('td', lease.leaseId),
                  h('td', lease.clientKind),
                  h('td', formatUtcSecs(lease.expiresAtSecs)),
                  h('td', [
                    h(
                      'button',
                      {type: 'button', 'data-af-seat-btn': lease.leaseId, onClick: () => props.onShowSeats(lease.leaseId)},
                      'Открыть',
                    ),
                  ]),
                ]),
              ),
            ),
          ]),
        );
      }

      if (!locked && props.selectedLease && props.status !== 'unknown_outcome') {
        const s = props.selectedLease;
        children.push(
          h('section', {'data-af-seat-detail': s.leaseId, 'aria-label': 'Детали активной аренды'}, [
            h('h3', 'Активный сеанс'),
            h('dl', [
              h('dt', 'Аренда'),
              h('dd', s.leaseId),
              h('dt', 'Тип клиента'),
              h('dd', s.clientKind),
              h('dt', 'Истекает (UTC)'),
              h('dd', formatUtcSecs(s.expiresAtSecs)),
            ]),
            h('button', {type: 'button', 'data-af-seat-detail-close': '', onClick: () => props.onCloseDetail()}, 'Закрыть'),
          ]),
        );
      }

      if (!locked && !props.complete && props.nextCursor) {
        children.push(
          h(
            'button',
            {
              type: 'button',
              'data-af-licensing-load-more': '',
              disabled: props.status === 'loading_more',
              onClick: () => props.onLoadMore(),
            },
            props.status === 'loading_more' ? 'Загрузка…' : 'Загрузить ещё',
          ),
        );
      }

      return h('section', {class: 'owner-section', 'data-af-instance-licensing-panel': ''}, children);
    };
  },
});
