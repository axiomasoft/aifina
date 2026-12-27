// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {parseMoneyDto, type MoneyDto} from '../transport/apiClient';
import {
  evaluateTaxReserveCoverage,
  isChiefTaxCalculationKey,
  parseTaxDeadlineResponse,
  type TaxDeadlineBasisPage,
  type TaxDeadlineObligation,
} from './taxDeadline';
import fixture from '../generated/schemas/dual_persona.json';

function money(minor: string, currency = 'RUB'): MoneyDto {
  return parseMoneyDto({minor, currency});
}

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};

function makeOwnerPage(opts: {
  orgId?: string;
  orgTitle?: string;
  empty?: boolean;
  permissionsVersion?: string;
} = {}): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  if (opts.empty) {
    screen.bindings = {};
  }
  return {
    screen,
    orgId: opts.orgId ?? ORG_A,
    orgTitle: opts.orgTitle ?? 'ООО «Альфа»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    selectedDay: '2026-12-26',
    ...(opts.permissionsVersion ? {permissionsVersion: opts.permissionsVersion} : {}),
  } as Page;
}

function makeZ187Deadline(overrides: Partial<TaxDeadlineObligation> = {}): TaxDeadlineObligation {
  return {
    id: 'tax_ens_2026_12_26',
    orgId: ORG_A,
    label: 'Уплата налога по ЕНС (учебный срок)',
    dueDay: '2026-12-26',
    obligation: money('18000000', 'RUB'),
    reserve: money('18000000', 'RUB'),
    forecastTotal: money('54000000', 'RUB'),
    calendarConfirmed: true,
    scheduledDays: [26],
    basisId: 'tax_basis_2026_12',
    basisLabel: 'Открыть основание (только чтение)',
    basisPageCount: 2,
    permissionsVersion: 'p7',
    taxIncludedInForecast: true,
    deductedOnce: true,
    ...overrides,
  };
}

function makeProblem(status: number, code: string, requestId: string): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(JSON.stringify({code, retryable: status >= 500}), {
      status,
      headers: {
        'content-type': 'application/problem+json; charset=utf-8',
        'x-request-id': requestId,
      },
    }),
  );
}

function makeApi(overrides: Partial<PersonaTransport> = {}, pageOpts: Parameters<typeof makeOwnerPage>[0] = {}): PersonaTransport {
  return {
    shell: async (): Promise<Navigation> => ({
      active: OWNER,
      destinations: [OWNER],
      orgId: pageOpts.orgId ?? ORG_A,
      orgTitle: pageOpts.orgTitle ?? 'ООО «Альфа»',
      period: '2026-12-01 — 2026-12-31',
      freshness: '2026-12-21T10:00:00Z',
      selectedDay: '2026-12-26',
      permissionsVersion: pageOpts.permissionsVersion ?? 'p7',
    }),
    activate: async () => {},
    screen: async () => makeOwnerPage(pageOpts),
    search: async () => [],
    post: async () => { throw new Error('unexpected write in L21b owner tax view'); },
    ...overrides,
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('L21b Z187 owner tax deadline coverage in Vue', () => {
  it('compares 180 000 RUB obligation against 180 000 / 170 000 RUB reserve and blocks promises when calendar is unconfirmed', () => {
    const covered = evaluateTaxReserveCoverage(
      money('18000000', 'RUB'),
      money('18000000', 'RUB'),
      true,
    );
    expect(covered.status).toBe('covered');
    expect(covered.promiseAllowed).toBe(true);
    expect(covered.display).toBe('Покрыто');

    const shortfall = evaluateTaxReserveCoverage(
      money('18000000', 'RUB'),
      money('17000000', 'RUB'),
      true,
    );
    expect(shortfall.status).toBe('shortfall');
    expect(shortfall.promiseAllowed).toBe(false);
    expect(shortfall.display.replace(/\s+/g, ' ')).toContain('Недостаёт 10 000');

    const unconfirmed = evaluateTaxReserveCoverage(
      money('18000000', 'RUB'),
      money('18000000', 'RUB'),
      false,
    );
    expect(unconfirmed.status).toBe('calendar_unconfirmed');
    expect(unconfirmed.promiseAllowed).toBe(false);
    expect(unconfirmed.display).toBe('Срок не подтверждён');

    const mismatch = evaluateTaxReserveCoverage(
      money('18000000', 'RUB'),
      money('18000000', 'USD'),
      true,
    );
    expect(mismatch.status).toBe('currency_mismatch');
    expect(mismatch.promiseAllowed).toBe(false);

    // Homonymous chief-accountant tax calculation keys are rejected.
    expect(isChiefTaxCalculationKey('tax.calculation.run')).toBe(true);
    expect(isChiefTaxCalculationKey('tax.declaration.sign_submit')).toBe(true);
    expect(isChiefTaxCalculationKey('tax_basis_2026_12')).toBe(false);

    const parsed = parseTaxDeadlineResponse(makeZ187Deadline({basisId: 'tax.calculation.run'}));
    expect(parsed.basisId).toBeNull();
    expect(parsed.deductedOnce).toBe(true);
    expect(parsed.taxIncludedInForecast).toBe(true);
  });

  it('opens nearest deadline (26 Dec, 180 000 vs 170 000 RUB, unconfirmed calendar) with 0 writes and safe back navigation', async () => {
    const postSpy = vi.fn(async () => { throw new Error('must not write'); });
    let current = makeZ187Deadline({reserve: money('18000000', 'RUB')});
    const api = makeApi({
      post: postSpy,
      loadTaxDeadline: vi.fn(async () => current),
    }, {permissionsVersion: 'p7'});

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-view="taxes"]')).toBeTruthy();

      // Open nearest deadline: covered case (180 000 vs 180 000 within 540 000 forecast).
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-coverage-status="covered"]')).toBeTruthy());
      expect(host.querySelector('[data-af-tax-due-day]')?.textContent).toContain('26 декабря');
      expect(host.querySelector('[data-af-tax-forecast-total]')?.textContent?.replace(/\s+/g, ' ')).toContain('540 000');
      expect(host.querySelector('[data-af-tax-single-deduction]')?.textContent).toContain('повторно из прогноза не вычитается');
      expect(host.querySelector('[data-af-tax-deducted-once]')?.getAttribute('data-af-tax-deducted-once')).toBe('true');
      expect(window.location.search).toContain('section=taxes');
      expect(window.location.search).toContain('navFilter=calendar');
      expect(window.location.search).not.toContain('18000000');
      expect(host.textContent).not.toContain('tax.calculation.run');

      // Shortfall case (170 000 vs 180 000 -> Недостаёт 10 000 ₽).
      current = makeZ187Deadline({reserve: money('17000000', 'RUB')});
      host.querySelector<HTMLButtonElement>('[data-af-tax-back]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-coverage-status="shortfall"]')).toBeTruthy());
      expect(host.querySelector('[data-af-tax-coverage]')?.textContent?.replace(/\s+/g, ' ')).toContain('Недостаёт 10 000');
      expect(host.querySelector('[data-af-tax-promise-allowed]')?.getAttribute('data-af-tax-promise-allowed')).toBe('false');

      // Remove calendar confirmation -> no coverage promise allowed.
      current = makeZ187Deadline({calendarConfirmed: false, dueDay: null, scheduledDays: [5, 25, 28]});
      host.querySelector<HTMLButtonElement>('[data-af-tax-back]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-coverage-status="calendar_unconfirmed"]')).toBeTruthy());
      expect(host.querySelector('[data-af-tax-promise-allowed]')?.getAttribute('data-af-tax-promise-allowed')).toBe('false');
      expect(host.querySelector('[data-af-tax-coverage]')?.textContent).not.toBe('Покрыто');
      expect(postSpy).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('handles legacy fallback without loadTaxDeadline and renders interactive whenEmpty guide with focus return', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi({}, {empty: true}), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();

      const emptyBtn = host.querySelector<HTMLButtonElement>('[data-af-owner-when-empty="check_calendar"]')!;
      expect(emptyBtn).toBeTruthy();
      expect(emptyBtn.textContent?.trim()).toBe('Проверить настройку календаря с бухгалтером');
      emptyBtn.click();
      await nextTick();
      const guide = host.querySelector<HTMLElement>('[data-af-owner-tax-calendar-guide]')!;
      expect(guide).toBeTruthy();
      expect(guide.textContent).toContain('Обещание покрытия налогового срока не выдаётся');
      host.querySelector<HTMLButtonElement>('[data-af-owner-tax-calendar-guide-close]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-tax-calendar-guide]')).toBeNull();
      expect(document.activeElement).toBe(emptyBtn);
    } finally {
      app.unmount();
    }

    // Legacy non-empty screen with scheduledDays [5,25,28] opens unconfirmed inspector (no fake coverage promise).
    window.history.replaceState(null, '', '/');
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      host2.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      host2.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-tax-legacy-notice]')).toBeTruthy());
      expect(host2.querySelector('[data-af-tax-promise-allowed]')?.getAttribute('data-af-tax-promise-allowed')).toBe('false');
      expect(host2.querySelector('[data-af-tax-due-day]')?.textContent).toContain('5 / 25 / 28');
    } finally {
      app2.unmount();
    }
  });

  it('denies forbidden basis (403) with supportRef and drops delayed last page after org/tab change', async () => {
    let resolveLastPage!: (v: TaxDeadlineBasisPage) => void;
    const loadTaxDeadlineBasis = vi.fn(async (q: {page?: number}) => {
      if (q.page === 2) {
        return new Promise<TaxDeadlineBasisPage>(resolve => {
          resolveLastPage = resolve;
        });
      }
      return {
        deadlineId: 'tax_ens_2026_12_26',
        orgId: ORG_A,
        page: 1,
        pageCount: 2,
        hasMore: true,
        nextCursor: 'cur_p2',
        basisVersion: 'v1',
        items: [{id: 'line_1', label: 'Аванс ЕНС', date: '2026-12-20', amount: money('18000000', 'RUB')}],
      };
    });

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi({
        loadTaxDeadline: async () => makeZ187Deadline(),
        loadTaxDeadlineBasis,
      }, {permissionsVersion: 'p7'}),
      orgId: ORG_A,
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-open-basis]')).toBeTruthy());

      // Load page 1, then request delayed page 2.
      host.querySelector<HTMLButtonElement>('[data-af-tax-open-basis]')!.click();
      await vi.waitFor(() => expect(host.querySelectorAll('[data-af-tax-basis-item]')).toHaveLength(1));
      host.querySelector<HTMLButtonElement>('[data-af-tax-basis-load-more]')!.click();
      await nextTick();

      // Close basis before delayed page 2 returns; late response MUST be ignored.
      host.querySelector<HTMLButtonElement>('[data-af-tax-basis-close]')!.click();
      await nextTick();
      resolveLastPage({
        deadlineId: 'tax_ens_2026_12_26',
        orgId: ORG_A,
        page: 2,
        pageCount: 2,
        hasMore: false,
        nextCursor: null,
        basisVersion: 'v1',
        items: [{id: 'line_secret_late', label: 'Устаревшая строка', date: '2026-12-26', amount: money('99900', 'RUB')}],
      });
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector('[data-af-tax-basis-item="line_secret_late"]')).toBeNull();
    } finally {
      app.unmount();
    }

    // Denied basis (403) discloses no rows and renders safe supportRef.
    window.history.replaceState(null, '', '/');
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {
      api: makeApi({
        loadTaxDeadline: async () => makeZ187Deadline(),
        loadTaxDeadlineBasis: async () => {
          throw await makeProblem(403, 'aifina.auth.permission_denied', 'req_tax_basis_403');
        },
      }, {permissionsVersion: 'p7'}),
      orgId: ORG_A,
    });
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      host2.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      host2.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-tax-open-basis]')).toBeTruthy());
      host2.querySelector<HTMLButtonElement>('[data-af-tax-open-basis]')!.click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-tax-basis-denied]')).toBeTruthy());
      expect(host2.querySelector('[data-af-tax-basis-support-ref]')?.textContent).toContain('req_tax_basis_403');
      expect(host2.querySelectorAll('[data-af-tax-basis-item]')).toHaveLength(0);
    } finally {
      app2.unmount();
    }
  });

  it('restores direct link on reload/popstate, rejects foreign org response, and clears fields on p8 mismatch', async () => {
    // 1) Direct link reload returns foreign ORG_B -> fail closed with org mismatch banner and zero tax amounts.
    window.history.replaceState(null, '', '/?section=taxes&navFilter=calendar&deadline=tax_ens_2026_12_26');
    const hostForeign = document.createElement('div');
    document.body.append(hostForeign);
    const appForeign = createApp(AfPersonaShell, {
      api: makeApi({loadTaxDeadline: async () => makeZ187Deadline({orgId: ORG_B})}, {permissionsVersion: 'p7'}),
      orgId: ORG_A,
    });
    appForeign.mount(hostForeign);
    try {
      await vi.waitFor(() => expect(hostForeign.textContent).toContain('Контекст компании не совпадает'));
      expect(hostForeign.querySelector('[data-af-tax-deadline-id]')).toBeNull();
    } finally {
      appForeign.unmount();
    }

    // 2) Direct link reload + popstate with p8 permissions version mismatch -> clears fields and prompts re-auth.
    window.history.replaceState(null, '', '/?section=taxes&navFilter=calendar&deadline=tax_ens_2026_12_26');
    let resolveDelayed!: (v: TaxDeadlineObligation | null) => void;
    let calls = 0;
    const api = makeApi({
      loadTaxDeadline: async () => {
        calls += 1;
        if (calls === 1) {
          return makeZ187Deadline({orgId: ORG_A, permissionsVersion: 'p7'});
        }
        return new Promise<TaxDeadlineObligation | null>(resolve => {
          resolveDelayed = resolve;
        });
      },
    }, {permissionsVersion: 'p7'});

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="taxes"]')).toBeTruthy());
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-deadline-id="tax_ens_2026_12_26"]')).toBeTruthy());
      expect(host.querySelector('[data-af-owner-heading]')?.textContent?.trim()).toBe('Налоги');

      // Popstate triggers a fresh read returning p8 -> clears old fields and prompts re-auth.
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(calls).toBe(2));
      resolveDelayed(makeZ187Deadline({permissionsVersion: 'p8'}));
      await vi.waitFor(() => expect(host.querySelector('[data-af-tax-deadline-id]')).toBeNull());
      await vi.waitFor(() => expect(host.textContent).toContain('Версия полномочий изменилась'));
    } finally {
      app.unmount();
    }
  });
});
