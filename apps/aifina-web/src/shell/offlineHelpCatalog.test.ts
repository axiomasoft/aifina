// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  OFFLINE_HELP_WORKSPACE_SHORTCUTS,
  resolveOfflineHelp,
} from './offlineHelpCatalog';
import {
  PersonaProblem,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

describe('offlineHelpCatalog (L80 / L81b / Z246)', () => {
  it('preserves legacy workspace shortcuts and requires no network, model, or interpolation', () => {
    expect(OFFLINE_HELP_WORKSPACE_SHORTCUTS.length).toBeGreaterThanOrEqual(5);
    expect(OFFLINE_HELP_WORKSPACE_SHORTCUTS.some((s) => s.includes('Shift+R'))).toBe(true);

    const pre = resolveOfflineHelp({
      screenId: 'app.launch_gate',
      role: '*',
      state: 'pre_menu',
    });
    expect(pre.entryId).toBe('pre_menu.general');
    expect(pre.requiresNetwork).toBe(false);
    expect(pre.requiresModel).toBe(false);
    expect(pre.dataInterpolation).toBe(false);
    expect(pre.purpose).toBeTruthy();
    expect(pre.consequence).toBeTruthy();
  });

  it('shows contact and required right for owner empty statement without import route', () => {
    const res = resolveOfflineHelp({
      screenId: 'studio.owner_cockpit',
      role: 'owner',
      state: 'empty',
    });
    expect(res.entryId).toBe('empty.owner.statement');
    expect(res.requiredRight).toBe('bank.statement.read');
    expect(res.command).toBeNull();
    expect(res.contact).not.toBeNull();
    expect(res.missingRouteReason).toContain('bank.statement.import_match');
  });

  it('enforces confirmedFailureOnly on line 2 warehouse error and uses unknown_outcome otherwise', () => {
    const confirmed = resolveOfflineHelp({
      screenId: 'studio.chief_workbench',
      role: 'chief_accountant',
      state: 'field_error',
      field: 'lines[1].warehouseId',
      confirmedFailure: true,
    });
    expect(confirmed.entryId).toBe('field_error.chief_accountant.line2_warehouse');
    expect(confirmed.text).toContain('второй строки');
    expect(confirmed.command?.actionId).toBe('field.focus');
    expect(confirmed.command?.readOnly).toBe(true);
    expect(confirmed.returnTo.targetField).toBe('lines[1].warehouseId');

    const unconfirmed = resolveOfflineHelp({
      screenId: 'studio.chief_workbench',
      role: 'chief_accountant',
      state: 'field_error',
      field: 'lines[1].warehouseId',
      confirmedFailure: false,
    });
    expect(unconfirmed.isFallback).toBe(true);
    expect(unconfirmed.entryId).toBe('fallback.general');

    const unknown = resolveOfflineHelp({
      screenId: 'studio.chief_workbench',
      role: 'chief_accountant',
      state: 'unknown_outcome',
    });
    expect(unknown.entryId).toBe('unknown_outcome.any');
    expect(unknown.statusLabel).toBe('Узнать результат');
    expect(unknown.contact).not.toBeNull();
  });

  it('falls back safely on unknown schemaVersion or unsupported locale', () => {
    const badVer = resolveOfflineHelp({
      schemaVersion: 'aifina.help/v99',
      screenId: 'studio.chief_workbench',
      role: 'chief_accountant',
      state: 'empty',
    });
    expect(badVer.isFallback).toBe(true);
    expect(badVer.entryId).toBe('fallback.general');

    const badLoc = resolveOfflineHelp({
      locale: 'zz',
      screenId: 'studio.chief_workbench',
      role: 'chief_accountant',
      state: 'empty',
    });
    expect(badLoc.isFallback).toBe(true);
  });

  it('returns read-only correction preview command for chief accountant on journal', () => {
    const res = resolveOfflineHelp({
      screenId: 'studio.journal',
      role: 'chief_accountant',
      state: 'ready',
    });
    expect(res.entryId).toBe('ready.chief_accountant.correction_preview');
    expect(res.command?.readOnly).toBe(true);
    expect(res.command?.actionId).toBe('correction.preview');
  });
});

describe('AfPersonaShell contextual offline help DOM (L81b / Z246)', () => {
  let host: HTMLDivElement;

  beforeEach(() => {
    host = document.createElement('div');
    document.body.appendChild(host);
  });

  afterEach(() => {
    host.remove();
    vi.restoreAllMocks();
  });

  it('opens pre-menu help offline on 503 failure with purpose, consequence, and no commands', async () => {
    const api: PersonaTransport = {
      shell: async () => {
        throw await PersonaProblem.from(
          new Response(JSON.stringify({ code: 'aifina.infra.upstream_unavailable', retryable: true }), {
            status: 503,
            headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req_pre_503' },
          }),
        );
      },
      activate: async () => undefined,
      screen: async () => {
        throw new Error('should not load screen');
      },
      search: async () => [],
      post: async () => {
        throw new Error('should not post');
      },
    };

    const app = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
    await flush(3);

    const card = host.querySelector('[data-af-contextual-help="pre_menu.general"]');
    expect(card).not.toBeNull();
    expect(card?.querySelector('[data-af-help-purpose]')?.textContent).toBeTruthy();
    expect(card?.querySelector('[data-af-help-consequence]')?.textContent).toBeTruthy();
    expect(card?.querySelector('[data-af-help-command]')).toBeNull();
    app.unmount();
  });

  it('shows owner empty statement contact and ignores Shift+R / К inside text inputs', async () => {
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        orgId: 'org_a',
        orgTitle: 'Фирма А',
        actorId: 'usr_owner',
        permissionsVersion: 'p7',
        serverTimeSecs: 1_766_000_000,
        validToSecs: 1_766_003_600,
        active: { role: 'owner', title: 'Владелец', screenKey: 'studio.owner_cockpit', navSections: ['cockpit', 'cash'] },
        destinations: [{ role: 'owner', title: 'Владелец', screenKey: 'studio.owner_cockpit', navSections: ['cockpit', 'cash'] }],
      }),
      activate: async () => undefined,
      screen: async (): Promise<Page> => ({
        orgId: 'org_a',
        actorId: 'usr_owner',
        role: 'owner',
        permissionsVersion: 'p7',
        queueEmptyConfirmed: true,
        drafts: [],
        screen: structuredClone(fixture.owner) as unknown as Page['screen'],
      }),
      search: async () => [],
      post: async () => {
        throw new Error('owner must not post');
      },
    };

    const app = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app.mount(host);
    await flush();

    // Typing 'К' / Shift+R inside an editable input must NOT open reversal panel.
    const input = document.createElement('input');
    input.type = 'text';
    host.appendChild(input);
    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'К', code: 'KeyR', shiftKey: true, bubbles: true }));
    await flush(2);
    expect(host.querySelector('aside[aria-label="reverse"]')).toBeNull();

    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(3);

    const card = host.querySelector('[data-af-contextual-help="empty.owner.statement"]');
    expect(card).not.toBeNull();
    expect(card?.querySelector('[data-af-help-right]')?.textContent).toContain('bank.statement.read');
    expect(card?.querySelector('[data-af-help-contact]')?.textContent).toBeTruthy();
    expect(card?.querySelector('[data-af-help-command]')).toBeNull();
    app.unmount();
  });
});
