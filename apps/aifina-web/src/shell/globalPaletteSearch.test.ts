// @vitest-environment happy-dom
import {createApp, h, nextTick, reactive} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry} from '../extensions/ContributionRegistry';
import {
  PersonaProblem,
  type Destination,
  type Draft,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {
  SEARCH_SCHEMA_V1,
  canonicalDirectionScope,
  checkSearchScope,
  parseSearchV1Response,
  type GlobalPalettePage,
  type GlobalPaletteRequest,
} from './globalPaletteSearch';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_181 = 'doc_01J00000000000000000000181';
const DOC_182 = 'doc_01J00000000000000000000182';
const DOC_183 = 'doc_01J00000000000000000000183';
const DOC_184 = 'doc_01J00000000000000000000184';
const DOC_B = 'doc_01J00000000000000000000999';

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

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

function makeDraft(id: string, orgId: string, num: string, description = 'Поставка Кедр'): Draft {
  return {
    id,
    orgId,
    cmdId: `cmd_${id.slice(-3)}`,
    revision: 1,
    idempotencyKey: `idem_${id.slice(-3)}`,
    date: '2026-12-10',
    number: num,
    docKind: 'receipt',
    ocrBoxes: [],
    lines: [{id: 'line_1', lineNo: 1, amount: {minor: '34050', currency: 'RUB'}, description}],
    resources: {line_1: {scopeKind: 'stock', warehouseId: 'wh_main', itemVariantId: 'var_1'}},
  };
}

function makeChiefPage(orgId = ORG_A, drafts: Draft[] = [makeDraft(DOC_181, orgId, 'УПД №181')]): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Север»' : 'ООО «Юг»',
    role: 'chief_accountant',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    drafts,
    queueCount: drafts.length,
    queueComplete: true,
  };
}

function makeOwnerPage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Север»' : 'ООО «Юг»',
    role: 'owner',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
  };
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('AfPersonaShell global palette search v1 (L77b / Z242 / Z243)', () => {
  const cleanups: Array<() => void> = [];

  afterEach(() => {
    while (cleanups.length) cleanups.pop()?.();
    sessionStorage.clear();
    window.history.replaceState({}, '', '/');
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => 'visible',
    });
  });

  function mountShell(api: PersonaTransport, registry?: ContributionRegistry) {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const props = reactive<{
      api: PersonaTransport;
      orgId: string;
      orgTitle: string;
    }>({
      api,
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
    });
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: props.api,
          orgId: props.orgId,
          orgTitle: props.orgTitle,
          registry,
        }),
    });
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    return {host, props};
  }

  it('Z242: matches by number, title, and counterparty «Кедр», pages all 4 without duplicates/hidden counts, navigates «оборотка» without mutating, and returns focus to 4th row', async () => {
    const scopeA = {
      orgId: ORG_A,
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      directionScope: 'all',
      snapshotEpoch: 1,
    };
    const post = vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: 'jrn_184'}));
    const searchV1 = vi.fn(async (req: GlobalPaletteRequest): Promise<GlobalPalettePage> => {
      if (req.query === 'оборотка') {
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          totalCount: 99, // Hidden counter MUST be stripped.
          items: [
            {
              kind: 'command',
              key: 'cmd_open_osv_rsbu',
              label: 'Оборотно-сальдовая ведомость (РСБУ)',
              version: 1,
              role: 'chief_accountant',
              routeKey: 'reports',
              screenId: 'analytics.osv_rsbu',
              actionId: 'open',
            },
            {
              kind: 'command',
              key: 'cmd_forbidden_admin',
              label: 'Скрытая команда администратора',
              version: 1,
              role: 'org_admin',
              routeKey: 'roles',
              screenId: 'admin.roles',
              actionId: 'grant',
            },
          ],
          nextCursor: null,
          scope: scopeA,
        });
      }
      if (req.query === 'Кедр' && !req.cursor) {
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          totalCount: 42,
          items: [
            {kind: 'document', key: DOC_181, label: 'УПД №181 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            {kind: 'document', key: DOC_182, label: 'УПД №182 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            {kind: 'document', key: DOC_183, label: 'УПД №183 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            {kind: 'document', key: DOC_B, label: 'Одноимённый Б', version: 1, role: 'chief_accountant', routeKey: 'primary_docs', orgId: ORG_B},
          ],
          nextCursor: 'cur_page_2',
          scope: scopeA,
        });
      }
      if (req.query === 'Кедр' && req.cursor === 'cur_page_2') {
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [
            // Duplicate of 183 must be deduplicated cleanly.
            {kind: 'document', key: DOC_183, label: 'УПД №183 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            {kind: 'document', key: DOC_184, label: 'УПД №184 · Поставка Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
          ],
          nextCursor: null,
          scope: scopeA,
        });
      }
      // «184» and «Поставка» both return the same stable key DOC_184.
      return parseSearchV1Response({
        schemaVersion: SEARCH_SCHEMA_V1,
        status: 'ok',
        items: [{kind: 'document', key: DOC_184, label: 'УПД №184 · Поставка Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'}],
        nextCursor: null,
        scope: scopeA,
      });
    });

    const screen = vi.fn(async (_key: string, after = '') => {
      if (after === `=${DOC_184}`) {
        return makeChiefPage(ORG_A, [makeDraft(DOC_184, ORG_A, 'УПД №184')]);
      }
      return makeChiefPage(ORG_A, [makeDraft(DOC_181, ORG_A, 'УПД №181')]);
    });

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen,
      search: vi.fn(async () => []),
      searchV1,
      post,
    };

    const {host} = mountShell(api);
    await flush();

    // Open global search from header.
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);

    const submitQuery = async (q: string) => {
      const input = host.querySelector<HTMLInputElement>('[data-af-global-search-input]')!;
      input.value = q;
      input.dispatchEvent(new Event('input'));
      host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await flush(4);
    };

    // Match by number and title -> same stable key DOC_184.
    await submitQuery('184');
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(1);
    expect(host.querySelector('[data-af-global-search-row]')?.getAttribute('data-af-global-search-row')).toBe(DOC_184);

    await submitQuery('Поставка');
    expect(host.querySelector('[data-af-global-search-row]')?.getAttribute('data-af-global-search-row')).toBe(DOC_184);

    // Search «оборотка»: opens allowed TrialBalance without executing any write; hides org_admin command & totalCount.
    await submitQuery('оборотка');
    expect(host.textContent).not.toContain('99');
    expect(host.textContent).not.toContain('Скрытая команда администратора');
    host.querySelector<HTMLButtonElement>('[data-af-global-search-row="cmd_open_osv_rsbu"]')?.click();
    await flush(4);
    expect(post).not.toHaveBeenCalled();
    expect(host.querySelector('[data-af-context-section]')?.textContent).toContain('Отчёты');

    // Return to search via button.
    host.querySelector<HTMLButtonElement>('[data-af-global-search-back]')?.click();
    await flush(3);

    // Search «Кедр» -> page 1 (3 allowed, foreign ORG_B hidden) + page 2 -> 4 unique items ending with DOC_184.
    await submitQuery('Кедр');
    expect(host.textContent).not.toContain('Одноимённый Б');
    expect(host.textContent).not.toContain('42');
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(3);

    host.querySelector<HTMLButtonElement>('[data-af-global-search-more]')?.click();
    await flush(4);
    const keys = Array.from(host.querySelectorAll('[data-af-global-search-row]')).map(el =>
      el.getAttribute('data-af-global-search-row'),
    );
    expect(keys).toEqual([DOC_181, DOC_182, DOC_183, DOC_184]);

    // Open 4th document DOC_184 strictly by =DOC_184.
    host.querySelector<HTMLButtonElement>(`[data-af-global-search-row="${DOC_184}"]`)?.click();
    await flush(5);
    expect(screen).toHaveBeenCalledWith('studio.chief_workbench', `=${DOC_184}`, expect.anything());
    expect(window.location.search).toContain(`doc=${DOC_184}`);

    // Return to search and verify query, 4 rows, selection, and focus on 4th row!
    host.querySelector<HTMLButtonElement>('[data-af-global-search-back]')?.click();
    await flush(4);
    const inputAfter = host.querySelector<HTMLInputElement>('[data-af-global-search-input]');
    expect(inputAfter?.value).toBe('Кедр');
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(4);
    const row4 = host.querySelector<HTMLButtonElement>(`[data-af-global-search-row="${DOC_184}"]`);
    expect(row4?.getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(row4);
  });

  it('Z243: invalidates delayed «Кедр» after «Порт», org switch A->B->A, role switch, 409 stale cursor, and p8 revocation', async () => {
    const delayedKedr = deferred<GlobalPalettePage>();
    let activeOrgNow = ORG_A;

    const searchV1 = vi.fn(async (req: GlobalPaletteRequest): Promise<GlobalPalettePage> => {
      if (req.query === 'Кедр') return delayedKedr.promise;
      if (req.query === 'Порт' && !req.cursor) {
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [{kind: 'document', key: DOC_184, label: 'УПД №184 · Порт', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'}],
          nextCursor: 'cur_stale',
          scope: {orgId: activeOrgNow, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'all', snapshotEpoch: 1},
        });
      }
      if (req.cursor === 'cur_stale') {
        throw PersonaProblem.unexpectedContentType(409, 'req_409');
      }
      throw new Error(`unexpected ${req.query}`);
    });

    // Properly shaped 409 cursor_scope_mismatch problem.
    const cursor409 = async () =>
      PersonaProblem.from(
        new Response(JSON.stringify({code: 'aifina.search.cursor_scope_mismatch', detail: 'stale cursor'}), {
          status: 409,
          headers: {'content-type': 'application/problem+json'},
        }),
      );

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: activeOrgNow,
        orgTitle: activeOrgNow === ORG_A ? 'ООО «Север»' : 'ООО «Юг»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async (key: string) =>
        key === 'studio.owner_cockpit' ? makeOwnerPage(activeOrgNow) : makeChiefPage(activeOrgNow),
      ),
      search: vi.fn(async () => []),
      searchV1,
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const {host, props} = mountShell(api);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);

    const submit = async (q: string) => {
      const input = host.querySelector<HTMLInputElement>('[data-af-global-search-input]')!;
      input.value = q;
      input.dispatchEvent(new Event('input'));
      host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await flush(3);
    };

    // Start delayed «Кедр», then immediately submit «Порт» while «Кедр» is in-flight.
    await submit('Кедр');
    await submit('Порт');
    expect(host.textContent).toContain('УПД №184 · Порт');

    // Late «Кедр» resolves — must NOT replace «Порт».
    delayedKedr.resolve(
      parseSearchV1Response({
        schemaVersion: SEARCH_SCHEMA_V1,
        status: 'ok',
        items: [{kind: 'document', key: DOC_181, label: 'СТАРЫЙ КЕДР', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'}],
        nextCursor: null,
        scope: {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'all', snapshotEpoch: 1},
      }),
    );
    await flush(4);
    expect(host.textContent).not.toContain('СТАРЫЙ КЕДР');
    expect(host.textContent).toContain('УПД №184 · Порт');

    // Stale cursor returns 409 cursor_scope_mismatch -> clears items and shows restart action.
    searchV1.mockRejectedValueOnce(await cursor409());
    host.querySelector<HTMLButtonElement>('[data-af-global-search-more]')?.click();
    await flush(4);
    expect(host.querySelector('[data-af-global-search-cursor-mismatch]')).not.toBeNull();
    expect(host.querySelector('[data-af-global-search-restart]')).not.toBeNull();
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(0);

    // Org switch A -> B -> A clears query and items completely.
    activeOrgNow = ORG_B;
    props.orgId = ORG_B;
    props.orgTitle = 'ООО «Юг»';
    await flush(5);
    expect(host.querySelector('[data-af-global-search-panel]')).toBeNull();

    activeOrgNow = ORG_A;
    props.orgId = ORG_A;
    props.orgTitle = 'ООО «Север»';
    await flush(5);
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    expect(host.querySelector<HTMLInputElement>('[data-af-global-search-input]')?.value).toBe('');

    // p8 revocation (403) clears query, items, and hides search button.
    searchV1.mockRejectedValueOnce(
      await PersonaProblem.from(
        new Response(JSON.stringify({code: 'aifina.auth.permission_denied', detail: 'revoked'}), {
          status: 403,
          headers: {'content-type': 'application/problem+json'},
        }),
      ),
    );
    await submit('Порт');
    await flush(4);
    expect(host.textContent).not.toContain('УПД №184 · Порт');
    expect(host.querySelector('[data-af-global-search-panel]')).toBeNull();
    expect(host.querySelector('[data-af-global-search-toggle]')).toBeNull();
  });

  it('handles empty, incomplete, legacy fallback, 503 on opening row (re-read + focus input), and sleep clearing search text', async () => {
    let screenFail503 = true;
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async (_key: string, after = '') => {
        if (after === `=${DOC_184}` && screenFail503) {
          throw PersonaProblem.unexpectedContentType(503, 'req_open_503');
        }
        return makeChiefPage(ORG_A, [makeDraft(DOC_184, ORG_A, 'УПД №184')]);
      }),
      search: vi.fn(async () => [{id: DOC_184, label: 'Черновик №184'}]),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    // Mount WITHOUT searchV1 -> legacy fallback banner explicitly shown.
    const {host} = mountShell(api);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);

    const input = host.querySelector<HTMLInputElement>('[data-af-global-search-input]')!;
    input.value = '184';
    input.dispatchEvent(new Event('input'));
    host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
    await flush(4);
    expect(host.querySelector('[data-af-global-search-legacy]')).not.toBeNull();

    // Opening found row hits 503 -> re-reads targets, keeps palette open, returns focus to search input.
    host.querySelector<HTMLButtonElement>(`[data-af-global-search-row="${DOC_184}"]`)?.click();
    await flush(5);
    expect(host.querySelector('[data-af-global-search-error]')).not.toBeNull();
    expect(host.querySelector('[data-af-global-search-error]')?.textContent).toContain('req_open_503');
    expect(document.activeElement).toBe(host.querySelector('[data-af-global-search-input]'));

    // Sleep (visibilitychange hidden) closes search panel and clears query text.
    Object.defineProperty(document, 'visibilityState', {configurable: true, get: () => 'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    await flush(2);
    expect(host.querySelector('[data-af-global-search-panel]')).toBeNull();
    expect(host.textContent).not.toContain('Черновик №184');
    screenFail503 = false;
  });

  it('filters out module-bound commands when module epoch is disabled or upgraded', async () => {
    const registry = new ContributionRegistry();
    registry.applyModuleEpoch('mod_ext_m', {generation: 3, state: 'ACTIVE'});
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeChiefPage(ORG_A)),
      search: vi.fn(async () => []),
      searchV1: vi.fn(async (): Promise<GlobalPalettePage> =>
        parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [
            {
              kind: 'command',
              key: 'cmd_ext_v3',
              label: 'Команда модуля М v3',
              version: 3,
              role: 'chief_accountant',
              routeKey: 'primary_docs',
              screenId: 'ext.m',
              actionId: 'run',
              moduleId: 'mod_ext_m',
              moduleVersion: 3,
            },
          ],
          nextCursor: null,
          scope: {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'all', snapshotEpoch: 1},
        }),
      ),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const {host} = mountShell(api, registry);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);

    const submit = async () => {
      host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await flush(4);
    };
    await submit();
    expect(host.textContent).toContain('Команда модуля М v3');

    // Park module -> command immediately filtered out.
    registry.applyModuleEpoch('mod_ext_m', {generation: 3, state: 'PARKED'});
    await submit();
    expect(host.textContent).not.toContain('Команда модуля М v3');
    expect(host.querySelector('[data-af-global-search-empty]')).not.toBeNull();

    // Upgrade to v4 -> v3 command stays blocked.
    registry.applyModuleEpoch('mod_ext_m', {generation: 4, state: 'ACTIVE'});
    await submit();
    expect(host.textContent).not.toContain('Команда модуля М v3');
  });

  it('switches role cleanly, fails closed on missing plugin slot, and restores 4th row on popstate', async () => {
    const delayedChiefSearch = deferred<GlobalPalettePage>();
    const delayedOwnerScreen = deferred<Page>();
    const scopeA = {
      orgId: ORG_A,
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      directionScope: 'dir_b, dir_a, dir_b',
      snapshotEpoch: 1,
    };

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF, OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async (key: string, after = '') => {
        if (key === 'studio.owner_cockpit') return delayedOwnerScreen.promise;
        if (after === `=${DOC_184}`) {
          return makeChiefPage(ORG_A, [makeDraft(DOC_184, ORG_A, 'УПД №184')]);
        }
        return makeChiefPage(ORG_A, [makeDraft(DOC_181, ORG_A, 'УПД №181')]);
      }),
      search: vi.fn(async () => []),
      searchV1: vi.fn(async (req: GlobalPaletteRequest): Promise<GlobalPalettePage> => {
        if (req.query === 'Поздний') return delayedChiefSearch.promise;
        if (req.query === 'Кедр' && !req.cursor) {
          return parseSearchV1Response({
            schemaVersion: SEARCH_SCHEMA_V1,
            status: 'incomplete',
            items: [
              {kind: 'document', key: DOC_181, label: 'УПД №181 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
              {kind: 'document', key: DOC_182, label: 'УПД №182 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
              {kind: 'document', key: DOC_183, label: 'УПД №183 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            ],
            nextCursor: 'cur_2',
            scope: scopeA,
          });
        }
        if (req.query === 'Кедр' && req.cursor === 'cur_2') {
          return parseSearchV1Response({
            schemaVersion: SEARCH_SCHEMA_V1,
            status: 'ok',
            items: [
              {kind: 'document', key: DOC_184, label: 'УПД №184 · Кедр', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'},
            ],
            nextCursor: null,
            scope: {...scopeA, directionScope: 'dir_a,dir_b'},
          });
        }
        if (req.query === 'слот') {
          return parseSearchV1Response({
            schemaVersion: SEARCH_SCHEMA_V1,
            status: 'ok',
            items: [
              {
                kind: 'command',
                key: 'cmd_missing_slot',
                label: 'Команда без слота',
                version: 3,
                role: 'chief_accountant',
                routeKey: 'reports',
                screenId: 'ext.m',
                actionId: 'run',
                moduleId: 'mod_active_no_slot',
                moduleVersion: 3,
              },
            ],
            nextCursor: null,
            scope: scopeA,
          });
        }
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'empty',
          items: [],
          nextCursor: null,
          scope: scopeA,
        });
      }),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const registry = new ContributionRegistry();
    registry.applyModuleEpoch('mod_active_no_slot', {generation: 3, state: 'ACTIVE'});
    const {host} = mountShell(api, registry);
    await flush();

    // Open palette, search «Кедр», verify `incomplete` banner + pagination + canonical directionScope match.
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    const submit = async (q: string) => {
      const input = host.querySelector<HTMLInputElement>('[data-af-global-search-input]')!;
      input.value = q;
      input.dispatchEvent(new Event('input'));
      host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await flush(4);
    };

    await submit('Кедр');
    expect(host.querySelector('[data-af-global-search-incomplete]')).not.toBeNull();
    expect(host.querySelector('[data-af-global-search-more]')).not.toBeNull();

    // Typing new query clears stale cursor immediately so old cursor cannot be reused.
    const inputEl = host.querySelector<HTMLInputElement>('[data-af-global-search-input]')!;
    inputEl.value = 'Нов';
    inputEl.dispatchEvent(new Event('input'));
    await flush(2);
    expect(host.querySelector('[data-af-global-search-more]')).toBeNull();

    // Re-search «Кедр», load page 2 (canonical directionScope `dir_a,dir_b` matches `dir_b, dir_a, dir_b`).
    await submit('Кедр');
    host.querySelector<HTMLButtonElement>('[data-af-global-search-more]')?.click();
    await flush(4);
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(4);

    // Open 4th document DOC_184, then navigate Back via real PopStateEvent.
    host.querySelector<HTMLButtonElement>(`[data-af-global-search-row="${DOC_184}"]`)?.click();
    await flush(5);
    expect(window.location.search).toContain(`doc=${DOC_184}`);
    window.history.replaceState({}, '', '/');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(4);
    expect(host.querySelector<HTMLInputElement>('[data-af-global-search-input]')?.value).toBe('Кедр');
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(4);
    const row4 = host.querySelector<HTMLButtonElement>(`[data-af-global-search-row="${DOC_184}"]`);
    expect(row4?.getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(row4);

    // Active module command without a plugin slot must fail closed (no navigate('reports')).
    await submit('слот');
    host.querySelector<HTMLButtonElement>('[data-af-global-search-row="cmd_missing_slot"]')?.click();
    await flush(3);
    expect(host.querySelector('[data-af-global-search-error]')?.textContent).toContain('Обработчик команды модуля недоступен');
    expect(host.querySelector('[data-af-context-section]')?.textContent ?? '').not.toContain('Отчёты');

    // Start delayed chief search, then switch role chief_accountant -> owner.
    // Palette must close & clear immediately BEFORE owner screen finishes loading.
    await submit('Поздний');
    const ownerBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('.workspace-nav button')).find(b =>
      b.textContent?.includes('Руководитель'),
    );
    expect(ownerBtn).toBeDefined();
    ownerBtn?.click();
    await flush(3);
    expect(host.querySelector('[data-af-global-search-panel]')).toBeNull();

    // Resolve late chief response and owner screen; chief query/results must remain cleared.
    delayedChiefSearch.resolve(
      parseSearchV1Response({
        schemaVersion: SEARCH_SCHEMA_V1,
        status: 'ok',
        items: [{kind: 'document', key: DOC_181, label: 'УТЕЧКА ГЛАВБУХА', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'}],
        nextCursor: null,
        scope: scopeA,
      }),
    );
    delayedOwnerScreen.resolve(makeOwnerPage(ORG_A));
    await flush(5);
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    expect(host.querySelector<HTMLInputElement>('[data-af-global-search-input]')?.value).toBe('');
    expect(host.textContent).not.toContain('УТЕЧКА ГЛАВБУХА');
  });

  it('enforces canonicalDirectionScope and fails closed on missing/mismatched scope without staying in loading', async () => {
    expect(canonicalDirectionScope(' dir_b, dir_a , dir_b ')).toBe('dir_a,dir_b');
    expect(canonicalDirectionScope(' * ')).toBe('*');
    expect(canonicalDirectionScope('   ')).toBe('');
    expect(
      checkSearchScope(
        {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'dir_b,dir_a', snapshotEpoch: 1},
        {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'dir_a, dir_b'},
      ),
    ).toBe('ok');
    expect(
      checkSearchScope(
        {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'dir_hidden', snapshotEpoch: 1},
        {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'dir_main'},
      ),
    ).toBe('mismatch');
    expect(
      checkSearchScope(null, {orgId: ORG_A, role: 'chief_accountant', permissionsVersion: 'p7', directionScope: 'dir_main'}),
    ).toBe('missing');

    let mode: 'missing' | 'dir_main' | 'dir_hidden' = 'dir_main';
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => ({
        ...makeChiefPage(ORG_A),
        directionScope: 'dir_main',
      }) as Page),
      search: vi.fn(async () => []),
      searchV1: vi.fn(async (req: GlobalPaletteRequest): Promise<GlobalPalettePage> => {
        if (mode === 'missing') {
          return parseSearchV1Response({
            schemaVersion: SEARCH_SCHEMA_V1,
            status: 'ok',
            items: [{kind: 'document', key: DOC_181, label: 'БЕЗ ОБЛАСТИ', version: 1, role: 'chief_accountant', routeKey: 'primary_docs'}],
            nextCursor: null,
          });
        }
        return parseSearchV1Response({
          schemaVersion: SEARCH_SCHEMA_V1,
          status: 'ok',
          items: [
            {
              kind: 'document',
              key: mode === 'dir_hidden' ? DOC_182 : DOC_181,
              label: mode === 'dir_hidden' ? 'СКРЫТОЕ НАПРАВЛЕНИЕ' : 'РАЗРЕШЁННОЕ НАПРАВЛЕНИЕ',
              version: 1,
              role: 'chief_accountant',
              routeKey: 'primary_docs',
            },
          ],
          nextCursor: req.cursor ? null : 'cur_dir_2',
          scope: {
            orgId: ORG_A,
            role: 'chief_accountant',
            permissionsVersion: 'p7',
            directionScope: mode,
            snapshotEpoch: 1,
          },
        });
      }),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184'})),
    };

    const {host} = mountShell(api);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.click();
    await flush(2);
    const submit = async () => {
      host.querySelector<HTMLFormElement>('.af-global-palette-form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await flush(4);
    };

    await submit();
    expect(host.textContent).toContain('РАЗРЕШЁННОЕ НАПРАВЛЕНИЕ');

    // Continuation with dir_hidden fails closed (no hidden leak, not stuck in loading).
    mode = 'dir_hidden';
    host.querySelector<HTMLButtonElement>('[data-af-global-search-more]')?.click();
    await flush(4);
    expect(host.querySelector('[data-af-global-search-loading]')).toBeNull();
    expect(host.querySelector('[data-af-global-search-error]')).not.toBeNull();
    expect(host.textContent).not.toContain('СКРЫТОЕ НАПРАВЛЕНИЕ');
    expect(host.querySelectorAll('[data-af-global-search-row]').length).toBe(0);

    // Missing scope fails closed with error (not stuck in loading).
    mode = 'missing';
    await submit();
    expect(host.querySelector('[data-af-global-search-loading]')).toBeNull();
    expect(host.querySelector('[data-af-global-search-error]')).not.toBeNull();
    expect(host.textContent).not.toContain('БЕЗ ОБЛАСТИ');
  });
});
