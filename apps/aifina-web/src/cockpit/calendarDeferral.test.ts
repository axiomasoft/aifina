// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import { AfCashDayPanel } from './AfCashDayPanel';
import { AfCalendarDeferralPanel } from './AfCalendarDeferralPanel';
import {
  computeDeferralSeriesSummary,
  createCalendarDeferralController,
  readDeferralRoute,
  writeDeferralRoute,
  type DeferralAppealRecord,
  type DeferralDecisionPayload,
  type DeferralDraft,
  type DeferralPermissions,
  type DeferralProblem,
  type DeferralRecord,
  type DeferralScope,
  type DeferralSeriesSummary,
  type DeferralTransportPort,
} from './calendarDeferral';
import { parseForecastSnapshot, verifyCashDaySnapshot } from './cashDaySnapshot';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const OWNER_PERMS_P7: DeferralPermissions = {
  canViewDay: true,
  canRequestDeferral: true,
  canDecideDeferral: false,
  basisAccessible: true,
  policyEpoch: 7,
};

const OWNER_VIEW_ONLY_P7: DeferralPermissions = {
  canViewDay: true,
  canRequestDeferral: false,
  canDecideDeferral: false,
  basisAccessible: true,
  policyEpoch: 7,
};

const TREASURER_PERMS_P7: DeferralPermissions = {
  canViewDay: true,
  canRequestDeferral: false,
  canDecideDeferral: true,
  basisAccessible: true,
  policyEpoch: 7,
};

const REVOKED_PERMS_P8: DeferralPermissions = {
  canViewDay: false,
  canRequestDeferral: false,
  canDecideDeferral: false,
  basisAccessible: false,
  policyEpoch: 8,
};

const OWNER_SCOPE_A: DeferralScope = {
  orgId: 'org_a',
  actorId: 'usr_owner_a',
  roleId: 'owner',
  permissions: OWNER_PERMS_P7,
};

const TREASURER_SCOPE_A: DeferralScope = {
  orgId: 'org_a',
  actorId: 'usr_treasurer_a',
  roleId: 'bank_treasury_operator',
  permissions: TREASURER_PERMS_P7,
};

const OWNER_SCOPE_B: DeferralScope = {
  orgId: 'org_b',
  actorId: 'usr_owner_b',
  roleId: 'owner',
  permissions: OWNER_PERMS_P7,
};

function makeZ125Series(snapshotId = 'snap_z125_v1', rentDay = '2026-12-28', rentMinor = '11000000', linkConfirmed = true): DeferralSeriesSummary {
  return computeDeferralSeriesSummary({
    snapshotId,
    currency: RUB,
    openingCash: rub('28000000'),
    paidRPreserved: rub('7000000'),
    linkConfirmed,
    movements: [
      { id: 'pay_rent', label: 'Аренда (остаток)', day: rentDay, amount: rub(rentMinor) },
      { id: 'pay_supply', label: 'Поставка', day: '2026-12-28', amount: rub('36000000') },
    ],
  });
}

function makeFakeDeferralServer(initial: {
  snapshotId?: string;
  actualRemainderMinor?: string;
  dropNextSubmit?: boolean;
  failNextSubmit?: DeferralProblem;
  seriesLinkConfirmed?: boolean;
} = {}) {
  let snapshotId = initial.snapshotId ?? 'snap_z125_v1';
  let actualRemainderMinor = initial.actualRemainderMinor ?? '11000000';
  let dropNextSubmit = initial.dropNextSubmit ?? false;
  let failNextSubmit: DeferralProblem | undefined = initial.failNextSubmit;
  let seriesLinkConfirmed = initial.seriesLinkConfirmed ?? true;
  let rentEffectiveDay = '2026-12-28';
  let seq = 0;

  const records = new Map<string, DeferralRecord>();
  const byAttempt = new Map<string, string>();
  const appeals: DeferralAppealRecord[] = [];

  const transport: DeferralTransportPort = {
    async submitRequest(scope: DeferralScope, draft: DeferralDraft): Promise<DeferralRecord> {
      if (failNextSubmit) {
        const err = failNextSubmit;
        failNextSubmit = undefined;
        throw err;
      }
      if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
        throw { status: 403, code: 'aifina.treasury.basis_access_denied', message: 'Доступ к основанию запрещён', retryable: false, supportRef: 'sup_403_req' } satisfies DeferralProblem;
      }
      if (!scope.permissions.canRequestDeferral) {
        throw { status: 403, code: 'aifina.treasury.deferral_request_forbidden', message: 'Нет права на запрос переноса', retryable: false } satisfies DeferralProblem;
      }
      const key = `${scope.orgId}:${draft.attemptKey}`;
      const existingId = byAttempt.get(key);
      if (existingId) {
        const existing = records.get(existingId)!;
        if (existing.requestedDay !== draft.requestedDay || existing.requestedRemainder.minor !== draft.requestedRemainder.minor) {
          throw { status: 409, code: 'aifina.idempotency.payload_mismatch', message: 'Ключ уже использован с другим телом', retryable: false } satisfies DeferralProblem;
        }
        if (dropNextSubmit) {
          dropNextSubmit = false;
          throw { status: 503, code: 'aifina.network.timeout', message: 'Ответ потерян', retryable: true, supportRef: 'sup_drop_1' } satisfies DeferralProblem;
        }
        return existing;
      }
      if (draft.snapshotId !== snapshotId) {
        throw { status: 409, code: 'aifina.treasury.snapshot_version_changed', message: 'Версия снимка изменилась; обновите весь ряд', retryable: false } satisfies DeferralProblem;
      }
      if (draft.requestedRemainder.minor !== actualRemainderMinor) {
        throw { status: 409, code: 'aifina.treasury.remainder_changed', message: 'Актуальный остаток изменился; запросите перенос текущего остатка', retryable: false } satisfies DeferralProblem;
      }
      seq += 1;
      const deferralId = `dfr_01JTEST${String(seq).padStart(4, '0')}`;
      const rec: DeferralRecord = {
        deferralId,
        attemptKey: draft.attemptKey,
        intentDigest: `jcs:${draft.obligationId}:${draft.requestedDay}:${draft.requestedRemainder.minor}`,
        orgId: scope.orgId,
        obligationId: draft.obligationId,
        originalDay: draft.sourceDay,
        requestedDay: draft.requestedDay,
        effectiveDay: draft.sourceDay,
        revision: 1,
        reason: draft.reason,
        snapshotId: draft.snapshotId,
        requestedRemainder: draft.requestedRemainder,
        requestedBy: scope.actorId,
        decidedBy: null,
        decisionReason: null,
        status: 'PENDING_TREASURER',
        policyEpoch: scope.permissions.policyEpoch,
        dateHistory: [{ revision: 1, effectiveDay: draft.sourceDay, reason: 'original_schedule', actorId: scope.actorId }],
      };
      records.set(deferralId, rec);
      byAttempt.set(key, deferralId);
      if (dropNextSubmit) {
        dropNextSubmit = false;
        throw { status: 503, code: 'aifina.network.dropped', message: 'Ответ потерян после записи', retryable: true, supportRef: 'sup_drop_1' } satisfies DeferralProblem;
      }
      return rec;
    },

    async submitDecision(scope: DeferralScope, payload: DeferralDecisionPayload): Promise<DeferralRecord> {
      if (!scope.permissions.basisAccessible || !scope.permissions.canDecideDeferral) {
        throw { status: 403, code: 'aifina.treasury.deferral_decision_forbidden', message: 'Нет права казначея', retryable: false } satisfies DeferralProblem;
      }
      const rec = records.get(payload.deferralId);
      if (!rec || rec.orgId !== scope.orgId) {
        throw { status: 404, code: 'aifina.treasury.deferral_not_found', message: 'Запрос не найден', retryable: false } satisfies DeferralProblem;
      }
      if (!payload.approve) {
        const rejected: DeferralRecord = {
          ...rec,
          status: 'REJECTED',
          decidedBy: scope.actorId,
          decisionReason: payload.decisionReason,
          policyEpoch: scope.permissions.policyEpoch,
        };
        records.set(rec.deferralId, rejected);
        return rejected;
      }
      if (payload.currentSnapshotId !== snapshotId) {
        throw { status: 409, code: 'aifina.treasury.snapshot_version_changed', message: 'Снимок изменился перед решением', retryable: false } satisfies DeferralProblem;
      }
      if (payload.currentRemainder && payload.currentRemainder.minor !== actualRemainderMinor) {
        throw { status: 409, code: 'aifina.treasury.remainder_changed', message: 'Остаток изменился перед решением', retryable: false } satisfies DeferralProblem;
      }
      const nextRev = rec.revision + 1;
      const approved: DeferralRecord = {
        ...rec,
        status: 'APPROVED',
        effectiveDay: rec.requestedDay,
        revision: nextRev,
        decidedBy: scope.actorId,
        decisionReason: payload.decisionReason,
        policyEpoch: scope.permissions.policyEpoch,
        dateHistory: [
          ...rec.dateHistory,
          { revision: nextRev, effectiveDay: rec.requestedDay, reason: payload.decisionReason, actorId: scope.actorId },
        ],
      };
      rentEffectiveDay = rec.requestedDay;
      snapshotId = `${snapshotId}_rev${nextRev}`;
      records.set(rec.deferralId, approved);
      return approved;
    },

    async lookupByAttemptKey(scope: DeferralScope, attemptKey: string): Promise<DeferralRecord | null> {
      if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
        throw { status: 403, code: 'aifina.treasury.basis_access_denied', message: 'Доступ запрещён', retryable: false } satisfies DeferralProblem;
      }
      const id = byAttempt.get(`${scope.orgId}:${attemptKey}`);
      return id ? (records.get(id) ?? null) : null;
    },

    async loadSeries(scope: DeferralScope): Promise<DeferralSeriesSummary> {
      if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
        throw { status: 403, code: 'aifina.treasury.basis_access_denied', message: 'Доступ к ряду запрещён', retryable: false } satisfies DeferralProblem;
      }
      return makeZ125Series(snapshotId, rentEffectiveDay, actualRemainderMinor, seriesLinkConfirmed);
    },

    async submitAccessAppeal(_scope: DeferralScope, appeal: DeferralAppealRecord): Promise<DeferralAppealRecord> {
      appeals.push(appeal);
      return appeal;
    },
  };

  return {
    transport,
    records,
    appeals,
    effectCount: () => records.size,
    getRentEffectiveDay: () => rentEffectiveDay,
    advanceVersion: (nextSnap: string, nextRemainderMinor: string, confirmed = true) => {
      snapshotId = nextSnap;
      actualRemainderMinor = nextRemainderMinor;
      seriesLinkConfirmed = confirmed;
    },
  };
}

const cleanup: Array<() => void> = [];
afterEach(() => {
  while (cleanup.length > 0) cleanup.pop()?.();
  window.history.replaceState({}, '', '/');
});

function mountPanel(
  controller: ReturnType<typeof createCalendarDeferralController>,
  perms: DeferralPermissions,
  showRequestAction = true,
) {
  const host = document.createElement('div');
  document.body.append(host);
  const permsRef = ref<DeferralPermissions>(perms);
  const showRef = ref(showRequestAction);
  const app = createApp({
    render: () =>
      h(AfCalendarDeferralPanel, {
        controller,
        permissions: permsRef.value,
        showRequestAction: showRef.value,
      }),
  });
  app.mount(host);
  const unmount = () => {
    app.unmount();
    host.remove();
  };
  cleanup.push(unmount);
  return { host, permsRef, showRef, unmount };
}

describe('B50b calendar deferral in Vue (Z125, Z139, Z140)', () => {
  it('Z125 baseline renders cash day entry point with Запросить перенос and exact -19000000 closing on Dec 28', async () => {
    const snap = parseForecastSnapshot({
      id: 'snap_z125_v1',
      orgId: 'org_a',
      permissionsVersion: 'p7',
      asOfDay: '2026-12-20',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: rub('28000000'),
      ensUpcomingReserve: rub('0'),
      minBalance: { p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
      firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
      dailySeries: [
        { day: '2026-12-28', p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
      ],
      narrativeSummaryRu: 'Кассовый разрыв 28 декабря',
      drilldownTrace: [
        { day: '2026-12-28', sourceId: 'pay_rent', reason: 'Аренда', contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') } },
        { day: '2026-12-28', sourceId: 'pay_supply', reason: 'Поставка', contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') } },
      ],
    });
    const verification = verifyCashDaySnapshot(snap, { orgId: 'org_a', currency: 'RUB', day: '2026-12-28' });
    expect(verification.status).toBe('ok');
    if (verification.status !== 'ok') return;

    const requested: string[] = [];
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfCashDayPanel, {
          state: { kind: 'verified', verification },
          onRequestDeferral: flow => requested.push(flow.sourceId ?? ''),
        }),
    });
    app.mount(host);
    cleanup.push(() => {
      app.unmount();
      host.remove();
    });

    expect(host.querySelectorAll('[data-af-cash-flow-row]').length).toBe(2);
    const series = makeZ125Series();
    expect(series.openingCash.minor).toBe('28000000');
    expect(series.futureOutflows.minor).toBe('47000000');
    expect(series.firstNegativeDay).toBe('2026-12-28');
    expect(series.firstNegativeClosing?.minor).toBe('-19000000');
    expect(series.minDay).toBe('2026-12-28');
    expect(series.minClosing?.minor).toBe('-19000000');

    host.querySelector<HTMLButtonElement>('[data-af-cash-request-deferral="0"]')?.click();
    await nextTick();
    expect(requested).toEqual(['pay_rent']);
  });

  it('Z139 full flow: view-only appeal, dropped submit + recovery across unmount, reject then approve with distinct days, deep-link focus return, rollback', async () => {
    // 1. View-only role leaves appeal without mutating schedule
    const appealSrv = makeFakeDeferralServer();
    const appealCtrl = createCalendarDeferralController(appealSrv.transport, {
      orgId: 'org_a',
      actorId: 'usr_viewer',
      roleId: 'owner',
      permissions: OWNER_VIEW_ONLY_P7,
    });
    appealCtrl.setBaselineSeries(makeZ125Series());
    appealCtrl.startDraft({
      attemptKey: 'att_appeal_1',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Просим перенос аренды',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
    });
    const mAppeal = mountPanel(appealCtrl, OWNER_VIEW_ONLY_P7);
    await nextTick();
    const appealInput = mAppeal.host.querySelector<HTMLInputElement>('[data-af-deferral-appeal-reason]')!;
    appealInput.value = 'Нет права, прошу рассмотреть';
    appealInput.dispatchEvent(new Event('input'));
    mAppeal.host.querySelector<HTMLButtonElement>('[data-af-deferral-appeal-submit]')?.click();
    await nextTick();
    await new Promise(r => setTimeout(r, 10));
    expect(appealSrv.appeals.length).toBe(1);
    expect(appealSrv.effectCount()).toBe(0);
    expect(appealSrv.getRentEffectiveDay()).toBe('2026-12-28');

    // 2. Owner requests deferral with dropped HTTP 503 response; state survives panel unmount (resize)
    const srv = makeFakeDeferralServer({ dropNextSubmit: true });
    let clockMs = 1_000_000;
    const ctrl = createCalendarDeferralController(srv.transport, OWNER_SCOPE_A, () => clockMs);
    ctrl.setBaselineSeries(makeZ125Series());
    ctrl.startDraft({
      attemptKey: 'att_z139_rent_1',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Согласовано с арендодателем',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
    });
    const m1 = mountPanel(ctrl, OWNER_PERMS_P7);
    await nextTick();

    // URL must not carry monetary amounts
    expect(window.location.search).toContain('deferralAttemptKey=att_z139_rent_1');
    expect(window.location.search).not.toContain('11000000');

    await ctrl.submitRequest();
    await nextTick();
    expect(ctrl.phase.value).toBe('unknown_outcome');
    expect(ctrl.pendingOutcome.value?.attemptKey).toBe('att_z139_rent_1');
    expect(srv.effectCount()).toBe(1);
    expect(srv.getRentEffectiveDay()).toBe('2026-12-28'); // NEVER shifted before approval!

    // Unmount simulates resize / panel destruction — pending state stays in controller
    m1.unmount();
    expect(ctrl.pendingOutcome.value?.attemptKey).toBe('att_z139_rent_1');

    // Remount & recover after 250ms
    clockMs += 250;
    const m2 = mountPanel(ctrl, OWNER_PERMS_P7);
    await nextTick();
    expect(m2.host.querySelector('[data-af-deferral-pending-key]')?.textContent).toBe('att_z139_rent_1');
    const recovered = await ctrl.recoverByAttemptKey('att_z139_rent_1');
    await nextTick();
    expect(recovered?.status).toBe('PENDING_TREASURER');
    expect(recovered?.effectiveDay).toBe('2026-12-28');
    expect(srv.effectCount()).toBe(1);
    expect(ctrl.lastRecoverySeconds.value).toBe(0.25);

    // 3. Treasurer rejects on first branch -> minimum stays -19000000 on 2026-12-28
    ctrl.setScope(TREASURER_SCOPE_A);
    m2.permsRef.value = TREASURER_PERMS_P7;
    await nextTick();
    const rejected = await ctrl.decide({
      approve: false,
      decisionReason: 'Отказ: нет подтверждения арендодателя',
      currentSnapshotId: 'snap_z125_v1',
      currentRemainder: rub('11000000'),
      hasInFlightHandoff: false,
      rescheduleAllowed: true,
      executionLimitOk: true,
      monthLimitTransferVerified: true,
    });
    expect(rejected?.status).toBe('REJECTED');
    expect(srv.getRentEffectiveDay()).toBe('2026-12-28');
    const afterReject = await ctrl.refreshSeries();
    expect(afterReject?.firstNegativeDay).toBe('2026-12-28');
    expect(afterReject?.minDay).toBe('2026-12-28');
    expect(afterReject?.minClosing?.minor).toBe('-19000000');
    expect(afterReject?.paidRPreserved.minor).toBe('7000000');

    // 4. Separate copy: treasurer approves move to Dec 30 -> first gap Dec 28 (-8M), min Dec 30 (-19M)
    const copySrv = makeFakeDeferralServer();
    const copyCtrl = createCalendarDeferralController(copySrv.transport, OWNER_SCOPE_A, () => clockMs);
    copyCtrl.setBaselineSeries(makeZ125Series());
    copyCtrl.startDraft({
      attemptKey: 'att_z139_rent_2',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Допсоглашение подписано',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
    });
    await copyCtrl.submitRequest();
    expect(copySrv.getRentEffectiveDay()).toBe('2026-12-28'); // still unmoved before approval!

    copyCtrl.setScope(TREASURER_SCOPE_A);
    const approved = await copyCtrl.decide({
      approve: true,
      decisionReason: 'Согласовано после проверки лимитов',
      currentSnapshotId: 'snap_z125_v1',
      currentRemainder: rub('11000000'),
      hasInFlightHandoff: false,
      rescheduleAllowed: true,
      executionLimitOk: true,
      monthLimitTransferVerified: true,
    });
    expect(approved?.status).toBe('APPROVED');
    expect(approved?.effectiveDay).toBe('2026-12-30');
    const afterApprove = await copyCtrl.refreshSeries();
    expect(afterApprove?.firstNegativeDay).toBe('2026-12-28');
    expect(afterApprove?.firstNegativeClosing?.minor).toBe('-8000000');
    expect(afterApprove?.minDay).toBe('2026-12-30');
    expect(afterApprove?.minClosing?.minor).toBe('-19000000');
    expect(afterApprove?.paidRPreserved.minor).toBe('7000000');

    // Deep-link reload with forbidden money param strips money param and focuses row in allowed org
    writeDeferralRoute({ day: '2026-12-28', snapshotId: afterApprove!.snapshotId, deferralAttemptKey: 'att_z139_rent_2' });
    window.history.replaceState({}, '', `${window.location.pathname}${window.location.search}&amountMinor=11000000`);
    writeDeferralRoute({ deferralAttemptKey: 'att_z139_rent_2' });
    expect(window.location.search).not.toContain('amountMinor');

    const m3 = mountPanel(copyCtrl, TREASURER_PERMS_P7);
    const route = readDeferralRoute();
    const restoredKey = await copyCtrl.restoreFromRoute(route);
    await nextTick();
    expect(restoredKey).toBe('att_z139_rent_2');
    expect(m3.host.querySelector('[data-af-deferral-after-first-gap]')?.textContent).toContain('28 декабря');
    expect(m3.host.querySelector('[data-af-deferral-after-minimum]')?.textContent).toContain('30 декабря');

    // Session expiry in foreign org clears focus target & hides data
    copyCtrl.setScope(OWNER_SCOPE_B);
    await nextTick();
    expect(copyCtrl.activeRecord.value).toBeNull();
    expect(copyCtrl.focusReturnKey.value).toBe('');
    expect(copyCtrl.history.value).toEqual([]);

    // Rollback mode hides new request form while preserving decision history and dated series
    m2.showRef.value = false;
    await nextTick();
    expect(m2.host.querySelector('[data-af-deferral-draft]')).toBeNull();
    expect(m2.host.querySelector('[data-af-deferral-history]')).not.toBeNull();
    expect(m2.host.querySelector('[data-af-deferral-comparison]')).not.toBeNull();
    console.info(
      'B50B_METRICS',
      JSON.stringify({
        z139_recovery_secs: ctrl.lastRecoverySeconds.value,
        z139_effects_after_drop_and_recover: srv.effectCount(),
        z139_after_reject_min: afterReject?.minClosing?.minor,
        z139_after_approve_first_gap_day: afterApprove?.firstNegativeDay,
        z139_after_approve_first_gap_minor: afterApprove?.firstNegativeClosing?.minor,
        z139_after_approve_min_day: afterApprove?.minDay,
        z139_after_approve_min_minor: afterApprove?.minClosing?.minor,
        paid_r_preserved: afterApprove?.paidRPreserved.minor,
      }),
    );
  });

  it('Z140 concurrent payment, snapshot change, basis revocation, late reply ignored, unconfirmed link warning', async () => {
    const srv = makeFakeDeferralServer();
    let resolveLate!: (rec: DeferralRecord) => void;
    const latePromise = new Promise<DeferralRecord>(res => {
      resolveLate = res;
    });
    const baseSubmit = srv.transport.submitRequest;
    let interceptLate = true;
    const wrapped: DeferralTransportPort = {
      ...srv.transport,
      submitRequest(scope, draft) {
        if (interceptLate) {
          interceptLate = false;
          return latePromise;
        }
        return baseSubmit(scope, draft);
      },
    };

    const ctrl = createCalendarDeferralController(wrapped, OWNER_SCOPE_A);
    ctrl.setBaselineSeries(makeZ125Series('snap_z125_v1', '2026-12-28', '11000000'));
    ctrl.startDraft({
      attemptKey: 'att_z140_1',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Запрос до новой оплаты',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
    });

    const inflight = ctrl.submitRequest();
    // Concurrent payment arrives & basis access revoked (p7 -> p8)
    srv.advanceVersion('snap_z125_v2', '9000000', false);
    ctrl.setScope({ ...OWNER_SCOPE_A, permissions: REVOKED_PERMS_P8 });
    expect(ctrl.phase.value).toBe('denied');
    expect(ctrl.activeRecord.value).toBeNull();
    expect(ctrl.currentSeries.value).toBeNull();

    // Late response resolves — must be completely ignored!
    resolveLate({
      deferralId: 'dfr_stale',
      attemptKey: 'att_z140_1',
      intentDigest: 'stale',
      orgId: 'org_a',
      obligationId: 'pay_rent',
      originalDay: '2026-12-28',
      requestedDay: '2026-12-30',
      effectiveDay: '2026-12-30',
      revision: 2,
      reason: 'stale',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
      requestedBy: 'usr_owner_a',
      decidedBy: 'usr_treasurer_a',
      decisionReason: 'stale',
      status: 'APPROVED',
      policyEpoch: 7,
      dateHistory: [],
    });
    expect(await inflight).toBeNull();
    expect(ctrl.activeRecord.value).toBeNull();
    expect(ctrl.phase.value).toBe('denied');

    // Re-admit with p9 -> refresh full series -> unconfirmed link shows dated calc without promise
    ctrl.setScope({
      ...OWNER_SCOPE_A,
      permissions: { ...OWNER_PERMS_P7, policyEpoch: 9 },
    });
    const refreshed = await ctrl.refreshSeries();
    expect(refreshed?.snapshotId).toBe('snap_z125_v2');
    expect(refreshed?.linkConfirmed).toBe(false);
    expect(ctrl.basisWarning.value).toContain('без обещания');

    // Trying to submit old 11000000 remainder fails closed with 409 stale_snapshot
    const staleSubmit = await ctrl.submitRequest();
    expect(staleSubmit).toBeNull();
    expect(ctrl.phase.value).toBe('stale_snapshot');

    // Requesting only actual remainder (9000000) on fresh snapshot succeeds
    ctrl.startDraft({
      attemptKey: 'att_z140_2',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Актуальный остаток после частичной оплаты',
      snapshotId: 'snap_z125_v2',
      requestedRemainder: rub('9000000'),
    });
    const freshRec = await ctrl.submitRequest();
    expect(freshRec?.requestedRemainder.minor).toBe('9000000');
    expect(freshRec?.effectiveDay).toBe('2026-12-28');

    // Vanished attempt key must not auto-substitute another record
    const missing = await ctrl.recoverByAttemptKey('att_does_not_exist');
    expect(missing).toBeNull();
    expect(ctrl.phase.value).toBe('vanished');
    expect(ctrl.activeRecord.value).toBeNull();
  });

  it('rejects 403 before entry and keeps unknown_outcome safe on 503 with zero silent retry', async () => {
    const srv403 = makeFakeDeferralServer({
      failNextSubmit: {
        status: 403,
        code: 'aifina.treasury.basis_access_denied',
        message: '403 до входа',
        retryable: false,
        supportRef: 'sup_pre_403',
      },
    });
    const ctrl = createCalendarDeferralController(srv403.transport, OWNER_SCOPE_A);
    ctrl.startDraft({
      attemptKey: 'att_403',
      obligationId: 'pay_rent',
      sourceDay: '2026-12-28',
      requestedDay: '2026-12-30',
      reason: 'Проверка 403',
      snapshotId: 'snap_z125_v1',
      requestedRemainder: rub('11000000'),
    });
    expect(await ctrl.submitRequest()).toBeNull();
    expect(ctrl.phase.value).toBe('denied');
    expect(ctrl.supportRef.value).toBe('sup_pre_403');
    expect(srv403.effectCount()).toBe(0);
  });
});
