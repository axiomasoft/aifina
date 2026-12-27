// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  HR_CHECK_TIME_ACTION_ID,
  HR_TIMESHEETS_BASIS_DENIED_MESSAGE,
  HR_TIMESHEETS_EMPTY_SELECT_LABEL,
  HR_TIMESHEETS_INCOMPLETE_NOTE,
  HR_TIMESHEETS_MISSING_TARGET_MESSAGE,
  HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE,
  HR_TIMESHEETS_SCREEN_ID,
  HR_TIMESHEETS_SOURCE_UNCONFIGURED_MESSAGE,
  computeTimesheetBalance,
  filterAllowedDepartmentRows,
  formatMilliDaysRu,
  mergeTimesheetRows,
  readHrTimesheetsRoute,
  writeHrTimesheetsRoute,
  type HrDepartmentRef,
  type HrTimesheetClarifyRequest,
  type HrTimesheetClarifyResult,
  type HrTimesheetDeviationRow,
  type HrTimesheetRereadRequest,
  type HrTimesheetsListRequest,
  type HrTimesheetsListResponse,
} from './hrTimesheets';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DEPT_MAIN = 'dept_main';
const DEPT_OTHER = 'dept_other';
const ROW_Z213 = 'ts_row_E_T_2026_03';
const ROW_OTHER_DEPT = 'ts_row_OTHER_DEPT_SECRET';
const SECRET_OTHER_DEPT = 'SECRET_DEPT_MARKER_7711';
const SECRET_BASIS = 'SECRET_H1_DETAILS_9922';

const HR_DEST: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'],
};

const HR_DEST_NO_TIMESHEETS: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'payroll_runs', 'pii_cards'],
};

const DEPTS_A: readonly HrDepartmentRef[] = [
  {departmentId: DEPT_MAIN, departmentLabel: 'Основное подразделение', orgId: ORG_A},
  {departmentId: DEPT_OTHER, departmentLabel: 'Чужое подразделение', orgId: ORG_A},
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

function makeZ213Row(overrides: Partial<HrTimesheetDeviationRow> = {}): HrTimesheetDeviationRow {
  return {
    rowId: ROW_Z213,
    orgId: ORG_A,
    period: '2026-03',
    departmentId: DEPT_MAIN,
    departmentLabel: 'Основное подразделение',
    employeeId: 'emp_E',
    employeeLabel: 'Сотрудник Е',
    contractId: 'ctr_T',
    contractLabel: 'Договор Т',
    initialDaysMilli: '20000',
    deviationDaysMilli: '1000',
    basisOrderId: null,
    basisAllowed: true,
    departmentAllowed: true,
    autoAccrualCount: '0',
    status: 'AWAITING_BASIS',
    responsible: 'Кадровая служба',
    ...overrides,
  };
}

function makeNav(dest: Destination = HR_DEST, permissionsVersion = 'p7'): Navigation {
  return {
    active: dest,
    destinations: [dest],
    orgId: ORG_A,
    orgTitle: 'ООО «Альфа»',
    permissionsVersion,
  };
}

function makeProblem(status: number, code: string, detail: string, retryable: boolean, requestId = 'req_ts_1') {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({code, detail, retryable, correlationId: requestId}),
      {status, headers: {'content-type': 'application/problem+json', 'x-request-id': requestId}},
    ),
  );
}

function makeTransport(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  return {
    shell: async () => makeNav(),
    activate: async () => {},
    screen: async () => makeHrPage(),
    search: async () => [],
    post: async () => {
      throw new Error('Unexpected post');
    },
    ...overrides,
  };
}

function mountShell(api: PersonaTransport, orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfPersonaShell, {
    api,
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
  });
  app.mount(host);
  return {
    host,
    app,
    unmount: () => {
      app.unmount();
      host.remove();
    },
  };
}

describe('hrTimesheets domain helpers', () => {
  it('computes Z213 balance in BigInt milli-days before and after H1 basis link', () => {
    const before = computeTimesheetBalance(makeZ213Row());
    expect(before).toEqual({
      initialMilli: '20000',
      deviationMilli: '1000',
      displacedMilli: '0',
      remainingMilli: '20000',
      basisLinked: false,
      autoAccrualBlocked: true,
    });

    const after = computeTimesheetBalance(
      makeZ213Row({basisOrderId: 'H1', displacedDaysMilli: '1000', remainingDaysMilli: '19000'}),
    );
    expect(after).toEqual({
      initialMilli: '20000',
      deviationMilli: '1000',
      displacedMilli: '1000',
      remainingMilli: '19000',
      basisLinked: true,
      autoAccrualBlocked: false,
    });
    expect(formatMilliDaysRu('19000')).toBe('19,000 дн. (19000 тыс. дн.)');
    expect(formatMilliDaysRu('bad')).toBe('—');
  });

  it('filters out disallowed departments and merges rows idempotently', () => {
    const allowed = filterAllowedDepartmentRows(
      [
        makeZ213Row(),
        makeZ213Row({rowId: ROW_OTHER_DEPT, departmentId: DEPT_OTHER, departmentLabel: SECRET_OTHER_DEPT}),
        makeZ213Row({rowId: 'ts_row_hidden', departmentAllowed: false}),
      ],
      [DEPT_MAIN],
      '',
    );
    expect(allowed.map(r => r.rowId)).toEqual([ROW_Z213]);

    const merged = mergeTimesheetRows([makeZ213Row()], [makeZ213Row({basisOrderId: 'H1'})]);
    expect(merged).toHaveLength(1);
    expect(merged[0]?.basisOrderId).toBe('H1');
  });

  it('reads and writes safe route params', () => {
    window.history.replaceState({}, '', '/');
    writeHrTimesheetsRoute({section: 'timesheets', period: '2026-03', departmentId: DEPT_MAIN, rowId: ROW_Z213});
    expect(readHrTimesheetsRoute()).toEqual({
      section: 'timesheets',
      period: '2026-03',
      departmentId: DEPT_MAIN,
      rowId: ROW_Z213,
    });
    expect(readHrTimesheetsRoute('?section=bad!&tsPeriod=2026-9&tsDept=x').period).toBe('');
  });
});

describe('L47b HrTimesheetsPanel in AfPersonaShell', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/');
    document.body.innerHTML = '';
  });

  afterEach(() => {
    document.body.innerHTML = '';
  });

  it('shows unconfigured boundary state and disables check_time when transport has no endpoint', async () => {
    const shell = mountShell(makeTransport());
    await flush();

    const openBtn = shell.host.querySelector<HTMLButtonElement>('[data-af-hr-open-timesheets]');
    expect(openBtn).not.toBeNull();
    openBtn!.click();
    await flush();

    const panel = shell.host.querySelector(`[data-af-screen-id="${HR_TIMESHEETS_SCREEN_ID}"]`);
    expect(panel).not.toBeNull();
    expect(shell.host.querySelector('[data-af-ts-unconfigured]')?.textContent).toContain(
      HR_TIMESHEETS_SOURCE_UNCONFIGURED_MESSAGE,
    );
    const checkBtn = shell.host.querySelector<HTMLButtonElement>(`[data-af-action-id="${HR_CHECK_TIME_ACTION_ID}"]`);
    expect(checkBtn?.disabled).toBe(true);
    shell.unmount();
  });

  it('executes full Z213 flow: missing basis -> unknown_outcome -> reread -> H1 linked 19000 -> idempotent repeat', async () => {
    const clarifyCalls: HrTimesheetClarifyRequest[] = [];
    let attemptNum = 0;
    const api = makeTransport({
      listHrTimesheets: async (_req: HrTimesheetsListRequest): Promise<HrTimesheetsListResponse> => ({
        orgId: ORG_A,
        period: '2026-03',
        canReadEmployee: true,
        canReadDepartmentTimesheet: true,
        allowedDepartmentIds: [DEPT_MAIN],
        availableDepartments: DEPTS_A,
        complete: true,
        permissionsVersion: 'p7',
        items: [
          makeZ213Row(),
          makeZ213Row({
            rowId: ROW_OTHER_DEPT,
            departmentId: DEPT_OTHER,
            departmentLabel: SECRET_OTHER_DEPT,
          }),
        ],
      }),
      requestTimesheetClarification: async (req: HrTimesheetClarifyRequest): Promise<HrTimesheetClarifyResult> => {
        clarifyCalls.push(req);
        attemptNum++;
        if (attemptNum === 1) {
          throw await makeProblem(503, 'aifina.network.timeout', 'lost reply', true);
        }
        return {
          orgId: ORG_A,
          rowId: req.rowId,
          departmentId: req.departmentId,
          attemptKey: req.attemptKey,
          receiptRef: 'rcpt_h1_001',
          basisOrderId: 'H1',
          basisAllowed: true,
          displacedDaysMilli: '1000',
          remainingDaysMilli: '19000',
          autoAccrualCount: '0',
          status: 'BASIS_LINKED',
          duplicateOfExisting: true,
          permissionsVersion: 'p7',
        };
      },
      rereadTimesheetClarification: async (req: HrTimesheetRereadRequest): Promise<HrTimesheetClarifyResult> => ({
        orgId: ORG_A,
        rowId: ROW_Z213,
        departmentId: DEPT_MAIN,
        attemptKey: req.attemptKey,
        receiptRef: 'rcpt_h1_001',
        basisOrderId: 'H1',
        basisAllowed: true,
        displacedDaysMilli: '1000',
        remainingDaysMilli: '19000',
        autoAccrualCount: '0',
        status: 'BASIS_LINKED',
        permissionsVersion: 'p7',
      }),
    });

    const shell = mountShell(api);
    await flush();
    shell.host.querySelector<HTMLButtonElement>('[data-af-hr-open-timesheets]')!.click();
    await flush();

    // Other department must never be rendered in DOM or select options.
    expect(shell.host.textContent).not.toContain(SECRET_OTHER_DEPT);
    expect(shell.host.querySelector(`[data-af-ts-missing-basis="${ROW_Z213}"]`)).not.toBeNull();
    expect(shell.host.querySelector(`[data-af-ts-auto-accrual="${ROW_Z213}"]`)?.textContent).toContain('0');

    // Open row detail and request clarification (first call drops network -> unknown_outcome).
    const rowBtn = shell.host.querySelector<HTMLButtonElement>(`[data-af-ts-open-row="${ROW_Z213}"]`)!;
    rowBtn.click();
    await flush();
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-clarify-btn]')!.click();
    await flush();

    expect(shell.host.querySelector('[data-af-ts-pending-recovery]')).not.toBeNull();
    expect(shell.host.querySelector<HTMLButtonElement>('[data-af-ts-clarify-btn]')?.disabled).toBe(true);

    // Close detail panel: pending recovery bar stays on shell, focus returns to row opener button.
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-detail-close]')!.click();
    await flush();
    expect(shell.host.querySelector('[data-af-ts-pending-recovery]')).not.toBeNull();
    expect(document.activeElement).toBe(rowBtn);

    // Re-read pending attempt -> links H1, 1000 displaced, 19000 remaining, 0 auto-accrual.
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-reread-pending]')!.click();
    await flush();
    expect(shell.host.querySelector('[data-af-ts-pending-recovery]')).toBeNull();
    expect(shell.host.querySelector(`[data-af-ts-linked-basis="${ROW_Z213}"]`)?.textContent).toContain('H1');
    expect(shell.host.querySelector(`[data-af-ts-linked-basis="${ROW_Z213}"]`)?.textContent).toContain('19000');

    // Re-open detail and repeat notification -> idempotent duplicate receipt.
    shell.host.querySelector<HTMLButtonElement>(`[data-af-ts-open-row="${ROW_Z213}"]`)!.click();
    await flush();
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-clarify-btn]')!.click();
    await flush();
    expect(clarifyCalls).toHaveLength(2);
    expect(clarifyCalls[1]?.attemptKey).toBe(clarifyCalls[0]?.attemptKey);
    expect(shell.host.querySelector('[data-af-ts-clarify-receipt]')?.textContent).toContain('без дублирования');
    shell.unmount();
  });

  it('handles empty complete vs incomplete page, denied basis, and denied department right', async () => {
    let mode: 'empty' | 'incomplete' | 'masked' | 'no_dept' = 'empty';
    const api = makeTransport({
      listHrTimesheets: async (): Promise<HrTimesheetsListResponse> => {
        if (mode === 'empty') {
          return {
            orgId: ORG_A,
            period: '2026-03',
            canReadEmployee: true,
            canReadDepartmentTimesheet: true,
            allowedDepartmentIds: [DEPT_MAIN],
            complete: true,
            items: [],
          };
        }
        if (mode === 'incomplete') {
          return {
            orgId: ORG_A,
            period: '2026-03',
            canReadEmployee: true,
            canReadDepartmentTimesheet: true,
            allowedDepartmentIds: [DEPT_MAIN],
            complete: false,
            nextCursor: 'cur_2',
            items: [],
          };
        }
        if (mode === 'masked') {
          return {
            orgId: ORG_A,
            period: '2026-03',
            canReadEmployee: true,
            canReadDepartmentTimesheet: true,
            allowedDepartmentIds: [DEPT_MAIN],
            complete: true,
            items: [makeZ213Row({basisAllowed: false, basisOrderId: 'H1', note: SECRET_BASIS})],
          };
        }
        return {
          orgId: ORG_A,
          period: '2026-03',
          canReadEmployee: true,
          canReadDepartmentTimesheet: false,
          allowedDepartmentIds: [],
          complete: true,
          items: [makeZ213Row()],
        };
      },
    });

    const shell = mountShell(api);
    await flush();
    shell.host.querySelector<HTMLButtonElement>('[data-af-hr-open-timesheets]')!.click();
    await flush();
    expect(shell.host.querySelector('[data-af-ts-empty-step]')?.textContent).toBe(HR_TIMESHEETS_EMPTY_SELECT_LABEL);

    mode = 'incomplete';
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-reload]')!.click();
    await flush();
    expect(shell.host.querySelector('[data-af-ts-incomplete]')?.textContent).toContain(HR_TIMESHEETS_INCOMPLETE_NOTE);
    expect(shell.host.querySelector('[data-af-ts-empty]')).toBeNull();

    mode = 'masked';
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-reload]')!.click();
    await flush();
    expect(shell.host.querySelector(`[data-af-ts-row-masked="${ROW_Z213}"]`)?.textContent).toContain(
      HR_TIMESHEETS_BASIS_DENIED_MESSAGE,
    );
    expect(shell.host.textContent).not.toContain(SECRET_BASIS);

    mode = 'no_dept';
    shell.host.querySelector<HTMLButtonElement>('[data-af-ts-reload]')!.click();
    await flush();
    expect(shell.host.querySelector('[data-af-ts-forbidden]')).not.toBeNull();
    expect(shell.host.querySelector(`[data-af-ts-row="${ROW_Z213}"]`)).toBeNull();
    shell.unmount();
  });

  it('fences stale response on navigation/Back, handles p8 revocation, direct URL missing row, and route revoke', async () => {
    const staleResp = deferred<HrTimesheetsListResponse>();
    let callCount = 0;
    let navDest = HR_DEST;
    const api = makeTransport({
      shell: async () => makeNav(navDest),
      listHrTimesheets: async (req: HrTimesheetsListRequest): Promise<HrTimesheetsListResponse> => {
        callCount++;
        if (callCount === 1) return staleResp.promise;
        return {
          orgId: req.orgId,
          period: req.period,
          canReadEmployee: true,
          canReadDepartmentTimesheet: true,
          allowedDepartmentIds: [DEPT_MAIN],
          complete: true,
          permissionsVersion: 'p7',
          items: [makeZ213Row({orgId: req.orgId, period: req.period})],
        };
      },
    });

    window.history.replaceState({}, '', '/?section=timesheets&tsPeriod=2026-03&tsRow=missing_row');
    const shell = mountShell(api, ORG_A);
    await flush();

    // Change period while request 1 is in flight -> stale response from request 1 must be ignored.
    const periodInput = shell.host.querySelector<HTMLInputElement>('[data-af-ts-period-input]');
    expect(periodInput).not.toBeNull();
    periodInput!.value = '2026-04';
    periodInput!.dispatchEvent(new Event('change'));
    await flush();

    staleResp.resolve({
      orgId: ORG_A,
      period: '2026-03',
      canReadEmployee: true,
      canReadDepartmentTimesheet: true,
      allowedDepartmentIds: [DEPT_MAIN],
      complete: true,
      permissionsVersion: 'p7',
      items: [makeZ213Row({employeeLabel: 'STALE_PREV_TAB_LEAK'})],
    });
    await flush();
    expect(shell.host.textContent).not.toContain('STALE_PREV_TAB_LEAK');
    expect(shell.host.textContent).toContain('2026-04');

    // Navigate Back via popstate to timesheets with missing row -> shows missing target notice.
    window.history.replaceState({}, '', '/?section=timesheets&tsPeriod=2026-03&tsRow=missing_row');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(shell.host.querySelector('[data-af-ts-notice]')?.textContent).toContain(HR_TIMESHEETS_MISSING_TARGET_MESSAGE);
    shell.unmount();

    // Route revocation falls back to payroll_runs without leaking timesheets.
    navDest = HR_DEST_NO_TIMESHEETS;
    window.history.replaceState({}, '', '/?section=timesheets&tsPeriod=2026-03');
    const shellRevoked = mountShell(api, ORG_A);
    await flush();
    expect(shellRevoked.host.querySelector('[data-af-hr-payroll-runs-heading]')).not.toBeNull();
    expect(shellRevoked.host.textContent).toContain(HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE);
    shellRevoked.unmount();

    // p8 mismatch during read locks view cleanly.
    const shellP8 = mountShell(
      makeTransport({
        listHrTimesheets: async (): Promise<HrTimesheetsListResponse> => ({
          orgId: ORG_A,
          period: '2026-03',
          canReadEmployee: true,
          canReadDepartmentTimesheet: true,
          allowedDepartmentIds: [DEPT_MAIN],
          complete: true,
          permissionsVersion: 'p8',
          items: [makeZ213Row({employeeLabel: 'P8_LEAK'})],
        }),
      }),
      ORG_A,
    );
    await flush();
    shellP8.host.querySelector<HTMLButtonElement>('[data-af-hr-open-timesheets]')!.click();
    await flush();
    expect(shellP8.host.textContent).not.toContain('P8_LEAK');
    shellP8.unmount();

    // Foreign org response rejected cleanly without leaking ORG_B data.
    const shellOrgMismatch = mountShell(
      makeTransport({
        listHrTimesheets: async (): Promise<HrTimesheetsListResponse> => ({
          orgId: ORG_B,
          period: '2026-03',
          canReadEmployee: true,
          canReadDepartmentTimesheet: true,
          allowedDepartmentIds: [DEPT_MAIN],
          complete: true,
          permissionsVersion: 'p7',
          items: [makeZ213Row({orgId: ORG_B, employeeLabel: 'FOREIGN_ORG_B_LEAK'})],
        }),
      }),
      ORG_A,
    );
    await flush();
    shellOrgMismatch.host.querySelector<HTMLButtonElement>('[data-af-hr-open-timesheets]')!.click();
    await flush();
    expect(shellOrgMismatch.host.textContent).not.toContain('FOREIGN_ORG_B_LEAK');
    shellOrgMismatch.unmount();
  });
});
