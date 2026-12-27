// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {clearAllStoredAttempts} from '../workbench/postAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_UPD_184 = 'doc_01J00000000000000000000184';
const DOC_ACT_42 = 'doc_01J00000000000000000000042';
const CMD_184 = 'cmd_01J00000000000000000000184';
const CMD_42 = 'cmd_01J00000000000000000000042';
const JRN_184 = 'jrn_01J00000000000000000000184';
const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};

function makeUpd184(orgId = ORG_A): Draft {
  return {
    id: DOC_UPD_184,
    orgId,
    cmdId: CMD_184,
    revision: 1,
    idempotencyKey: `post-${CMD_184}`,
    date: '2026-12-21',
    number: '№184',
    docKind: 'УПД',
    needsAttention: true,
    attentionReason: 'Ошибка склада',
    attentionLineIndex: 3,
    attentionLineId: 'l3',
    ocrBoxes: [],
    resources: {},
    lines: [
      {id: 'l1', lineNo: 1, description: 'Позиция 1', amount: {minor: '100000', currency: 'RUB'}},
      {id: 'l2', lineNo: 2, description: 'Позиция 2', amount: {minor: '200000', currency: 'RUB'}},
      {
        id: 'l3',
        lineNo: 3,
        description: 'Позиция 3',
        amount: {minor: '350050', currency: 'RUB'},
        issueReason: 'Ошибка склада',
      },
    ],
  };
}

function makeAct42(orgId = ORG_A): Draft {
  return {
    id: DOC_ACT_42,
    orgId,
    cmdId: CMD_42,
    revision: 1,
    idempotencyKey: `post-${CMD_42}`,
    date: '2026-12-20',
    number: '№42',
    docKind: 'Акт',
    needsAttention: true,
    attentionReason: 'Не указан договор',
    ocrBoxes: [],
    resources: {},
    lines: [
      {id: 'l1', lineNo: 1, description: 'Услуги доставки', amount: {minor: '50000', currency: 'RUB'}},
    ],
  };
}

function makePage(opts: Partial<Page> = {}): Page {
  return {
    orgId: ORG_A,
    orgTitle: 'ООО «Север»',
    period: '2026-12-01 — 2026-12-31',
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [],
    ...opts,
  };
}

async function problem(status: number, code: string, retryable = false, requestId = 'req-l15a-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(JSON.stringify({code, status, retryable}), {
      status,
      headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
    }),
  );
}

beforeEach(() => {
  clearAllStoredAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('Chief accountant queue workbench (L15a / E16)', () => {
  it('offers explicitly unsaved receipt creation only when emptiness is confirmed', async () => {
    const post = vi.fn<PersonaTransport['post']>(async () => { throw new Error('unexpected post'); });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, attentionCount: 0, canCreateDraft: true}),
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, attentionCount: 0, canCreateDraft: true}),
      api,
      active: true,
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      period: '2026-12-01 — 2026-12-31',
      bookmark: () => {},
    });
    app.mount(host);
    try {
      const createBtn = host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!;
      expect(createBtn).toBeTruthy();
      expect(createBtn.textContent).toContain('Создать поступление');

      createBtn.click();
      await nextTick();
      const form = host.querySelector('[data-af-unsaved-draft="true"]')!;
      expect(form).toBeTruthy();
      expect(host.querySelector('[data-af-unsaved-badge="true"]')?.textContent).toBe('Не сохранено');
      expect(form.textContent).toContain('не сохранена на сервере');
      expect(form.textContent).toContain('ООО «Север»');
      expect(form.textContent).toContain('2026-12-01 — 2026-12-31');

      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'П-001';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();

      // Returning preserves local unsaved draft without posting anything.
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-unsaved-draft="true"]')).toBeNull();
      expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Продолжить несохранённое поступление');
      expect(post).not.toHaveBeenCalled();

      // Reopen -> value is preserved; discard clears it.
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('П-001');
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-discard]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Создать поступление');
      expect(post).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }

    // Unconfirmed emptiness (no drafts array) MUST NOT show "Создать поступление".
    const hostUnconfirmed = document.createElement('div');
    document.body.append(hostUnconfirmed);
    const unconfirmedPage = makePage();
    delete unconfirmedPage.drafts;
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: unconfirmedPage,
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(hostUnconfirmed);
    try {
      expect(hostUnconfirmed.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(hostUnconfirmed.querySelector('[data-af-queue-unconfirmed]')).toBeTruthy();
    } finally {
      app2.unmount();
    }

    // Server explicitly saying queueEmptyConfirmed: false or queueCount > 0 MUST NOT show creation CTA.
    const hostPartial = document.createElement('div');
    document.body.append(hostPartial);
    const app3 = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [], queueEmptyConfirmed: false, queueCount: 24}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app3.mount(hostPartial);
    try {
      expect(hostPartial.querySelector('[data-af-create-receipt]')).toBeNull();
    } finally {
      app3.unmount();
    }
  });

  it('E16: shows 24-doc queue with 2 attention items, opens line 3 of УПД №184, and restores filter and highlight on button return and browser history Back/Forward', async () => {
    const upd184 = makeUpd184();
    const act42 = makeAct42();
    const search = vi.fn(async (q: string) => {
      const all = [
        {id: DOC_UPD_184, label: 'УПД №184'},
        {id: DOC_ACT_42, label: 'Акт №42'},
      ];
      return q ? all.filter(i => i.label.toLowerCase().includes(q.toLowerCase()) || 'внимание'.includes(q.toLowerCase())) : all;
    });
    const screen = vi.fn(async (_key: string, after = '') => {
      if (after === '=' + DOC_UPD_184) {
        return makePage({drafts: [upd184], queueCount: 24, attentionCount: 2});
      }
      if (after === '=' + DOC_ACT_42) {
        return makePage({drafts: [act42], queueCount: 24, attentionCount: 2});
      }
      return makePage({drafts: [act42, upd184], queueCount: 24, attentionCount: 2});
    });
    const bookmark = vi.fn();
    const onFilterChange = vi.fn();
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen,
      search,
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [act42, upd184], queueCount: 24, attentionCount: 2}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark,
      onFilterChange: (f: string) => {
        onFilterChange(f);
        const url = new URL(window.location.href);
        if (f) url.searchParams.set('filter', f);
        else url.searchParams.delete('filter');
        window.history.replaceState(window.history.state, '', `${url.pathname}${url.search}${url.hash}`);
      },
    });
    app.mount(host);
    try {
      expect(host.querySelector('[data-af-queue-count]')?.textContent).toBe('В очереди: 24');
      expect(host.querySelector('[data-af-attention-count]')?.textContent).toBe('Требуют внимания: 2');
      expect(host.querySelectorAll('[data-af-row-attention="true"]')).toHaveLength(2);

      // Apply filter so both attention docs stay visible in the filtered list.
      const filterInput = host.querySelector<HTMLInputElement>('[data-af-queue-filter]')!;
      filterInput.value = 'внимание';
      filterInput.dispatchEvent(new Event('input'));
      await vi.waitFor(() => expect(search).toHaveBeenCalledWith('внимание'));
      expect(window.location.search).toContain('filter=');

      // Wait for filtered rows to render before opening УПД №184 (pushes browser history entry).
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy());
      const updRow = host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!;
      updRow.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      expect(window.location.search).toContain(`doc=${DOC_UPD_184}`);
      expect(host.querySelector('[data-af-doc-attention]')?.textContent).toContain('Строка 3: Ошибка склада');
      const line3 = host.querySelector(`[data-af-line-no="3"]`)!;
      expect(line3.getAttribute('data-af-line-issue')).toBe('true');
      expect(line3.textContent).toContain('Ошибка склада');
      expect(line3.textContent).toContain('3\u00a0500,50 RUB');

      // Ensure Акт №42 was NOT substituted and stays listed in the queue.
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('№184');
      expect(host.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy();

      // Explicit return button restores filter and keeps УПД №184 highlighted and focused.
      host.querySelector<HTMLButtonElement>('[data-af-back-to-queue]')!.click();
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-queue-filter]')?.value).toBe('внимание');
      const restoredRow = host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!;
      expect(restoredRow.getAttribute('data-af-highlighted')).toBe('true');
      expect(restoredRow.getAttribute('aria-current')).toBe('true');
      expect(document.activeElement).toBe(restoredRow);

      // Browser history Back/Forward: open УПД №184 (push), simulate Back to filtered list, then Forward.
      restoredRow.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      const detailUrl = window.location.href;
      window.history.replaceState(null, '', '/?filter=%D0%B2%D0%BD%D0%B8%D0%BC%D0%B0%D0%BD%D0%B8%D0%B5');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector<HTMLInputElement>('[data-af-queue-filter]')?.value).toBe('внимание');
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)?.getAttribute('data-af-highlighted')).toBe('true');

      window.history.replaceState(null, '', detailUrl);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      expect(host.querySelector('[data-af-line-no="3"]')?.getAttribute('data-af-line-issue')).toBe('true');
    } finally {
      app.unmount();
    }
  });

  it('re-reads filter and shows remaining tasks without auto-substituting Акт №42 when УПД №184 disappears', async () => {
    const upd184 = makeUpd184();
    const act42 = makeAct42();
    let updGone = false;
    const search = vi.fn(async () =>
      updGone
        ? [{id: DOC_ACT_42, label: 'Акт №42'}]
        : [{id: DOC_UPD_184, label: 'УПД №184'}, {id: DOC_ACT_42, label: 'Акт №42'}],
    );
    const screen = vi.fn(async (_key: string, _after = '') => {
      if (updGone) {
        return makePage({drafts: [act42], queueCount: 23, attentionCount: 1});
      }
      return makePage({drafts: [upd184, act42], queueCount: 24, attentionCount: 2});
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen,
      search,
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184, act42], queueCount: 24, attentionCount: 2}),
      api,
      active: true,
      orgId: ORG_A,
      initialFilter: 'внимание',
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy());
      updGone = true;
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-doc-missing]')).toBeTruthy());

      expect(search).toHaveBeenCalledWith('внимание');
      expect(host.querySelector('[data-af-doc-missing]')?.textContent).toContain('УПД №184');
      expect(host.querySelector('[data-af-doc-missing]')?.textContent).toContain('не найден');
      // Critical: Акт №42 MUST remain in the queue list and MUST NOT be auto-opened in detail pane!
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy();
      expect(host.querySelector('[data-af-queue-count]')?.textContent).toBe('В очереди: 23');
      expect(host.querySelector('[data-af-attention-count]')?.textContent).toBe('Требуют внимания: 1');
    } finally {
      app.unmount();
    }
  });

  it('handles 403/503 before login, 403/503 after login with retry, role switch and org isolation without offering creation or leaking data', async () => {
    // 1) 403 and 503 BEFORE menu loads via AfPersonaShell.
    let mode: '503' | '403' | 'ok' = '503';
    const shell = vi.fn(async () => {
      if (mode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-pre-503');
      if (mode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-pre-403');
      return {active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, orgTitle: 'ООО «Север»'};
    });
    const shellApi: PersonaTransport = {
      shell,
      activate: async role => {
        if (role === 'owner') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-role-403');
      },
      screen: async () => makePage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const preHost = document.createElement('div');
    document.body.append(preHost);
    const preApp = createApp(AfPersonaShell, {api: shellApi, orgId: ORG_A});
    preApp.mount(preHost);
    try {
      await vi.waitFor(() => expect(preHost.querySelector('[data-af-error-banner]')).toBeTruthy());
      expect(preHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(preHost.querySelector('[data-af-support-ref]')?.textContent).toContain('req-pre-503');

      mode = '403';
      ([...preHost.querySelectorAll('[data-af-error-banner] button')].find(b => b.textContent === 'Повторить') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(preHost.querySelector('[data-af-support-ref]')?.textContent).toContain('req-pre-403'));
      expect(preHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(preHost.querySelector('[data-af-error-mode]')?.textContent).toContain('Доступ не подтверждён');

      // Login/access restored -> empty queue now confirms creation button.
      mode = 'ok';
      ([...preHost.querySelectorAll('[data-af-error-banner] button')].find(b => b.textContent === 'Повторить') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(preHost.querySelector('[data-af-create-receipt]')).toBeTruthy());

      // Open unsaved draft then attempt forbidden role switch -> clears unsaved draft & never leaks.
      preHost.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input = preHost.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input.value = 'Ч-SECRET';
      input.dispatchEvent(new Event('input'));
      await nextTick();
      ([...preHost.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === OWNER.title) as HTMLButtonElement).click();
      await nextTick();
      const guard = preHost.querySelector<HTMLButtonElement>('[data-af-switch-keep-draft]');
      expect(guard).toBeTruthy();
      guard!.click();
      await vi.waitFor(() => expect(preHost.querySelector('[data-af-support-ref]')?.textContent).toContain('req-role-403'));
      expect(preHost.querySelector('[data-af-unsaved-draft]')).toBeNull();
      expect(preHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(preHost.textContent).not.toContain('Ч-SECRET');
    } finally {
      preApp.unmount();
    }

    // 2) 503 after login during document open -> no fake empty state; retry recovers!
    const upd184 = makeUpd184();
    let failMode: '503' | '403' | 'none' = '503';
    const wbApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (failMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-post-503');
        if (failMode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-post-403');
        return makePage({drafts: [upd184], queueCount: 1, attentionCount: 1});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const wbHost = document.createElement('div');
    document.body.append(wbHost);
    const wbApp = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184], queueCount: 1, attentionCount: 1}),
      api: wbApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    wbApp.mount(wbHost);
    try {
      wbHost.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect(wbHost.querySelector('[data-af-workbench-error]')).toBeTruthy());
      expect(wbHost.querySelector('[data-af-workbench-error]')?.textContent).toContain('req-post-503');
      expect(wbHost.querySelector('[data-af-create-receipt]')).toBeNull();

      // Retry succeeds and restores detail view!
      failMode = 'none';
      wbHost.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => {
        expect(wbHost.querySelector('[data-af-workbench-error]')).toBeNull();
        expect(wbHost.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy();
        expect(wbHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')?.disabled).toBe(false);
      });

      // 403 after login clears queue, detail, and hides creation CTA.
      failMode = '403';
      wbHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(wbHost.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(wbHost.querySelector('[data-af-doc-queue]')).toBeNull();
      expect(wbHost.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(wbHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(wbHost.textContent).not.toContain('№184');
    } finally {
      wbApp.unmount();
    }

    // 3) Org switch aborts/ignores delayed Org A response and clears unsaved draft.
    let releaseStaleA!: (p: Page) => void;
    const staleApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: () => new Promise<Page>(resolve => { releaseStaleA = resolve; }),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const orgHost = document.createElement('div');
    document.body.append(orgHost);
    const orgProps = {
      page: makePage({drafts: [upd184], queueCount: 1, attentionCount: 1}),
      api: staleApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    };
    const {reactive, h} = await import('vue');
    const stateProps = reactive(orgProps);
    const reactiveApp = createApp({render: () => h(DetailSplitDocWorkbench, stateProps)});
    reactiveApp.mount(orgHost);
    try {
      orgHost.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await nextTick();
      stateProps.orgId = ORG_B;
      stateProps.page = makePage({orgId: ORG_B, drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
      await nextTick();
      releaseStaleA(makePage({orgId: ORG_A, drafts: [upd184], queueCount: 1}));
      await nextTick();
      await Promise.resolve();
      expect(orgHost.textContent).not.toContain('№184');
      expect(orgHost.textContent).not.toContain('3\u00a0500,50');
      expect(orgHost.querySelector('[data-af-create-receipt]')).toBeTruthy();
    } finally {
      reactiveApp.unmount();
    }
  });

  it('does not show empty creation state while a dropped post is uncertain and preserves old response compatibility', async () => {
    const upd184 = makeUpd184();
    const post = vi.fn<PersonaTransport['post']>(async () => {
      throw new TypeError('Network dropped after commit');
    });
    const reconcilePost = vi.fn<NonNullable<PersonaTransport['reconcilePost']>>(async () => ({
      outcome: 'posted' as const,
      cmdReceiptId: CMD_184,
      journalEntryId: JRN_184,
    }));
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage({drafts: [], queueEmptyConfirmed: true}),
      search: async () => [],
      post,
      reconcilePost,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184]}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="uncertain"]')).toBeTruthy());
      // Queue is now empty locally, but uncertain attempt blocks empty creation CTA!
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(post).toHaveBeenCalledTimes(1);

      ([...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(reconcilePost).toHaveBeenCalledWith(DOC_UPD_184, 1, upd184.idempotencyKey);
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }

    // Old server response without optional L15a metadata renders cleanly with zero fake attention count.
    const oldDraft: Draft = {
      id: 'doc_01J00000000000000000000900',
      orgId: ORG_A,
      cmdId: 'cmd_01J00000000000000000000900',
      revision: 1,
      idempotencyKey: 'post-old',
      date: '2026-12-01',
      number: 'Старый-900',
      ocrBoxes: [],
      resources: {},
      lines: [{id: 'l1', amount: {minor: '1000', currency: 'RUB'}}],
    };
    const oldHost = document.createElement('div');
    document.body.append(oldHost);
    const oldApp = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [oldDraft]}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    oldApp.mount(oldHost);
    try {
      expect(oldHost.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Старый-900');
      expect(oldHost.querySelector('[data-af-attention-count]')).toBeNull();
      expect(oldHost.querySelector('[data-af-doc-attention]')).toBeNull();
      expect(oldHost.querySelector('[data-af-queue-count]')?.textContent).toBe('В очереди: 1');
    } finally {
      oldApp.unmount();
    }
  });

  it('L15-01: late search/refresh responses and posted journalEntryId never reappear after 403', async () => {
    const upd184 = makeUpd184();
    const act42 = makeAct42();
    let resolveDelayedSearch!: (items: Array<{id: string; label: string}>) => void;
    let resolveDelayedRefresh!: (page: Page) => void;
    let searchMode: 'delay' | 'ok' | '403' = 'delay';
    let screenMode: 'delay' | '403' | 'ok' = '403';

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (screenMode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-l1501-403');
        if (screenMode === 'delay') return new Promise<Page>(resolve => { resolveDelayedRefresh = resolve; });
        return makePage({drafts: [upd184]});
      },
      search: async () => {
        if (searchMode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-l1501-s403');
        if (searchMode === 'ok') return [{id: DOC_UPD_184, label: 'УПД №184'}];
        return new Promise(resolve => { resolveDelayedSearch = resolve; });
      },
      post: async () => { throw new TypeError('Network dropped'); },
      reconcilePost: async () => ({outcome: 'posted', cmdReceiptId: CMD_184, journalEntryId: JRN_184}),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184], queueCount: 1}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      // Order 1: start search, then refresh fails with 403, then late search resolves.
      const filterInput = host.querySelector<HTMLInputElement>('[data-af-queue-filter]')!;
      filterInput.value = 'Акт';
      filterInput.dispatchEvent(new Event('input'));
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      resolveDelayedSearch([{id: DOC_ACT_42, label: 'Акт №42'}]);
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector('[data-af-doc-queue]')).toBeNull();
      expect(host.textContent).not.toContain('Акт №42');

      // Re-confirm access via refresh -> queue returns.
      screenMode = 'ok';
      searchMode = 'ok';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy();
        expect(host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')?.disabled).toBe(false);
      });

      // Order 2: start refresh (delayed), then search fails with 403, then late refresh resolves.
      screenMode = 'delay';
      searchMode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(typeof resolveDelayedRefresh).toBe('function'));
      const filterInput2 = host.querySelector<HTMLInputElement>('[data-af-queue-filter]')!;
      filterInput2.value = '184';
      filterInput2.dispatchEvent(new Event('input'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      resolveDelayedRefresh(makePage({drafts: [act42], queueCount: 1}));
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector('[data-af-doc-queue]')).toBeNull();
      expect(host.textContent).not.toContain('Акт №42');
    } finally {
      app.unmount();
    }

    // Reconciled posted journalEntryId must be hidden after 403.
    let refreshDenied = false;
    const apiPosted: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (refreshDenied) throw await problem(403, 'aifina.auth.permission_denied', false, 'req-jrn-403');
        return makePage({drafts: []});
      },
      search: async () => [],
      post: async () => { throw new TypeError('Network dropped'); },
      reconcilePost: async () => ({outcome: 'posted', cmdReceiptId: CMD_184, journalEntryId: JRN_184}),
    };
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184]}),
      api: apiPosted,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    try {
      ([...host2.querySelectorAll('button')].find(b => b.textContent === 'Post document') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-attempt-state="uncertain"]')).toBeTruthy());
      ([...host2.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(host2.textContent).toContain(JRN_184);

      refreshDenied = true;
      host2.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host2.textContent).not.toContain(JRN_184);
      expect(host2.querySelector('[data-af-attempts-hidden="1"]')).toBeTruthy();
    } finally {
      app2.unmount();
    }
  });

  it('L15-02: AfPersonaShell deep-link to missing doc reloads base queue and filter without auto-substituting neighbor or faking emptiness', async () => {
    const doc185 = makeUpd184();
    doc185.id = 'doc_01J00000000000000000000185';
    doc185.number = '№185';
    const act42 = makeAct42();

    // Case 1: neighbor returned on positional slice for missing DOC_UPD_184.
    window.history.replaceState(null, '', `/?doc=${DOC_UPD_184}&filter=185`);
    const calls1: string[] = [];
    const search1 = vi.fn(async () => [{id: doc185.id, label: 'УПД №185'}]);
    const api1: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        calls1.push(after);
        if (after === '=' + DOC_UPD_184) return makePage({drafts: [doc185], queueCount: 2});
        return makePage({drafts: [act42, doc185], queueCount: 2});
      },
      search: search1,
      post: async () => { throw new Error('unexpected post'); },
    };
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(AfPersonaShell, {api: api1, orgId: ORG_A});
    app1.mount(host1);
    try {
      await vi.waitFor(() => expect(host1.querySelector('[data-af-doc-queue]')).toBeTruthy());
      await vi.waitFor(() => expect(search1).toHaveBeenCalledWith('185'));
      expect(calls1).toEqual(['=' + DOC_UPD_184, '']);
      expect(host1.textContent).toContain('не найден в доступной очереди');
      expect(host1.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host1.querySelector(`[data-af-queue-row="${doc185.id}"]`)).toBeTruthy();
    } finally {
      app1.unmount();
    }

    // Case 2: empty positional slice while ACT_42 exists at start of queue.
    window.history.replaceState(null, '', `/?doc=${DOC_UPD_184}`);
    const calls2: string[] = [];
    const api2: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        calls2.push(after);
        if (after === '=' + DOC_UPD_184) return makePage({drafts: [], queueEmptyConfirmed: true});
        return makePage({drafts: [act42], queueCount: 1});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api: api2, orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[data-af-doc-queue]')).toBeTruthy());
      expect(calls2).toEqual(['=' + DOC_UPD_184, '']);
      expect(host2.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(host2.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host2.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy();
    } finally {
      app2.unmount();
    }
  });

  it('L15-03: refresh keeps open document located beyond page 1 and reports disappearance only when positional check confirms removal', async () => {
    const upd184 = makeUpd184();
    const page1Docs: Draft[] = [1, 2, 3].map(i => ({
      ...makeAct42(),
      id: `doc_01J0000000000000000000000${i}`,
      cmdId: `cmd_01J0000000000000000000000${i}`,
      number: `№${i}`,
    }));
    let updExists = true;
    const screen = vi.fn(async (_key: string, after = '') => {
      if (after === '=' + DOC_UPD_184) {
        return makePage({drafts: updExists ? [upd184] : [], queueCount: updExists ? 4 : 3});
      }
      return makePage({drafts: page1Docs, queueCount: updExists ? 4 : 3});
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen,
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184], queueCount: 4}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy();

      // Still exists beyond page 1 -> stays open with no missing notice.
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(screen).toHaveBeenCalledTimes(2));
      await nextTick();
      expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy();
      expect(host.querySelector('[data-af-doc-missing]')).toBeNull();

      // Actually deleted -> closes detail, shows missing notice, does NOT auto-open page1Docs[0].
      updExists = false;
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(screen).toHaveBeenCalledTimes(4));
      await vi.waitFor(() => expect(host.querySelector('[data-af-doc-missing]')).toBeTruthy());
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${page1Docs[0]!.id}"]`)).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('L15-04: history Back returns to list with highlight, 503 retry preserves pushState, and Back aborts delayed Forward', async () => {
    const upd184 = makeUpd184();
    const act42 = makeAct42();
    let mode: 'ok' | '503' | 'delay' = 'ok';
    let resolveDelayed!: (p: Page) => void;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        if (after === '=' + DOC_UPD_184) {
          if (mode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-503-open');
          if (mode === 'delay') return new Promise<Page>(resolve => { resolveDelayed = resolve; });
          return makePage({drafts: [upd184], queueCount: 2, attentionCount: 2});
        }
        return makePage({drafts: [act42, upd184], queueCount: 2, attentionCount: 2});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const pushSpy = vi.spyOn(window.history, 'pushState');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy());

      // 1) Open УПД №184, then Back -> returns to list with УПД №184 highlighted (NOT Акт №42 opened).
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      const detailUrl = window.location.href;
      expect(pushSpy.mock.calls.some(c => String(c[2] ?? '').includes(`doc=${DOC_UPD_184}`))).toBe(true);

      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)?.getAttribute('data-af-highlighted')).toBe('true');

      // 2) Open fails with 503, then Retry succeeds -> pushState MUST fire on retry.
      pushSpy.mockClear();
      mode = '503';
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error]')).toBeTruthy());
      expect(pushSpy).not.toHaveBeenCalled();

      mode = 'ok';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      expect(pushSpy.mock.calls.some(c => String(c[2] ?? '').includes(`doc=${DOC_UPD_184}`))).toBe(true);

      // 3) Back, then delayed Forward, then Back BEFORE delayed response resolves -> late response MUST NOT reopen doc.
      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();

      mode = 'delay';
      window.history.replaceState(null, '', detailUrl);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();

      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      resolveDelayed(makePage({drafts: [upd184], queueCount: 2}));
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('L15-05: unsaved draft stays resumable after new doc arrives and role switch offers stay/save/keep/discard without leaking', async () => {
    const act42 = makeAct42();
    let hasDocs = false;
    const ownerPage: Page = {
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      period: '2026-12-01 — 2026-12-31',
      screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    };
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, orgTitle: 'ООО «Север»'}),
      activate: async () => {},
      screen: async key => {
        if (key === OWNER.screenKey) return ownerPage;
        return hasDocs
          ? makePage({drafts: [act42], queueCount: 1, attentionCount: 1})
          : makePage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
      saveDraft: async () => { throw new Error('unexpected save'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input.value = 'П-777';
      input.dispatchEvent(new Event('input'));
      await nextTick();

      // Close unsaved form and refresh after ACT_42 arrives.
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();
      hasDocs = true;
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy());

      // New creation CTA stays hidden on non-empty queue, but resume banner stays available.
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();
      const resumeBtn = host.querySelector<HTMLButtonElement>('[data-af-resume-unsaved]')!;
      expect(resumeBtn).toBeTruthy();

      // Role switch guard offers stay / save / keep / discard.
      ([...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === OWNER.title) as HTMLButtonElement).click();
      await nextTick();
      expect(host.querySelector('[data-af-switch-stay]')).toBeTruthy();
      expect(host.querySelector('[data-af-switch-save-and-go]')).toBeTruthy();
      expect(host.querySelector('[data-af-switch-keep-draft]')).toBeTruthy();
      expect(host.querySelector('[data-af-switch-discard]')).toBeTruthy();

      // Stay preserves draft.
      host.querySelector<HTMLButtonElement>('[data-af-switch-stay]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-resume-unsaved]')).toBeTruthy();

      // Keep and switch hides draft from Owner view.
      ([...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === OWNER.title) as HTMLButtonElement).click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-switch-keep-draft]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-cockpit]') || host.textContent?.includes('Owner Cockpit')).toBeTruthy());
      expect(host.textContent).not.toContain('П-777');
      expect(host.querySelector('[data-af-unsaved-draft]')).toBeNull();

      // Switch back to chief -> resume restores 'П-777'.
      ([...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === CHIEF.title) as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-resume-unsaved]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-resume-unsaved]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('П-777');
    } finally {
      app.unmount();
    }
  });

  it('L15-06: posted operation unblocks fresh confirmed empty queue creation without re-posting or losing receipt', async () => {
    const upd184 = makeUpd184();
    const post = vi.fn<PersonaTransport['post']>(async () => {
      throw new TypeError('Network dropped after commit');
    });
    const reconcilePost = vi.fn<NonNullable<PersonaTransport['reconcilePost']>>(async () => ({
      outcome: 'posted' as const,
      cmdReceiptId: CMD_184,
      journalEntryId: JRN_184,
    }));
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage({drafts: [], queueCount: 0, queueEmptyConfirmed: true, canCreateDraft: true}),
      search: async () => [],
      post,
      reconcilePost,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage({drafts: [upd184], queueCount: 1}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      ([...host.querySelectorAll('button')].find(b => b.textContent === 'Post document') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="uncertain"]')).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      ([...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());

      // Refresh with confirmed empty queue -> creation MUST now be available while posted receipt remains visible.
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy();
      expect(host.textContent).toContain(JRN_184);
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });
});
