// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  type Ack,
  type Destination,
  type Draft,
  type Navigation,
  type Page,
  type PersonaTransport,
  type ReconcileResult,
} from './personaTransport';
import {clearAllStoredAttempts} from '../workbench/postAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_D = 'doc_01J00000000000000000000001';
const CMD_1 = 'cmd_01J00000000000000000000001';
const JRN_1 = 'jrn_01J00000000000000000000001';
const FRESHNESS = '2026-12-21T10:00:00Z';
const PERIOD = '2026-12-01 — 2026-12-31';

const OWNER: Destination = {
  role: 'owner',
  title: 'Владелец бизнеса',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};
const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function makeDraft(): Draft {
  return {
    id: DOC_D,
    orgId: ORG_A,
    cmdId: CMD_1,
    revision: 1,
    idempotencyKey: `post-${CMD_1}`,
    date: '2026-12-21',
    number: 'Счёт Д-340',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '34050', currency: 'RUB'}}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
  };
}

function makeChiefPage(drafts: Draft[] = [makeDraft()], withMeta = true): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId: ORG_A,
    ...(withMeta
      ? {
          orgTitle: 'ООО «Северная Логистика»',
          period: PERIOD,
          freshness: FRESHNESS,
        }
      : {}),
    drafts,
    dimensions: [{warehouse: 'wh_1', variant: 'sku_1'}],
  };
}

function makeOwnerPage(withMeta = true): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId: ORG_A,
    ...(withMeta
      ? {
          orgTitle: 'ООО «Северная Логистика»',
          period: PERIOD,
          freshness: FRESHNESS,
        }
      : {}),
  };
}

async function problem(
  status: number,
  body: Record<string, unknown>,
  requestId = '',
): Promise<PersonaProblem> {
  const headers: Record<string, string> = {'content-type': 'application/problem+json'};
  if (requestId) headers['x-request-id'] = requestId;
  return PersonaProblem.from(new Response(JSON.stringify(body), {status, headers}));
}

beforeEach(() => {
  clearAllStoredAttempts();
  sessionStorage.clear();
});

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  clearAllStoredAttempts();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

describe('AfPersonaShell recovery, pre-menu help and shortcut scoping (E17)', () => {
  it('shows retry, safe support ref, and offline help before menu loads without leaking sensitive fields', async () => {
    let fail = true;
    const shell = vi.fn(async (): Promise<Navigation> => {
      if (fail) {
        throw await problem(
          503,
          {
            code: 'aifina.infra.upstream_unavailable',
            retryable: true,
            detail: 'ИНН 7701234567 р/с 40702810000000000001 личная-переписка-991 секретный-документ-882',
          },
          'sup_req_503_a1',
        );
      }
      return {
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Северная Логистика»',
        period: PERIOD,
        freshness: FRESHNESS,
      };
    });
    const screen = vi.fn(async () => makeChiefPage());
    const post = vi.fn<PersonaTransport['post']>(async () => { throw new Error('unexpected post'); });
    const api: PersonaTransport = {shell, activate: async () => {}, screen, search: async () => [], post};

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-error-banner]')).toBeTruthy());

      // No menu loaded yet, yet recovery controls and safe support reference are visible.
      expect(host.querySelectorAll('#af-shell-rail button')).toHaveLength(0);
      expect(host.querySelector<HTMLElement>('.layout')?.style.display).toBe('none');
      expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('sup_req_503_a1');
      expect(host.querySelector('[data-af-error-mode]')?.textContent).toContain('разрешённый снимок отсутствует');
      expect(host.querySelector('[data-af-error-mode]')?.textContent).toContain('Локальная база в браузере недоступна');
      expect(host.textContent).not.toContain('7701234567');
      expect(host.textContent).not.toContain('40702810000000000001');
      expect(host.textContent).not.toContain('личная-переписка-991');
      expect(host.textContent).not.toContain('секретный-документ-882');

      // Reversal shortcut before menu loads does not open hidden reversal panel.
      window.dispatchEvent(new KeyboardEvent('keydown', {shiftKey: true, code: 'KeyR', key: 'К'}));
      await nextTick();
      expect(host.querySelector('aside[aria-label="reverse"]')).toBeNull();

      // Open local help without network — zero extra shell/screen/post calls.
      const shellCallsBeforeHelp = shell.mock.calls.length;
      host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
      expect(host.querySelector('[data-af-help-support-ref]')?.textContent).toContain('sup_req_503_a1');
      expect(host.querySelectorAll('[data-af-help-list] li')).toHaveLength(5);
      expect(shell).toHaveBeenCalledTimes(shellCallsBeforeHelp);

      // Escape closes local help and restores focus to help trigger.
      window.dispatchEvent(new KeyboardEvent('keydown', {code: 'Escape'}));
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeNull();
      expect(document.activeElement).toBe(host.querySelector('[data-af-error-help-btn]'));

      // Retry restores menu, company, period and freshness without invoking post.
      fail = false;
      const retryBtn = [...host.querySelectorAll('[data-af-error-banner] button')].find(b => b.textContent === 'Повторить') as HTMLButtonElement;
      retryBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      expect(host.querySelector('[data-af-error-banner]')).toBeNull();
      expect(host.querySelector('[data-af-context-company]')?.textContent).toContain('ООО «Северная Логистика»');
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain(PERIOD);
      expect(host.querySelector('[data-af-context-freshness]')?.textContent).toContain(FRESHNESS);
      expect(post).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('keeps local help accessible before menu loads even without an error and handles old responses cleanly', async () => {
    let resolveShell!: (nav: Navigation) => void;
    const api: PersonaTransport = {
      shell: () => new Promise<Navigation>(resolve => { resolveShell = resolve; }),
      activate: async () => {},
      screen: async () => makeOwnerPage(false),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await nextTick();
      const helpBtn = host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!;
      expect(helpBtn).toBeTruthy();
      helpBtn.click();
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
      expect(host.querySelector('[data-af-help-support-ref]')).toBeNull();

      // Finish loading with old response lacking orgTitle/period/freshness.
      resolveShell({active: OWNER, destinations: [OWNER], orgId: ORG_A});
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-freshness]')?.textContent).toContain('не указана');
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('ignores Cyrillic К (Shift+R) and shell shortcuts inside search, name, reason, textarea and contenteditable', async () => {
    const draft = makeDraft();
    const post = vi.fn<PersonaTransport['post']>(async (): Promise<Ack> => ({
      aggregateId: draft.id,
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_1,
      orgId: ORG_A,
      revision: draft.revision,
    }));
    const api: PersonaTransport = {
      shell: async () => ({
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Северная Логистика»',
        period: PERIOD,
        freshness: FRESHNESS,
      }),
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage([draft]) : makeOwnerPage()),
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Post document'));
      // Post once so reversal entry is armed and Shift+R outside inputs would open the wizard.
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Исправить документ'));

      // Create search, name, reason, textarea, contenteditable, and combobox fields in DOM.
      const controls: HTMLElement[] = [];
      const searchInput = document.createElement('input');
      searchInput.type = 'search';
      searchInput.setAttribute('aria-label', 'Поиск');
      controls.push(searchInput);

      const nameInput = document.createElement('input');
      nameInput.type = 'text';
      nameInput.setAttribute('aria-label', 'Имя');
      controls.push(nameInput);

      const reasonInput = document.createElement('input');
      reasonInput.type = 'text';
      reasonInput.setAttribute('aria-label', 'Причина');
      controls.push(reasonInput);

      const textarea = document.createElement('textarea');
      controls.push(textarea);

      const editableDiv = document.createElement('div');
      editableDiv.setAttribute('contenteditable', 'true');
      editableDiv.tabIndex = 0;
      controls.push(editableDiv);

      const combo = document.createElement('div');
      combo.setAttribute('role', 'combobox');
      combo.tabIndex = 0;
      controls.push(combo);

      for (const el of controls) {
        host.append(el);
        el.focus();
        const ev = new KeyboardEvent('keydown', {
          key: 'К',
          code: 'KeyR',
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        });
        el.dispatchEvent(ev);
        expect(ev.defaultPrevented).toBe(false);
        expect(host.querySelector('aside[aria-label="reverse"]')).toBeNull();

        const altI = new KeyboardEvent('keydown', {
          key: 'i',
          code: 'KeyI',
          altKey: true,
          bubbles: true,
          cancelable: true,
        });
        el.dispatchEvent(altI);
        expect(altI.defaultPrevented).toBe(false);
        expect(host.querySelector('aside[aria-label="inspector"]')).toBeNull();
      }

      // Focus non-editable button and press Shift+R -> reversal wizard still opens.
      (document.activeElement as HTMLElement | null)?.blur?.();
      const nonInputEv = new KeyboardEvent('keydown', {
        key: 'R',
        code: 'KeyR',
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      });
      window.dispatchEvent(nonInputEv);
      await nextTick();
      expect(host.querySelector('aside[aria-label="reverse"]')).toBeTruthy();

      // Typing «К» inside WormReversalWizard reason field does not close/reset or trigger anything.
      const wizardReason = host.querySelector<HTMLInputElement>('aside[aria-label="reverse"] input:not([type="date"])')!;
      wizardReason.focus();
      const reasonKey = new KeyboardEvent('keydown', {
        key: 'К',
        code: 'KeyR',
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      });
      wizardReason.dispatchEvent(reasonKey);
      expect(reasonKey.defaultPrevented).toBe(false);
      expect(host.querySelector('aside[aria-label="reverse"]')).toBeTruthy();
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('tracks uncertain dropped post, preserves snapshot on network error, and reconciles receipt without re-posting', async () => {
    const draft = makeDraft();
    let failShell = false;
    const post = vi.fn<PersonaTransport['post']>(async () => {
      throw new TypeError('Failed to fetch');
    });
    const reconcilePost = vi.fn<NonNullable<PersonaTransport['reconcilePost']>>(
      async (): Promise<ReconcileResult> => ({
        outcome: 'posted',
        cmdReceiptId: CMD_1,
        journalEntryId: JRN_1,
      }),
    );
    const shell = vi.fn(async (): Promise<Navigation> => {
      if (failShell) {
        throw await problem(503, {code: 'aifina.infra.network_unavailable', retryable: true}, 'req_net_snap_1');
      }
      return {
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Северная Логистика»',
        period: PERIOD,
        freshness: FRESHNESS,
      };
    });
    const api: PersonaTransport = {
      shell,
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage([draft]) : makeOwnerPage()),
      search: async () => [],
      post,
      reconcilePost,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Post document'));
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();

      // Network drops during post -> uncertain state recorded without doc body/amounts.
      await vi.waitFor(() => expect(host.textContent).toContain('Исход уточняется'));
      expect(post).toHaveBeenCalledTimes(1);

      // Refresh fails with network error -> permitted snapshot kept with freshness date & staleness warning.
      failShell = true;
      host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain('Проверяем результат');
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain(draft.idempotencyKey);
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).not.toContain('340,50');
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).not.toContain('Счёт Д-340');

      // Simulate role switch hitting network error -> snapshot preserved, date & limitation shown.
      const ownerBtn = [...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === OWNER.title) as HTMLButtonElement;
      const origActivate = api.activate;
      api.activate = async () => {
        throw await problem(503, {code: 'aifina.infra.upstream_unavailable', retryable: true}, 'req_switch_net_1');
      };
      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-error-banner]')).toBeTruthy());
      api.activate = origActivate;

      expect(host.querySelector('[data-af-context-bar]')).toBeTruthy();
      expect(host.querySelector('[data-af-error-mode]')?.textContent).toContain(FRESHNESS);
      expect(host.querySelector('[data-af-error-mode]')?.textContent).toContain('устаревшими');
      expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('req_switch_net_1');
      expect(host.querySelector('[data-af-last-action]')?.textContent).toContain('Проверяем результат');

      // Reconcile receipt without re-posting!
      failShell = false;
      host.querySelector<HTMLButtonElement>('[data-af-reconcile-receipt]')!.click();
      await vi.waitFor(() => expect(reconcilePost).toHaveBeenCalledWith(DOC_D, 1, draft.idempotencyKey));
      await vi.waitFor(() => expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain('Подтверждено'));
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain(CMD_1);
      expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain(JRN_1);
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('clears snapshot, last action and context on 403 refusal and on org mismatch', async () => {
    const draft = makeDraft();
    let deny = false;
    const api: PersonaTransport = {
      shell: async () => ({
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Северная Логистика»',
        period: PERIOD,
        freshness: FRESHNESS,
      }),
      activate: async () => {
        if (deny) {
          throw await problem(403, {code: 'aifina.auth.permission_denied'}, 'req_403_deny');
        }
      },
      screen: async () => makeChiefPage([draft]),
      search: async () => [],
      post: async () => { throw new TypeError('Failed to fetch'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Post document'));
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Исход уточняется'));

      // Lower-privilege refusal clears snapshot, context, and lastAction completely.
      deny = true;
      const ownerBtn = [...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === OWNER.title) as HTMLButtonElement;
      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-error-banner]')).toBeTruthy());

      expect(host.querySelector('[data-af-context-bar]')).toBeNull();
      expect(host.querySelector('[data-af-last-action]')).toBeNull();
      expect(host.querySelector('[data-af-local-help]')).toBeNull();
      expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('req_403_deny');
      expect(host.querySelector('[data-af-error-mode]')?.textContent).toContain('Доступ не подтверждён');
      expect(host.textContent).not.toContain(draft.idempotencyKey);
      expect(host.textContent).not.toContain('340,50');
    } finally {
      app.unmount();
    }

    // Org mismatch also hides previous org data and offers return to companies.
    const mismatchHost = document.createElement('div');
    document.body.append(mismatchHost);
    const mismatchApp = createApp(AfPersonaShell, {api, orgId: ORG_B});
    mismatchApp.mount(mismatchHost);
    try {
      await vi.waitFor(() => expect(mismatchHost.querySelector('[data-af-error-banner]')).toBeTruthy());
      expect(mismatchHost.querySelector('[data-af-context-bar]')).toBeNull();
      expect(mismatchHost.querySelector('[data-af-last-action]')).toBeNull();
      expect(mismatchHost.textContent).toContain('Вернуться к списку компаний');
    } finally {
      mismatchApp.unmount();
    }
  });
});
