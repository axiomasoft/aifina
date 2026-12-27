// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfHoldingConsolidationPanel } from './AfHoldingConsolidationPanel';
import {
  HOLDING_CLIENT_VERSION,
  HOLDING_CONSOLIDATED_PATH,
  createHoldingConsolidationController,
  createHttpHoldingTransport,
  parseHoldingConsolidatedEnvelope,
  readHoldingRoute,
  writeHoldingRoute,
  type HoldingConsolidatedEnvelope,
  type HoldingContextScope,
  type HoldingQueryInput,
  type HoldingTransportPort,
} from './holdingConsolidation';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const USD = 'USD' as CurrencyCode;
const money = (minor: string, currency: CurrencyCode): MoneyDto => ({
  minor: minor as MoneyDto['minor'],
  currency,
});

const CFO_FULL_A: HoldingContextScope = {
  orgId: 'org_a',
  actorId: 'usr_cfo',
  roleId: 'cfo',
  policyEpoch: 7,
  allowedDirections: ['*'],
  canRead: true,
};

const CFO_DIR_A: HoldingContextScope = {
  ...CFO_FULL_A,
  policyEpoch: 8,
  allowedDirections: ['dir_a'],
};

const ORG_B: HoldingContextScope = {
  ...CFO_FULL_A,
  orgId: 'org_b',
};

function makeZ141Envelope(
  input: HoldingQueryInput,
  opts?: {
    withUsd?: boolean;
    unknownCurrency?: boolean;
    disputedPair?: boolean;
    incompleteRead?: boolean;
    restricted?: boolean;
    empty?: HoldingConsolidatedEnvelope['scope']['emptyKind'];
    policyEpoch?: number;
  },
): HoldingConsolidatedEnvelope {
  const isRestricted = opts?.restricted ?? false;
  const isIncomplete =
    Boolean(opts?.unknownCurrency || opts?.disputedPair || opts?.incompleteRead || isRestricted);
  const reason = opts?.unknownCurrency
    ? 'unknown_currency'
    : opts?.disputedPair
      ? 'elimination_disputed'
      : opts?.incompleteRead
        ? 'incomplete_read'
        : isRestricted
          ? 'permission_revoked'
          : null;

  const emptyKind = opts?.empty ?? 'not_empty';
  const currencies: Record<string, HoldingConsolidatedEnvelope['currencies'][string]> = {};
  if (emptyKind === 'not_empty') {
    currencies['RUB'] = {
      complete: !isIncomplete,
      preElimTotal: isIncomplete ? null : money('105000', RUB),
      elimTotal: isIncomplete ? null : money('-3000', RUB),
      consolidatedTotal: isIncomplete ? null : money('102000', RUB),
      rollupCubeMatched: !isIncomplete,
      incompleteReason: reason,
    };
    if (opts?.withUsd && !isRestricted) {
      currencies['USD'] = {
        complete: !isIncomplete,
        preElimTotal: isIncomplete ? null : money('700', USD),
        elimTotal: isIncomplete ? null : money('0', USD),
        consolidatedTotal: isIncomplete ? null : money('700', USD),
        rollupCubeMatched: !isIncomplete,
        incompleteReason: reason,
      };
    }
  }
  const hasUsdOnlySingle = Boolean(emptyKind === 'not_empty' && !opts?.withUsd && !isIncomplete);
  const rows =
    emptyKind !== 'not_empty'
      ? []
      : [
          {
            lineId: input.cursor ? 'doc_101' : 'doc_001',
            orgId: 'org_a',
            occurredOn: '2026-03-10',
            directionId: 'dir_a',
            amount: money(input.cursor ? '5000' : '1000', RUB),
            position: input.cursor ? 101 : 1,
          },
          ...(input.pageSize >= 100 && !input.cursor
            ? [
                {
                  lineId: 'doc_101',
                  orgId: 'org_a',
                  occurredOn: '2026-03-15',
                  directionId: 'dir_a',
                  amount: money('5000', RUB),
                  position: 101,
                },
              ]
            : []),
        ];
  return {
    contractVersion: '1',
    envelopeKind: 'read_group_result',
    viewKey: 'holding.consolidated',
    postingPeriod: input.postingPeriod,
    grouping: input.grouping,
    asOfDate: '2026-03-31',
    policyEpoch: opts?.policyEpoch ?? (isRestricted ? 8 : 7),
    attemptKey: input.attemptKey,
    lastConfirmedVersion: input.lastConfirmedVersion ?? null,
    scope: {
      period: input.postingPeriod,
      snapshotId: input.snapshotId ?? 'snap_z141',
      asOfDate: '2026-03-31',
      cursor: emptyKind === 'not_empty' && !input.cursor && input.pageSize < 101 ? 'cur_p1' : null,
      cursorValid: true,
      complete: emptyKind === 'forbidden' ? false : !isIncomplete,
      restrictedScope: isRestricted || emptyKind === 'forbidden',
      emptyKind,
      reason: emptyKind === 'forbidden' ? 'permission_revoked' : reason,
      ...(input.directionId ? { directionIds: [input.directionId] } : {}),
    },
    ignoredSubtotalCount: emptyKind === 'not_empty' ? 1 : 0,
    deduplicatedPairCount: emptyKind === 'not_empty' ? 1 : 0,
    explainedExclusions:
      emptyKind === 'not_empty'
        ? [{ orgId: 'org_c', reason: 'outside_consolidation_perimeter', basis: 'board_policy' }]
        : [],
    includedCompanies:
      emptyKind === 'not_empty'
        ? isRestricted
          ? [{ orgId: 'org_a', title: 'Компания A' }]
          : [
              { orgId: 'org_a', title: 'Компания A' },
              { orgId: 'org_b', title: 'Компания B' },
            ]
        : [],
    currencies,
    pairs:
      emptyKind === 'not_empty' && !isRestricted
        ? {
            pair_001: {
              pairId: 'pair_001',
              memberA: 'org_a',
              memberB: 'org_b',
              currency: RUB,
              adjustment: money('-3000', RUB),
              status: 'MATCHED_EXACT',
              sourceBookmarks: [{ lineId: 'doc_101', position: 101, pageNumber: 2 }],
            },
          }
        : {},
    rows,
    mgmtTotal: hasUsdOnlySingle ? money('105000', RUB) : null,
    elimTotal: hasUsdOnlySingle ? money('-3000', RUB) : null,
    consolidatedTotal: hasUsdOnlySingle ? money('102000', RUB) : null,
    reconciliationDigest: !isIncomplete && emptyKind === 'not_empty' ? 'dig_z141_rub_usd' : null,
    hint: isIncomplete ? 'Запросите новый снимок.' : undefined,
  };
}

let mountedCleanup: (() => void) | null = null;
afterEach(() => {
  mountedCleanup?.();
  mountedCleanup = null;
});

function mountPanel(
  transport: HoldingTransportPort,
  scope: HoldingContextScope = CFO_FULL_A,
) {
  const root = document.createElement('div');
  document.body.appendChild(root);
  const ctrl = createHoldingConsolidationController(transport, scope);
  const app = createApp({
    render: () =>
      h(AfHoldingConsolidationPanel, {
        controller: ctrl,
        allowedDirections: ['*', 'dir_a'],
      }),
  });
  app.mount(root);
  mountedCleanup = () => {
    app.unmount();
    root.remove();
  };
  return { root, ctrl };
}

describe('B53b holding consolidation panel (Z141..Z143 + negative transitions)', () => {
  it('Z141: shows 105000/102000 independent of pageSize, opens pair and returns focus to line 101', async () => {
    const { root, ctrl } = mountPanel({
      readConsolidated: async (_scope, input) => makeZ141Envelope(input),
    });

    root.querySelector<HTMLButtonElement>('[data-af-holding-open]')?.click();
    await nextTick();
    await nextTick();

    const rubCard = (root.querySelector('[data-af-holding-currency="RUB"]')?.textContent ?? '').replace(/\u00a0/g, ' ');
    expect(rubCard).toContain('1 050,00 RUB');
    expect(rubCard).toContain('1 020,00 RUB');
    expect(root.textContent).toContain('Игнорировано подытогов: 1');

    // Change page size to 50 and confirm identical grand total & digest.
    const ps = root.querySelector<HTMLSelectElement>('[data-af-holding-page-size]');
    expect(ps).not.toBeNull();
    if (ps) {
      ps.value = '50';
      ps.dispatchEvent(new Event('change'));
    }
    await nextTick();
    await nextTick();
    expect(ctrl.lastConfirmedVersion.value).toBe('dig_z141_rub_usd');
    expect((root.querySelector('[data-af-holding-currency-total="RUB"]')?.textContent ?? '').replace(/\u00a0/g, ' ')).toContain('1 020,00 RUB');

    // Switch to page 2, open pair, return to line 101.
    root.querySelector<HTMLButtonElement>('[data-af-holding-pair-open="pair_001"]')?.click();
    await nextTick();
    expect(root.querySelector('[data-af-holding-pair-detail="pair_001"]')).not.toBeNull();

    await ctrl.openComposition({ cursor: 'cur_p1', snapshotId: 'snap_z141' });
    await nextTick();
    ctrl.openPair('pair_001');
    await nextTick();
    root.querySelector<HTMLButtonElement>('[data-af-holding-return-line="doc_101"]')?.click();
    await nextTick();
    await nextTick();
    expect(document.activeElement?.getAttribute('data-af-holding-line')).toBe('doc_101');
  });

  it('Z142: separates RUB/USD, explains C exclusion, withholds total on missing currency/dispute/incomplete, no RUB on empty', async () => {
    const mode = { value: 'mc' as 'mc' | 'unknown' | 'disputed' | 'incomplete' | 'empty' };
    const { root, ctrl } = mountPanel({
      readConsolidated: async (_scope, input) => {
        if (mode.value === 'mc') return makeZ141Envelope(input, { withUsd: true });
        if (mode.value === 'unknown') return makeZ141Envelope(input, { unknownCurrency: true });
        if (mode.value === 'disputed') return makeZ141Envelope(input, { disputedPair: true });
        if (mode.value === 'incomplete') return makeZ141Envelope(input, { incompleteRead: true });
        return makeZ141Envelope(input, { empty: 'confirmed_empty' });
      },
    });

    await ctrl.openComposition();
    await nextTick();
    expect((root.querySelector('[data-af-holding-currency="RUB"]')?.textContent ?? '').replace(/\u00a0/g, ' ')).toContain('1 020,00 RUB');
    expect((root.querySelector('[data-af-holding-currency="USD"]')?.textContent ?? '').replace(/\u00a0/g, ' ')).toContain('7,00 USD');
    expect(root.querySelector('[data-af-holding-exclusion="org_c"]')?.textContent).toContain('board_policy');

    for (const nextMode of ['unknown', 'disputed', 'incomplete'] as const) {
      mode.value = nextMode;
      await ctrl.openComposition();
      await nextTick();
      expect(root.querySelector('[data-af-holding-incomplete]')).not.toBeNull();
      expect(root.querySelector('[data-af-holding-currency-total="RUB"]')?.textContent).toContain('—');
    }

    mode.value = 'empty';
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-confirmed-empty]')).not.toBeNull();
    expect(root.querySelector('[data-af-holding-currency="RUB"]')).toBeNull();
  });

  it('Z143: closes disclosure on revocation, hides B, separates forbidden vs empty, restores after fresh snapshot', async () => {
    let phase: 'full' | 'revoked_cursor' | 'dir_a' | 'forbidden' | 'empty' | 'restored' = 'full';
    const { root, ctrl } = mountPanel({
      readConsolidated: async (_scope, input) => {
        if (phase === 'revoked_cursor') {
          throw {
            status: 409,
            code: 'ERR_CURSOR_EPOCH_CHANGED',
            message: 'Курсор недействителен после отзыва B.',
            retryable: true,
            hint: 'Запросите новый снимок.',
          };
        }
        if (phase === 'dir_a') return makeZ141Envelope(input, { restricted: true });
        if (phase === 'forbidden') return makeZ141Envelope(input, { empty: 'forbidden', policyEpoch: 8 });
        if (phase === 'empty') return makeZ141Envelope(input, { empty: 'confirmed_empty', policyEpoch: 8 });
        return makeZ141Envelope(input, { withUsd: true, policyEpoch: phase === 'restored' ? 8 : 7 });
      },
    });

    await ctrl.openComposition();
    await nextTick();
    expect(root.textContent).toContain('Компания B');

    phase = 'revoked_cursor';
    await ctrl.openComposition({ cursor: 'cur_p1', snapshotId: 'snap_z141' });
    await nextTick();
    expect(root.querySelector('[data-af-holding-error-code="ERR_CURSOR_EPOCH_CHANGED"]')).not.toBeNull();
    expect(root.textContent).not.toContain('Компания B');

    ctrl.setScope(CFO_DIR_A);
    phase = 'dir_a';
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-restricted]')).not.toBeNull();
    expect(root.textContent).not.toContain('Компания B');
    expect(root.querySelector('[data-af-holding-currency-total="RUB"]')?.textContent).toContain('—');

    phase = 'forbidden';
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-forbidden]')).not.toBeNull();
    expect(root.querySelector('[data-af-holding-confirmed-empty]')).toBeNull();

    phase = 'empty';
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-confirmed-empty]')).not.toBeNull();
    expect(root.querySelector('[data-af-holding-forbidden]')).toBeNull();

    phase = 'restored';
    await ctrl.refreshNewSnapshot();
    await nextTick();
    expect(root.textContent).toContain('Компания B');
  });

  it('handles direct link refresh, session expiry focus return inside org A, org switch isolation, 501 gap, and rollback', async () => {
    const qs = writeHoldingRoute('', {
      period: '2026-03',
      direction: 'dir_a',
      lineId: 'doc_101',
      pageSize: 100,
    });
    const parsed = readHoldingRoute(qs);
    expect(parsed.lineId).toBe('doc_101');
    expect(readHoldingRoute('%E0%A4%A').period).toBe('');

    let serverErr: { status: number; code: string; message: string; retryable: boolean; supportedServerEntry?: string } | null = null;
    const { root, ctrl } = mountPanel({
      readConsolidated: async (_scope, input) => {
        if (serverErr) throw serverErr;
        return makeZ141Envelope(input);
      },
    });
    ctrl.restoreFromRoute(parsed);
    await ctrl.openComposition();
    await nextTick();
    await nextTick();
    expect(document.activeElement?.getAttribute('data-af-holding-line')).toBe('doc_101');

    // Rollback strips totals while preserving scope controls.
    ctrl.applyRollback();
    await nextTick();
    expect(root.querySelector('[data-af-holding-incomplete]')?.textContent).toContain('откат маршрута');
    expect(root.querySelector('[data-af-holding-currency-total="RUB"]')?.textContent).toContain('—');

    // 501 missing perimeter never renders empty report.
    serverErr = {
      status: 501,
      code: 'aifina.holding.perimeter_unavailable',
      message: 'Профиль не предоставляет периметр консолидации.',
      retryable: false,
      supportedServerEntry: 'POST /api/v1/reports/holding/consolidated',
    };
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-supported-entry]')?.textContent).toContain(
      'POST /api/v1/reports/holding/consolidated',
    );

    // 403 / 503 negative transitions.
    serverErr = { status: 403, code: 'aifina.auth.permission_denied', message: 'Запрещено', retryable: false };
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-error-code="aifina.auth.permission_denied"]')).not.toBeNull();

    serverErr = { status: 503, code: 'aifina.transport.unavailable', message: 'Сервис недоступен', retryable: true };
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-error-code="aifina.transport.unavailable"]')).not.toBeNull();

    // Session expiry retains focus bookmark for org A, cleared when switching to org B.
    serverErr = null;
    await ctrl.openComposition();
    await nextTick();
    ctrl.returnToLine('doc_101');
    await nextTick();
    ctrl.handleSessionExpired();
    await nextTick();
    expect(root.querySelector('[data-af-holding-session-expired]')).not.toBeNull();
    expect(ctrl.pendingFocus.value?.orgId).toBe('org_a');
    expect(ctrl.pendingFocus.value?.lineId).toBe('doc_101');

    // Re-auth within org A restores focus to line 101.
    await ctrl.openComposition();
    await nextTick();
    await nextTick();
    expect(document.activeElement?.getAttribute('data-af-holding-line')).toBe('doc_101');

    ctrl.setScope(ORG_B);
    await nextTick();
    expect(ctrl.pendingFocus.value).toBeNull();
    expect(ctrl.activeLineId.value).toBe('');
  });

  it('B53B-02: renders asOfDate and active direction, closes disclosure when allowedDirections narrows without epoch change, and blocks unauthorized pendingFocus', async () => {
    const startScope: HoldingContextScope = {
      ...CFO_FULL_A,
      allowedDirections: ['dir_a', 'dir_b'],
    };
    const { root, ctrl } = mountPanel(
      {
        readConsolidated: async (_scope, input) => makeZ141Envelope(input),
      },
      startScope,
    );

    ctrl.direction.value = 'dir_b';
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-as-of-date]')?.textContent).toContain('2026-03-31');
    expect(root.querySelector('[data-af-holding-active-direction]')?.textContent).toContain('dir_b');
    expect(root.querySelector('[data-af-holding-period-value]')?.textContent).toContain('2026-03');

    ctrl.returnToLine('doc_101');
    expect(ctrl.pendingFocus.value?.direction).toBe('dir_b');

    // Narrow allowedDirections without changing policyEpoch: disclosure & unauthorized focus MUST clear.
    ctrl.setScope({
      ...startScope,
      allowedDirections: ['dir_a'],
    });
    await nextTick();
    expect(ctrl.viewState.value.kind).toBe('idle');
    expect(ctrl.direction.value).toBe('');
    expect(ctrl.pendingFocus.value).toBeNull();
    expect(ctrl.activeLineId.value).toBe('');

    // Restoring route pointing at revoked direction keeps direction so openComposition returns 403, without storing pendingFocus.
    ctrl.restoreFromRoute({
      period: '2026-03',
      direction: 'dir_b',
      snapshotId: '',
      lineId: 'doc_101',
      pairId: 'pair_001',
      pageSize: 100,
    });
    expect(ctrl.pendingFocus.value).toBeNull();
    await ctrl.openComposition();
    await nextTick();
    expect(root.querySelector('[data-af-holding-error-code="aifina.auth.direction_denied"]')).not.toBeNull();

    // Preserves pendingFocus when session expires & re-auth keeps the same allowed direction.
    ctrl.direction.value = 'dir_a';
    await ctrl.openComposition();
    await nextTick();
    ctrl.returnToLine('doc_101');
    ctrl.handleSessionExpired();
    const recoveryStart = performance.now();
    ctrl.setScope({
      ...startScope,
      allowedDirections: ['dir_a', 'dir_c'],
    });
    const recoverySecs = (performance.now() - recoveryStart) / 1000;
    expect(ctrl.pendingFocus.value?.direction).toBe('dir_a');
    expect(ctrl.activeLineId.value).toBe('doc_101');
    expect(recoverySecs).toBeGreaterThanOrEqual(0);
    console.log(`B53B_DIR_RECOVERY_SECS=${recoverySecs.toFixed(6)}`);
  });

  it('HTTP transport sends B52a v1 contract headers/body, parses optional includedCompanies, clears incomplete totals, and maps errors', async () => {
    let capturedUrl = '';
    let capturedInit: RequestInit | undefined;
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      capturedUrl = String(input);
      capturedInit = init;
      return new Response(
        JSON.stringify({
          contractVersion: '1',
          envelopeKind: 'read_group_result',
          viewKey: 'holding.consolidated',
          postingPeriod: '2026-03',
          grouping: 'ROLLUP',
          policyEpoch: 7,
          attemptKey: 'att_http_1',
          lastConfirmedVersion: null,
          scope: {
            directionIds: ['dir_a'],
            period: '2026-03',
            snapshotId: 'snap_http_1',
            asOfDate: '2026-03-31',
            cursor: null,
            cursorValid: true,
            complete: true,
            restrictedScope: false,
            emptyKind: 'not_empty',
            reason: null,
          },
          ignoredSubtotalCount: 1,
          deduplicatedPairCount: 0,
          explainedExclusions: [{ orgId: 'org_c', reason: 'out_of_perimeter', basis: 'board' }],
          // B52a/B52b wire envelope omits includedCompanies — parser MUST accept cleanly.
          currencies: {
            RUB: {
              complete: true,
              preElimTotal: { minor: '105000', currency: 'RUB' },
              elimTotal: { minor: '-3000', currency: 'RUB' },
              consolidatedTotal: { minor: '102000', currency: 'RUB' },
              rollupCubeMatched: true,
              incompleteReason: null,
            },
          },
          rows: [
            {
              lineId: 'doc_101',
              orgId: 'org_a',
              occurredOn: '2026-03-15',
              directionId: 'dir_a',
              amount: { minor: '5000', currency: 'RUB' },
              position: 101,
            },
          ],
          mgmtTotal: { minor: '105000', currency: 'RUB' },
          elimTotal: { minor: '-3000', currency: 'RUB' },
          consolidatedTotal: { minor: '102000', currency: 'RUB' },
          reconciliationDigest: 'dig_http_1',
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    });

    const http = createHttpHoldingTransport();
    const env = await http.readConsolidated(CFO_FULL_A, {
      postingPeriod: '2026-03',
      grouping: 'ROLLUP',
      pageSize: 100,
      directionId: 'dir_a',
      directionIds: ['dir_a'],
      attemptKey: 'att_http_1',
      lastConfirmedVersion: 'dig_prev',
    });

    expect(capturedUrl).toBe(HOLDING_CONSOLIDATED_PATH);
    const hdrs = new Headers(capturedInit?.headers);
    expect(hdrs.get('X-Aifina-Org-Id')).toBe('org_a');
    expect(hdrs.get('X-Aifina-Client-Version')).toBe(HOLDING_CLIENT_VERSION);
    expect(hdrs.get('Idempotency-Key')).toBe('att_http_1');
    const sentBody = JSON.parse(String(capturedInit?.body ?? '{}')) as Record<string, unknown>;
    expect(sentBody['clientVersion']).toBe('1.0');
    expect(sentBody['supportsCompleteness']).toBe(true);
    expect(sentBody['supportsMultiCurrency']).toBe(true);
    expect(sentBody['directionId']).toBe('dir_a');
    expect(sentBody['directionIds']).toEqual(['dir_a']);
    expect(sentBody['lastConfirmedVersion']).toBe('dig_prev');
    expect(env.includedCompanies).toBeUndefined();
    expect(env.scope.asOfDate).toBe('2026-03-31');
    expect(env.scope.directionIds).toEqual(['dir_a']);
    expect(env.currencies['RUB']?.consolidatedTotal?.minor).toBe('102000');

    // String[] includedCompanies and fail-closed stripping when incomplete=true.
    const stripped = parseHoldingConsolidatedEnvelope(
      {
        envelopeKind: 'read_group_result',
        postingPeriod: '2026-03',
        policyEpoch: 8,
        includedCompanies: ['org_a'],
        scope: {
          period: '2026-03',
          snapshotId: 'snap_2',
          cursor: null,
          cursorValid: false,
          complete: false,
          restrictedScope: true,
          emptyKind: 'not_empty',
          reason: 'permission_revoked',
        },
        currencies: {
          RUB: {
            complete: true,
            preElimTotal: { minor: '105000', currency: 'RUB' },
            elimTotal: { minor: '-3000', currency: 'RUB' },
            consolidatedTotal: { minor: '102000', currency: 'RUB' },
          },
        },
        rows: [],
        mgmtTotal: { minor: '105000', currency: 'RUB' },
        elimTotal: { minor: '-3000', currency: 'RUB' },
        consolidatedTotal: { minor: '102000', currency: 'RUB' },
        reconciliationDigest: 'should_be_cleared',
      },
      '2026-03',
      'att_2',
    );
    expect(stripped.includedCompanies).toEqual([{ orgId: 'org_a', title: 'org_a' }]);
    expect(stripped.currencies['RUB']?.preElimTotal).toBeNull();
    expect(stripped.currencies['RUB']?.elimTotal).toBeNull();
    expect(stripped.currencies['RUB']?.consolidatedTotal).toBeNull();
    expect(stripped.reconciliationDigest).toBeNull();

    // Invalid envelope rejected cleanly.
    expect(() => parseHoldingConsolidatedEnvelope({ bogus: true }, '2026-03', 'att_bad')).toThrow();

    // Error mapping: 426, 501, 403, 503.
    for (const [status, code] of [
      [426, 'aifina.holding.client_missing_completeness'],
      [501, 'aifina.holding.perimeter_unavailable'],
      [403, 'aifina.auth.permission_denied'],
      [503, 'aifina.transport.unavailable'],
    ] as const) {
      fetchSpy.mockResolvedValueOnce(
        new Response(JSON.stringify({ code, detail: 'err' }), {
          status,
          headers: { 'content-type': 'application/json' },
        }),
      );
      await expect(
        http.readConsolidated(CFO_FULL_A, {
          postingPeriod: '2026-03',
          grouping: 'ROLLUP',
          pageSize: 100,
          attemptKey: `att_${status}`,
        }),
      ).rejects.toMatchObject({ status, code });
    }

    fetchSpy.mockRestore();
  });
});
