// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  SAVED_TARGET_DENIED_MSG,
  SAVED_TARGET_DIRTY_LEAVE_MSG,
  SAVED_TARGET_FOREIGN_LABEL,
  SAVED_TARGET_UNCONFIGURED_MSG,
  SAVED_TARGET_UNVERIFIED_LABEL,
  SavedTargetController,
  resolveDraftTargetViaScreen,
  type SavedTargetScope,
} from './savedTargetResolver';
import {
  PersonaProblem,
  type Draft,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

function makeDraft(overrides: Partial<Draft> = {}): Draft {
  return {
    id: 'doc_184_a',
    orgId: 'org_a',
    cmdId: 'cmd_1',
    revision: 1,
    idempotencyKey: 'idem_184_a',
    date: '2026-12-01',
    number: '184',
    ocrBoxes: [],
    lines: [{ id: 'ln_1', amount: { minor: '34050', currency: 'RUB' }, description: 'Поставка' }],
    resources: {},
    ...overrides,
  };
}

function makePage(orgId: string, drafts: Draft[], overrides: Partial<Page> = {}): Page {
  return {
    orgId,
    actorId: 'usr_1',
    role: 'chief_accountant',
    permissionsVersion: 'p7',
    drafts,
    queueCount: drafts.length,
    queueComplete: true,
    queueEmptyConfirmed: drafts.length === 0,
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    ...overrides,
  };
}

function makeNav(orgId: string, overrides: Partial<Navigation> = {}): Navigation {
  return {
    orgId,
    orgTitle: orgId === 'org_a' ? 'Фирма А' : 'Фирма Б',
    actorId: 'usr_1',
    permissionsVersion: 'p7',
    serverTimeSecs: 1_766_000_000,
    validToSecs: 1_766_003_600,
    active: {
      role: 'chief_accountant',
      title: 'Главбух',
      screenKey: 'studio.chief_workbench',
      navSections: ['primary_docs', 'trial_balance'],
    },
    destinations: [
      {
        role: 'chief_accountant',
        title: 'Главбух',
        screenKey: 'studio.chief_workbench',
        navSections: ['primary_docs', 'trial_balance'],
      },
    ],
    ...overrides,
  };
}

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const SCOPE_A: SavedTargetScope = {
  actorId: 'usr_1',
  orgId: 'org_a',
  role: 'chief_accountant',
  permissionsVersion: 'p7',
};

const SCOPE_B: SavedTargetScope = {
  actorId: 'usr_1',
  orgId: 'org_b',
  role: 'chief_accountant',
  permissionsVersion: 'p7',
};

describe('SavedTargetController (L78b / Z244)', () => {
  it('never leaks cachedLabel before live resolution and enforces one rule for favorite/recent/deep_link', async () => {
    const ctrl = new SavedTargetController();
    ctrl.syncScope(SCOPE_A);
    ctrl.addFavorite({
      targetId: 'doc_184_a',
      routeKey: 'studio.chief_workbench',
      docNumber: '184',
      cachedLabel: 'СЕКРЕТ №184',
    });
    ctrl.recordRecent({
      targetId: 'doc_184_a',
      routeKey: 'studio.chief_workbench',
      docNumber: '184',
      cachedLabel: 'СЕКРЕТ №184',
    });

    const fav = ctrl.currentFavorites[0]!;
    expect(ctrl.safeDisplayLabel(fav)).toBe(SAVED_TARGET_UNVERIFIED_LABEL);
    expect(ctrl.safeDisplayLabel(fav)).not.toContain('184');

    const unconfigured = await ctrl.openTarget('doc_184_a', 'studio.chief_workbench', 'favorite', null);
    expect(unconfigured).toBeNull();
    expect(ctrl.status).toBe('unconfigured');
    expect(ctrl.notice).toBe(SAVED_TARGET_UNCONFIGURED_MSG);

    for (const via of ['favorite', 'recent', 'deep_link'] as const) {
      const resolved = await ctrl.openTarget(
        'doc_184_a',
        'studio.chief_workbench',
        via,
        async ({ scope, targetId }) => ({
          allowed: true,
          orgId: scope.orgId,
          targetId,
          permissionsVersion: 'p7',
          resolvedLabel: 'Документ №184',
          resolvedVersion: 2,
          routeKey: 'studio.chief_workbench',
          reason: 'ok',
        }),
      );
      expect(resolved?.allowed).toBe(true);
      expect(ctrl.lastVia).toBe(via);
      expect(ctrl.safeDisplayLabel(fav)).toBe('Документ №184');
    }

    // Remove and re-add clears resolved label until re-verified.
    ctrl.removeFavorite('doc_184_a');
    expect(ctrl.currentFavorites).toHaveLength(0);
    ctrl.addFavorite({
      targetId: 'doc_184_a',
      routeKey: 'studio.chief_workbench',
      docNumber: '184',
    });
    expect(ctrl.currentFavorites).toHaveLength(1);
    expect(ctrl.safeDisplayLabel(ctrl.currentFavorites[0]!)).toBe(SAVED_TARGET_UNVERIFIED_LABEL);
  });

  it('partitions references by (actorId, orgId, role) and blocks cross-partition open without calling backend', async () => {
    const ctrl = new SavedTargetController();
    ctrl.syncScope(SCOPE_A);
    ctrl.addFavorite({
      targetId: 'doc_184_a',
      routeKey: 'studio.chief_workbench',
      docNumber: '184',
      cachedLabel: 'Документ А №184',
    });
    const refA = ctrl.currentFavorites[0]!;
    ctrl.markVerifiedFromLivePage({
      targetId: 'doc_184_a',
      routeKey: 'studio.chief_workbench',
      number: '184',
      version: 1,
    });
    expect(ctrl.safeDisplayLabel(refA)).toBe('Документ №184');

    // Switch to Org B: no favorites, no recents, no label leak.
    ctrl.syncScope(SCOPE_B, true);
    expect(ctrl.currentFavorites).toHaveLength(0);
    expect(ctrl.currentRecents).toHaveLength(0);
    expect(ctrl.safeDisplayLabel(refA)).toBe(SAVED_TARGET_FOREIGN_LABEL);

    const resolver = vi.fn();
    const res = await ctrl.openTarget('doc_184_a', 'studio.chief_workbench', 'favorite', resolver, {
      refScope: refA.scope,
    });
    expect(res).toBeNull();
    expect(resolver).not.toHaveBeenCalled();
    expect(ctrl.status).toBe('denied');
    expect(ctrl.notice).toBe(SAVED_TARGET_DENIED_MSG);
  });

  it('blocks navigation when dirty input is present and preserves draft until explicitly released', () => {
    const ctrl = new SavedTargetController();
    ctrl.syncScope(SCOPE_A);
    expect(ctrl.requestLeaveWithGuard(true)).toBe(false);
    expect(ctrl.dirtyInputPendingLeave).toBe(true);
    expect(ctrl.notice).toBe(SAVED_TARGET_DIRTY_LEAVE_MSG);

    ctrl.cancelPendingLeave();
    expect(ctrl.dirtyInputPendingLeave).toBe(false);
    expect(ctrl.notice).toBe('');
    expect(ctrl.requestLeaveWithGuard(false)).toBe(true);
  });

  it('never substitutes by document number across orgs or missing exact ID in resolveDraftTargetViaScreen', async () => {
    const screen = vi.fn<PersonaTransport['screen']>(async () =>
      // Same number '184', DIFFERENT id!
      makePage('org_a', [makeDraft({ id: 'doc_184_other', orgId: 'org_a', number: '184' })]),
    );
    const ac = new AbortController();
    const res = await resolveDraftTargetViaScreen(
      { screen },
      'studio.chief_workbench',
      SCOPE_A,
      'doc_184_a',
      ac.signal,
    );
    expect(res.allowed).toBe(false);
    expect(res.reason).toBe('not_found_no_substitution');
    expect(res.resolvedLabel).toBe('');
    expect(screen).toHaveBeenCalledWith('studio.chief_workbench', '=doc_184_a', ac.signal);

    // HTTP 403 revocation returns denied with safe supportRef.
    const screen403 = vi.fn<PersonaTransport['screen']>(async () => {
      throw await PersonaProblem.from(
        new Response(JSON.stringify({ code: 'aifina.auth.permission_denied' }), {
          status: 403,
          headers: { 'content-type': 'application/json', 'x-request-id': 'req-403-safe' },
        }),
      );
    });
    const denied = await resolveDraftTargetViaScreen(
      { screen: screen403 },
      'studio.chief_workbench',
      SCOPE_A,
      'doc_184_a',
      ac.signal,
    );
    expect(denied.allowed).toBe(false);
    expect(denied.supportRef).toBe('req-403-safe');

    // Cross-org response is rejected even if doc ID matches.
    const screenForeign = vi.fn<PersonaTransport['screen']>(async () =>
      makePage('org_b', [makeDraft({ id: 'doc_184_a', orgId: 'org_b', number: '184' })]),
    );
    const mismatch = await resolveDraftTargetViaScreen(
      { screen: screenForeign },
      'studio.chief_workbench',
      SCOPE_A,
      'doc_184_a',
      ac.signal,
    );
    expect(mismatch.allowed).toBe(false);
    expect(mismatch.reason).toBe('org_mismatch');
  });

  it('drops stale late response after A -> B -> A context switch and clears labels on revoke', async () => {
    const ctrl = new SavedTargetController();
    ctrl.syncScope(SCOPE_A);

    let finishFirst!: (v: {
      allowed: boolean;
      orgId: string;
      targetId: string;
      permissionsVersion: string;
      resolvedLabel: string;
      resolvedVersion: number;
      routeKey: string;
      reason: string;
    }) => void;
    const firstPromise = ctrl.openTarget(
      'doc_184_a',
      'studio.chief_workbench',
      'favorite',
      () =>
        new Promise((resolve) => {
          finishFirst = resolve;
        }),
    );

    ctrl.syncScope(SCOPE_B, true);
    ctrl.syncScope({ ...SCOPE_A, permissionsVersion: 'p8' }, true);

    finishFirst({
      allowed: true,
      orgId: 'org_a',
      targetId: 'doc_184_a',
      permissionsVersion: 'p7',
      resolvedLabel: 'УСТАРЕВШЕЕ №184',
      resolvedVersion: 1,
      routeKey: 'studio.chief_workbench',
      reason: 'ok',
    });

    const stale = await firstPromise;
    expect(stale).toBeNull();
    expect(ctrl.activeTarget).toBeNull();
    expect(ctrl.status).toBe('idle');
  });
});

describe('AfPersonaShell SavedTargetsBar DOM lifecycle (L78b / Z244)', () => {
  let host: HTMLDivElement;

  beforeEach(() => {
    host = document.createElement('div');
    document.body.appendChild(host);
    window.history.replaceState({}, '', '/?doc=doc_184_a');
  });

  afterEach(() => {
    host.remove();
    window.history.replaceState({}, '', '/');
    Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
  });

  it('pins №184, reopens via favorite/recent, hides in Org B with same №184, re-resolves on return, and hides on revoke/sleep', async () => {
    const activeOrg = ref('org_a');
    const orgTitle = ref('Фирма А');
    let revokedInA = false;
    let permsVersion = 'p7';

    const screenCalls: Array<{ key: string; after: string }> = [];
    const api: PersonaTransport = {
      shell: async () => makeNav(activeOrg.value, { permissionsVersion: permsVersion }),
      activate: async () => undefined,
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
      screen: async (key, after = '') => {
        screenCalls.push({ key, after });
        if (activeOrg.value === 'org_a') {
          if (revokedInA && after === '=doc_184_a') {
            throw await PersonaProblem.from(
              new Response(JSON.stringify({ code: 'aifina.auth.permission_denied' }), {
                status: 403,
                headers: { 'content-type': 'application/json', 'x-request-id': 'req-rev-184' },
              }),
            );
          }
          const drafts = revokedInA ? [] : [makeDraft({ id: 'doc_184_a', orgId: 'org_a', number: '184' })];
          return makePage('org_a', drafts, { permissionsVersion: permsVersion });
        }
        // Org B has a same-numbered document №184 with a DIFFERENT id.
        return makePage('org_b', [makeDraft({ id: 'doc_184_b', orgId: 'org_b', number: '184' })], {
          permissionsVersion: permsVersion,
        });
      },
    };

    const app = createApp({
      render: () => h(AfPersonaShell, { api, orgId: activeOrg.value, orgTitle: orgTitle.value }),
    });
    app.mount(host);
    await flush();

    // Deep-link ?doc=doc_184_a resolved live in Org A.
    expect(screenCalls.some((c) => c.after === '=doc_184_a')).toBe(true);
    const favToggle = host.querySelector<HTMLButtonElement>('[data-af-favorite-toggle]');
    expect(favToggle).not.toBeNull();
    expect(favToggle!.getAttribute('aria-pressed')).toBe('false');

    // Pin №184 to favorites, remove, and re-add.
    favToggle!.click();
    await flush(3);
    expect(host.querySelector('[data-af-favorite-toggle]')?.getAttribute('aria-pressed')).toBe('true');
    expect(host.querySelector('[data-af-favorite-open="doc_184_a"]')?.textContent).toContain('Документ №184');

    host.querySelector<HTMLButtonElement>('[data-af-favorite-remove="doc_184_a"]')!.click();
    await flush(3);
    expect(host.querySelector('[data-af-favorite-open="doc_184_a"]')).toBeNull();

    host.querySelector<HTMLButtonElement>('[data-af-favorite-toggle]')!.click();
    await flush(3);
    expect(host.querySelector('[data-af-favorite-open="doc_184_a"]')?.textContent).toContain('Документ №184');

    // Reopen via favorite AND recent both use live screen check.
    const callsBeforeFav = screenCalls.length;
    host.querySelector<HTMLButtonElement>('[data-af-favorite-open="doc_184_a"]')!.click();
    await flush();
    expect(screenCalls.length).toBeGreaterThan(callsBeforeFav);
    expect(screenCalls.at(-1)?.after).toBe('=doc_184_a');
    expect(host.querySelector('[data-af-recent-open="doc_184_a"]')?.textContent).toContain('Документ №184');
    expect(new URLSearchParams(window.location.search).get('doc')).toBe('doc_184_a');

    const callsBeforeRecent = screenCalls.length;
    host.querySelector<HTMLButtonElement>('[data-af-recent-open="doc_184_a"]')!.click();
    await flush();
    expect(screenCalls.length).toBeGreaterThan(callsBeforeRecent);
    expect(screenCalls.at(-1)?.after).toBe('=doc_184_a');

    // Switch to Org B: favorites/recents from Org A MUST NOT appear; no substitution with doc_184_b!
    activeOrg.value = 'org_b';
    orgTitle.value = 'Фирма Б';
    await flush();
    expect(host.querySelector('[data-af-favorite-open="doc_184_a"]')).toBeNull();
    expect(host.querySelector('[data-af-recent-open="doc_184_a"]')).toBeNull();
    expect(new URLSearchParams(window.location.search).get('doc')).toBeNull();

    // Return to Org A after revocation (document missing in Org A, NOT substituted by number):
    // favorite chip never leaks cached 'Документ №184' before re-resolution.
    activeOrg.value = 'org_a';
    orgTitle.value = 'Фирма А';
    revokedInA = true;
    permsVersion = 'p8';
    await flush();

    // After revocation in Org A, no cached label for '184' is rendered anywhere in saved targets bar.
    const savedBarText = host.querySelector('[data-af-saved-targets]')?.textContent ?? '';
    expect(savedBarText).not.toContain('Документ №184');
    const favAfterReturn = host.querySelector<HTMLButtonElement>('[data-af-favorite-open="doc_184_a"]');
    expect(favAfterReturn).not.toBeNull();
    expect(favAfterReturn!.textContent?.trim()).toBe(SAVED_TARGET_UNVERIFIED_LABEL);
    favAfterReturn!.click();
    await flush();
    expect(host.querySelector('[data-af-saved-target-notice]')?.textContent).toContain('подмена по номеру запрещена');
    expect(host.querySelector('[data-af-saved-target-help]')).not.toBeNull();
    expect(host.querySelector('[data-af-saved-target-back]')).not.toBeNull();
    expect(new URLSearchParams(window.location.search).get('doc')).toBeNull();

    // Tab sleep clears resolved state and locks protected view.
    Object.defineProperty(document, 'visibilityState', { value: 'hidden', configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
    await flush(3);
    expect(host.querySelector('[data-af-saved-targets]')).toBeNull();

    app.unmount();
  });
});
