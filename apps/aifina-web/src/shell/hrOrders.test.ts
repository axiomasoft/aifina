// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  HR_NEW_ORDER_ACTION_ID,
  HR_ORDERS_BASIS_DENIED_MESSAGE,
  HR_ORDERS_EMPTY_SELECT_LABEL,
  HR_ORDERS_INCOMPLETE_NOTE,
  HR_ORDERS_MISSING_TARGET_MESSAGE,
  HR_ORDERS_ROUTE_REVOKED_MESSAGE,
  HR_ORDERS_SCREEN_ID,
  HR_ORDERS_SOURCE_UNCONFIGURED_MESSAGE,
  filterHrOrdersByContract,
  formatDurationDaysRu,
  isValidDurationDaysMilli,
  mergeHrOrders,
  readHrOrdersRoute,
  writeHrOrdersRoute,
  type HrContractRef,
  type HrOrdersListRequest,
  type HrOrdersListResponse,
  type HrOrderSummary,
  type HrPrepareOrderRequest,
  type HrPrepareOrderResult,
  type HrRereadOrderRequest,
} from './hrOrders';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const EMP_E = 'emp_E';
const CONTRACT_T = 'ctr_T';
const CONTRACT_T2 = 'ctr_T2';
const ORDER_H1 = 'ord_H1';
const ORDER_H2 = 'ord_H2';
const SECRET_MARKER = 'SECRET_ORDER_NOTE_H1_9988';
const PERIOD_RESP = 'Главный бухгалтер (ответственный за 2026-03)';

const HR_DEST: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'],
};

const HR_DEST_NO_ORDERS: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['timesheets', 'payroll_runs', 'pii_cards'],
};

const CONTRACTS_A: readonly HrContractRef[] = [
  {
    employeeId: EMP_E,
    employeeLabel: 'Сотрудник Е',
    contractId: CONTRACT_T,
    contractLabel: 'Договор Т',
    orgId: ORG_A,
  },
  {
    employeeId: EMP_E,
    employeeLabel: 'Сотрудник Е',
    contractId: CONTRACT_T2,
    contractLabel: 'Договор Т2',
    orgId: ORG_A,
  },
];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeHrPage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    role: 'hr_payroll',
    permissionsVersion,
    period: '2026-04-01 — 2026-04-30',
    freshness: '2026-04-10T09:00:00Z',
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'hr_payroll',
          entityRef: 'hr_payroll',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Кадры и расчёт',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'hr_orders', component: 'AfSection', label: 'Кадровые документы'},
              {id: 'timesheets', component: 'AfSection', label: 'Табели'},
              {id: 'payroll_runs', component: 'AfSection', label: 'Расчёт зарплаты'},
              {id: 'pii_cards', component: 'AfSection', label: 'Сотрудники'},
            ],
          },
        },
      },
    },
  } as Page;
}

function makeOrder(overrides: Partial<HrOrderSummary> = {}): HrOrderSummary {
  return {
    orderId: ORDER_H1,
    orgId: ORG_A,
    employeeId: EMP_E,
    employeeLabel: 'Сотрудник Е',
    contractId: CONTRACT_T,
    contractLabel: 'Договор Т',
    orderKind: 'LATE_ABSENCE',
    effectiveDate: '2026-03-18',
    postingPeriod: '2026-04',
    durationDaysMilli: '1000',
    version: 'v1',
    status: 'DRAFT',
    consequenceSummary: 'Корректировка 1,000 дн. отражается в апреле 2026-04',
    closedPeriodLabel: '2026-03',
    closedPeriodReopened: false,
    basisAllowed: true,
    dateAllowed: true,
    periodResponsible: PERIOD_RESP,
    ...overrides,
  };
}

function makePrepareResult(overrides: Partial<HrPrepareOrderResult> = {}): HrPrepareOrderResult {
  return {
    orderId: ORDER_H1,
    orgId: ORG_A,
    employeeId: EMP_E,
    employeeLabel: 'Сотрудник Е',
    contractId: CONTRACT_T,
    contractLabel: 'Договор Т',
    orderKind: 'LATE_ABSENCE',
    effectiveDate: '2026-03-18',
    postingPeriod: '2026-04',
    durationDaysMilli: '1000',
    version: 'v1',
    status: 'DRAFT',
    attemptKey: 'hr_ord_attempt_1',
    consequenceSummary: 'Корректировка 1,000 дн. отражается в апреле 2026-04',
    closedPeriodLabel: '2026-03',
    closedPeriodReopened: false,
    basisAllowed: true,
    dateAllowed: true,
    periodResponsible: PERIOD_RESP,
    permissionsVersion: 'p7',
    receiptRef: 'rcpt_h1_v1',
    ...overrides,
  };
}

function makeProblem(status: number, code: string, detail: string, retryable: boolean, requestId: string) {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({code, detail, retryable, correlationId: requestId}),
      {status, headers: {'content-type': 'application/problem+json', 'x-request-id': requestId}},
    ),
  );
}

function mountShell(api: PersonaTransport, extraProps: Record<string, unknown> = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(AfPersonaShell, {api, ...extraProps});
  app.mount(host);
  return {
    host,
    unmount() {
      app.unmount();
      host.remove();
    },
  };
}

beforeEach(() => {
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('hrOrders pure helpers', () => {
  it('validates and formats canonical duration decimal strings without floats', () => {
    expect(isValidDurationDaysMilli('1000')).toBe(true);
    expect(isValidDurationDaysMilli('500')).toBe(true);
    expect(isValidDurationDaysMilli('0')).toBe(false);
    expect(isValidDurationDaysMilli('-1000')).toBe(false);
    expect(isValidDurationDaysMilli('1.5')).toBe(false);
    expect(formatDurationDaysRu('1000')).toBe('1,000 дн. (1000 тыс. дн.)');
    expect(formatDurationDaysRu('12500')).toBe('12,500 дн. (12500 тыс. дн.)');
    expect(formatDurationDaysRu('bad')).toBe('некорректная длительность');
  });

  it('parses and writes safe HR route params and ignores invalid characters', () => {
    writeHrOrdersRoute({
      section: 'hr_orders',
      period: '2026-04',
      employeeId: EMP_E,
      contractId: CONTRACT_T,
      orderId: ORDER_H1,
    });
    expect(readHrOrdersRoute()).toEqual({
      section: 'hr_orders',
      period: '2026-04',
      employeeId: EMP_E,
      contractId: CONTRACT_T,
      orderId: ORDER_H1,
    });
    expect(readHrOrdersRoute('?section=BAD!&hrPeriod=99-99&hrOrder=../x')).toEqual({
      section: '',
      period: '',
      employeeId: '',
      contractId: '',
      orderId: '',
    });
  });

  it('merges orders deduplicating by orderId and filters strictly by contractId', () => {
    const h1 = makeOrder({orderId: ORDER_H1, contractId: CONTRACT_T});
    const h2 = makeOrder({orderId: ORDER_H2, contractId: CONTRACT_T2});
    const merged = mergeHrOrders([h1], [h1, h2]);
    expect(merged).toHaveLength(2);
    expect(filterHrOrdersByContract(merged, CONTRACT_T).map(i => i.orderId)).toEqual([ORDER_H1]);
    expect(filterHrOrdersByContract(merged, CONTRACT_T2).map(i => i.orderId)).toEqual([ORDER_H2]);
  });
});

describe('AfPersonaShell hr_orders (L46b)', () => {
  it('fails closed without owner or lastDraft leak when listHrOrders is unconfigured', async () => {
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: HR_DEST,
        destinations: [HR_DEST],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
    };
    window.history.replaceState(null, '', '/?section=payroll_runs');
    const mounted = mountShell(api);
    try {
      await flush(10);
      expect(mounted.host.querySelector('[data-af-hr-payroll-runs-heading]')?.textContent).toBe(
        'Расчёт зарплаты',
      );
      expect(mounted.host.textContent).not.toContain('Owner Cockpit');
      const openBtn = mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-open-hr-orders]');
      expect(openBtn).toBeTruthy();
      openBtn!.click();
      await flush(10);

      expect(mounted.host.querySelector(`[data-af-screen-id="${HR_ORDERS_SCREEN_ID}"]`)).toBeTruthy();
      expect(mounted.host.querySelector('[data-af-hr-unconfigured]')?.textContent).toContain(
        HR_ORDERS_SOURCE_UNCONFIGURED_MESSAGE,
      );
      const newBtn = mounted.host.querySelector<HTMLButtonElement>(
        `[data-af-action-id="${HR_NEW_ORDER_ACTION_ID}"]`,
      );
      expect(newBtn?.disabled).toBe(true);
      expect(mounted.host.textContent).not.toContain('lastDraft');
      expect(mounted.host.textContent).not.toContain('Owner Cockpit');
    } finally {
      mounted.unmount();
    }
  });

  it('handles full empty state, delayed last page, and basis-denied masking', async () => {
    const listMock = vi
      .fn<(req: HrOrdersListRequest, signal?: AbortSignal) => Promise<HrOrdersListResponse>>()
      // 1) Full empty response
      .mockResolvedValueOnce({
        orgId: ORG_A,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        items: [],
        availableContracts: CONTRACTS_A,
        permissionsVersion: 'p7',
      })
      // 2) Incomplete response (last page delayed)
      .mockResolvedValueOnce({
        orgId: ORG_A,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: false,
        nextCursor: 'cursor_p2',
        items: [],
        availableContracts: CONTRACTS_A,
        permissionsVersion: 'p7',
      })
      // 3) Basis denied response with secret marker that must stay hidden
      .mockResolvedValueOnce({
        orgId: ORG_A,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: false,
        canAccessDate: false,
        complete: true,
        items: [
          makeOrder({
            basisAllowed: false,
            consequenceSummary: SECRET_MARKER,
            employeeLabel: SECRET_MARKER,
            periodResponsible: PERIOD_RESP,
          }),
        ],
        availableContracts: CONTRACTS_A,
        periodResponsible: PERIOD_RESP,
        permissionsVersion: 'p7',
      });

    window.history.replaceState(null, '', '/?section=hr_orders');
    const mounted = mountShell({
      shell: async () => ({active: HR_DEST, destinations: [HR_DEST], orgId: ORG_A, permissionsVersion: 'p7'}),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
      listHrOrders: listMock,
    });
    try {
      await flush(10);
      // Empty complete state shows «Выбрать сотрудника»
      expect(mounted.host.querySelector('[data-af-hr-empty]')).toBeTruthy();
      expect(mounted.host.querySelector('[data-af-hr-select-employee]')?.textContent).toBe(
        HR_ORDERS_EMPTY_SELECT_LABEL,
      );
      expect(mounted.host.querySelector('[data-af-hr-perm-read]')?.getAttribute('data-af-hr-perm-read')).toBe('true');
      expect(mounted.host.querySelector('[data-af-hr-perm-manage]')?.getAttribute('data-af-hr-perm-manage')).toBe('true');
      expect(mounted.host.querySelector('[data-af-hr-perm-date]')?.getAttribute('data-af-hr-perm-date')).toBe('true');

      // Reload -> incomplete page MUST NOT show empty state
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-reload]')!.click();
      await flush(10);
      expect(mounted.host.querySelector('[data-af-hr-orders-incomplete]')?.textContent).toBe(
        HR_ORDERS_INCOMPLETE_NOTE,
      );
      expect(mounted.host.querySelector('[data-af-hr-empty]')).toBeNull();
      expect(mounted.host.querySelector('[data-af-hr-orders-load-more]')).toBeTruthy();

      // Reload -> basis denied hides secret marker and shows period responsible
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-reload]')!.click();
      await flush(10);
      expect(mounted.host.textContent).not.toContain(SECRET_MARKER);
      expect(mounted.host.querySelector('[data-af-hr-order-masked="ord_H1"]')?.textContent).toContain(
        HR_ORDERS_BASIS_DENIED_MESSAGE,
      );
      expect(mounted.host.querySelector('[data-af-hr-period-responsible]')?.textContent).toContain(PERIOD_RESP);
      expect(mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-new-order]')?.disabled).toBe(true);
    } finally {
      mounted.unmount();
    }
  });

  it('completes Z212: lost response recovery across resize/close, neighbor contract isolation, and single H1 v1', async () => {
    const committed = new Map<string, HrPrepareOrderResult>();
    let prepareCalls = 0;
    let rereadCalls = 0;

    const listHrOrders = vi.fn(async (req: HrOrdersListRequest): Promise<HrOrdersListResponse> => {
      const all = [...committed.values()].map(r =>
        makeOrder({
          orderId: r.orderId,
          contractId: r.contractId,
          contractLabel: r.contractLabel,
          effectiveDate: r.effectiveDate,
          postingPeriod: r.postingPeriod,
          durationDaysMilli: r.durationDaysMilli,
          version: r.version,
          closedPeriodLabel: r.closedPeriodLabel ?? '2026-03',
          closedPeriodReopened: r.closedPeriodReopened ?? false,
        }),
      );
      const items = req.contractId ? all.filter(i => i.contractId === req.contractId) : all;
      return {
        orgId: ORG_A,
        period: req.period ?? '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        items,
        availableContracts: CONTRACTS_A,
        permissionsVersion: 'p7',
      };
    });

    const prepareHrOrder = vi.fn(async (req: HrPrepareOrderRequest): Promise<HrPrepareOrderResult> => {
      prepareCalls += 1;
      const saved = makePrepareResult({
        attemptKey: req.attemptKey,
        employeeId: req.employeeId,
        contractId: req.contractId,
        effectiveDate: req.effectiveDate,
        postingPeriod: req.postingPeriod,
        durationDaysMilli: req.durationDaysMilli,
      });
      committed.set(req.attemptKey, saved);
      // Simulate lost network response after server commit.
      throw await makeProblem(503, 'aifina.infra.upstream_unavailable', 'timeout', true, 'trc_z212_503');
    });

    const rereadHrOrder = vi.fn(async (req: HrRereadOrderRequest): Promise<HrPrepareOrderResult | null> => {
      rereadCalls += 1;
      return committed.get(req.attemptKey) ?? null;
    });

    window.history.replaceState(null, '', '/?section=hr_orders&hrEmp=emp_E&hrContract=ctr_T&hrPeriod=2026-04');
    const mounted = mountShell({
      shell: async () => ({active: HR_DEST, destinations: [HR_DEST], orgId: ORG_A, permissionsVersion: 'p7'}),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
      listHrOrders,
      prepareHrOrder,
      rereadHrOrder,
    });
    try {
      await flush(10);
      // Open prepare form
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-new-order]')!.click();
      await flush(6);

      const dateInput = mounted.host.querySelector<HTMLInputElement>('[data-af-hr-draft-date]')!;
      dateInput.value = '2026-03-18';
      dateInput.dispatchEvent(new Event('input'));
      const durInput = mounted.host.querySelector<HTMLInputElement>('[data-af-hr-draft-duration]')!;
      durInput.value = '1000';
      durInput.dispatchEvent(new Event('input'));
      await flush(4);

      // Before approval, preview displays effective date, contract, April reflection, closed March rule
      const preview = mounted.host.querySelector('[data-af-hr-preview]')?.textContent ?? '';
      expect(preview).toContain('2026-03-18');
      expect(preview).toContain('Договор Т');
      expect(preview).toContain('2026-04');
      expect(preview).toContain('Закрытый период не переоткрывается');

      // Submit -> 503 lost response after commit
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-submit-order]')!.click();
      await flush(10);
      expect(prepareCalls).toBe(1);
      expect(mounted.host.querySelector('[data-af-hr-pending-recovery]')).toBeTruthy();
      const attemptKey =
        mounted.host.querySelector('[data-af-hr-attempt-key]')?.getAttribute('data-af-hr-attempt-key') ?? '';
      expect(attemptKey).toMatch(/^hr_ord_/);
      expect(mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-submit-order]')?.disabled).toBe(true);

      // Close prepare panel & resize 1366 -> 1367 -> pending recovery MUST survive outside panel
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-prepare-close]')!.click();
      Object.defineProperty(window, 'innerWidth', {configurable: true, value: 1366});
      window.dispatchEvent(new Event('resize'));
      await flush(4);
      Object.defineProperty(window, 'innerWidth', {configurable: true, value: 1367});
      window.dispatchEvent(new Event('resize'));
      await flush(6);
      expect(mounted.host.querySelector('[data-af-hr-attempt-key]')?.getAttribute('data-af-hr-attempt-key')).toBe(
        attemptKey,
      );

      // Switch to neighbor contract T2 -> H1 must NOT appear there
      const select = mounted.host.querySelector<HTMLSelectElement>('[data-af-hr-contract-filter]')!;
      select.value = CONTRACT_T2;
      select.dispatchEvent(new Event('change'));
      await flush(10);
      expect(mounted.host.querySelector(`[data-af-hr-order-row="${ORDER_H1}"]`)).toBeNull();

      // Switch back to contract T and reread pending order -> finds single H1 v1, March not reopened
      select.value = CONTRACT_T;
      select.dispatchEvent(new Event('change'));
      await flush(8);
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-reread-pending]')!.click();
      await flush(10);
      expect(prepareCalls).toBe(1);
      expect(rereadCalls).toBe(1);
      expect(mounted.host.querySelectorAll(`[data-af-hr-order-row="${ORDER_H1}"]`)).toHaveLength(1);
      expect(mounted.host.querySelector('[data-af-hr-closed-period="ord_H1"]')?.textContent).toContain(
        'Период 2026-03: не переоткрыт',
      );
      expect(mounted.host.querySelector('[data-af-hr-pending-recovery]')).toBeNull();

      // Open detail and verify return-to-date-and-contract, then close and check focus return
      mounted.host.querySelector<HTMLButtonElement>(`[data-af-hr-open-order="${ORDER_H1}"]`)!.click();
      await flush(8);
      expect(mounted.host.querySelector('[data-af-hr-detail-closed-status]')?.textContent).toBe('не переоткрыт');
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-return-date-contract]')!.click();
      await flush(8);
      expect(mounted.host.querySelector<HTMLInputElement>('[data-af-hr-draft-date]')?.value).toBe('2026-03-18');
      expect(mounted.host.querySelector<HTMLSelectElement>('[data-af-hr-draft-contract]')?.value).toBe(CONTRACT_T);
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-prepare-close]')!.click();
      await flush(6);
      mounted.host.querySelector<HTMLButtonElement>(`[data-af-hr-open-order="${ORDER_H1}"]`)!.click();
      await flush(8);
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-detail-close]')!.click();
      await flush(8);
      expect(document.activeElement?.getAttribute('data-af-hr-open-order')).toBe(ORDER_H1);
    } finally {
      mounted.unmount();
    }
  });

  it('drops stale responses on org switch, handles popstate Back, missing H1, 403/503, and p7->p8 revocation', async () => {
    const stalePage = deferred<HrOrdersListResponse>();
    const orgAResponse: HrOrdersListResponse = {
      orgId: ORG_A,
      period: '2026-04',
      canReadEmployee: true,
      canManageOrder: true,
      canAccessDate: true,
      complete: true,
      items: [makeOrder({orderId: ORDER_H1, employeeLabel: 'ORG_A_EMP_MARKER'})],
      availableContracts: CONTRACTS_A,
      permissionsVersion: 'p7',
    };
    const orgBResponse: HrOrdersListResponse = {
      orgId: ORG_B,
      period: '2026-04',
      canReadEmployee: true,
      canManageOrder: true,
      canAccessDate: true,
      complete: true,
      items: [makeOrder({orderId: ORDER_H2, orgId: ORG_B, employeeLabel: 'Сотрудник Б'})],
      availableContracts: [],
      permissionsVersion: 'p7',
    };

    const listHrOrders = vi
      .fn<(req: HrOrdersListRequest, signal?: AbortSignal) => Promise<HrOrdersListResponse>>()
      // 1) Initial load with missing target H1 -> must NOT auto-substitute H2
      .mockResolvedValueOnce({
        orgId: ORG_A,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        items: [makeOrder({orderId: ORDER_H2, contractId: CONTRACT_T})],
        availableContracts: CONTRACTS_A,
        permissionsVersion: 'p7',
      })
      // 2) Delayed orgA request that resolves AFTER org switch/revocation
      .mockImplementationOnce(() => stalePage.promise)
      // 3) 403 error without PII leak
      .mockImplementationOnce(async () => {
        throw await makeProblem(403, 'aifina.auth.permission_denied', SECRET_MARKER, false, 'trc_403_hr');
      })
      // 4) p7 -> p8 revocation detected via permissionsVersion mismatch
      .mockResolvedValueOnce({...orgAResponse, permissionsVersion: 'p8'})
      // Unused fallback
      .mockResolvedValue(orgBResponse);

    window.history.replaceState(null, '', '/?section=hr_orders&hrOrder=ord_H1&hrContract=ctr_T');
    const mounted = mountShell({
      shell: async () => ({active: HR_DEST, destinations: [HR_DEST], orgId: ORG_A, permissionsVersion: 'p7'}),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
      listHrOrders,
    });
    try {
      await flush(10);
      // Disappeared H1 must NOT substitute H2
      expect(mounted.host.querySelector('[data-af-hr-notice]')?.textContent).toBe(HR_ORDERS_MISSING_TARGET_MESSAGE);
      expect(mounted.host.querySelector('[data-af-hr-detail]')).toBeNull();
      expect(window.location.search).not.toContain('hrOrder=ord_H1');

      // Trigger popstate Back while stale request is in flight
      window.history.pushState({}, '', '/?section=hr_orders&hrPeriod=2026-04');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush(6);
      // Navigate to payroll_runs before stale response resolves
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-orders-heading]');
      window.history.pushState({}, '', '/?section=payroll_runs');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush(4);
      stalePage.resolve(orgAResponse);
      await flush(6);
      // Must be on payroll_runs and never leak stale orgA marker
      expect(mounted.host.querySelector('[data-af-hr-payroll-runs-heading]')).toBeTruthy();
      expect(mounted.host.textContent).not.toContain('ORG_A_EMP_MARKER');

      // Return to hr_orders -> 403 error hides secret detail & prints safe trace ref
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-open-hr-orders]')!.click();
      await flush(10);
      expect(mounted.host.querySelector('[data-af-hr-forbidden]')).toBeTruthy();
      expect(mounted.host.textContent).not.toContain(SECRET_MARKER);
      expect(mounted.host.querySelector('[data-af-hr-support-ref="trc_403_hr"]')).toBeTruthy();

      // Reload -> p7 -> p8 revocation locks protected view immediately
      mounted.host.querySelector<HTMLButtonElement>('[data-af-hr-reload]')!.click();
      await flush(10);
      expect(mounted.host.querySelector('[data-af-hr-orders-list]')).toBeNull();
      expect(mounted.host.textContent).not.toContain('ORG_A_EMP_MARKER');
    } finally {
      mounted.unmount();
    }
  });

  it('redirects revoked hr_orders direct link back to payroll_runs without stale fields', async () => {
    window.history.replaceState(null, '', '/?section=hr_orders&hrOrder=ord_H1&hrContract=ctr_T');
    const mounted = mountShell({
      shell: async () => ({
        active: HR_DEST_NO_ORDERS,
        destinations: [HR_DEST_NO_ORDERS],
        orgId: ORG_A,
        permissionsVersion: 'p8',
      }),
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p8'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
    });
    try {
      await flush(10);
      expect(mounted.host.querySelector('[data-af-hr-payroll-runs-heading]')).toBeTruthy();
      expect(mounted.host.querySelector('[data-af-hr-orders-nav-disabled]')).toBeTruthy();
      expect(mounted.host.textContent).toContain(HR_ORDERS_ROUTE_REVOKED_MESSAGE);
      expect(window.location.search).not.toContain('hrOrder=');
      expect(window.location.search).not.toContain('hrContract=');
      expect(window.location.search).toContain('section=payroll_runs');
    } finally {
      mounted.unmount();
    }
  });

  it('drops stale orgA response after mid-flight org switch to orgB and handles pre-login 503', async () => {
    const staleOrgA = deferred<HrOrdersListResponse>();
    let currentOrg = ORG_A;
    const listHrOrders = vi.fn(async (req: HrOrdersListRequest): Promise<HrOrdersListResponse> => {
      if (req.orgId === ORG_A) return staleOrgA.promise;
      return {
        orgId: ORG_B,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        items: [
          makeOrder({
            orderId: ORDER_H2,
            orgId: ORG_B,
            employeeLabel: 'Сотрудник Фирмы Б',
            contractId: 'ctr_B1',
            contractLabel: 'Договор Б1',
          }),
        ],
        availableContracts: [],
        permissionsVersion: 'p7',
      };
    });

    const api: PersonaTransport = {
      shell: async () => ({
        active: HR_DEST,
        destinations: [HR_DEST],
        orgId: currentOrg,
        orgTitle: currentOrg === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makeHrPage(currentOrg, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
      listHrOrders,
    };

    window.history.replaceState(null, '', '/?section=hr_orders');
    const mountedA = mountShell(api);
    try {
      await flush(8);
      // Switch org mid-flight while orgA request is still pending
      currentOrg = ORG_B;
      window.dispatchEvent(new CustomEvent('aifina:scope-changed', {detail: {orgId: ORG_B, role: 'hr_payroll'}}));
      await flush(8);
      expect(mountedA.host.textContent).toContain('Компания изменена в другой вкладке');

      // Now stale orgA response arrives late -> must be dropped completely
      staleOrgA.resolve({
        orgId: ORG_A,
        period: '2026-04',
        canReadEmployee: true,
        canManageOrder: true,
        canAccessDate: true,
        complete: true,
        items: [makeOrder({orderId: ORDER_H1, orgId: ORG_A, employeeLabel: 'LEAK_ORG_A_ROW'})],
        availableContracts: CONTRACTS_A,
        permissionsVersion: 'p7',
      });
      await flush(8);
      expect(mountedA.host.textContent).not.toContain('LEAK_ORG_A_ROW');
      expect(mountedA.host.querySelector(`[data-af-hr-order-row="${ORDER_H1}"]`)).toBeNull();
    } finally {
      mountedA.unmount();
    }

    // Re-enter in orgB -> only orgB rows visible, zero orgA leak
    window.history.replaceState(null, '', '/?section=hr_orders');
    const mountedB = mountShell(api);
    try {
      await flush(10);
      expect(mountedB.host.querySelector(`[data-af-hr-order-row="${ORDER_H2}"]`)).toBeTruthy();
      expect(mountedB.host.querySelector(`[data-af-hr-order-row="${ORDER_H1}"]`)).toBeNull();
      expect(mountedB.host.textContent).not.toContain('LEAK_ORG_A_ROW');
    } finally {
      mountedB.unmount();
    }

    // Pre-login 503 on shell must not render any HR orders
    const downMounted = mountShell({
      shell: async () => {
        throw await makeProblem(503, 'aifina.infra.upstream_unavailable', 'down', true, 'trc_pre_503');
      },
      activate: async () => {},
      screen: async () => makeHrPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
      listHrOrders,
    });
    try {
      await flush(10);
      expect(downMounted.host.querySelector('[data-af-hr-orders-list]')).toBeNull();
      expect(downMounted.host.textContent).not.toContain('LEAK_ORG_A_ROW');
    } finally {
      downMounted.unmount();
    }
  });
});
