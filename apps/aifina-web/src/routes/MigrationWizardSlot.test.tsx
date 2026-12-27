// @vitest-environment happy-dom
import {act, createRoot} from '../frameTest';
import {afterEach, describe, expect, it, vi} from 'vitest';
import schema from '../generated/schemas/wizard.json';
import {
  MigrationWizardSlot,
  classifyBatchPageResponse,
  clearPersistedMigration,
  loadPersistedMigration,
} from './MigrationWizardSlot';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const BATCH_A = 'bat_01J00000000000000000000016';
const BATCH_B = 'bat_01J00000000000000000000099';

function osvRow(id: string, account: string) {
  return {
    id,
    raw: JSON.stringify({
      role: 'CONTROL_OSV',
      account,
      balances: {closing: [{minor: '10000', currency: 'RUB'}, {minor: '0', currency: 'RUB'}]},
    }),
  };
}

afterEach(() => {
  sessionStorage.clear();
  clearPersistedMigration(ORG_A);
  clearPersistedMigration(ORG_B);
  window.history.replaceState({}, '', '/');
  vi.unstubAllGlobals();
});

it('loads the D73 schema and reads a document difference through its declared route', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json(schema))
    .mockResolvedValueOnce(Response.json({difference: {minor: '0', currency: 'RUB'}}));
  vi.stubGlobal('fetch', fetch);
  const host = document.createElement('div');
  const root = createRoot(host);
  const click = async (label: string) => {
    const button = Array.from(host.querySelectorAll('button')).find(b => b.textContent === label);
    expect(button).toBeDefined();
    await act(async () => button!.click());
  };
  try {
    await act(async () => root.render(<MigrationWizardSlot/>));
    expect(host.querySelector('h1')?.textContent).toBe('D73 migration');
    await click('Confirm account mappings');
    expect(host.querySelector('textarea')?.value).toContain('"mappings"');
    await click('Parallel run differences');
    await act(async () => host.querySelector('form')?.dispatchEvent(new Event('submit', {bubbles: true})));
    expect(fetch.mock.calls[1]?.[0]).toBe('/api/v1/migration/diff');
    expect(host.querySelector('pre')?.textContent).toContain('"minor": "0"');
  } finally {
    await act(async () => root.unmount());
  }
});

describe('A15b migration wizard resume, access re-check, and empty vs end-of-feed', () => {
  it('distinguishes empty response, has_more, end_of_feed, inconsistent cursor, and batch mismatch', () => {
    expect(classifyBatchPageResponse({batchId: BATCH_A, rows: [], after: null}, BATCH_A, null, 0)).toMatchObject({
      feedStatus: 'empty_response',
    });
    expect(classifyBatchPageResponse({batchId: BATCH_A, rows: [osvRow('r1', '51')], after: 'r1'}, BATCH_A, null, 0)).toMatchObject({
      feedStatus: 'has_more',
      after: 'r1',
      accounts: ['51'],
    });
    expect(classifyBatchPageResponse({batchId: BATCH_A, rows: [], after: null}, BATCH_A, 'r1', 500)).toMatchObject({
      feedStatus: 'end_of_feed',
    });
    expect(classifyBatchPageResponse({batchId: BATCH_A, rows: [osvRow('r2', '60')], after: null}, BATCH_A, 'r1', 500)).toMatchObject({
      feedStatus: 'end_of_feed',
    });
    expect(classifyBatchPageResponse({batchId: BATCH_A, rows: [osvRow('r1', '51')], after: 'r1'}, BATCH_A, 'r1', 500)).toMatchObject({
      feedStatus: 'inconsistent_cursor',
    });
    expect(classifyBatchPageResponse({batchId: BATCH_B, rows: [osvRow('r1', '51')], after: null}, BATCH_A, null, 0)).toMatchObject({
      mismatch: true,
    });
  });

  it('F16: shows missing required file, resumes batch after reload with 1 saved edit and non-empty after, focuses first gap, and keeps workspace gate closed', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>()
      // Mount 1: server rejects missing CONTROL_OSV.
      .mockResolvedValueOnce(Response.json(schema))
      .mockResolvedValueOnce(Response.json(
        {
          code: 'aifina.validation.invalid_payload',
          violations: [{field: 'CONTROL_OSV', code: 'missing_required_role', message: 'missing accounting donor role: CONTROL_OSV'}],
        },
        {status: 422, headers: {'Content-Type': 'application/problem+json'}},
      ))
      // User retries after supplementing package -> returns partial page with non-empty `after`.
      .mockResolvedValueOnce(Response.json({
        data: {
          batchId: BATCH_A,
          rows: [osvRow('row_001', '51'), osvRow('row_002', '60')],
          after: 'row_500',
        },
      }))
      // Mount 2 (reload): re-verifies right on mount with same batchId.
      .mockResolvedValueOnce(Response.json(schema))
      .mockResolvedValueOnce(Response.json({
        data: {
          batchId: BATCH_A,
          rows: [osvRow('row_001', '51'), osvRow('row_002', '60')],
          after: 'row_500',
        },
      }));
    vi.stubGlobal('fetch', fetch);

    const host = document.createElement('div');
    document.body.append(host);
    const root1 = createRoot(host);
    try {
      await act(async () => root1.render(<MigrationWizardSlot orgId={ORG_A} initialBatchId={BATCH_A}/>));
      // 1) Missing file alert shown with stop reason for F36-45 and workspace gate closed.
      await vi.waitFor(() => expect(host.querySelector('[data-af-migration-missing-files]')).toBeTruthy());
      expect(host.querySelector('[data-af-migration-missing-files]')?.getAttribute('data-af-migration-missing-files')).toContain('CONTROL_OSV');
      expect(host.querySelector('[data-af-migration-stop="1"]')?.textContent).toContain('F36–45');
      expect(host.querySelector<HTMLButtonElement>('[data-af-migration-enter-workspace]')?.disabled).toBe(true);

      // 2) Supplemented package re-check returns partial page with non-empty after.
      await act(async () => host.querySelector<HTMLButtonElement>('[data-af-migration-recheck]')!.click());
      await vi.waitFor(() => expect(host.querySelector('[data-af-migration-feed-status]')?.getAttribute('data-af-migration-feed-status')).toBe('has_more'));
      expect(host.textContent).toContain('after=row_500');
      expect(host.querySelector('[data-af-migration-missing-files]')).toBeNull();

      // 3) Save ONLY account 51 mapping edit; account 60 classes remain empty.
      const src51 = host.querySelector<HTMLInputElement>('[data-af-mapping-source="51"]')!;
      const tgt51 = host.querySelector<HTMLInputElement>('[data-af-mapping-target-class="51"]')!;
      await act(async () => {
        src51.value = 'CurrentAsset';
        src51.dispatchEvent(new Event('input'));
        tgt51.value = 'CurrentAsset';
        tgt51.dispatchEvent(new Event('input'));
      });
      expect(host.querySelector<HTMLInputElement>('[data-af-mapping-source="60"]')?.value).toBe('');
      expect(host.querySelector<HTMLInputElement>('[data-af-mapping-target-class="60"]')?.value).toBe('');
    } finally {
      await act(async () => root1.unmount());
    }

    // 4) Reload into a fresh mount (URL carries batchId) -> re-checks access and restores edit + gap!
    const root2 = createRoot(host);
    try {
      await act(async () => root2.render(<MigrationWizardSlot orgId={ORG_A}/>));
      await vi.waitFor(() => expect(host.querySelector('[data-af-migration-batch-id]')?.getAttribute('data-af-migration-batch-id')).toBe(BATCH_A));
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('[data-af-mapping-source="51"]')?.value).toBe('CurrentAsset'));
      expect(host.querySelector<HTMLInputElement>('[data-af-mapping-target-class="51"]')?.value).toBe('CurrentAsset');
      expect(host.querySelector<HTMLInputElement>('[data-af-mapping-source="60"]')?.value).toBe('');
      expect(host.querySelector('[data-af-migration-feed-status]')?.getAttribute('data-af-migration-feed-status')).toBe('has_more');
      expect(host.querySelector('[data-af-migration-first-gap]')?.getAttribute('data-af-migration-first-gap')).toBe('60');

      // Clicking "Продолжить" moves to confirm and focuses first empty gap (account 60 sourceClass).
      await act(async () => host.querySelector<HTMLButtonElement>('[data-af-migration-continue]')!.click());
      await vi.waitFor(() => expect(document.activeElement?.getAttribute('data-af-mapping-source')).toBe('60'));
      // Workspace transition remains strictly closed until F42 + separate profile decision.
      expect(host.querySelector<HTMLButtonElement>('[data-af-migration-enter-workspace]')?.disabled).toBe(true);
      expect(host.querySelector('[data-af-migration-workspace-gate="closed"]')).toBeTruthy();

      // Verify persisted resume state is scoped to ORG_A and invisible to ORG_B.
      expect(loadPersistedMigration(ORG_B)).toBeNull();
    } finally {
      await act(async () => root2.unmount());
      host.remove();
    }
  });

  it('closes foreign/unauthorized batch on 403 and preserves saved run/edits on transient 503', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>()
      // 403 for foreign batch
      .mockResolvedValueOnce(Response.json(schema))
      .mockResolvedValueOnce(Response.json(
        {code: 'aifina.auth.permission_denied'},
        {status: 403, headers: {'Content-Type': 'application/problem+json', 'X-Request-Id': 'req_mig_403'}},
      ))
      // 503 for ORG_A retry preserves saved state
      .mockResolvedValueOnce(Response.json(schema))
      .mockResolvedValueOnce(Response.json(
        {code: 'aifina.infra.upstream_unavailable'},
        {status: 503, headers: {'Content-Type': 'application/problem+json'}},
      ));
    vi.stubGlobal('fetch', fetch);

    // Seed saved edit in ORG_A for BATCH_A
    sessionStorage.setItem(`aifina:migration-wizard:${ORG_A}`, JSON.stringify({
      orgId: ORG_A,
      batchId: BATCH_A,
      runId: 'mig_01J00000000000000000000016',
      donorId: 'src_01J00000000000000000000016',
      step: 'confirm',
      after: 'row_500',
      feedStatus: 'has_more',
      loadedRowCount: 2,
      accounts: ['51', '60'],
      savedEdits: {'51': {target: '51', sourceClass: 'CurrentAsset', targetClass: 'CurrentAsset'}},
      missingFiles: [],
      lastStopReason: '',
      reconciliationPassed: false,
      profileDecisionApproved: false,
    }));

    const host = document.createElement('div');
    document.body.append(host);
    // 1) ORG_B tries to open foreign BATCH_A via URL -> 403 closes batch immediately.
    const rootB = createRoot(host);
    try {
      await act(async () => rootB.render(<MigrationWizardSlot orgId={ORG_B} initialBatchId={BATCH_A}/>));
      await vi.waitFor(() => expect(host.querySelector('[data-af-migration-feed-status]')?.getAttribute('data-af-migration-feed-status')).toBe('forbidden'));
      expect(host.querySelector('[data-af-migration-stop="1"]')?.textContent).toContain('req_mig_403');
      expect(host.querySelector('[data-af-migration-mappings]')).toBeNull();
      expect(host.querySelector<HTMLButtonElement>('[data-af-migration-enter-workspace]')?.disabled).toBe(true);
    } finally {
      await act(async () => rootB.unmount());
    }

    // 2) ORG_A reloads while backend returns 503 -> saved edit for account 51 is NOT wiped.
    const rootA = createRoot(host);
    try {
      await act(async () => rootA.render(<MigrationWizardSlot orgId={ORG_A} initialBatchId={BATCH_A}/>));
      await vi.waitFor(() => expect(host.querySelector('[data-af-migration-feed-status]')?.getAttribute('data-af-migration-feed-status')).toBe('error'));
      expect(host.querySelector<HTMLInputElement>('[data-af-mapping-source="51"]')?.value).toBe('CurrentAsset');
      expect(host.querySelector('[data-af-migration-stop="1"]')?.textContent).toContain('F36–45');
      expect(host.querySelector<HTMLButtonElement>('[data-af-migration-enter-workspace]')?.disabled).toBe(true);
    } finally {
      await act(async () => rootA.unmount());
      host.remove();
    }
  });
});
