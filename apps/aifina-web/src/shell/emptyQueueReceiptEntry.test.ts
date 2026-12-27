// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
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
const DOC_INV_11 = 'doc_01J00000000000000000000011';
const DOC_INV_12 = 'doc_01J00000000000000000000012';
const DOC_INV_13 = 'doc_01J00000000000000000000013';
const CMD_184 = 'cmd_01J00000000000000000000184';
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

function makeDraft(id: string, number: string, orgId = ORG_A): Draft {
  return {
    id,
    orgId,
    cmdId: `cmd_${id.slice(4)}`,
    revision: 1,
    idempotencyKey: `post-${id}`,
    date: '2026-12-21',
    number,
    docKind: 'УПД',
    ocrBoxes: [],
    resources: {},
    lines: [{id: 'l1', lineNo: 1, description: 'Товар', amount: {minor: '10000', currency: 'RUB'}}],
  };
}

function makeChiefPage(opts: Partial<Page> = {}): Page {
  return {
    orgId: ORG_A,
    orgTitle: 'ООО «Чистая база»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-24T01:00:00Z',
    asOf: '2026-12-24T01:00:00Z',
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [],
    ...opts,
  };
}

function makeReadOnlyChiefPage(opts: Partial<Page> = {}): Page {
  const screen = structuredClone(fixture.chiefAccountant) as unknown as Page['screen'];
  const root = screen.document.schemaJson.root;
  const nextRoot = root.children
    ? {...root, children: root.children.filter(c => c.id !== 'posting_toolbar')}
    : root;
  const nextScreen: Page['screen'] = {
    ...screen,
    document: {
      ...screen.document,
      schemaJson: {...screen.document.schemaJson, root: nextRoot},
    },
  };
  return makeChiefPage({screen: nextScreen, ...opts});
}

async function problem(status: number, code: string, retryable = false, requestId = 'req-f01a-1'): Promise<PersonaProblem> {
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

describe('F01a: empty queue receipt entry, state distinction, permissions, and negative DOM transitions', () => {
  it('K1: distinguishes empty base, active filter, network offline, delayed exchange, and zero turnover with completeness and time', async () => {
    const post = vi.fn<PersonaTransport['post']>(async () => { throw new Error('unexpected post'); });
    let screenMode: 'empty' | 'zero' | 'offline' | 'delayed' | 'partial' = 'empty';
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (screenMode === 'offline') throw new TypeError('Failed to fetch');
        if (screenMode === 'delayed') throw await problem(504, 'aifina.infra.timeout', true, 'req-delay-504');
        if (screenMode === 'partial') {
          return makeChiefPage({drafts: [], queueComplete: false, queueEmptyConfirmed: false, asOf: '2026-12-24T01:02:00Z'});
        }
        if (screenMode === 'zero') {
          return makeChiefPage({
            drafts: [],
            queueEmptyConfirmed: true,
            queueComplete: true,
            queueCount: 0,
            turnoverZero: true,
            canCreateDraft: true,
            asOf: '2026-12-24T01:03:00Z',
          });
        }
        return makeChiefPage({
          drafts: [],
          queueEmptyConfirmed: true,
          queueComplete: true,
          queueCount: 0,
          canCreateDraft: true,
          asOf: '2026-12-24T01:00:00Z',
        });
      },
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({
        drafts: [],
        queueEmptyConfirmed: true,
        queueComplete: true,
        queueCount: 0,
        canCreateDraft: true,
        asOf: '2026-12-24T01:00:00Z',
      }),
      api,
      active: true,
      orgId: ORG_A,
      orgTitle: 'ООО «Чистая база»',
      period: '2026-12-01 — 2026-12-31',
      bookmark: () => {},
    });
    app.mount(host);
    try {
      // 1) Confirmed empty base
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('empty');
      expect(host.querySelector('[data-af-queue-completeness]')?.textContent).toContain('Полная (документов нет)');
      expect(host.querySelector('[data-af-queue-timestamp]')?.textContent).toContain('2026-12-24T01:00:00Z');
      expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy();

      // 2) Active filter returning 0 matches -> filtered-empty, reset button, NO create CTA
      host.querySelector<HTMLButtonElement>('button')!.click(); // Command palette
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[aria-label="Search drafts"]')!;
      input.value = 'несуществующий';
      input.dispatchEvent(new Event('input'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-filtered-empty]')).toBeTruthy());
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('filtered-empty');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Reset filter does NOT create any document and returns to confirmed empty state
      host.querySelector<HTMLButtonElement>('[data-af-filter-reset]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('empty');
      expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy();
      expect(post).not.toHaveBeenCalled();

      // 3) Network offline -> error/network state, retry button, NO create CTA
      screenMode = 'offline';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="network"]')).toBeTruthy());
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('error');
      expect(host.querySelector('[data-af-workbench-error]')?.textContent).toContain('Нет связи с сервером');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // 4) Delayed exchange (504 timeout) -> error/delayed state, retry button, NO create CTA
      screenMode = 'delayed';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="delayed"]')).toBeTruthy());
      expect(host.querySelector('[data-af-workbench-error]')?.textContent).toContain('Задержка обмена');
      expect(host.querySelector('[data-af-workbench-error]')?.textContent).toContain('req-delay-504');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // 5) Partial / unconfirmed slice -> unconfirmed state, NO create CTA
      screenMode = 'partial';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-queue-unconfirmed]')).toBeTruthy());
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('unconfirmed');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // 6) Zero turnover confirmed empty -> distinct zero-turnover state with create CTA
      screenMode = 'zero';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-zero-turnover="1"]')).toBeTruthy());
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('zero-turnover');
      expect(host.querySelector('[data-af-queue-completeness]')?.textContent).toContain('нулевой оборот');
      expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy();

      // Open unsaved receipt in selected org
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const unsaved = host.querySelector('[data-af-unsaved-draft="true"]')!;
      expect(unsaved.getAttribute('data-af-unsaved-org')).toBe(ORG_A);
      expect(host.querySelector('[data-af-unsaved-badge="true"]')?.textContent).toBe('Не сохранено');
      expect(post).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('respects doc.primary.draft creation permission and provides non-mutating request-access without role spoof', async () => {
    const post = vi.fn<PersonaTransport['post']>(async () => { throw new Error('unexpected post'); });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: false}),
      search: async () => [],
      post,
    };

    // Case A: explicit canCreateDraft: false even with posting_toolbar present
    const hostA = document.createElement('div');
    document.body.append(hostA);
    const appA = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: false}),
      api,
      active: true,
      orgId: ORG_A,
      orgTitle: 'ООО «Чтение»',
      bookmark: () => {},
    });
    appA.mount(hostA);
    try {
      expect(hostA.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(hostA.querySelector('[data-af-create-denied="1"]')).toBeTruthy();
      hostA.querySelector<HTMLButtonElement>('[data-af-request-access]')!.click();
      await nextTick();
      expect(hostA.querySelector('[data-af-access-requested="1"]')?.textContent).toContain('без смены роли');
      expect(hostA.querySelector('[data-af-unsaved-draft]')).toBeNull();
      expect(post).not.toHaveBeenCalled();
    } finally {
      appA.unmount();
    }

    // Case B: legacy response without canCreateDraft and without posting_toolbar -> fail-closed
    const hostB = document.createElement('div');
    document.body.append(hostB);
    const appB = createApp(DetailSplitDocWorkbench, {
      page: makeReadOnlyChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appB.mount(hostB);
    try {
      expect(hostB.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(hostB.querySelector('[data-af-create-denied="1"]')).toBeTruthy();
    } finally {
      appB.unmount();
    }
  });

  it('K2: hides requisites, search hints, and protected attempt IDs on 403 even if a stale search resolves later, then opens basis after chief login', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184-SECRET');
    let resolveStaleSearch!: (items: Array<{id: string; label: string}>) => void;
    let chiefAllowed = false;

    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
      }),
      activate: async role => {
        if (role === 'chief_accountant' && !chiefAllowed) {
          throw await problem(403, 'aifina.auth.permission_denied', false, 'req-k2-403');
        }
      },
      screen: async key => {
        if (key === OWNER.screenKey) {
          return {
            orgId: ORG_A,
            screen: structuredClone(fixture.owner) as unknown as Page['screen'],
          };
        }
        return makeChiefPage({drafts: [upd184], queueCount: 1, queueComplete: true});
      },
      search: () => new Promise(resolve => { resolveStaleSearch = resolve; }),
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      // Wait for owner cockpit
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Attempt opening chief basis without permission -> 403, NO requisites leaked
      const chiefBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === CHIEF.title)!;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('req-k2-403'));
      expect(host.textContent).not.toContain('№184-SECRET');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(host.querySelector('[aria-label="Command palette"]')).toBeNull();

      // Separate login grants chief permission -> opening chief shows authorized basis
      chiefAllowed = true;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('№184-SECRET'));
    } finally {
      app.unmount();
    }

    // Stale search finishing AFTER 403 inside workbench must NOT repopulate queue or leak hints
    let screenFail403 = false;
    const wbApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (screenFail403) throw await problem(403, 'aifina.auth.permission_denied', false, 'req-stale-403');
        return makeChiefPage({drafts: [upd184], queueCount: 1});
      },
      search: () => new Promise(resolve => { resolveStaleSearch = resolve; }),
      post: async () => ({aggregateId: DOC_UPD_184, cmdReceiptId: CMD_184, journalEntryId: JRN_184, orgId: ORG_A, revision: 1}),
    };
    const wbHost = document.createElement('div');
    document.body.append(wbHost);
    const wbApp = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], queueCount: 1}),
      api: wbApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    wbApp.mount(wbHost);
    try {
      // First post so we have a committed journalEntryId in state
      const postBtn = [...wbHost.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(wbHost.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(wbHost.textContent).toContain(JRN_184);

      // Start search, then trigger 403 refresh
      const paletteBtn = [...wbHost.querySelectorAll('button')].find(b => b.textContent === 'Command palette')!;
      paletteBtn.click();
      await nextTick();
      screenFail403 = true;
      wbHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(wbHost.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());

      // Now delayed stale search resolves with sensitive label
      resolveStaleSearch([{id: DOC_UPD_184, label: '№184-LEAKED'}]);
      await nextTick();
      await Promise.resolve();

      expect(wbHost.textContent).not.toContain('№184-LEAKED');
      expect(wbHost.textContent).not.toContain(JRN_184);
      expect(wbHost.querySelector('[data-af-attempts-hidden="1"]')).toBeTruthy();
      expect(wbHost.querySelector('[aria-label="Command palette"]')).toBeNull();
      expect(wbHost.querySelector('[data-af-doc-queue]')).toBeNull();
    } finally {
      wbApp.unmount();
    }
  });

  it('prevents false emptiness on missing positional deep-link, keeps beyond-page-1 open on refresh, preserves unsaved draft, and allows creation after posted', async () => {
    const act42 = makeDraft(DOC_ACT_42, '№42');
    const upd184 = makeDraft(DOC_UPD_184, '№184');
    const inv11 = makeDraft(DOC_INV_11, '№11');
    const inv12 = makeDraft(DOC_INV_12, '№12');
    const inv13 = makeDraft(DOC_INV_13, '№13');

    // 1) Missing positional deep-link via AfPersonaShell re-reads base queue and never shows false empty creation
    window.history.replaceState(null, '', `/?doc=${DOC_UPD_184}`);
    const calls: string[] = [];
    const shellApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        calls.push(after);
        if (after === '=' + DOC_UPD_184) {
          return makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0});
        }
        return makeChiefPage({drafts: [act42], queueCount: 1});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const shellHost = document.createElement('div');
    document.body.append(shellHost);
    const shellApp = createApp(AfPersonaShell, {api: shellApi, orgId: ORG_A});
    shellApp.mount(shellHost);
    try {
      await vi.waitFor(() => expect(shellHost.querySelector('[role="status"]')?.textContent).toContain('не найден в доступной очереди'));
      expect(calls).toEqual(['=' + DOC_UPD_184, '']);
      expect(shellHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(shellHost.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy();
    } finally {
      shellApp.unmount();
      window.history.replaceState(null, '', '/');
    }

    // 2) Refresh keeps doc beyond page 1 open via positional check
    const wbApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        if (after === '=' + DOC_UPD_184) {
          return makeChiefPage({drafts: [upd184], queueCount: 4});
        }
        return makeChiefPage({drafts: [inv11, inv12, inv13], queueCount: 4});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const wbHost = document.createElement('div');
    document.body.append(wbHost);
    const wbApp = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], queueCount: 4}),
      api: wbApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    wbApp.mount(wbHost);
    try {
      wbHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(wbHost.querySelector(`[data-af-queue-row="${DOC_INV_11}"]`)).toBeTruthy());
      expect(wbHost.querySelector('[data-af-doc-missing]')).toBeNull();
      expect(wbHost.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy();
    } finally {
      wbApp.unmount();
    }

    // 3) Unsaved draft remains resumable after new doc arrives in queue, and creation unlocks after posted + fresh confirmed empty read
    let phase: 'empty' | 'has_doc' | 'after_post_empty' = 'empty';
    const lifecycleApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (phase === 'has_doc') return makeChiefPage({drafts: [act42], queueCount: 1, canCreateDraft: true});
        return makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, queueComplete: true, canCreateDraft: true});
      },
      search: async () => [],
      post: async () => { throw new TypeError('Network dropped'); },
      reconcilePost: async () => ({outcome: 'posted', docId: DOC_ACT_42, orgId: ORG_A, revision: 1, cmdReceiptId: CMD_184, journalEntryId: JRN_184}),
    };
    const lcHost = document.createElement('div');
    document.body.append(lcHost);
    const lcApp = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, queueComplete: true, canCreateDraft: true}),
      api: lifecycleApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    lcApp.mount(lcHost);
    try {
      // Save unsaved input locally, go back, refresh when new doc arrives -> resume banner stays visible!
      lcHost.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const numInput = lcHost.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'ЧЕРН-7';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();
      lcHost.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();

      phase = 'has_doc';
      lcHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(lcHost.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy());
      expect(lcHost.querySelector('[data-af-unsaved-resume="1"]')).toBeTruthy();
      expect(lcHost.querySelector('[data-af-create-receipt]')).toBeNull();

      // Resume preserves input; discard clears it
      lcHost.querySelector<HTMLButtonElement>('[data-af-resume-unsaved]')!.click();
      await nextTick();
      expect(lcHost.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ЧЕРН-7');
      lcHost.querySelector<HTMLButtonElement>('[data-af-unsaved-discard]')!.click();
      await nextTick();

      // Post drops -> uncertain blocks empty creation; reconcile -> posted still requires fresh base read before empty creation unlocks
      lcHost.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_ACT_42}"]`)!.click();
      await vi.waitFor(() => expect(lcHost.querySelector(`[data-af-detail-pane="${DOC_ACT_42}"]`)).toBeTruthy());
      const postBtn = [...lcHost.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(lcHost.querySelector('[data-af-attempt-state="uncertain"]')).toBeTruthy());

      phase = 'after_post_empty';
      lcHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(lcHost.querySelector('[data-af-queue-state="pending-attempt"]')).toBeTruthy());
      expect(lcHost.querySelector('[data-af-create-receipt]')).toBeNull();

      ([...lcHost.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(lcHost.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      // Fresh base read required AFTER posting commits
      expect(lcHost.querySelector('[data-af-queue-state="unconfirmed"]')).toBeTruthy();
      expect(lcHost.querySelector('[data-af-create-receipt]')).toBeNull();

      lcHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(lcHost.querySelector('[data-af-queue-state="empty"]')).toBeTruthy());
      expect(lcHost.querySelector('[data-af-create-receipt]')).toBeTruthy();
      // Receipt stays visible
      expect(lcHost.textContent).toContain(JRN_184);
    } finally {
      lcApp.unmount();
    }
  });

  it('handles browser history Back on first open, retry preserving pushHistory, and delayed Forward cancelled by Back', async () => {
    const act42 = makeDraft(DOC_ACT_42, '№42');
    const upd184 = makeDraft(DOC_UPD_184, '№184');
    let failFirstOpen = true;
    let delayForward: ((p: Page) => void) | null = null;

    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        if (after === '=' + DOC_UPD_184) {
          if (failFirstOpen) {
            failFirstOpen = false;
            throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-hist-503');
          }
          if (delayForward) {
            const resolver = delayForward;
            delayForward = null;
            return new Promise<Page>(resolve => {
              // Capture resolver externally
              resolver(makeChiefPage({drafts: [upd184], queueCount: 2}));
              setTimeout(() => resolve(makeChiefPage({drafts: [upd184], queueCount: 2})), 50);
            });
          }
          return makeChiefPage({drafts: [upd184], queueCount: 2});
        }
        return makeChiefPage({drafts: [act42, upd184], queueCount: 2});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [act42, upd184], queueCount: 2}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      // Initial mount MUST NOT clobber clean list URL with ?doc=№42
      await nextTick();
      expect(window.location.search).toBe('');
      const initialHistoryLen = window.history.length;

      // First click fails with 503; retry succeeds and MUST push history entry
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="server"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-detail-pane="${DOC_UPD_184}"]`)).toBeTruthy());
      expect(window.location.search).toContain(`doc=${DOC_UPD_184}`);
      expect(window.history.length).toBeGreaterThan(initialHistoryLen);

      // Browser Back returns to queue list (NOT №42!)
      const detailUrl = window.location.href;
      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)?.getAttribute('data-af-highlighted')).toBe('true');

      // Delayed Forward overtaken by Back must NOT reopen №184
      let forwardStarted!: () => void;
      const forwardPromise = new Promise<void>(resolve => { forwardStarted = resolve; });
      delayForward = () => forwardStarted();
      window.history.replaceState(null, '', detailUrl);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await forwardPromise;
      // User presses Back before delayed response finishes
      window.history.replaceState(null, '', '/');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await new Promise(r => setTimeout(r, 80));
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('F01A-01: keeps journal/attempt details hidden across 403 -> loading -> 503 until a fresh 200 confirms access', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184-PROT');
    let mode: '403' | 'delay' | 'ok' = '403';
    let rejectDelayed!: (err: unknown) => void;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (mode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-f01a01-403');
        if (mode === 'delay') return new Promise<Page>((_r, reject) => { rejectDelayed = reject; });
        return makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true});
      },
      search: async () => [{id: DOC_UPD_184, label: '№184-PROT'}],
      post: async () => ({aggregateId: DOC_UPD_184, cmdReceiptId: CMD_184, journalEntryId: JRN_184, orgId: ORG_A, revision: 1}),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      ([...host.querySelectorAll('button')].find(b => b.textContent === 'Post document') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(host.textContent).toContain(JRN_184);

      // 403 hides journalEntryId, cmdReceiptId, statuses, palette
      mode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host.textContent).not.toContain(JRN_184);
      expect(host.textContent).not.toContain(CMD_184);
      expect(host.querySelector('[data-af-attempts-hidden="1"]')).toBeTruthy();
      expect(host.querySelector('[data-af-request-access]')).toBeTruthy();

      // Intermediate loading state during retry keeps everything hidden
      mode = 'delay';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await nextTick();
      expect(host.textContent).not.toContain(JRN_184);
      expect(host.textContent).not.toContain(CMD_184);
      expect(host.querySelector('[data-af-attempts-hidden="1"]')).toBeTruthy();

      // Delayed retry failing with 503 MUST NOT disclose journalEntryId or statuses
      rejectDelayed(await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-f01a01-503'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="server"]')).toBeTruthy());
      expect(host.textContent).not.toContain(JRN_184);
      expect(host.textContent).not.toContain(CMD_184);
      expect(host.querySelector('[data-af-attempts-hidden="1"]')).toBeTruthy();
      expect(host.querySelector('[data-af-request-access]')).toBeTruthy();

      // Fresh 200 restores access and reveals journal receipt
      mode = 'ok';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(host.textContent).toContain(JRN_184);
    } finally {
      app.unmount();
    }
  });

  it('F01A-02: uses live creation permission independently of posting_toolbar without remounting and fails closed on legacy', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184');
    let nextPage: Page = makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0});
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => nextPage,
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    // Start with legacy page WITH posting_toolbar (no canCreateDraft) -> fail-closed: canCreate=false
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(host.querySelector('[data-af-create-denied="1"]')).toBeTruthy();

      // Refresh to legacy WITHOUT posting_toolbar -> still denied
      nextPage = makeReadOnlyChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0});
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await nextTick();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-denied="1"]')).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // New response: canCreateDraft=true WITHOUT posting_toolbar -> creation allowed, posting hidden
      nextPage = makeReadOnlyChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());

      // Dynamic revocation WITHOUT remounting: canCreateDraft=false WITH posting_toolbar -> creation hidden
      nextPage = makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: false});
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-denied="1"]')).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Dynamic revocation of posting_toolbar on populated queue hides Post document without remounting
      nextPage = makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true});
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy());
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_UPD_184}"]`)!.click();
      await vi.waitFor(() => expect([...host.querySelectorAll('button')].some(b => b.textContent === 'Post document')).toBe(true));

      nextPage = makeReadOnlyChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true});
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect([...host.querySelectorAll('button')].some(b => b.textContent === 'Post document')).toBe(false));
    } finally {
      app.unmount();
    }
  });

  it('F01A-03: never confirms queue emptiness after posting without a fresh base read', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184');
    const act42 = makeDraft(DOC_ACT_42, '№42');
    let screenMode: 'concurrent' | '503' | 'empty' = 'concurrent';
    const screen = vi.fn(async () => {
      if (screenMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-f01a03-503');
      if (screenMode === 'concurrent') return makeChiefPage({drafts: [act42], queueCount: 1, canCreateDraft: true});
      return makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueComplete: true, queueCount: 0, canCreateDraft: true});
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen,
      search: async () => [],
      post: async () => ({aggregateId: DOC_UPD_184, cmdReceiptId: CMD_184, journalEntryId: JRN_184, orgId: ORG_A, revision: 1}),
    };

    // Legacy single-doc page (no queueCount, no queueEmptyConfirmed)
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], canCreateDraft: true}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      ([...host.querySelectorAll('button')].find(b => b.textContent === 'Post document') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      // MUST NOT infer empty queue with 0 re-reads!
      expect(screen).toHaveBeenCalledTimes(0);
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('unconfirmed');
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Refresh returns concurrent doc -> populated, NO create CTA
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-queue-row="${DOC_ACT_42}"]`)).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Refresh fails with 503 -> error, NO create CTA
      screenMode = '503';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="server"]')).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Refresh returns truly empty confirmed queue -> empty + create CTA
      screenMode = 'empty';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-queue-state="empty"]')).toBeTruthy());
      expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('F01A-04: suspends unsaved draft on 403/503, restores it on same-org/role recovery, and isolates it across org and role changes', async () => {
    let mode: 'empty' | '403' | '503' | 'role_changed' = 'empty';
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (mode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-f01a04-403');
        if (mode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', true, 'req-f01a04-503');
        if (mode === 'role_changed') {
          return makeChiefPage({role: 'primary_accountant', drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
        }
        return makeChiefPage({role: 'chief_accountant', drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const {reactive, h} = await import('vue');
    const stateProps = reactive({
      page: makeChiefPage({role: 'chief_accountant', drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true}),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({render: () => h(DetailSplitDocWorkbench, stateProps)});
    app.mount(host);
    try {
      // Create unsaved receipt, enter number, return to queue
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input.value = 'ЧЕРН-F01A-42';
      input.dispatchEvent(new Event('input'));
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();

      // 403 hides draft completely
      mode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host.textContent).not.toContain('ЧЕРН-F01A-42');
      expect(host.querySelector('[data-af-unsaved-draft]')).toBeNull();
      expect(host.querySelector('[data-af-unsaved-resume]')).toBeNull();

      // 503 during retry keeps draft hidden
      mode = '503';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="server"]')).toBeTruthy());
      expect(host.textContent).not.toContain('ЧЕРН-F01A-42');

      // Same org + same role recovery restores draft value
      mode = 'empty';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Продолжить'));
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ЧЕРН-F01A-42');
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();

      // 403 followed by role change MUST NOT leak draft to the new role
      mode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      mode = 'role_changed';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      expect(host.querySelector('[data-af-empty-queue]')?.textContent).toContain('Создать первый документ');
      expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Создать поступление');

      // 403 followed by org switch to ORG_B MUST NOT leak draft to ORG_B
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await nextTick();
      const input2 = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      input2.value = 'ЧЕРН-ORG-A';
      input2.dispatchEvent(new Event('input'));
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await nextTick();
      mode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());

      stateProps.orgId = ORG_B;
      stateProps.page = makeChiefPage({orgId: ORG_B, role: 'chief_accountant', drafts: [], queueEmptyConfirmed: true, queueCount: 0, canCreateDraft: true});
      await nextTick();
      expect(host.querySelector('[data-af-empty-queue]')?.textContent).toContain('Создать первый документ');
      expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Создать поступление');
      expect(host.textContent).not.toContain('ЧЕРН-ORG-A');
    } finally {
      app.unmount();
    }
  });

  it('F01A-05: applies restored initialFilter on mount and popstate without flashing non-matching rows', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184-NONMATCH');
    const post = vi.fn<PersonaTransport['post']>(async () => { throw new Error('unexpected post'); });
    const search = vi.fn(async (term: string) => term.includes('нет') ? [] : [{id: DOC_UPD_184, label: 'УПД №184-NONMATCH'}]);
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true}),
      search,
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true}),
      api,
      active: true,
      orgId: ORG_A,
      initialFilter: 'нет-совпадений',
      suppressAutoOpen: false,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      // Immediately before search resolves: NO non-matching row shown and NO auto-opened detail pane
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeNull();
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();

      await vi.waitFor(() => expect(host.querySelector('[data-af-filtered-empty="1"]')).toBeTruthy());
      expect(search).toHaveBeenCalledWith('нет-совпадений');
      expect(host.querySelector('[data-af-queue-state]')?.getAttribute('data-af-queue-state')).toBe('filtered-empty');
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeNull();
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Reset filter shows full queue with 0 POST calls
      host.querySelector<HTMLButtonElement>('[data-af-filter-reset]')!.click();
      await nextTick();
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeTruthy();
      expect(post).not.toHaveBeenCalled();

      // Popstate restoring non-matching filter applies it immediately
      window.history.replaceState(null, '', '/?filter=' + encodeURIComponent('нет-опять'));
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-filtered-empty="1"]')).toBeTruthy());
      expect(search).toHaveBeenCalledWith('нет-опять');
      expect(host.querySelector(`[data-af-queue-row="${DOC_UPD_184}"]`)).toBeNull();
      expect(post).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('F01A-06: opens basis directly from owner sum (403 denied, 200 read-only, separate chief login) and reconciles lost HTTP POST via real personaTransport', async () => {
    const upd184 = makeDraft(DOC_UPD_184, '№184-BASIS-SECRET');
    const ownerScreen = structuredClone(fixture.owner) as unknown as Page['screen'];
    ownerScreen.bindings['profit_mtd'] = {
      ...ownerScreen.bindings['profit_mtd']!,
      basisDocId: DOC_UPD_184,
    };
    let ownerCanReadBasis = false;
    const ownerApi: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A, orgTitle: 'ООО «Альфа»'}),
      activate: async () => {},
      screen: async (key, after = '') => {
        if (key === OWNER.screenKey) return {orgId: ORG_A, screen: ownerScreen};
        if (key === CHIEF.screenKey && after === '=' + DOC_UPD_184) {
          if (!ownerCanReadBasis) {
            throw await problem(403, 'aifina.auth.permission_denied', false, 'req-k2-basis-403');
          }
          return makeChiefPage({drafts: [upd184], queueCount: 1});
        }
        throw await problem(403, 'aifina.auth.permission_denied', false, 'req-k2-other-403');
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    // 1) Owner WITHOUT doc.primary.read clicks basis button on profit_mtd sum -> 403, NO requisites leaked
    const ownerHost = document.createElement('div');
    document.body.append(ownerHost);
    const ownerApp = createApp(AfPersonaShell, {api: ownerApi, orgId: ORG_A});
    ownerApp.mount(ownerHost);
    try {
      await vi.waitFor(() => expect(ownerHost.querySelector('[data-af-signal-basis="profit_mtd"]')).toBeTruthy());
      ownerHost.querySelector<HTMLButtonElement>('[data-af-signal-basis="profit_mtd"]')!.click();
      await vi.waitFor(() => expect(ownerHost.querySelector('[data-af-basis-denied="1"]')).toBeTruthy());
      expect(ownerHost.querySelector('[data-af-support-ref]')?.textContent).toContain('req-k2-basis-403');
      expect(ownerHost.textContent).not.toContain('№184-BASIS-SECRET');
      expect(ownerHost.querySelector('[data-af-basis-viewer]')).toBeNull();
      expect(ownerHost.querySelector('[aria-label="Command palette"]')).toBeNull();
      expect(ownerHost.querySelector('[data-af-create-receipt]')).toBeNull();

      // 2) Owner WITH doc.primary.read clicks basis button -> read-only viewer opens authorized doc (no post/create!)
      ownerCanReadBasis = true;
      ownerHost.querySelector<HTMLButtonElement>('[data-af-signal-basis="profit_mtd"]')!.click();
      await vi.waitFor(() => expect(ownerHost.querySelector(`[data-af-basis-viewer="${DOC_UPD_184}"]`)).toBeTruthy());
      expect(ownerHost.textContent).toContain('№184-BASIS-SECRET');
      expect(ownerHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect([...ownerHost.querySelectorAll('button')].some(b => b.textContent === 'Post document')).toBe(false);
    } finally {
      ownerApp.unmount();
    }

    // 3) Separate login as Chief Accountant opens authorized basis
    const chiefApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A, orgTitle: 'ООО «Альфа»'}),
      activate: async () => {},
      screen: async () => makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    window.history.replaceState(null, '', `/?doc=${DOC_UPD_184}`);
    const chiefHost = document.createElement('div');
    document.body.append(chiefHost);
    const chiefApp = createApp(AfPersonaShell, {api: chiefApi, orgId: ORG_A});
    chiefApp.mount(chiefHost);
    try {
      await vi.waitFor(() => expect(chiefHost.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('№184-BASIS-SECRET'));
    } finally {
      chiefApp.unmount();
      window.history.replaceState(null, '', '/');
    }

    // 4) Real HTTP transport lost-response reconciliation rejects foreign/journal-only receipts and confirms matching receipt once
    let postCalls = 0;
    let seenIdempotencyKey = '';
    let reconcileMode: 'foreign_key' | 'foreign_doc' | 'wrong_rev' | 'journal_only' | 'match' = 'foreign_key';
    const expectedKey = upd184.idempotencyKey;
    const fetchStub = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      if (url.includes('/licensing/seats/acquire')) {
        const nowSecs = Math.floor(Date.now() / 1000);
        return new Response(JSON.stringify({
          leaseId: 'lse_01J00000000000000000000001',
          leaseToken: 'test-lease-placeholder',
          fencingSeq: 1,
          poolEpoch: 1,
          placementEpoch: 1,
          heartbeatAfterSec: 60,
          expiresAtSecs: nowSecs + 300,
        }), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes('/licensing/seats/release')) {
        return new Response(JSON.stringify({released: true}), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes(`/docs/primary/${DOC_UPD_184}/post`) && init?.method === 'POST') {
        postCalls++;
        seenIdempotencyKey = new Headers(init.headers).get('Idempotency-Key') ?? '';
        throw new TypeError('Connection reset after commit');
      }
      if (url.includes('/actions/')) {
        if (reconcileMode === 'journal_only') {
          return new Response(JSON.stringify({code: 'aifina.action_result.not_found', status: 404}), {status: 404, headers: {'content-type': 'application/problem+json'}});
        }
        const body = {
          envelopeKind: 'action_result',
          attemptKey: reconcileMode === 'foreign_key' ? 'other-key' : expectedKey,
          objectId: reconcileMode === 'foreign_doc' ? DOC_ACT_42 : DOC_UPD_184,
          orgId: ORG_A,
          revision: reconcileMode === 'wrong_rev' ? 9 : 1,
          result: 'accepted',
          receiptId: CMD_184,
          effects: 1,
        };
        return new Response(JSON.stringify(body), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes('studio.journal')) {
        return new Response(JSON.stringify({status: 'found', journalEntryId: JRN_184, cmdReceiptId: CMD_184}), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes(`/docs/primary/${DOC_UPD_184}`)) {
        return new Response(JSON.stringify({data: {header: {id: DOC_UPD_184, orgId: ORG_A, economic_date: '2026-12-21', revision: 1}, lines: upd184.lines}}), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url.includes('studio.chief_workbench')) {
        return new Response(JSON.stringify(makeChiefPage({drafts: [], queueEmptyConfirmed: true, queueComplete: true, queueCount: 0, canCreateDraft: true})), {status: 200, headers: {'content-type': 'application/json'}});
      }
      return new Response(JSON.stringify({}), {status: 404, headers: {'content-type': 'application/json'}});
    });
    vi.stubGlobal('fetch', fetchStub);

    const httpApi = personaTransport;
    const recHost = document.createElement('div');
    document.body.append(recHost);
    const recApp = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage({drafts: [upd184], queueCount: 1, canCreateDraft: true}),
      api: httpApi,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    recApp.mount(recHost);
    try {
      const postBtn = [...recHost.querySelectorAll('button')].find(b => b.textContent === 'Post document');
      expect(postBtn).toBeTruthy();
      postBtn!.click();
      await vi.waitFor(() => {
        const el = recHost.querySelector('[data-af-attempt-state]');
        expect(el?.getAttribute('data-af-attempt-state'), `postCalls=${postCalls} html=${recHost.textContent?.slice(0, 200)}`).toBe('uncertain');
      });
      expect(postCalls).toBe(1);
      expect(seenIdempotencyKey).toBe(expectedKey);

      for (const bad of ['foreign_key', 'foreign_doc', 'wrong_rev', 'journal_only'] as const) {
        reconcileMode = bad;
        ([...recHost.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
        await vi.waitFor(() => {
          const btn = [...recHost.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement | undefined;
          expect(btn && !btn.disabled).toBe(true);
        });
        expect(recHost.querySelector('[data-af-attempt-state="uncertain"]')).toBeTruthy();
        expect(recHost.querySelector('[data-af-create-receipt]')).toBeNull();
        expect(postCalls).toBe(1);
      }

      // Matching receipt confirms posted (still requires fresh base read before empty creation!)
      reconcileMode = 'match';
      ([...recHost.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат') as HTMLButtonElement).click();
      await vi.waitFor(() => expect(recHost.querySelector('[data-af-attempt-state="posted"]')).toBeTruthy());
      expect(recHost.textContent).toContain(CMD_184);
      expect(recHost.textContent).toContain(JRN_184);
      expect(recHost.querySelector('[data-af-create-receipt]')).toBeNull();
      expect(postCalls).toBe(1);

      // Fresh empty base read unlocks creation with 0 duplicate POSTs
      recHost.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => expect(recHost.querySelector('[data-af-create-receipt]')).toBeTruthy());
      expect(postCalls).toBe(1);
    } finally {
      recApp.unmount();
      vi.unstubAllGlobals();
    }
  });
});
