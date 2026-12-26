// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import AfHitlApprovalDrawer from '../renderers/AfHitlApprovalDrawer.vue';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import type {ApprovalAttempt, ApprovalStatusCheckResult} from './approvalAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const TARGET_DOC = 'doc_01J00000000000000000000077';
const REQ_STATE = 'req_state_approval_77';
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

function makeOwnerPage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    selectedDay: '2026-12-28',
    approvals: [
      {
        requestState: REQ_STATE,
        arguments: {cost_account: 'services'},
        bucket: 'urgent',
        proposal: {
          targetId: TARGET_DOC,
          preview: {
            before: {minor: '100000', currency: 'RUB'},
            after: {minor: '250000', currency: 'RUB'},
          },
        },
      },
    ],
  } as Page;
}

function setViewportWidth(width: number) {
  Object.defineProperty(window, 'innerWidth', {configurable: true, writable: true, value: width});
  window.dispatchEvent(new Event('resize'));
}

function visibleLayerCount(host: HTMLElement): number {
  const asideCount = host.querySelectorAll('aside[aria-label="inspector"], aside[aria-label="review"], aside[aria-label="reverse"]').length;
  const chatEl = host.querySelector<HTMLElement>('.chat');
  const chatVisible = Boolean(chatEl && chatEl.style.display !== 'none') ? 1 : 0;
  const helpCount = host.querySelectorAll('[data-af-local-help]').length;
  return asideCount + chatVisible + helpCount;
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  setViewportWidth(1366);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('Y13b nested panel single layer, initiator focus return and approval status check (Z13)', () => {
  it('keeps a single active layer across inspector -> chat -> review, preserves draft edit, and returns focus to exact initiator', async () => {
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
        selectedDay: '2026-12-28',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());
      const dayBtn = host.querySelector<HTMLButtonElement>('[data-af-day="2026-12-28"]')!;
      const scrollSpy = vi.fn();
      dayBtn.scrollIntoView = scrollSpy;

      // Focus exact initiator and open inspector.
      dayBtn.focus();
      expect(document.activeElement).toBe(dayBtn);
      dayBtn.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('aside[aria-label="inspector"]')).toBeTruthy();
      expect(document.activeElement?.textContent?.trim()).toBe('Назад к дню');

      // Switch to AI Chat (help) -> still strictly 1 active layer.
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="chat"]')!.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('aside[aria-label="inspector"]')).toBeNull();
      expect(host.querySelector<HTMLElement>('.chat')?.style.display).not.toBe('none');

      // Switch to approval drawer (review) -> still strictly 1 active layer, initiator label preserved.
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('aside[aria-label="review"]')).toBeTruthy();
      expect(host.querySelector('[data-af-approval-initiator]')?.textContent).toContain('2026-12-28');
      expect(host.querySelector('[data-af-approval-compare]')?.textContent).toMatch(/1[\s\u00a0]000,00/);
      expect(host.querySelector('[data-af-approval-compare]')?.textContent).toMatch(/2[\s\u00a0]500,00/);

      // Edit draft cost account and cancel -> closes layer and restores focus to ORIGINAL day initiator!
      const accountInput = host.querySelector<HTMLInputElement>('[data-af-approval-account]')!;
      accountInput.value = 'marketing_26';
      accountInput.dispatchEvent(new Event('input'));
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-approval-cancel]')!.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(0);
      expect(scrollSpy).toHaveBeenCalled();
      expect(document.activeElement).toBe(dayBtn);

      // Re-open review -> draft cost account edit survived drawer unmount!
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-approval-account]')?.value).toBe('marketing_26');

      // Opening Local Help closes the open panel so there is still strictly 1 active layer.
      host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
      expect(host.querySelector('aside[aria-label="review"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('keeps uncertain confirmation locked across unmount, panel switches, resize and dismissed notice, then resolves via read-only status check', async () => {
    let checkCalls = 0;
    const checkApprovalStatus = vi.fn<NonNullable<PersonaTransport['checkApprovalStatus']>>(
      async (_attempt: ApprovalAttempt): Promise<ApprovalStatusCheckResult> => {
        checkCalls++;
        if (checkCalls === 1) {
          return {
            outcome: 'unknown',
            reason: 'Сервис подтверждений временно недоступен (HTTP 503). Новая отправка отключена.',
          };
        }
        return {
          outcome: 'completed',
          result: 'approved',
          receiptRef: 'cmd_01J00000000000000000000077',
        };
      },
    );
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
      new Response(JSON.stringify({detail: 'secret-upstream-token-xyz'}), {
        status: 504,
        headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_504_z13'},
      }),
    );
    vi.stubGlobal('fetch', fetchMock);

    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER, CHIEF], orgId: ORG_A, selectedDay: '2026-12-28'}),
      activate: async () => {},
      screen: async () => makeOwnerPage(ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      checkApprovalStatus,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-panel="review"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();

      // Trigger confirmation -> server responds 504 (unknown outcome).
      host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-approval-state="uncertain"]')).toBeTruthy());
      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(host.textContent).not.toContain('secret-upstream-token-xyz');
      expect(host.querySelector('[data-af-approval-status]')?.textContent).toContain('req_504_z13');
      expect(host.querySelector('[data-af-approval-reason]')?.textContent).toContain('HTTP 504');
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-reject]')!.disabled).toBe(true);
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-check-status]')!.disabled).toBe(false);

      // Dismiss transient notification -> status check and disabled confirm remain!
      host.querySelector<HTMLButtonElement>('[data-af-approval-dismiss-notice]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-approval-output]')?.textContent).toBe('');
      expect(host.querySelector('[data-af-approval-check-status]')).toBeTruthy();
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);

      // Close drawer, switch to inspector, resize 1366 -> 320 -> 1366.
      host.querySelector<HTMLButtonElement>('[data-af-approval-cancel]')!.click();
      await nextTick();
      setViewportWidth(320);
      await nextTick();
      setViewportWidth(1366);
      await nextTick();

      // Persistent status-check bar stays visible even with drawer closed and notice dismissed!
      const persistentBtn = host.querySelector<HTMLButtonElement>('[data-af-persistent-check-status]')!;
      expect(persistentBtn).toBeTruthy();
      expect(host.querySelector('[data-af-pending-status-bar]')?.textContent).toContain(TARGET_DOC);

      // Re-open drawer -> STILL locked, zero second POST sent!
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-approval-state="uncertain"]')).toBeTruthy();
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-reject]')!.disabled).toBe(true);
      host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
      await nextTick();
      expect(fetchMock).toHaveBeenCalledTimes(1);

      // First status check returns 503/unknown -> stays locked!
      host.querySelector<HTMLButtonElement>('[data-af-approval-check-status]')!.click();
      await vi.waitFor(() => {
        expect(checkCalls).toBe(1);
        expect(host.querySelector('[data-af-approval-reason]')?.textContent).toContain('HTTP 503');
      });
      expect(host.querySelector('[data-af-approval-state="uncertain"]')).toBeTruthy();
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);

      // Close drawer and run second status check from persistent bar -> resolves to completed!
      host.querySelector<HTMLButtonElement>('[data-af-approval-cancel]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-persistent-check-status]')!.click();
      await vi.waitFor(() => {
        expect(checkCalls).toBe(2);
        expect(host.querySelector('[data-af-pending-status-bar]')).toBeNull();
      });
      expect(fetchMock).toHaveBeenCalledTimes(1);

      // Re-open drawer -> item is marked completed and no longer prompts re-confirmation.
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.textContent).toContain('Здесь пока нет заявок');
    } finally {
      app.unmount();
    }
  });

  it('locks in-flight confirmation as uncertain if panel closes before response arrives', async () => {
    let resolveConfirm!: (res: Response) => void;
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockImplementationOnce(
      () => new Promise<Response>(resolve => { resolveConfirm = resolve; }),
    );
    vi.stubGlobal('fetch', fetchMock);

    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeOwnerPage(ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-panel="review"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
      await nextTick();
      expect(fetchMock).toHaveBeenCalledTimes(1);

      // User switches to inspector while confirmation is still in flight -> drawer unmounts!
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="inspector"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-pending-status-bar]')).toBeTruthy();

      // Re-open review -> MUST be uncertain and disabled (cannot double-submit!).
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-approval-state="uncertain"]')).toBeTruthy();
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);

      resolveConfirm(Response.json({result: {resultType: 'completed'}}));
      await vi.waitFor(() => expect(host.textContent).toContain('Здесь пока нет заявок'));
      expect(fetchMock).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('handles 403 refusal without leaking secrets and clears approval state when org changes', async () => {
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
      new Response(JSON.stringify({code: 'aifina.auth.permission_denied', detail: 'internal-secret-999'}), {
        status: 403,
        headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_403_app'},
      }),
    );
    vi.stubGlobal('fetch', fetchMock);

    let currentOrg = ORG_A;
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: currentOrg}),
      activate: async () => {},
      screen: async () => makeOwnerPage(currentOrg),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-panel="review"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-approval-state="auth_denied"]')).toBeTruthy());
      expect(host.textContent).not.toContain('internal-secret-999');
      expect(host.querySelector('[data-af-approval-reason]')?.textContent).toContain('HTTP 403');
      expect(host.querySelector('[data-af-approval-status]')?.textContent).toContain('req_403_app');
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(true);
      expect(host.querySelector<HTMLButtonElement>('[data-af-approval-check-status]')).toBeNull();
    } finally {
      app.unmount();
    }

    // Separate org B mount must not inherit any org A approval lock.
    currentOrg = ORG_B;
    const hostB = document.createElement('div');
    document.body.append(hostB);
    const appB = createApp(AfPersonaShell, {api, orgId: ORG_B});
    appB.mount(hostB);
    try {
      await vi.waitFor(() => expect(hostB.querySelector('[data-af-context-bar]')).toBeTruthy());
      hostB.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(hostB.querySelector('[data-af-approval-state]')).toBeNull();
      expect(hostB.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.disabled).toBe(false);
    } finally {
      appB.unmount();
    }
  });

  it('keeps persistent reconcile button visible after dismissing transient error banner on dropped post', async () => {
    const draft = {
      id: 'doc_01J00000000000000000000011',
      orgId: ORG_A,
      cmdId: 'cmd_01J00000000000000000000011',
      revision: 1,
      idempotencyKey: 'post-drop-11',
      date: '2026-12-21',
      number: 'Счёт-11',
      ocrBoxes: [],
      lines: [{id: 'l1', amount: {minor: '50000', currency: 'RUB'}}],
      resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
    };
    const reconcilePost = vi.fn<NonNullable<PersonaTransport['reconcilePost']>>(async () => ({
      outcome: 'posted' as const,
      cmdReceiptId: 'cmd_01J00000000000000000000011',
      journalEntryId: 'jrn_01J00000000000000000000011',
    }));
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, freshness: '2026-12-21T10:00:00Z'}),
      activate: async () => {
        throw await PersonaProblem.from(Response.json({code: 'aifina.infra.upstream_unavailable', retryable: true}, {status: 503}));
      },
      screen: async () => ({
        screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
        orgId: ORG_A,
        drafts: [draft],
        dimensions: [{warehouse: 'wh_1', variant: 'sku_1'}],
      }),
      search: async () => [],
      post: async () => { throw new TypeError('Failed to fetch'); },
      reconcilePost,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Post document'));
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Исход уточняется'));

      // Trigger a transient 503 error banner, then dismiss it.
      ([...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]).find(b => b.textContent === OWNER.title)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-error-banner]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-error-dismiss]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-error-banner]')).toBeNull();

      // Persistent reconcile command MUST still be accessible!
      const persistentReconcile = host.querySelector<HTMLButtonElement>('[data-af-persistent-reconcile]')!;
      expect(persistentReconcile).toBeTruthy();
      persistentReconcile.click();
      await vi.waitFor(() => expect(reconcilePost).toHaveBeenCalledWith(draft.id, 1, draft.idempotencyKey));
      await vi.waitFor(() => expect(host.querySelector('[data-af-pending-status-bar]')).toBeNull());
    } finally {
      app.unmount();
    }
  });

  it('captures live MCP planId receipt, keeps supportRef on persistent check failure, and enforces single layer on popstate', async () => {
    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(
        new Response(JSON.stringify({detail: 'upstream-504'}), {
          status: 504,
          headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_504_persist'},
        }),
      )
      .mockResolvedValueOnce(
        Response.json({
          result: {
            resultType: 'completed',
            decision: 'approve',
            planId: 'pln_01J00000000000000000000077',
            revision: 1,
          },
        }),
      );
    vi.stubGlobal('fetch', fetchMock);

    const checkApprovalStatus = vi.fn<NonNullable<PersonaTransport['checkApprovalStatus']>>()
      .mockRejectedValueOnce(Object.assign(new Error('unavailable'), {status: 503, requestId: 'req_503_check'}));

    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A, selectedDay: '2026-12-28'}),
      activate: async () => {},
      screen: async () => makeOwnerPage(ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      checkApprovalStatus,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-day="2026-12-28"]')).toBeTruthy());

      // Popstate opening detail panel while Local Help is open must keep strictly 1 active layer.
      const dayBtn = host.querySelector<HTMLButtonElement>('[data-af-day="2026-12-28"]')!;
      host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();

      dayBtn.focus();
      window.history.replaceState(null, '', '/?detail=inspector');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(visibleLayerCount(host)).toBe(1);
      expect(host.querySelector('[data-af-local-help]')).toBeNull();
      expect(host.querySelector('aside[aria-label="inspector"]')).toBeTruthy();

      // Popstate closing detail panel returns focus to captured initiator.
      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(visibleLayerCount(host)).toBe(0);
      expect(document.activeElement).toBe(dayBtn);

      // Persistent status check throwing 503 preserves requestId supportRef.
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-approval-state="uncertain"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-approval-cancel]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-persistent-check-status]')!.click();
      await vi.waitFor(() => {
        expect(checkApprovalStatus).toHaveBeenCalledTimes(1);
        expect(host.querySelector('[data-af-pending-status-bar]')?.textContent).toContain('req_503_check');
      });

      // Live MCP commit response with `planId` (without `receiptId`) records `planId` as receiptRef.
      const savedAttempts: ApprovalAttempt[] = [];
      const host2 = document.createElement('div');
      document.body.append(host2);
      const app2 = createApp(AfHitlApprovalDrawer, {
        queue: [
          {
            requestState: 'req_state_live_plan_78',
            arguments: {cost_account: 'services'},
            bucket: 'urgent' as const,
            proposal: {
              targetId: 'doc_01J00000000000000000000078',
              preview: {
                before: {minor: '10000', currency: 'RUB' as const},
                after: {minor: '20000', currency: 'RUB' as const},
              },
            },
          },
        ],
        orgId: ORG_A,
        role: 'owner',
        saveAttempt: (att: ApprovalAttempt) => { savedAttempts.push(att); },
      });
      app2.mount(host2);
      try {
        host2.querySelector<HTMLButtonElement>('[data-af-approval-confirm]')!.click();
        await vi.waitFor(() => expect(host2.querySelector('[data-af-approval-output]')?.textContent).toBe('Подтверждено'));
        const committed = savedAttempts.find(a => a.status === 'committed');
        expect(committed?.receiptRef).toBe('pln_01J00000000000000000000077');
      } finally {
        app2.unmount();
      }
    } finally {
      app.unmount();
    }
  });
});
