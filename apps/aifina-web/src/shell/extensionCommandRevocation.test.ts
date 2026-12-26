// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry, type Contribution} from '../extensions/ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {canonicalBody} from '../transport/canonicalBody';
import {
  SEARCH_SCHEMA_V1,
  parseSearchV1Response,
  type GlobalPalettePage,
  type GlobalPaletteRequest,
} from './globalPaletteSearch';
import type {Destination, Draft, Navigation, Page, PersonaTransport} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const DOC_184 = 'doc_01J00000000000000000000184';
const EXT_V3 = 'ext_01J00000000000000000000003';
const EXT_V4 = 'ext_01J00000000000000000000004';
const MODULE_M = 'mod_m';

const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

function makeDraft184(): Draft {
  return {
    id: DOC_184,
    orgId: ORG_A,
    cmdId: 'cmd_184',
    revision: 1,
    idempotencyKey: 'idem_184',
    date: '2026-12-10',
    number: 'УПД №184',
    docKind: 'receipt',
    ocrBoxes: [],
    lines: [{id: 'line_1', lineNo: 1, amount: {minor: '34050', currency: 'RUB'}, description: 'Данные модуля'}],
    resources: {line_1: {scopeKind: 'stock', warehouseId: 'wh_main', itemVariantId: 'var_1'}},
  };
}

function makeChiefPage(): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId: ORG_A,
    orgTitle: 'ООО «Север»',
    role: 'chief_accountant',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    drafts: [makeDraft184()],
    queueCount: 1,
    queueComplete: true,
  };
}

function makeContribution(extensionUlid: string, generation: number): Contribution {
  return {
    moduleId: MODULE_M,
    generation,
    extensionUlid,
    extensionSlug: 'module.m',
    trustTier: 'verified',
    priority: 1,
    targetSlot: 'nav.extensions.hub',
    schema: {
      schemaVersion: 'aifina.ui/v2',
      schemaId: 'ext.m.form',
      entityRef: 'doc',
      revisionId: parsePrefixedUlid(`cst_0000000000000000000000000${generation}`),
      title: 'Отчёт модуля М',
      brandOklch: ['0', '0', '0'],
      root: {
        id: `root_m_${generation}`,
        component: 'AfPage',
        children: [
          {
            id: `sec_m_${generation}`,
            component: 'AfSection',
            label: `Выполнить М v${generation}`,
          },
        ],
      },
    },
  };
}

async function signContribution(c: Contribution, privateKey: CryptoKey): Promise<Uint8Array<ArrayBuffer>> {
  const bytes = new TextEncoder().encode(canonicalBody(c));
  const sig = await crypto.subtle.sign('Ed25519', privateKey, bytes);
  return new Uint8Array(sig) as Uint8Array<ArrayBuffer>;
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('AfPersonaShell disabled extension command removal (L79b / Z245)', () => {
  const cleanups: Array<() => void> = [];

  afterEach(() => {
    while (cleanups.length) cleanups.pop()?.();
    sessionStorage.clear();
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => 'visible',
    });
  });

  it('Z245: removes M v3 panel/command/shortcut on disable, blocks late v3 registration & search, preserves module data, and requires explicit selection for same-titled M v4', async () => {
    const keyPair = (await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify'])) as CryptoKeyPair;
    const registry = new ContributionRegistry();
    const v3 = makeContribution(EXT_V3, 3);
    const v4 = makeContribution(EXT_V4, 4);

    registry.applyModuleEpoch(MODULE_M, {generation: 3, state: 'ACTIVE'});
    await registry.register(v3, await signContribution(v3, keyPair.privateKey), keyPair.publicKey);

    const lateSearch = deferred<GlobalPalettePage>();
    let searchMode: 'v3' | 'late' | 'v4' = 'v3';
    const emitted: Array<[string, string]> = [];

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeChiefPage()),
      search: vi.fn(async () => []),
      searchV1: vi.fn(async (_req: GlobalPaletteRequest): Promise<GlobalPalettePage> => {
        if (searchMode === 'late') return lateSearch.promise;
        const ver = searchMode === 'v4' ? 4 : 3;
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [
            {
              kind: 'command',
              key: `cmd_m_v${ver}`,
              label: 'Отчёт модуля М',
              version: ver,
              role: 'chief_accountant',
              routeKey: 'primary_docs',
              screenId: 'ext.m.form',
              actionId: `run_m_${ver}`,
              moduleId: MODULE_M,
              moduleVersion: ver,
            },
          ],
          nextCursor: null,
          scope: {
            orgId: ORG_A,
            role: 'chief_accountant',
            permissionsVersion: 'p7',
            directionScope: 'all',
            snapshotEpoch: 1,
          },
        });
      }),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api,
          orgId: ORG_A,
          orgTitle: 'ООО «Север»',
          registry,
          onAction: (cmd: string, id: string) => emitted.push([cmd, id]),
        }),
    });
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    await flush();

    // Verify menu option exposes exact moduleId & version 3.
    const optV3 = host.querySelector<HTMLOptionElement>('[data-af-domains-select] option[value="' + EXT_V3 + '"]');
    expect(optV3?.getAttribute('data-af-ext-module')).toBe(MODULE_M);
    expect(optV3?.getAttribute('data-af-ext-version')).toBe('3');

    // Open M v3 via Alt+Digit1 chord.
    window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'Digit1'}));
    await flush(3);
    expect(host.textContent).toContain('Выполнить М v3');

    // Open search and start a delayed search response for v3.
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    searchMode = 'late';
    host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
    await flush(2);

    // Disable module M (PARKED): panel, menu option, and shortcut must vanish; document data MUST remain!
    registry.applyModuleEpoch(MODULE_M, {generation: 3, state: 'PARKED'});
    await flush(4);
    expect(host.textContent).not.toContain('Выполнить М v3');
    expect(host.querySelector('[data-af-domains-select]')).toBeNull();
    expect(host.querySelector('[data-af-extension-notice]')).not.toBeNull();
    // Module data stays intact after disabling module M.
    expect(host.textContent).toContain('УПД №184');

    // Late v3 search response resolves -> MUST NOT reappear.
    lateSearch.resolve(
      parseSearchV1Response({
        schemaVersion: SEARCH_SCHEMA_V1,
        status: 'ok',
        items: [
          {
            kind: 'command',
            key: 'cmd_m_v3',
            label: 'Отчёт модуля М',
            version: 3,
            role: 'chief_accountant',
            routeKey: 'primary_docs',
            screenId: 'ext.m.form',
            actionId: 'run_m_3',
            moduleId: MODULE_M,
            moduleVersion: 3,
          },
        ],
        nextCursor: null,
        scope: {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'all', snapshotEpoch: 1},
      }),
    );
    await flush(3);
    expect(host.querySelector('[data-af-global-search-row="cmd_m_v3"]')).toBeNull();

    // Late v3 registration attempt after disable MUST be rejected.
    await expect(
      registry.register(v3, await signContribution(v3, keyPair.privateKey), keyPair.publicKey),
    ).rejects.toThrow('Inactive module');

    // Old Alt+Digit1 does nothing while disabled.
    window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'Digit1'}));
    await flush(2);
    expect(emitted).toEqual([]);
    expect(host.textContent).not.toContain('Выполнить М v3');

    // Upgrade M to v4 with the exact same slug/title.
    registry.applyModuleEpoch(MODULE_M, {generation: 4, state: 'ACTIVE'});
    await registry.register(v4, await signContribution(v4, keyPair.privateKey), keyPair.publicKey);
    await flush(4);

    // Pressing old Alt+Digit1 chord MUST NOT auto-open upgraded v4!
    window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'Digit1'}));
    await flush(3);
    expect(host.textContent).not.toContain('Выполнить М v4');
    expect(host.querySelector('[data-af-extension-notice]')?.textContent).toContain('Версия модуля изменилась');

    // Explicit selection of v4 from search opens v4 cleanly.
    searchMode = 'v4';
    host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
    await flush(4);
    const v4Row = host.querySelector<HTMLButtonElement>('[data-af-global-search-row="cmd_m_v4"]');
    expect(v4Row).not.toBeNull();
    v4Row!.click();
    await flush(4);
    expect(host.textContent).toContain('Выполнить М v4');
    expect(host.textContent).not.toContain('Выполнить М v3');
    expect(emitted).toEqual([]);

    // Sleep closes extension panel and search cleanly.
    Object.defineProperty(document, 'visibilityState', {configurable: true, get: () => 'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    await flush(2);
    expect(host.textContent).not.toContain('Выполнить М v4');
    expect(host.querySelector('[data-af-global-search-panel]')).toBeNull();
  });

  it('Z245: fails closed on missing extension slot/form and blocks old chord when a different module shifts into the slot', async () => {
    const keyPair = (await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify'])) as CryptoKeyPair;
    const registry = new ContributionRegistry();
    const v3 = makeContribution(EXT_V3, 3);
    const otherModule: Contribution = {
      moduleId: 'mod_other',
      generation: 1,
      extensionUlid: 'ext_01J00000000000000000000009',
      extensionSlug: 'module.other',
      trustTier: 'verified',
      priority: 2,
      targetSlot: 'nav.extensions.hub',
      schema: {
        schemaVersion: 'aifina.ui/v2',
        schemaId: 'ext.other.form',
        entityRef: 'doc',
        revisionId: parsePrefixedUlid('cst_00000000000000000000000009'),
        title: 'Чужой модуль Н',
        brandOklch: ['0', '0', '0'],
        root: {
          id: 'root_other_1',
          component: 'AfPage',
          children: [{id: 'sec_other_1', component: 'AfSection', label: 'Панель Н v1'}],
        },
      },
    };

    registry.applyModuleEpoch(MODULE_M, {generation: 3, state: 'ACTIVE'});
    await registry.register(v3, await signContribution(v3, keyPair.privateKey), keyPair.publicKey);
    const emitted: Array<[string, string]> = [];

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeChiefPage()),
      search: vi.fn(async () => []),
      searchV1: vi.fn(async (): Promise<GlobalPalettePage> =>
        parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [
            {
              kind: 'command',
              key: 'cmd_m_missing_slot',
              label: 'Команда без слота',
              version: 3,
              role: 'chief_accountant',
              routeKey: 'primary_docs',
              screenId: 'ext.m.missing',
              actionId: 'run_missing',
              moduleId: MODULE_M,
              moduleVersion: 3,
            },
          ],
          nextCursor: null,
          scope: {
            orgId: ORG_A,
            role: 'chief_accountant',
            permissionsVersion: 'p7',
            directionScope: 'all',
            snapshotEpoch: 1,
          },
        }),
      ),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api,
          orgId: ORG_A,
          orgTitle: 'ООО «Север»',
          registry,
          onAction: (cmd: string, id: string) => emitted.push([cmd, id]),
        }),
    });
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    await flush();

    // Missing extension slot/form must fail closed without falling back to navigate().
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
    await flush(4);
    const missingRow = host.querySelector<HTMLButtonElement>('[data-af-global-search-row="cmd_m_missing_slot"]');
    expect(missingRow).not.toBeNull();
    missingRow!.click();
    await flush(3);
    expect(host.querySelector('[data-af-global-search-error]')?.textContent).toContain('Обработчик команды модуля недоступен');
    expect(host.textContent).not.toContain('Выполнить М v3');
    expect(emitted).toEqual([]);

    // Bind Alt+Digit1 to M v3, then disable M and register a DIFFERENT module occupying slot 0.
    host.querySelector<HTMLButtonElement>('[data-af-global-search-close]')?.click();
    await flush(2);
    window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'Digit1'}));
    await flush(3);
    expect(host.textContent).toContain('Выполнить М v3');

    registry.applyModuleEpoch(MODULE_M, {generation: 3, state: 'PARKED'});
    registry.applyModuleEpoch('mod_other', {generation: 1, state: 'ACTIVE'});
    await registry.register(otherModule, await signContribution(otherModule, keyPair.privateKey), keyPair.publicKey);
    await flush(4);

    // Pressing the old Alt+Digit1 chord MUST NOT silently open mod_other.
    window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'Digit1'}));
    await flush(3);
    expect(host.textContent).not.toContain('Панель Н v1');
    expect(host.querySelector('[data-af-extension-notice]')?.textContent).toContain('Команда на этом сочетании изменилась');
    expect(emitted).toEqual([]);
  });
});
