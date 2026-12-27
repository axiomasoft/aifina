// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  HR_PAYROLL_RUNS_BASIS_DENIED_MESSAGE,
  HR_PAYROLL_RUNS_EMPTY_SELECT_LABEL,
  HR_PAYROLL_RUNS_INCOMPLETE_NOTE,
  HR_PAYROLL_RUNS_REVOKED_MESSAGE,
  HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE,
  HR_PAYROLL_RUNS_SCREEN_ID,
  HR_PAYROLL_RUNS_SENSITIVE_MASKED_MESSAGE,
  HR_PAYROLL_RUNS_UNCONFIGURED_MESSAGE,
  HR_PREVIEW_PAYROLL_ACTION_ID,
  computePayrollDelta,
  formatKopeksRu,
  formatPayrollMilliDaysRu,
  type HrPayrollPreviewRequest,
  type HrPayrollPreviewRereadRequest,
  type HrPayrollPreviewResult,
  type HrPayrollRunRow,
  type HrPayrollRunsListRequest,
  type HrPayrollRunsListResponse,
} from './hrPayrollRuns';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J000000000000000000000A1';
const ORG_B = 'org_01J000000000000000000000B2';
const ROW_E = 'pr_2026_04_emp_e_t_v2';
const ORDER_H1 = 'ord_h1_march_absence';

const HR_DEST: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'payroll_runs', 'pii_cards'],
  rowHeightPx: 40,
};

const HR_DEST_NO_PR: Destination = {
  role: 'hr_payroll',
  title: 'Кадры и расчёт',
  screenKey: 'hr_payroll',
  navSections: ['hr_orders', 'timesheets', 'pii_cards'],
  rowHeightPx: 40,
};

function makeNav(opts: {
  orgId?: string;
  permissionsVersion?: string;
  dest?: Destination;
} = {}): Navigation {
  const dest = opts.dest ?? HR_DEST;
  return {
    active: dest,
    destinations: [dest],
    orgId: opts.orgId ?? ORG_A,
    orgTitle: (opts.orgId ?? ORG_A) === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    permissionsVersion: opts.permissionsVersion ?? 'p7',
  };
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

function z214Row(overrides: Partial<HrPayrollRunRow> = {}): HrPayrollRunRow {
  return {
    rowId: ROW_E,
    orgId: ORG_A,
    postingPeriod: '2026-04',
    sourcePeriod: '2026-03',
    runVersion: 'v2',
    employeeId: 'emp_e',
    employeeLabel: 'Сотрудник Е',
    contractId: 'ctr_t',
    contractLabel: 'Договор Т',
    previousAmountMinor: '2000000',
    newAmountMinor: '1900000',
    deltaAmountMinor: '-100000',
    previousDaysMilli: '20000',
    newDaysMilli: '19000',
    basisOrderId: ORDER_H1,
    basisAllowed: true,
    sensitiveAllowed: true,
    awaitingDecision: true,
    autoWithholdCount: '0',
    repeatAccrualCount: '0',
    signatureCount: '0',
    currency: 'RUB',
    responsible: 'Главбух',
    ...overrides,
  };
}

function makeProblem(status: number, code: string, detail: string, retryable: boolean, requestId = 'req-pr-1') {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({code, detail, retryable, correlationId: requestId}),
      {status, headers: {'content-type': 'application/problem+json', 'x-request-id': requestId}},
    ),
  );
}

async function flush(ticks = 8): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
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

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

function mountShell(api: PersonaTransport, orgId = ORG_A): {app: App; host: HTMLElement} {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfPersonaShell, {
    api,
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
  });
  app.mount(host);
  const entry = {app, host};
  mountedApps.push(entry);
  return entry;
}

describe('hrPayrollRuns (L48b / Z214)', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/');
  });

  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
    window.history.replaceState({}, '', '/');
  });

  it('computes exact BigInt delta and milli-day formatting with zero floating point', () => {
    const row = z214Row();
    const delta = computePayrollDelta(row);
    expect(delta.previousMinor).toBe('2000000');
    expect(delta.newMinor).toBe('1900000');
    expect(delta.deltaMinor).toBe('-100000');
    expect(delta.isNegative).toBe(true);
    expect(delta.awaitingDecision).toBe(true);
    expect(formatKopeksRu(delta.deltaMinor)).toBe('−100000 коп.');
    expect(formatPayrollMilliDaysRu(row.previousDaysMilli)).toBe('20000 тыс. дн.');
    expect(formatPayrollMilliDaysRu(row.newDaysMilli)).toBe('19000 тыс. дн.');
  });

  it('stays fail-closed when payroll_runs HTTP source is not configured', async () => {
    const {host} = mountShell(makeTransport());
    await flush();
    const panel = host.querySelector(`[data-af-screen-id="${HR_PAYROLL_RUNS_SCREEN_ID}"]`);
    expect(panel).not.toBeNull();
    expect(host.querySelector('[data-af-hr-payroll-runs-heading]')?.textContent).toBe(
      'Расчёт зарплаты',
    );
    expect(host.querySelector('[data-af-pr-unconfigured]')?.textContent).toBe(
      HR_PAYROLL_RUNS_UNCONFIGURED_MESSAGE,
    );
    const btn = host.querySelector<HTMLButtonElement>('[data-af-pr-preview-btn]');
    expect(btn?.getAttribute('data-af-action-id')).toBe(HR_PREVIEW_PAYROLL_ACTION_ID);
    expect(btn?.disabled).toBe(true);
  });

  it('renders Z214 comparison, recovers from interrupted preview via reread, and returns focus', async () => {
    let previewCalls = 0;
    let rereadCalls = 0;
    let capturedAttemptKey = '';

    const api = makeTransport({
      listHrPayrollRuns: async (_req: HrPayrollRunsListRequest): Promise<HrPayrollRunsListResponse> => ({
        orgId: ORG_A,
        period: '2026-04',
        canReadSummary: true,
        canReadSensitive: true,
        canCalculate: true,
        complete: true,
        items: [z214Row()],
        permissionsVersion: 'p7',
        snapshotLabel: 'Апрель 2026 (v2)',
      }),
      previewHrPayrollRun: async (req: HrPayrollPreviewRequest): Promise<HrPayrollPreviewResult> => {
        previewCalls++;
        capturedAttemptKey = req.attemptKey;
        throw await makeProblem(503, 'aifina.network.timeout', 'lost reply', true, 'req-pr-1');
      },
      rereadHrPayrollPreview: async (req: HrPayrollPreviewRereadRequest): Promise<HrPayrollPreviewResult | null> => {
        rereadCalls++;
        expect(req.attemptKey).toBe(capturedAttemptKey);
        return {
          orgId: ORG_A,
          rowId: ROW_E,
          attemptKey: req.attemptKey,
          receiptRef: 'rcp_pr_z214_1',
          runVersion: 'v2',
          basisOrderId: ORDER_H1,
          basisAllowed: true,
          sensitiveAllowed: true,
          previousAmountMinor: '2000000',
          newAmountMinor: '1900000',
          deltaAmountMinor: '-100000',
          previousDaysMilli: '20000',
          newDaysMilli: '19000',
          awaitingDecision: true,
          autoWithholdCount: '0',
          repeatAccrualCount: '0',
          signatureCount: '0',
          duplicateOfExisting: true,
        };
      },
    });

    const {host} = mountShell(api);
    await flush();

    const summaryText = host.querySelector(`[data-af-pr-row-summary="${ROW_E}"]`)?.textContent ?? '';
    expect(summaryText).toContain('2000000 коп.');
    expect(summaryText).toContain('1900000 коп.');
    expect(summaryText).toContain('−100000 коп.');
    expect(summaryText).toContain('20000 тыс. дн.');
    expect(summaryText).toContain('19000 тыс. дн.');
    expect(summaryText).toContain('Отрицательная разница ждёт решения');
    expect(summaryText).toContain('Автоудержание: 0');
    expect(summaryText).toContain('Повторное начисление: 0');
    expect(summaryText).toContain('Подписи: 0');

    // Open row detail, check focus moves to close button.
    const openerBtn = host.querySelector<HTMLButtonElement>(`[data-af-pr-open-row="${ROW_E}"]`)!;
    openerBtn.click();
    await flush();
    expect(host.querySelector(`[data-af-pr-detail="${ROW_E}"]`)).not.toBeNull();
    expect(host.querySelector(`[data-af-pr-open-basis="${ORDER_H1}"]`)).not.toBeNull();
    expect(document.activeElement?.getAttribute('data-af-pr-detail-close')).toBe('true');

    // Trigger preview -> interrupted (503) -> unknown_outcome lock.
    host.querySelector<HTMLButtonElement>('[data-af-pr-row-preview-btn]')!.click();
    await flush();
    expect(previewCalls).toBe(1);
    expect(host.querySelector('[data-af-pr-pending-recovery]')).not.toBeNull();
    expect(host.querySelector<HTMLButtonElement>('[data-af-pr-row-preview-btn]')?.disabled).toBe(true);

    // Close detail -> pending bar stays outside destroyed aside, focus returns to row opener.
    host.querySelector<HTMLButtonElement>('[data-af-pr-detail-close]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-pr-detail="${ROW_E}"]`)).toBeNull();
    expect(host.querySelector('[data-af-pr-pending-recovery]')).not.toBeNull();
    expect(document.activeElement?.getAttribute('data-af-pr-open-row')).toBe(ROW_E);

    // Reread reconciles without second submit.
    host.querySelector<HTMLButtonElement>('[data-af-pr-reread-pending]')!.click();
    await flush();
    expect(previewCalls).toBe(1);
    expect(rereadCalls).toBe(1);
    expect(host.querySelector('[data-af-pr-pending-recovery]')).toBeNull();

    // Reopen row to verify receipt is visible.
    host.querySelector<HTMLButtonElement>(`[data-af-pr-open-row="${ROW_E}"]`)!.click();
    await flush();
    expect(host.querySelector('[data-af-pr-preview-receipt]')?.textContent).toContain('rcp_pr_z214_1');
  });

  it('handles empty state, incomplete last page, denied basis, and masked sensitive fields', async () => {
    const emptyShell = mountShell(
      makeTransport({
        listHrPayrollRuns: async (): Promise<HrPayrollRunsListResponse> => ({
          orgId: ORG_A,
          period: '2026-04',
          canReadSummary: true,
          canReadSensitive: false,
          canCalculate: false,
          complete: true,
          items: [],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(emptyShell.host.querySelector('[data-af-pr-empty-step]')?.textContent).toBe(
      HR_PAYROLL_RUNS_EMPTY_SELECT_LABEL,
    );
    expect(emptyShell.host.querySelector<HTMLButtonElement>('[data-af-pr-preview-btn]')?.disabled).toBe(true);
    expect(emptyShell.host.querySelector('[data-af-pr-perm-sensitive]')?.getAttribute('data-af-pr-perm-sensitive')).toBe('false');
    expect(emptyShell.host.querySelector('[data-af-pr-perm-calc]')?.getAttribute('data-af-pr-perm-calc')).toBe('false');

    const maskedShell = mountShell(
      makeTransport({
        listHrPayrollRuns: async (): Promise<HrPayrollRunsListResponse> => ({
          orgId: ORG_A,
          period: '2026-04',
          canReadSummary: true,
          canReadSensitive: false,
          canCalculate: true,
          complete: false,
          nextCursor: 'page_2',
          items: [z214Row({basisAllowed: false})],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(maskedShell.host.querySelector('[data-af-pr-incomplete]')?.textContent).toBe(
      HR_PAYROLL_RUNS_INCOMPLETE_NOTE,
    );
    expect(maskedShell.host.querySelector('[data-af-pr-load-more]')).not.toBeNull();
    expect(maskedShell.host.querySelector(`[data-af-pr-sensitive-masked="${ROW_E}"]`)?.textContent).toContain(
      HR_PAYROLL_RUNS_SENSITIVE_MASKED_MESSAGE,
    );
    expect(maskedShell.host.querySelector(`[data-af-pr-row-summary="${ROW_E}"]`)?.textContent).not.toContain('2000000');
    expect(maskedShell.host.querySelector(`[data-af-pr-row-basis-denied="${ROW_E}"]`)?.textContent).toContain(
      HR_PAYROLL_RUNS_BASIS_DENIED_MESSAGE,
    );
  });

  it('rejects route revocation, p8 permission change, and foreign org responses', async () => {
    // Route revocation falls back without leaking payroll_runs.
    window.history.replaceState({}, '', '/?section=payroll_runs&prPeriod=2026-04&prRow=' + ROW_E);
    const revokedShell = mountShell(
      makeTransport({
        shell: async () => makeNav({dest: HR_DEST_NO_PR}),
      }),
    );
    await flush();
    expect(revokedShell.host.querySelector(`[data-af-screen-id="${HR_PAYROLL_RUNS_SCREEN_ID}"]`)).toBeNull();
    expect(revokedShell.host.textContent).toContain(HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE);

    // p8 permissionsVersion mismatch locks view and clears prior fields.
    window.history.replaceState({}, '', '/?section=payroll_runs&prPeriod=2026-04');
    const p8Shell = mountShell(
      makeTransport({
        listHrPayrollRuns: async (): Promise<HrPayrollRunsListResponse> => ({
          orgId: ORG_A,
          period: '2026-04',
          canReadSummary: true,
          canReadSensitive: true,
          canCalculate: true,
          complete: true,
          items: [z214Row()],
          permissionsVersion: 'p8',
        }),
      }),
    );
    await flush();
    expect(p8Shell.host.textContent).toContain(HR_PAYROLL_RUNS_REVOKED_MESSAGE);
    expect(p8Shell.host.querySelector(`[data-af-pr-row="${ROW_E}"]`)).toBeNull();

    // Foreign org response triggers mismatch protection and drops data.
    const foreignShell = mountShell(
      makeTransport({
        listHrPayrollRuns: async (): Promise<HrPayrollRunsListResponse> => ({
          orgId: ORG_B,
          period: '2026-04',
          canReadSummary: true,
          canReadSensitive: true,
          canCalculate: true,
          complete: true,
          items: [z214Row({orgId: ORG_B})],
          permissionsVersion: 'p7',
        }),
      }),
    );
    await flush();
    expect(foreignShell.host.querySelector(`[data-af-pr-row="${ROW_E}"]`)).toBeNull();
  });

  it('ignores late stale response after changing period (superseding request)', async () => {
    let resolveFirst!: (val: HrPayrollRunsListResponse) => void;
    let callIdx = 0;

    const api = makeTransport({
      listHrPayrollRuns: async (): Promise<HrPayrollRunsListResponse> => {
        callIdx++;
        if (callIdx === 1) {
          return await new Promise<HrPayrollRunsListResponse>(res => {
            resolveFirst = res;
          });
        }
        return {
          orgId: ORG_A,
          period: '2026-05',
          canReadSummary: true,
          canReadSensitive: true,
          canCalculate: true,
          complete: true,
          items: [z214Row({rowId: 'pr_fresh_row', postingPeriod: '2026-05', employeeLabel: 'Актуальный'})],
          permissionsVersion: 'p7',
        };
      },
    });

    const {host} = mountShell(api);
    await flush(5);
    const input = host.querySelector<HTMLInputElement>('[data-af-pr-period-input]')!;
    expect(input).not.toBeNull();
    input.value = '2026-05';
    input.dispatchEvent(new Event('change'));
    await flush();
    expect(host.querySelector('[data-af-pr-row="pr_fresh_row"]')).not.toBeNull();

    // Now resolve the stale first request -> must NOT overwrite fresh state.
    resolveFirst({
      orgId: ORG_A,
      period: '2026-04',
      canReadSummary: true,
      canReadSensitive: true,
      canCalculate: true,
      complete: true,
      items: [z214Row({rowId: 'pr_stale_row', employeeLabel: 'Устаревший'})],
      permissionsVersion: 'p7',
    });
    await flush();
    expect(host.querySelector('[data-af-pr-row="pr_fresh_row"]')).not.toBeNull();
    expect(host.querySelector('[data-af-pr-row="pr_stale_row"]')).toBeNull();
  });
});
