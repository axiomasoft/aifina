// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {
  computeShareOfRevenue,
  evaluateLogisticsComparison,
  parseLogisticsAlert,
  type LogisticsVarianceAlert,
} from './logisticsVariance';
import { parseMoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};

function makeE14Alert(overrides: Partial<{
  orgId: string | null;
  baseRevenue: { minor: string; currency: 'RUB' } | null;
  currentRevenue: { minor: string; currency: 'RUB' } | null;
  baseStart: string;
  baseEnd: string;
  currentStart: string;
  currentEnd: string;
  baseRows: Array<{ id: string; counterparty: string; day: string; amount: { minor: string; currency: 'RUB' } }>;
}> = {}): LogisticsVarianceAlert {
  return parseLogisticsAlert({
    id: 'alert_logistics_w50',
    orgId: overrides.orgId === undefined ? ORG_A : overrides.orgId,
    basisRef: 'ledger.pnl.logistics.w49_w50',
    categoryKey: 'logistics',
    currency: 'RUB',
    title: 'Расходы на логистику выросли за неделю',
    basePeriod: {
      id: 'w49',
      label: 'Неделя 49',
      startDay: overrides.baseStart ?? '2026-12-07',
      endDay: overrides.baseEnd ?? '2026-12-13',
      expense: { minor: '2000000', currency: 'RUB' },
      revenue: overrides.baseRevenue === undefined ? { minor: '20000000', currency: 'RUB' } : overrides.baseRevenue,
      rows: overrides.baseRows ?? [
        { id: 'doc_101', counterparty: 'ООО «ТрансСевер»', day: '2026-12-09', amount: { minor: '1200000', currency: 'RUB' } },
        { id: 'doc_102', counterparty: 'ИП Доставка', day: '2026-12-12', amount: { minor: '800000', currency: 'RUB' } },
      ],
    },
    currentPeriod: {
      id: 'w50',
      label: 'Неделя 50',
      startDay: overrides.currentStart ?? '2026-12-14',
      endDay: overrides.currentEnd ?? '2026-12-20',
      expense: { minor: '3000000', currency: 'RUB' },
      revenue:
        overrides.currentRevenue === undefined ? { minor: '30000000', currency: 'RUB' } : overrides.currentRevenue,
      rows: [
        { id: 'doc_201', counterparty: 'ООО «ТрансСевер»', day: '2026-12-16', amount: { minor: '1800000', currency: 'RUB' } },
        { id: 'doc_202', counterparty: 'ИП Доставка', day: '2026-12-19', amount: { minor: '1200000', currency: 'RUB' } },
      ],
    },
  });
}

function makeOwnerPage(alert: LogisticsVarianceAlert | null, orgId = ORG_A): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  return {
    screen,
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    ...(alert ? { logisticsAlert: alert } : {}),
  };
}

function makeProblem(status: number, code: string, retryable: boolean, requestId: string) {
  return PersonaProblem.from(
    new Response(JSON.stringify({ code, retryable }), {
      status,
      headers: {
        'content-type': 'application/problem+json; charset=utf-8',
        'x-request-id': requestId,
      },
    }),
  );
}

function setViewport(width: number) {
  Object.defineProperty(window, 'innerWidth', { value: width, writable: true, configurable: true });
  window.dispatchEvent(new Event('resize'));
}

function mountShell(api: PersonaTransport, orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(AfPersonaShell, { api, orgId });
  app.component('UButton', {
    props: { variant: String, type: { type: String, default: 'button' } },
    template: '<button :type="type" data-af-ui-component="UButton"><slot/></button>',
  });
  app.component('UInput', {
    props: { modelValue: { type: String, default: '' }, type: { type: String, default: 'text' } },
    emits: ['update:modelValue'],
    template:
      '<input :type="type" data-af-ui-component="UInput" :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
  });
  app.mount(host);
  return { host, app };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  setViewport(1440);
  vi.restoreAllMocks();
});

describe('L13 logistics expense variance without AI (E14 & negative transitions)', () => {
  it('E14: opens comparable weeks from alert, shows +10 000 RUB and 10% share for both without AI, strips URL amounts, returns focus on Back', async () => {
    const alert = makeE14Alert();
    let writes = 0;
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(alert),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
    };

    const { host, app } = mountShell(api);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-alert-trigger]')).toBeTruthy());
      // Inject forbidden amount params into URL before navigation.
      window.history.replaceState(null, '', '/?section=cockpit&expense=999999&revenue=1&minor=1');

      host.querySelector<HTMLButtonElement>('[data-af-logistics-alert-trigger]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-state="ready"]')).toBeTruthy());

      expect(host.querySelector('[data-af-owner-section="pnl"]')).toBeTruthy();
      expect(host.querySelector('[data-af-logistics-meta]')?.textContent).toContain('Расчёт без ИИ');
      expect(host.querySelector('[data-af-logistics-delta]')?.textContent).toContain('+10\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-logistics-share-base]')?.textContent).toContain('10%');
      expect(host.querySelector('[data-af-logistics-share-current]')?.textContent).toContain('10%');
      expect(host.querySelector('[data-af-logistics-share-unchanged]')).toBeTruthy();
      expect(host.querySelector('[data-af-logistics-disclaimer]')?.textContent).toContain('Совпадение трендов не доказывает причину');
      expect(host.querySelector('[data-af-logistics-rows="base"]')?.textContent).toContain('ООО «ТрансСевер»');
      expect(host.querySelector('[data-af-logistics-rows="current"]')?.textContent).toContain('ИП Доставка');
      expect(host.querySelector('[data-af-logistics-reconcile-mismatch="base"]')).toBeNull();
      expect(host.querySelector('[data-af-logistics-reconcile-mismatch="current"]')).toBeNull();

      // URL must keep addressable period keys and strip all monetary params.
      expect(window.location.search).toContain('section=pnl');
      expect(window.location.search).toContain('navFilter=logistics');
      expect(window.location.search).toContain('baseStart=2026-12-07');
      expect(window.location.search).toContain('currEnd=2026-12-20');
      expect(window.location.search).not.toMatch(/expense=|revenue=|minor=|amount=|share=/i);

      // Resize preserves ready comparison.
      setViewport(360);
      await nextTick();
      expect(host.querySelector('[data-af-logistics-state="ready"]')).toBeTruthy();
      setViewport(1440);
      await nextTick();
      expect(host.querySelector('[data-af-logistics-delta]')?.textContent).toContain('+10\u00A0000,00 RUB');

      // Back returns to cockpit and focuses the alert trigger.
      host.querySelector<HTMLButtonElement>('[data-af-logistics-back]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      await nextTick();
      expect(document.activeElement).toBe(host.querySelector('[data-af-logistics-alert-trigger]'));
      expect(writes).toBe(0);
    } finally {
      app.unmount();
    }
  });

  it('handles missing/zero/negative denominators, BigInt precision, exact-vs-rounded share, org/basis/row guards', () => {
    const noRev = evaluateLogisticsComparison(
      makeE14Alert({ baseRevenue: null, currentRevenue: { minor: '0', currency: 'RUB' } }),
      ORG_A,
    );
    expect(noRev.comparable).toBe(true);
    if (noRev.comparable) {
      expect(noRev.baseShare.known).toBe(false);
      expect(noRev.baseShare.display).toBe('неизвестна');
      expect(noRev.currentShare.known).toBe(false);
      expect(noRev.currentShare.display).toBe('неизвестна');
      expect(noRev.exactShareEqual).toBeNull();
      expect(noRev.shareChanged).toBeNull();
      expect(noRev.expenseDelta.minor).toBe('1000000');
    }

    // L13-04 reviewer counterexample: 10000/100000 (10%) vs 10004/100000 (10.004%, rounded 10%).
    const subtle = evaluateLogisticsComparison(
      parseLogisticsAlert({
        id: 'subtle_share',
        orgId: ORG_A,
        basisRef: 'ledger.pnl.logistics.subtle',
        currency: 'RUB',
        basePeriod: {
          id: 'b',
          startDay: '2026-12-07',
          endDay: '2026-12-13',
          expense: { minor: '10000', currency: 'RUB' },
          revenue: { minor: '100000', currency: 'RUB' },
          rows: [],
        },
        currentPeriod: {
          id: 'c',
          startDay: '2026-12-14',
          endDay: '2026-12-20',
          expense: { minor: '10004', currency: 'RUB' },
          revenue: { minor: '100000', currency: 'RUB' },
          rows: [],
        },
      }),
      ORG_A,
    );
    expect(subtle.comparable).toBe(true);
    if (subtle.comparable) {
      expect(subtle.baseShare.display).toBe('10%');
      expect(subtle.currentShare.display).toBe('10%');
      expect(subtle.roundedDisplayEqual).toBe(true);
      expect(subtle.exactShareEqual).toBe(false);
      expect(subtle.shareChanged).toBe(true);
    }

    // L13-03: missing orgId fails closed when expectedOrgId is provided.
    const missingOrg = evaluateLogisticsComparison(makeE14Alert({ orgId: null }), ORG_A);
    expect(missingOrg.comparable).toBe(false);
    if (!missingOrg.comparable) expect(missingOrg.reasonCode).toBe('org_mismatch');

    // L13-03: empty basisRef fails closed.
    const noBasis = evaluateLogisticsComparison(
      { ...makeE14Alert(), basisRef: '   ' },
      ORG_A,
    );
    expect(noBasis.comparable).toBe(false);
    if (!noBasis.comparable) expect(noBasis.reasonCode).toBe('invalid_basis');

    // L13-03: mismatched requested period fails closed.
    const periodMismatch = evaluateLogisticsComparison(makeE14Alert(), ORG_A, {
      baseStart: '2026-12-01',
      baseEnd: '2026-12-07',
      currentStart: '2026-12-14',
      currentEnd: '2026-12-20',
    });
    expect(periodMismatch.comparable).toBe(false);
    if (!periodMismatch.comparable) expect(periodMismatch.reasonCode).toBe('period_mismatch');

    // L13-03: row outside period and duplicate row id fail reconciliation even when sum matches.
    const badRows = evaluateLogisticsComparison(
      makeE14Alert({
        baseRows: [
          { id: 'doc_dup', counterparty: 'ООО «Один»', day: '2026-12-15', amount: { minor: '1000000', currency: 'RUB' } },
          { id: 'doc_dup', counterparty: 'ООО «Один»', day: '2026-12-09', amount: { minor: '1000000', currency: 'RUB' } },
        ],
      }),
      ORG_A,
    );
    expect(badRows.comparable).toBe(true);
    if (badRows.comparable) {
      expect(badRows.baseReconciliation.difference.minor).toBe('0');
      expect(badRows.baseReconciliation.matches).toBe(false);
      expect(badRows.baseReconciliation.outOfPeriodRowIds).toEqual(['doc_dup']);
      expect(badRows.baseReconciliation.duplicateRowIds).toEqual(['doc_dup']);
    }

    const negRev = computeShareOfRevenue(
      parseMoneyDto({ minor: '100', currency: 'RUB' }),
      parseMoneyDto({ minor: '-500', currency: 'RUB' }),
    );
    expect(negRev.known).toBe(false);
    expect(negRev.display).toBe('неизвестна');

    const frac = computeShareOfRevenue(
      parseMoneyDto({ minor: '1025', currency: 'RUB' }),
      parseMoneyDto({ minor: '10000', currency: 'RUB' }),
    );
    expect(frac.display).toBe('10,25%');

    // Beyond Number.MAX_SAFE_INTEGER still computes exact 10%.
    const huge = computeShareOfRevenue(
      parseMoneyDto({ minor: '900719925474099300', currency: 'RUB' }),
      parseMoneyDto({ minor: '9007199254740993000', currency: 'RUB' }),
    );
    expect(huge.display).toBe('10%');

    const mismatch = evaluateLogisticsComparison(
      makeE14Alert({
        baseRows: [{ id: 'doc_1', counterparty: 'ООО «Один»', day: '2026-12-09', amount: { minor: '500000', currency: 'RUB' } }],
      }),
      ORG_A,
    );
    expect(mismatch.comparable).toBe(true);
    if (mismatch.comparable) {
      expect(mismatch.baseReconciliation.matches).toBe(false);
      expect(mismatch.baseReconciliation.difference.minor).toBe('1500000');
    }

    // Mixed currency fails closed during parse.
    expect(() =>
      parseLogisticsAlert({
        id: 'bad_fx',
        currency: 'RUB',
        basePeriod: {
          startDay: '2026-12-07',
          endDay: '2026-12-13',
          expense: { minor: '100', currency: 'EUR' },
          rows: [],
        },
        currentPeriod: {
          startDay: '2026-12-14',
          endDay: '2026-12-20',
          expense: { minor: '200', currency: 'RUB' },
          rows: [],
        },
      }),
    ).toThrow(/currency_mismatch/);
  });

  it('L13-02 & L13-04 DOM: refuses silent date swap without loader, warns on rounded-only share equality, hides panel on sales/balance', async () => {
    const subtleAlert = parseLogisticsAlert({
      id: 'subtle_dom',
      orgId: ORG_A,
      basisRef: 'ledger.pnl.logistics.subtle',
      currency: 'RUB',
      basePeriod: {
        id: 'b',
        startDay: '2026-12-07',
        endDay: '2026-12-13',
        expense: { minor: '10000', currency: 'RUB' },
        revenue: { minor: '100000', currency: 'RUB' },
        rows: [],
      },
      currentPeriod: {
        id: 'c',
        startDay: '2026-12-14',
        endDay: '2026-12-20',
        expense: { minor: '10004', currency: 'RUB' },
        revenue: { minor: '100000', currency: 'RUB' },
        rows: [],
      },
    });
    const { host, app } = mountShell({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(subtleAlert),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
    });
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-alert-trigger]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-logistics-alert-trigger]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-state="ready"]')).toBeTruthy());

      // Exact share differs even though rounded display matches 10% -> must NOT claim unchanged.
      expect(host.querySelector('[data-af-logistics-share-unchanged]')).toBeNull();
      expect(host.querySelector('[data-af-logistics-share-rounded-only]')).toBeTruthy();

      // Switching pnl filter away from logistics hides the panel cleanly.
      window.history.replaceState(null, '', '/?section=pnl&navFilter=sales');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector('[data-af-logistics-state="ready"]')).toBeNull();

      // Return to logistics and submit changed dates without loader -> must fail explicitly, never reuse old amounts.
      window.history.replaceState(null, '', '/?section=pnl&navFilter=logistics');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-period-picker]')).toBeTruthy());
      host.querySelector<HTMLFormElement>('[data-af-logistics-period-picker]')!.dispatchEvent(new Event('submit', { cancelable: true }));
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-state="error"]')).toBeTruthy());
      expect(host.querySelector('[data-af-logistics-delta]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('rejects incomparable periods without causal claim and recovers via period picker', async () => {
    let returnUnequal = true;
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        period: '2026-12-01 — 2026-12-31',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(makeE14Alert({ baseStart: '2026-12-09', baseEnd: '2026-12-13' })),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadLogisticsBreakdown: async q =>
        returnUnequal
          ? makeE14Alert({ baseStart: q.baseStart, baseEnd: q.baseEnd, currentStart: q.currentStart, currentEnd: q.currentEnd })
          : makeE14Alert(),
    };

    const { host, app } = mountShell(api);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-alert-trigger]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-logistics-alert-trigger]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-state="incomparable"]')).toBeTruthy());

      expect(host.querySelector('[data-af-logistics-state="incomparable"]')?.getAttribute('data-af-logistics-reason')).toBe('unequal_duration');
      expect(host.querySelector('[data-af-logistics-delta]')).toBeNull();
      expect(host.querySelector('[data-af-logistics-disclaimer]')).toBeNull();

      // Fix periods through period picker form.
      returnUnequal = false;
      const startInput = host.querySelector<HTMLInputElement>('[data-af-logistics-base-start]')!;
      startInput.value = '2026-12-07';
      startInput.dispatchEvent(new Event('input'));
      host.querySelector<HTMLFormElement>('[data-af-logistics-period-picker]')!.dispatchEvent(new Event('submit', { cancelable: true }));
      await vi.waitFor(() => expect(host.querySelector('[data-af-logistics-state="ready"]')).toBeTruthy());
      expect(host.querySelector('[data-af-logistics-delta]')?.textContent).toContain('+10\u00A0000,00 RUB');
    } finally {
      app.unmount();
    }

    // Inverted periods also refuse causal explanation.
    const inverted = evaluateLogisticsComparison(
      makeE14Alert({ baseStart: '2026-12-14', baseEnd: '2026-12-20', currentStart: '2026-12-07', currentEnd: '2026-12-13' }),
      ORG_A,
    );
    expect(inverted.comparable).toBe(false);
    if (!inverted.comparable) expect(inverted.reasonCode).toBe('inverted_period');
  });

  it('handles restricted role, 403/503 retry, org-switch late response, popstate, and legacy page without alert', async () => {
    // 1. Restricted role without `pnl` hides banner and issues 0 reads.
    let reads = 0;
    const restrictedOwner: Destination = { ...OWNER, navSections: ['cockpit'] };
    window.history.replaceState(null, '', '/?section=pnl&navFilter=logistics');
    const hRestricted = mountShell({
      shell: async () => ({ active: restrictedOwner, destinations: [restrictedOwner], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(makeE14Alert()),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadLogisticsBreakdown: async () => {
        reads++;
        return makeE14Alert();
      },
    });
    try {
      await vi.waitFor(() => expect(hRestricted.host.querySelector('[data-af-owner-route-error]')).toBeTruthy());
      expect(hRestricted.host.querySelector('[data-af-logistics-alert-trigger]')).toBeNull();
      expect(reads).toBe(0);
    } finally {
      hRestricted.app.unmount();
    }

    // 2. 403 non-retryable hides amounts/rows; 503 retryable recovers cleanly.
    window.history.replaceState(null, '', '/?section=pnl&navFilter=logistics&baseStart=2026-12-07&baseEnd=2026-12-13&currStart=2026-12-14&currEnd=2026-12-20&currency=RUB');
    let mode: '403' | '503' | 'ok' = '403';
    const apiErr: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(null),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadLogisticsBreakdown: async () => {
        if (mode === '403') throw await makeProblem(403, 'aifina.authz.access_denied', false, 'log-403');
        if (mode === '503') throw await makeProblem(503, 'aifina.infra.unavailable', true, 'log-503');
        return makeE14Alert();
      },
    };
    const h403 = mountShell(apiErr);
    try {
      await vi.waitFor(() => expect(h403.host.querySelector('[data-af-logistics-state="error"]')).toBeTruthy());
      expect(h403.host.querySelector('[data-af-logistics-rows="base"]')).toBeNull();
      expect(h403.host.querySelector('[data-af-logistics-support-ref]')?.textContent).toContain('log-403');
      expect(h403.host.querySelector('[data-af-logistics-retry]')).toBeNull();
    } finally {
      h403.app.unmount();
    }

    mode = '503';
    const h503 = mountShell(apiErr);
    try {
      await vi.waitFor(() => expect(h503.host.querySelector('[data-af-logistics-retry]')).toBeTruthy());
      expect(h503.host.querySelector('[data-af-logistics-support-ref]')?.textContent).toContain('log-503');
      mode = 'ok';
      h503.host.querySelector<HTMLButtonElement>('[data-af-logistics-retry]')!.click();
      await vi.waitFor(() => expect(h503.host.querySelector('[data-af-logistics-state="ready"]')).toBeTruthy());
    } finally {
      h503.app.unmount();
    }

    // 3. Late orgA response after switching to orgB is discarded.
    let resolveOrgA!: (v: LogisticsVarianceAlert) => void;
    const orgAAlert = makeE14Alert({ orgId: ORG_A });
    const orgBAlert = makeE14Alert({ orgId: ORG_B });
    const activeApi = ref<PersonaTransport>({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(null, ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadLogisticsBreakdown: async () => new Promise<LogisticsVarianceAlert>(r => { resolveOrgA = r; }),
    });
    const activeOrgId = ref(ORG_A);
    const hostOrg = document.createElement('div');
    document.body.append(hostOrg);
    const orgApp = createApp({
      render: () => h(AfPersonaShell, { api: activeApi.value, orgId: activeOrgId.value }),
    });
    orgApp.component('UButton', {
      props: { variant: String, type: { type: String, default: 'button' } },
      template: '<button :type="type" data-af-ui-component="UButton"><slot/></button>',
    });
    orgApp.component('UInput', {
      props: { modelValue: { type: String, default: '' }, type: { type: String, default: 'text' } },
      emits: ['update:modelValue'],
      template:
        '<input :type="type" data-af-ui-component="UInput" :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
    });
    orgApp.mount(hostOrg);
    try {
      await vi.waitFor(() => expect(resolveOrgA).toBeTypeOf('function'));
      activeApi.value = {
        shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_B }),
        activate: async () => {},
        screen: async () => makeOwnerPage(orgBAlert, ORG_B),
        search: async () => [],
        post: async () => { throw new Error('unexpected write'); },
        loadLogisticsBreakdown: async () => orgBAlert,
      };
      activeOrgId.value = ORG_B;
      await vi.waitFor(() => expect(hostOrg.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      resolveOrgA(orgAAlert);
      await nextTick();
      expect(hostOrg.querySelector('[data-af-logistics-state="error"]')).toBeNull();
    } finally {
      orgApp.unmount();
    }

    // 4. Legacy response without logisticsAlert leaves pnl unaffected.
    window.history.replaceState(null, '', '/?section=pnl');
    const hLegacy = mountShell({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(null),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
    });
    try {
      await vi.waitFor(() => expect(hLegacy.host.querySelector('[data-af-owner-view="pnl"]')).toBeTruthy());
      expect(hLegacy.host.querySelector('[data-af-signal="profit_mtd"]')).toBeTruthy();
      expect(hLegacy.host.querySelector('[data-af-logistics-state]')).toBeNull();

      // Popstate re-triggers URL filter cleanly without writes.
      window.history.replaceState(null, '', '/?section=pnl&navFilter=logistics');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(hLegacy.host.querySelector('[data-af-owner-filter]')?.textContent).toContain('Логистика');
    } finally {
      hLegacy.app.unmount();
    }
  });
});
