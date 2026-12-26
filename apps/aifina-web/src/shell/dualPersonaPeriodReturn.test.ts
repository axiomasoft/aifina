// @vitest-environment happy-dom
import {createApp, h, nextTick, reactive} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  personaTransport,
  type Ack,
  type Destination,
  type DraftSaveInput,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_NEW = 'doc_01J00000000000000000000184';
const RECEIPT_1 = 'rcp_01J00000000000000000000184';
const PERIOD_DEC = '2026-12-01 — 2026-12-31';
const PERIOD_NOV = '2026-11-01 — 2026-11-30';

const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};
const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function makeForecast(opts: {
  id?: string;
  orgId?: string;
  asOfDay?: string;
  days?: Array<{day: string; p50: string}>;
} = {}) {
  const days = opts.days ?? [
    {day: '2026-12-26', p50: '-2000000'},
    {day: '2026-12-28', p50: '-12000000'},
  ];
  return {
    id: opts.id ?? 'snap_e7',
    orgId: opts.orgId ?? ORG_A,
    permissionsVersion: 'pv_1',
    freshness: '2026-12-21T10:00:00Z',
    asOfDay: opts.asOfDay ?? '2026-12-21',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: {minor: '42000000', currency: 'RUB'},
    ensUpcomingReserve: {minor: '18000000', currency: 'RUB'},
    minBalance: {
      p10: {minor: '-12000000', currency: 'RUB'},
      p50: {minor: '-12000000', currency: 'RUB'},
      p90: {minor: '-12000000', currency: 'RUB'},
    },
    firstGapDays: [days[0]?.day ?? null, days[0]?.day ?? null, days[0]?.day ?? null],
    dailySeries: days.map(d => ({
      day: d.day,
      p10: {minor: d.p50, currency: 'RUB'},
      p50: {minor: d.p50, currency: 'RUB'},
      p90: {minor: d.p50, currency: 'RUB'},
    })),
    narrativeSummaryRu: 'Прогноз',
    drilldownTrace: [
      {
        day: '2026-12-26',
        sourceId: 'pay_rent_1',
        reason: 'Аренда',
        contribution: {
          p10: {minor: '-44000000', currency: 'RUB'},
          p50: {minor: '-44000000', currency: 'RUB'},
          p90: {minor: '-44000000', currency: 'RUB'},
        },
      },
      {
        day: '2026-12-28',
        sourceId: 'pay_sup_1',
        reason: 'Поставщик',
        contribution: {
          p10: {minor: '-10000000', currency: 'RUB'},
          p50: {minor: '-10000000', currency: 'RUB'},
          p90: {minor: '-10000000', currency: 'RUB'},
        },
      },
    ],
  };
}

function makeOwnerPage(opts: {
  orgId?: string;
  period?: string;
  selectedDay?: string;
  forecast?: unknown;
} = {}): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  if (opts.forecast !== undefined) {
    screen.forecast = opts.forecast;
  } else {
    screen.forecast = makeForecast({orgId: opts.orgId ?? ORG_A});
  }
  return {
    screen,
    orgId: opts.orgId ?? ORG_A,
    orgTitle: 'ООО «Альфа»',
    ...(opts.period !== undefined ? {period: opts.period} : {period: PERIOD_DEC}),
    freshness: '2026-12-21T10:00:00Z',
    ...(opts.selectedDay !== undefined ? {selectedDay: opts.selectedDay} : {selectedDay: '2026-12-28'}),
  };
}

function makeChiefPage(opts: {
  orgId?: string;
  drafts?: Page['drafts'];
  emptyConfirmed?: boolean;
  period?: string;
} = {}): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId: opts.orgId ?? ORG_A,
    orgTitle: 'ООО «Альфа»',
    ...(opts.period !== undefined ? {period: opts.period} : {}),
    freshness: '2026-12-21T10:00:00Z',
    drafts: opts.drafts ?? [],
    ...(opts.emptyConfirmed !== undefined ? {queueEmptyConfirmed: opts.emptyConfirmed, queueCount: 0, canCreateDraft: true} : {}),
  };
}

function problem(status: number, code: string, retryable = false, requestId = 'req-test'): Promise<PersonaProblem> {
  const headers: Record<string, string> = {'Content-Type': 'application/problem+json', 'X-Request-Id': requestId};
  return PersonaProblem.from(
    new Response(
      JSON.stringify({type: 'about:blank', title: code, status, detail: code, code, category: 'test', retryable}),
      {status, headers},
    ),
  );
}

function roleButton(host: HTMLElement, roleTitle: string): HTMLButtonElement {
  const btn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
    .find(b => b.textContent?.trim() === roleTitle);
  if (!btn) throw new Error(`role button not found: ${roleTitle}`);
  return btn;
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('L17b preserve IP period, day, focus, and draft across role switches in Vue (E18)', () => {
  it('E18 happy path: cash day -> chief (button & Alt+P) -> unsaved edit -> cancel (button & Escape) -> explicit save + re-read -> return to owner restores period, day, and focus with 0 auto posts', async () => {
    const savedDrafts: Array<{draft: DraftSaveInput; key: string}> = [];
    const post = vi.fn(async () => { throw new Error('role switch must not post primary docs'); });
    const activate = vi.fn(async () => {});
    const screen = vi.fn(async (key: string, _after?: string) => {
      if (key === CHIEF.screenKey) {
        if (savedDrafts.length > 0) {
          return makeChiefPage({
            drafts: [{
              id: DOC_NEW,
              orgId: ORG_A,
              cmdId: 'cmd_184',
              revision: 1,
              idempotencyKey: savedDrafts[0]!.key,
              date: '2026-12-21',
              number: savedDrafts[0]!.draft.number,
              ocrBoxes: [],
              lines: [{id: 'l1', amount: {minor: '15000', currency: 'RUB'}}],
              resources: {},
            }],
          });
        }
        return makeChiefPage({drafts: [], emptyConfirmed: true});
      }
      // Simulate real backend omitting period/selectedDay on re-entry to verify client return-state preservation.
      return {
        screen: {...structuredClone(fixture.owner) as unknown as Page['screen'], forecast: makeForecast()},
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
      };
    });
    const saveDraft = vi.fn(async (draft: DraftSaveInput, key: string): Promise<Ack> => {
      savedDrafts.push({draft, key});
      return {aggregateId: DOC_NEW, cmdReceiptId: RECEIPT_1, orgId: ORG_A, revision: 1};
    });

    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: PERIOD_DEC,
        freshness: '2026-12-21T10:00:00Z',
        selectedDay: '2026-12-28',
      }),
      activate,
      screen,
      search: async () => [],
      post,
      saveDraft,
      loadForecastSnapshot: async () => makeForecast() as never,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_DEC);

      // Move to "Деньги" (cash) via L10 drilldown ("Показать причину") and verify 28 декабря is active.
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_risk"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day-panel="main"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_DEC);
      // Select minimum day 28 декабря (L10 E7: firstGap=26 Dec, min=28 Dec).
      host.querySelector<HTMLButtonElement>('[data-af-cash-pick-date="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());

      // Switch to Chief Accountant via explicit button (no edits -> 0 saveDraft, 0 post).
      roleButton(host, CHIEF.title).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      expect(saveDraft).not.toHaveBeenCalled();
      expect(post).not.toHaveBeenCalled();
      expect(activate).toHaveBeenCalledWith('chief_accountant', expect.any(AbortSignal));

      // Return to owner without edits via Alt+P (P70 no-edit branch): restores period, cash section, day & focus.
      window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'KeyP'}));
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_DEC);
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());
      expect(saveDraft).not.toHaveBeenCalled();
      expect(post).not.toHaveBeenCalled();

      // Go back to Chief Accountant via Alt+P, start unsaved receipt draft.
      window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'KeyP'}));
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'УПД-184';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();

      // Attempt voluntary leave via button -> guard opens, Cancel ("Остаться") keeps edit.
      roleButton(host, OWNER.title).click();
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeTruthy();
      host.querySelector<HTMLButtonElement>('[data-af-switch-stay]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('УПД-184');

      // Hotkey Alt+P must NOT fire while focused inside an editable input (E17 safety).
      numInput.focus();
      window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'KeyP'}));
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeNull();

      // Outside editable input, Alt+P opens the guard and Escape cancels it keeping the edit.
      roleButton(host, OWNER.title).focus();
      window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'KeyP'}));
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeTruthy();
      window.dispatchEvent(new KeyboardEvent('keydown', {code: 'Escape'}));
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('УПД-184');

      // Now explicitly choose "Сохранить и перейти" -> 1 saveDraft call + re-read screen + switch to owner.
      roleButton(host, OWNER.title).click();
      await nextTick();
      const screenCallsBeforeSave = screen.mock.calls.length;
      host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      expect(saveDraft).toHaveBeenCalledTimes(1);
      expect(post).not.toHaveBeenCalled();
      // Must re-read chief screen right after saveDraft BEFORE loading owner!
      const chiefRereadIndex = screen.mock.calls.slice(screenCallsBeforeSave).findIndex(c => c[0] === CHIEF.screenKey);
      const ownerLoadIndex = screen.mock.calls.slice(screenCallsBeforeSave).findIndex(c => c[0] === OWNER.screenKey);
      expect(chiefRereadIndex).toBeGreaterThanOrEqual(0);
      expect(ownerLoadIndex).toBeGreaterThan(chiefRereadIndex);

      // Owner period, selected day, and focus are restored!
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_DEC);
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());
      await nextTick();
      expect(host.contains(document.activeElement)).toBe(true);
      const focusedAttr = document.activeElement?.getAttribute('data-af-cash-pick-date')
        ?? document.activeElement?.getAttribute('data-af-day');
      expect(focusedAttr).toBe('2026-12-28');
    } finally {
      app.unmount();
    }
  });

  it('freezes repeat save on lost response (504), reconciles receipt with the same idempotencyKey, and switches once confirmed', async () => {
    const saveKeys: string[] = [];
    let saveAttemptNum = 0;
    let reconcileMode: 'unknown' | 'draft' | 'posted' = 'unknown';

    const saveDraft = vi.fn(async (_draft: DraftSaveInput, key: string): Promise<Ack> => {
      saveKeys.push(key);
      saveAttemptNum++;
      if (saveAttemptNum === 1) {
        throw await problem(504, 'aifina.infra.timeout', true, 'req-504');
      }
      return {aggregateId: DOC_NEW, cmdReceiptId: RECEIPT_1, orgId: ORG_A, revision: 1};
    });
    const reconcileDraft = vi.fn(async () => {
      if (reconcileMode === 'unknown') return {outcome: 'unknown' as const, reason: 'Ещё обрабатывается'};
      if (reconcileMode === 'draft') return {outcome: 'draft' as const, revision: 0};
      return {outcome: 'posted' as const, cmdReceiptId: RECEIPT_1};
    });

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, orgTitle: 'ООО «Альфа»'}),
      activate: async () => {},
      screen: async key => {
        if (key !== CHIEF.screenKey) return makeOwnerPage();
        if (saveAttemptNum >= 2) {
          return makeChiefPage({
            drafts: [{
              id: DOC_NEW,
              orgId: ORG_A,
              cmdId: 'cmd_504',
              revision: 1,
              idempotencyKey: saveKeys[saveKeys.length - 1] ?? '',
              date: '2026-12-21',
              number: 'Акт-504',
              ocrBoxes: [],
              lines: [{id: 'l1', amount: {minor: '1000', currency: 'RUB'}}],
              resources: {},
            }],
          });
        }
        return makeChiefPage({drafts: [], emptyConfirmed: true});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      saveDraft,
      reconcileDraft,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'Акт-504';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();

      roleButton(host, OWNER.title).click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-switch-reconcile]')).toBeTruthy());
      expect(saveKeys).toHaveLength(1);
      // Save button MUST be disabled while uncertain!
      expect(host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')?.disabled).toBe(true);
      expect(host.querySelector('[data-af-switch-save-status]')?.textContent).toContain(saveKeys[0]!);
      expect(host.querySelector('[data-af-switch-save-status]')?.textContent).toContain('req-504');

      // Reconcile returns unknown -> wait until status updates, verify retry is still locked!
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => {
        expect(reconcileDraft).toHaveBeenCalledTimes(1);
        expect(host.querySelector('[data-af-switch-save-status]')?.textContent).toContain('Ещё обрабатывается');
        expect(host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')?.disabled).toBe(false);
      });
      expect(host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')?.disabled).toBe(true);

      // Reconcile confirms not applied (draft) -> unlocks retry with the EXACT SAME idempotencyKey!
      reconcileMode = 'draft';
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => {
        expect(reconcileDraft).toHaveBeenCalledTimes(2);
        expect(host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')?.disabled).toBe(false);
      });
      host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(saveKeys).toHaveLength(2);
      expect(saveKeys[1]).toBe(saveKeys[0]);
    } finally {
      app.unmount();
    }
  });

  it('reconciles a lost 504 save only when re-read matches docId, orgId, and revision; rejects empty, foreign, and stale reads', async () => {
    const saveDraft = vi.fn(async (): Promise<Ack> => {
      throw await problem(504, 'aifina.infra.timeout', true, 'req-504-committed');
    });
    const reconcileDraft = vi.fn(async () => ({
      outcome: 'posted' as const,
      cmdReceiptId: RECEIPT_1,
      docId: DOC_NEW,
      orgId: ORG_A,
      revision: 1,
    }));
    let rereadMode: 'empty' | 'foreign' | 'wrong_rev' | 'match' = 'empty';
    const screen = vi.fn(async (key: string, _after?: string) => {
      if (key !== CHIEF.screenKey) return makeOwnerPage();
      if (rereadMode === 'empty') {
        return makeChiefPage({drafts: [], emptyConfirmed: true});
      }
      if (rereadMode === 'foreign') {
        return makeChiefPage({
          drafts: [{
            id: 'doc_01J00000000000000000000999',
            orgId: ORG_A,
            cmdId: 'cmd_other',
            revision: 1,
            idempotencyKey: 'other-key',
            date: '2026-12-21',
            number: 'ЧУЖОЙ-999',
            ocrBoxes: [],
            lines: [{id: 'l1', amount: {minor: '1000', currency: 'RUB'}}],
            resources: {},
          }],
        });
      }
      if (rereadMode === 'wrong_rev') {
        return makeChiefPage({
          drafts: [{
            id: DOC_NEW,
            orgId: ORG_A,
            cmdId: 'cmd_184',
            revision: 2,
            idempotencyKey: '',
            date: '2026-12-21',
            number: 'УПД-504-OK',
            ocrBoxes: [],
            lines: [{id: 'l1', amount: {minor: '1000', currency: 'RUB'}}],
            resources: {},
          }],
        });
      }
      return makeChiefPage({
        drafts: [{
          id: DOC_NEW,
          orgId: ORG_A,
          cmdId: 'cmd_184',
          revision: 1,
          idempotencyKey: '',
          date: '2026-12-21',
          number: 'УПД-504-OK',
          ocrBoxes: [],
          lines: [{id: 'l1', amount: {minor: '1000', currency: 'RUB'}}],
          resources: {},
        }],
      });
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, orgTitle: 'ООО «Альфа»'}),
      activate: async () => {},
      screen,
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      saveDraft,
      reconcileDraft,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'УПД-504-OK';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();

      roleButton(host, OWNER.title).click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-switch-reconcile]')).toBeTruthy());

      // 1. Empty re-read MUST keep uncertain state, keep draft, and NOT switch!
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => expect(reconcileDraft).toHaveBeenCalledTimes(1));
      await vi.waitFor(() => expect(host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')?.disabled).toBe(false));
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
      expect(host.querySelector<HTMLButtonElement>('[data-af-switch-save-and-go]')?.disabled).toBe(true);
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('УПД-504-OK');

      // 2. Foreign document on re-read MUST keep uncertain state and NOT switch!
      rereadMode = 'foreign';
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => expect(reconcileDraft).toHaveBeenCalledTimes(2));
      await vi.waitFor(() => expect(host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')?.disabled).toBe(false));
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('УПД-504-OK');

      // 3. Mismatched revision on re-read MUST keep uncertain state and NOT switch!
      rereadMode = 'wrong_rev';
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => expect(reconcileDraft).toHaveBeenCalledTimes(3));
      await vi.waitFor(() => expect(host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')?.disabled).toBe(false));
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('УПД-504-OK');

      // 4. Matching docId + orgId + revision confirms and switches with 0 extra saveDraft calls!
      rereadMode = 'match';
      const callsBefore = screen.mock.calls.length;
      host.querySelector<HTMLButtonElement>('[data-af-switch-reconcile]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(saveDraft).toHaveBeenCalledTimes(1);
      expect(reconcileDraft).toHaveBeenCalledTimes(4);
      expect(screen.mock.calls.slice(callsBefore).some(c => c[0] === CHIEF.screenKey && c[1] === `=${DOC_NEW}`)).toBe(true);
    } finally {
      app.unmount();
    }
  });

  it('discards delayed screen() response from role B when user switches A -> B -> A with a new request generation', async () => {
    let releaseDelayedChief!: (p: Page) => void;
    let ownerCalls = 0;
    const activate = vi.fn(async () => {});
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        period: PERIOD_DEC,
        selectedDay: '2026-12-28',
      }),
      activate,
      screen: async key => {
        if (key === CHIEF.screenKey) {
          return new Promise<Page>(resolve => { releaseDelayedChief = resolve; });
        }
        ownerCalls++;
        return makeOwnerPage({
          period: PERIOD_DEC,
          selectedDay: '2026-12-28',
          forecast: makeForecast({id: `snap_gen_${ownerCalls}`}),
        });
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(ownerCalls).toBe(1);

      // Switch to Chief Accountant (delayed screen!).
      roleButton(host, CHIEF.title).click();
      await vi.waitFor(() => expect(typeof releaseDelayedChief).toBe('function'));
      expect(roleButton(host, OWNER.title).disabled).toBe(false);

      // While Chief's screen is still pending, return to Owner (generation 3: A -> B -> A).
      roleButton(host, OWNER.title).click();
      await vi.waitFor(() => expect(ownerCalls).toBe(2));
      expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy();

      // Now resolve the stale Chief response -> MUST be completely ignored!
      releaseDelayedChief(makeChiefPage({
        drafts: [{
          id: 'doc_stale_chief',
          orgId: ORG_A,
          cmdId: 'cmd_stale',
          revision: 1,
          idempotencyKey: 'stale-key',
          date: '2026-12-21',
          number: 'STALE-CHIEF-999',
          ocrBoxes: [],
          lines: [{id: 'l1', amount: {minor: '100', currency: 'RUB'}}],
          resources: {},
        }],
      }));
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy();
      expect(host.textContent).not.toContain('STALE-CHIEF-999');
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_DEC);
    } finally {
      app.unmount();
    }
  });

  it('cancels return and opens allowed workspace list on role revocation (403, missing role on reload/popstate, and active:null)', async () => {
    let chiefRevoked = false;
    const api: PersonaTransport = {
      shell: async () => ({
        active: chiefRevoked ? null : OWNER,
        destinations: chiefRevoked ? [OWNER] : [OWNER, CHIEF],
        orgId: ORG_A,
        period: PERIOD_DEC,
        selectedDay: '2026-12-28',
      }),
      activate: async role => {
        if (role === 'chief_accountant' && chiefRevoked) {
          throw await problem(403, 'aifina.auth.permission_denied', false, 'req-revoked-403');
        }
      },
      screen: async key => {
        if (key === CHIEF.screenKey) {
          if (chiefRevoked) throw await problem(403, 'aifina.auth.permission_denied', false, 'req-revoked-403');
          return makeChiefPage({drafts: [], emptyConfirmed: true});
        }
        return makeOwnerPage();
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Open chief, enter secret draft, leave keeping draft locally.
      roleButton(host, CHIEF.title).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input.value = 'REVOKED-SECRET';
      input.dispatchEvent(new Event('input'));
      await nextTick();

      roleButton(host, OWNER.title).click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-switch-keep-draft]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Revoke chief_accountant and try returning -> must clear frame, draft, URL, show allowed list [owner].
      chiefRevoked = true;
      roleButton(host, CHIEF.title).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-role-revoked-notice]')).toBeTruthy());
      expect(host.querySelector('[data-af-allowed-role="owner"]')).toBeTruthy();
      expect(host.querySelector('[data-af-allowed-role="chief_accountant"]')).toBeNull();
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
      expect(host.querySelector('[data-af-unsaved-draft]')).toBeNull();
      expect(host.textContent).not.toContain('REVOKED-SECRET');
      expect(window.location.search).not.toContain('role=chief_accountant');

      // Popstate into revoked ?role=chief_accountant must also refuse cleanly.
      window.history.replaceState(null, '', '/?role=chief_accountant');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-role-revoked-notice]')).toBeTruthy());
      expect(host.querySelector('[data-af-allowed-role="owner"]')).toBeTruthy();
      expect(host.querySelector('[data-af-allowed-role="chief_accountant"]')).toBeNull();
      expect(host.textContent).not.toContain('REVOKED-SECRET');
    } finally {
      app.unmount();
    }

    // Reload directly on revoked ?role=chief_accountant with single remaining role OWNER.
    window.history.replaceState(null, '', '/?role=chief_accountant&day=2026-12-28');
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[data-af-role-revoked-notice]')).toBeTruthy());
      expect(host2.querySelector('[data-af-allowed-role="owner"]')).toBeTruthy();
      expect(host2.querySelector('[data-af-allowed-role="chief_accountant"]')).toBeNull();
      expect(host2.querySelector('[data-af-owner-section]')).toBeNull();
      expect(window.location.search).not.toContain('role=chief_accountant');
      expect(window.location.search).not.toContain('day=2026-12-28');
    } finally {
      app2.unmount();
    }
  });

  it('handles 403/503 before login, incompatible day on return (no auto-substitution), org switch A -> B, and bare UiShellResponseDto', async () => {
    // 1. 503 before login -> error banner, no workspace content.
    const host503 = document.createElement('div');
    document.body.append(host503);
    const app503 = createApp(AfPersonaShell, {
      api: {
        shell: async () => { throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-pre-503'); },
        activate: async () => {},
        screen: async () => makeOwnerPage(),
        search: async () => [],
        post: async () => { throw new Error('unexpected post'); },
      },
      orgId: ORG_A,
    });
    app503.mount(host503);
    try {
      await vi.waitFor(() => expect(host503.querySelector('[data-af-error-banner]')).toBeTruthy());
      expect(host503.querySelector('[data-af-support-ref]')?.textContent).toContain('req-pre-503');
      expect(host503.querySelector('[data-af-owner-section]')).toBeNull();
    } finally {
      app503.unmount();
    }

    // 2. Incompatible day after returning to owner FROM "Деньги" (cash) (snapshot drops 2026-12-28 -> NO auto-substitution or URL/DOM leak).
    let returnCount = 0;
    const forecastCalls: Array<{asOfDay: string; horizonDays: number; currency: string}> = [];
    const incompatApi: PersonaTransport = {
      shell: async () => ({
        // Bare backend UiShellResponseDto shape (only active + destinations).
        active: OWNER,
        destinations: [OWNER, CHIEF],
      }),
      activate: async () => {},
      screen: async key => {
        if (key === CHIEF.screenKey) return makeChiefPage({drafts: [], emptyConfirmed: true});
        returnCount++;
        return returnCount === 1
          ? makeOwnerPage({period: PERIOD_DEC, selectedDay: '2026-12-28'})
          : makeOwnerPage({
              period: PERIOD_NOV,
              selectedDay: '',
              forecast: makeForecast({
                id: 'snap_nov',
                asOfDay: '2026-11-20',
                days: [{day: '2026-11-25', p50: '-13500000'}],
              }),
            });
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      loadForecastSnapshot: async q => {
        forecastCalls.push(q);
        return makeForecast({
          id: q.asOfDay.startsWith('2026-11') ? 'snap_nov' : 'snap_e7',
          asOfDay: q.asOfDay,
          days: q.asOfDay.startsWith('2026-11')
            ? [{day: '2026-11-25', p50: '-13500000'}]
            : [{day: '2026-12-26', p50: '-2000000'}, {day: '2026-12-28', p50: '-12000000'}],
        }) as never;
      },
    };

    const props = reactive({api: incompatApi, orgId: ORG_A});
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({render: () => h(AfPersonaShell, props)});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());
      // Enter "Деньги" (cash) and pick 2026-12-28 explicitly (L17B-03 regression).
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_risk"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-cash-pick-date="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());

      roleButton(host, CHIEF.title).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());

      // Return to owner "Деньги" where November snapshot no longer contains 2026-12-28 -> MUST NOT leak 2026-12-28 in DOM, URL, or query!
      const forecastCallsBeforeReturn = forecastCalls.length;
      roleButton(host, OWNER.title).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      await nextTick();
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD_NOV);
      expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeNull();
      expect(host.querySelector('[data-af-day="2026-11-25"]')).toBeNull();
      expect(window.location.search).not.toContain('day=2026-12-28');
      expect(window.location.search).not.toContain('2026-12-28');
      for (const call of forecastCalls.slice(forecastCallsBeforeReturn)) {
        expect(call.asOfDay).toBe('2026-11-20');
      }

      // Switch org A -> B: clears period, day, and URL context completely.
      props.orgId = ORG_B;
      await vi.waitFor(() => expect(returnCount).toBeGreaterThanOrEqual(3));
      expect(window.location.search).not.toContain('day=2026-12-28');
      expect(window.location.search).not.toContain('role=');
    } finally {
      app.unmount();
    }
  });

  it('re-verifies same-role popstate revocation and keeps URL, editor, draft, and focus synchronized on history cancel', async () => {
    // 1. Revoked CURRENT role on same-role popstate (?role=owner) MUST call shell() and clear the frame (L17B-04).
    let ownerRevoked = false;
    let shellCalls = 0;
    const apiRevokeCurrent: PersonaTransport = {
      shell: async () => {
        shellCalls++;
        if (ownerRevoked) return {active: null, destinations: [CHIEF], orgId: ORG_A};
        return {active: OWNER, destinations: [OWNER, CHIEF], orgId: ORG_A, period: PERIOD_DEC};
      },
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage({drafts: [], emptyConfirmed: true}) : makeOwnerPage()),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const hostRevoke = document.createElement('div');
    document.body.append(hostRevoke);
    const appRevoke = createApp(AfPersonaShell, {api: apiRevokeCurrent, orgId: ORG_A});
    appRevoke.mount(hostRevoke);
    try {
      await vi.waitFor(() => expect(hostRevoke.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(shellCalls).toBe(1);
      // Initial entry MUST be resolvable (?role=owner).
      expect(window.location.search).toContain('role=owner');

      ownerRevoked = true;
      window.history.replaceState(null, '', '/?role=owner');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(hostRevoke.querySelector('[data-af-role-revoked-notice]')).toBeTruthy());
      expect(shellCalls).toBeGreaterThanOrEqual(2);
      expect(hostRevoke.querySelector('[data-af-owner-section]')).toBeNull();
      expect(hostRevoke.querySelector('[data-af-allowed-role="owner"]')).toBeNull();
      expect(hostRevoke.querySelector('[data-af-allowed-role="chief_accountant"]')).toBeTruthy();
    } finally {
      appRevoke.unmount();
    }

    // 2. Initial entry back (even without ?role=) resolves owner; popstate back during unsaved draft + Stay restores URL, editor, input, and focus (L17B-05).
    window.history.replaceState(null, '', '/');
    const apiHistory: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER, CHIEF], orgId: ORG_A, period: PERIOD_DEC}),
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage({drafts: [], emptyConfirmed: true}) : makeOwnerPage()),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const hostHist = document.createElement('div');
    document.body.append(hostHist);
    const appHist = createApp(AfPersonaShell, {api: apiHistory, orgId: ORG_A});
    appHist.mount(hostHist);
    try {
      await vi.waitFor(() => expect(hostHist.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(window.location.search).toContain('role=owner');

      // Switch to chief_accountant (no edits) -> URL updates to ?role=chief_accountant.
      roleButton(hostHist, CHIEF.title).click();
      await vi.waitFor(() => expect(hostHist.querySelector('[data-af-create-receipt]')).toBeTruthy());
      expect(window.location.search).toContain('role=chief_accountant');

      // Popstate back to bare '/' resolves initialRole ('owner') cleanly!
      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(hostHist.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Go to chief, start unsaved draft, popstate back to ?role=owner -> guard opens, editor NOT destroyed!
      roleButton(hostHist, CHIEF.title).click();
      await vi.waitFor(() => expect(hostHist.querySelector('[data-af-create-receipt]')).toBeTruthy());
      hostHist.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input = hostHist.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input.value = 'ЧЕРНОВИК-ИСТОРИЯ';
      input.dispatchEvent(new Event('input'));
      await nextTick();

      window.history.replaceState(null, '', '/?role=owner');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(hostHist.querySelector('[data-af-role-switch-guard]')).toBeTruthy();

      // Choose "Остаться" -> URL restored to ?role=chief_accountant, editor OPEN with draft & focus!
      hostHist.querySelector<HTMLButtonElement>('[data-af-switch-stay]')!.click();
      await nextTick();
      await nextTick();
      expect(hostHist.querySelector('[data-af-role-switch-guard]')).toBeNull();
      expect(window.location.search).toContain('role=chief_accountant');
      const keptInput = hostHist.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]');
      expect(keptInput).toBeTruthy();
      expect(keptInput?.value).toBe('ЧЕРНОВИК-ИСТОРИЯ');
      expect(document.activeElement).toBe(keptInput);
    } finally {
      appHist.unmount();
    }
  });

  it('wires default personaTransport saveDraft and reconcileDraft to real primary_docs and action_results routes (L17B-01)', async () => {
    expect(typeof personaTransport.saveDraft).toBe('function');
    expect(typeof personaTransport.reconcileDraft).toBe('function');

    const DIR_ID = 'dir_01J00000000000000000000001';
    const REAL_RECEIPT_ID = 'cmd_01J00000000000000000000184';
    const calls: Array<{url: string; method: string; headers: Headers; body: string | null}> = [];
    let createdDocId = '';
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const method = init?.method ?? 'GET';
      const headers = new Headers(init?.headers);
      const body = typeof init?.body === 'string' ? init.body : null;
      calls.push({url, method, headers, body});
      if (url === '/api/v1/docs/primary' && method === 'POST') {
        const parsed = JSON.parse(body ?? '{}') as {document?: {header?: {id?: string}}};
        createdDocId = parsed.document?.header?.id ?? '';
        return new Response(
          JSON.stringify({
            data: {aggregateId: createdDocId},
            meta: {cmdReceiptId: REAL_RECEIPT_ID, idempotencyReplayed: false, policyEpoch: 1, requestId: 'req-create'},
          }),
          {status: 201, headers: {'Content-Type': 'application/json', 'x-aifina-org-id': ORG_A}},
        );
      }
      if (url.startsWith('/api/v1/actions/') && url.includes('commandKey=docs.create_primary')) {
        return new Response(
          JSON.stringify({
            contractVersion: '1',
            envelopeKind: 'action_result',
            orgId: ORG_A,
            objectId: createdDocId,
            attemptKey: 'idem_create_1',
            receiptId: REAL_RECEIPT_ID,
            result: 'accepted',
            effects: 1,
          }),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      if (url === `/api/v1/docs/primary/${encodeURIComponent(createdDocId)}`) {
        return new Response(
          JSON.stringify({
            data: {
              header: {id: createdDocId, kind: 'UPD_503', economic_date: '2026-12-21'},
              lines: [{id: 'lin_01J00000000000000000000002', totals: {gross: {minor: '15000', currency: 'RUB'}}}],
            },
          }),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      return new Response('{}', {status: 404, headers: {'Content-Type': 'application/json'}});
    });
    vi.stubGlobal('fetch', fetchMock);

    const ack = await personaTransport.saveDraft!(
      {
        number: 'УПД-184',
        date: '2026-12-21',
        counterparty: 'ООО «Поставщик»',
        sumText: '150,00',
        note: 'Поступление',
        orgId: ORG_A,
        directionId: DIR_ID,
      },
      'idem_create_1',
    );
    expect(ack.aggregateId).toMatch(/^doc_[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    expect(ack.cmdReceiptId).toBe(REAL_RECEIPT_ID);
    expect(ack.orgId).toBe(ORG_A);
    expect(calls[0]?.headers.get('Idempotency-Key')).toBe('idem_create_1');
    expect(calls[0]?.url).toBe('/api/v1/docs/primary');

    const rec = await personaTransport.reconcileDraft!(ack.aggregateId, 'idem_create_1');
    expect(rec.outcome).toBe('posted');
    if (rec.outcome === 'posted') {
      expect(rec.docId).toBe(ack.aggregateId);
      expect(rec.cmdReceiptId).toBe(REAL_RECEIPT_ID);
      expect(rec.orgId).toBe(ORG_A);
    }

    // Missing directionId fails closed with 422 without sending network request.
    const callsBeforeInvalid = calls.length;
    await expect(
      personaTransport.saveDraft!(
        {number: 'УПД-X', date: '2026-12-21', counterparty: 'X', sumText: '10', note: ''},
        'idem_invalid_1',
      ),
    ).rejects.toMatchObject({status: 422});
    expect(calls.length).toBe(callsBeforeInvalid);
  });
});
