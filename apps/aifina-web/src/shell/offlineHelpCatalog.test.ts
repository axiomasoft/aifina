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

  it('wires confirmed line 2 warehouse error to field_error help, focuses line 2 warehouse select, and renders all 8 chief sections', async () => {
    const chiefSections = [
      'ledger',
      'primary_docs',
      'edo',
      'bank_statements',
      'taxes',
      'assets_stock',
      'close',
      'reports',
    ];
    let postCalls = 0;
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        orgId: 'org_a',
        orgTitle: 'Фирма А',
        actorId: 'usr_chief',
        permissionsVersion: 'p7',
        serverTimeSecs: 1_766_000_000,
        validToSecs: 1_766_003_600,
        active: { role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: chiefSections },
        destinations: [{ role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: chiefSections }],
      }),
      activate: async () => undefined,
      screen: async (): Promise<Page> => ({
        orgId: 'org_a',
        actorId: 'usr_chief',
        role: 'chief_accountant',
        permissionsVersion: 'p7',
        dimensions: [
          { warehouse: 'wh_1', variant: 'sku_1' },
          { warehouse: 'wh_2', variant: 'sku_2' },
        ],
        drafts: [{
          id: 'doc_wh2',
          orgId: 'org_a',
          cmdId: 'cmd_01J00000000000000000000101',
          revision: 1,
          idempotencyKey: 'idem_wh2_1',
          date: '2026-12-01',
          number: '101',
          ocrBoxes: [],
          lines: [
            { id: 'line_1', lineNo: 1, amount: { minor: '10000', currency: 'RUB' } },
            { id: 'line_2', lineNo: 2, amount: { minor: '24050', currency: 'RUB' } },
          ],
          resources: {
            line_1: { scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1' },
          },
        }],
        screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
      }),
      search: async () => [],
      post: async () => {
        postCalls++;
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({
              code: 'aifina.validation.missing_warehouse',
              status: 422,
              retryable: false,
              violations: [{ field: '/resources/line_2', code: 'required', message: 'Не указан склад для второй строки' }],
            }),
            {
              status: 422,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req_wh2_422' },
            },
          ),
        );
      },
    };

    const app = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app.mount(host);
    await flush();

    // L85-02 regression guard: chief_accountant must see all 8 rail sections including 8th 'reports'.
    const sectionButtons = [...host.querySelectorAll('[data-af-section]')].map((el) => el.getAttribute('data-af-section'));
    expect(sectionButtons).toEqual(chiefSections);
    expect(host.querySelector('[data-af-section="reports"]')).not.toBeNull();

    // Trigger confirmed 422 missing warehouse error on second line.
    const postBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Post document');
    expect(postBtn).toBeTruthy();
    postBtn!.click();
    await flush(8);
    expect(postCalls).toBe(1);

    // Open contextual offline help and confirm field_error card for lines[1].warehouseId.
    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(4);
    const card = host.querySelector('[data-af-contextual-help="field_error.chief_accountant.line2_warehouse"]');
    expect(card).not.toBeNull();
    expect(card?.querySelector('[data-af-help-text]')?.textContent).toContain('второй строки');

    const cmdBtn = card?.querySelector<HTMLButtonElement>('[data-af-help-command]');
    expect(cmdBtn).not.toBeNull();
    cmdBtn!.click();
    await flush(6);

    // Focus must move to line_2 warehouse select and help panel closes.
    expect(host.querySelector('[data-af-local-help]')).toBeNull();
    expect(document.activeElement?.getAttribute('data-af-dim-select')).toBe('line_2');
    app.unmount();
  });

  it('opens read-only correction.preview comparison via help command with 0 extra posts and hides it on 403', async () => {
    let postCalls = 0;
    let denyScreen = false;
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        orgId: 'org_a',
        orgTitle: 'Фирма А',
        actorId: 'usr_chief',
        permissionsVersion: 'p7',
        serverTimeSecs: 1_766_000_000,
        validToSecs: 1_766_003_600,
        active: { role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: ['primary_docs', 'ledger'] },
        destinations: [{ role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: ['primary_docs', 'ledger'] }],
      }),
      activate: async () => undefined,
      screen: async (): Promise<Page> => {
        if (denyScreen) {
          throw await PersonaProblem.from(
            new Response(JSON.stringify({ code: 'aifina.authz.forbidden' }), {
              status: 403,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req_403_help' },
            }),
          );
        }
        return {
          orgId: 'org_a',
          actorId: 'usr_chief',
          role: 'chief_accountant',
          permissionsVersion: 'p7',
          drafts: [{
            id: 'doc_184_ok',
            orgId: 'org_a',
            cmdId: 'cmd_01J00000000000000000000184',
            revision: 1,
            idempotencyKey: 'idem_184_ok',
            date: '2026-12-01',
            number: '184',
            ocrBoxes: [],
            lines: [{ id: 'line_1', lineNo: 1, amount: { minor: '34050', currency: 'RUB' } }],
            resources: {
              line_1: { scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1' },
            },
          }],
          screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
        };
      },
      search: async () => [],
      post: async (draft) => {
        postCalls++;
        return {
          aggregateId: draft.id,
          cmdReceiptId: 'cmd_01J00000000000000000000184',
          journalEntryId: 'jrn_184',
          orgId: 'org_a',
        };
      },
    };

    const app = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app.mount(host);
    await flush();

    // Post once so a journal entry is active in chief_accountant context.
    const postBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Post document');
    expect(postBtn).toBeTruthy();
    postBtn!.click();
    await flush(8);
    expect(postCalls).toBe(1);

    // Open help -> correction.preview command is shown and opens reverse comparison without writing.
    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(4);
    const card = host.querySelector('[data-af-contextual-help="ready.chief_accountant.correction_preview"]');
    expect(card).not.toBeNull();
    const cmdBtn = card?.querySelector<HTMLButtonElement>('[data-af-help-command]');
    expect(cmdBtn).not.toBeNull();
    cmdBtn!.click();
    await flush(6);

    expect(host.querySelector('aside[aria-label="reverse"]')).not.toBeNull();
    expect(postCalls).toBe(1);

    // On 403 forbidden, stale correction command must be hidden.
    denyScreen = true;
    const switchBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')].find((b) => b.textContent?.includes('Главбух'));
    if (switchBtn) {
      switchBtn.click();
    } else {
      // Reload screen with same role via unmount + remount with 403 screen response.
      app.unmount();
      const app403 = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
      app403.mount(host);
      await flush(8);
      host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
      await flush(4);
      expect(host.querySelector('[data-af-contextual-help="forbidden.any"]')).not.toBeNull();
      expect(host.querySelector('[data-af-help-command]')).toBeNull();
      expect(postCalls).toBe(1);
      app403.unmount();
      return;
    }
    await flush(8);
    host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
    await flush(4);
    expect(host.querySelector('[data-af-contextual-help="forbidden.any"]')).not.toBeNull();
    expect(host.querySelector('[data-af-help-command]')).toBeNull();
    expect(postCalls).toBe(1);
    app.unmount();
  });
});
