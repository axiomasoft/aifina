// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import PartnerHandoverPanel from './PartnerHandoverPanel.vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  HANDOVER_INTENT,
  HANDOVER_STATUS_SCHEMA,
  PartnerHandoverHttpError,
  createHttpPartnerHandoverTransport,
  readSavedHandoverAttempt,
  type HandoverStatusResponse,
  type PartnerHandoverTransport,
} from './partnerHandoverTypes';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_O = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const FIRM_C = 'prt_01J00000000000000000000001';
const FIRM_H = 'prt_01J00000000000000000000002';
const GRANT_C = 'grt_01J00000000000000000000001';
const HANDOVER_ID = 'hnd_01J00000000000000000000001';

async function flush() {
  await Promise.resolve();
  await nextTick();
  await Promise.resolve();
  await nextTick();
}

function makeStatus(overrides: Partial<HandoverStatusResponse> = {}): HandoverStatusResponse {
  return {
    schema: HANDOVER_STATUS_SCHEMA,
    orgId: ORG_O,
    state: 'ACTIVE_ENGAGEMENT',
    activeEngagement: {
      partnerFirmId: FIRM_C,
      grantId: GRANT_C,
      engagementEpoch: 4,
      partnerTitle: 'Фирма С',
      scopeSummary: 'Бухгалтерия (полный доступ)',
      payerLabel: 'Фирма С (отдельно от владельца данных)',
    },
    steps: [],
    unavailableSteps: [],
    externalPending: false,
    nextSafeAction: 'REVIEW_AND_CONFIRM',
    serviceNotice: 'support_unavailable_no_sla',
    archiveAccessSeparate: true,
    archivePath: '/api/v1/org/archive/exports',
    checkedAtSecs: 1_796_600_000,
    ...overrides,
  };
}

let mounted: Array<{app: App; el: HTMLDivElement}> = [];

function mountPanel(props: Record<string, unknown>) {
  const el = document.createElement('div');
  document.body.appendChild(el);
  const app = createApp(PartnerHandoverPanel, props);
  app.mount(el);
  mounted.push({app, el});
  return {app, el};
}

beforeEach(() => {
  window.sessionStorage.clear();
  window.history.replaceState({}, '', '/');
  mounted = [];
});

afterEach(() => {
  for (const m of mounted) {
    m.app.unmount();
    m.el.remove();
  }
  mounted = [];
});

describe('I43b PartnerHandoverPanel (Z96/Z97/Z98/Z100)', () => {
  it('Z96: requires explicit owner checkbox, denies non-owners, and resets on stale 409', async () => {
    const executeHandover = vi.fn().mockRejectedValueOnce(
      new PartnerHandoverHttpError({
        status: 409,
        code: 'aifina.partner.handover_binding_stale',
        detail: 'partner firm changed between preview and confirmation; review again',
        phase: 'before_dispatch',
      }),
    );
    const getStatus = vi.fn()
      .mockResolvedValueOnce(makeStatus())
      .mockResolvedValueOnce(makeStatus())
      .mockResolvedValueOnce(makeStatus({
        activeEngagement: {
          partnerFirmId: FIRM_H,
          grantId: 'grt_h',
          engagementEpoch: 5,
          partnerTitle: 'Фирма Н',
          scopeSummary: 'Бухгалтерия (полный доступ)',
          payerLabel: 'Фирма Н (отдельно от владельца данных)',
        },
      }));
    const transport: PartnerHandoverTransport = {
      getStatus,
      executeHandover,
    };

    // Non-owner role sees denial and zero confirm box.
    const staff = mountPanel({orgId: ORG_O, role: 'chief_accountant', transport});
    staff.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();
    expect(staff.el.querySelector('[data-af-partner-handover-role-denied]')).not.toBeNull();
    expect(staff.el.querySelector('[data-af-partner-handover-confirm-box]')).toBeNull();

    // Owner sees partner, scope, payer, consequences; submit disabled until checked.
    const owner = mountPanel({orgId: ORG_O, role: 'owner', transport});
    owner.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();
    expect(owner.el.querySelector('[data-af-partner-handover-active]')?.textContent).toContain('Фирма С');
    expect(owner.el.querySelector('[data-af-partner-handover-consequences]')?.textContent).toContain('Долги');
    const submitBtn = owner.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-submit]');
    expect(submitBtn?.disabled).toBe(true);

    const check = owner.el.querySelector<HTMLInputElement>('[data-af-partner-handover-confirm-check]');
    if (!check || !submitBtn) throw new Error('missing confirm controls');
    check.checked = true;
    check.dispatchEvent(new Event('change'));
    await flush();
    expect(submitBtn.disabled).toBe(false);

    // Click triggers POST; server 409 stale resets checkbox, clears savedAttempt, and allows fresh GET via refreshBtnEl.
    submitBtn.click();
    await flush();
    expect(executeHandover).toHaveBeenCalledTimes(1);
    expect(owner.el.querySelector('[data-af-partner-handover-stale]')).not.toBeNull();
    expect(check.checked).toBe(false);
    expect(readSavedHandoverAttempt(ORG_O)).toBeNull();

    // Clicking refreshBtnEl must NOT send the rejected idempotencyKey (no 404 deadlock against I43a).
    const refreshBtn = owner.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-refresh]');
    if (!refreshBtn) throw new Error('missing refresh button');
    refreshBtn.click();
    await flush();
    expect(getStatus).toHaveBeenLastCalledWith(ORG_O, {}, expect.any(AbortSignal));
    expect(owner.el.querySelector('[data-af-partner-handover-error]')).toBeNull();
    expect(owner.el.querySelector('[data-af-partner-handover-active]')?.textContent).toContain('Фирма Н');
  });

  it('Z97: hides unsupported command on unavailable step and reports no-SLA support clearly', async () => {
    const transport: PartnerHandoverTransport = {
      getStatus: vi.fn()
        .mockResolvedValueOnce(makeStatus({
          unavailableSteps: [
            {
              step: 'axlic_issuer',
              reasonCode: 'aifina.partner.service_unavailable',
              detail: 'AxlicIssuerService is not configured on this node',
            },
          ],
          serviceNotice: 'support_unavailable_no_sla',
        }))
        .mockRejectedValueOnce(
          new PartnerHandoverHttpError({
            status: 503,
            code: 'aifina.partner.service_unavailable',
            detail: 'handover repository unavailable',
            phase: 'read_status',
            unavailableStep: 'handover_repository',
            serviceNotice: 'support_unavailable_no_sla',
          }),
        )
        .mockResolvedValueOnce(makeStatus({supportChannel: 'https://support.example.invalid', serviceNotice: 'support_channel_available'})),
      executeHandover: vi.fn(),
    };

    const {el} = mountPanel({orgId: ORG_O, role: 'owner', transport});
    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();

    expect(el.querySelector('[data-af-partner-handover-unavailable]')?.textContent).toContain('axlic_issuer');
    expect(el.querySelector('[data-af-partner-handover-no-sla]')).not.toBeNull();
    expect(el.querySelector('[data-af-partner-handover-command-hidden]')).not.toBeNull();
    expect(el.querySelector('[data-af-partner-handover-submit]')).toBeNull();

    // Refresh hits 503 -> explicit support no-SLA banner, no retry confirm button.
    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-refresh]')?.click();
    await flush();
    expect(el.querySelector('[data-af-partner-handover-error-detail]')?.textContent).toContain('unavailable');
    expect(el.querySelector('[data-af-partner-handover-support]')?.textContent).toContain('не назначен');

    // Service restored -> refresh recovers active preview cleanly.
    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-refresh]')?.click();
    await flush();
    expect(el.querySelector('[data-af-partner-handover-error]')).toBeNull();
    expect(el.querySelector('[data-af-partner-handover-submit]')).not.toBeNull();
  });

  it('Z97: clears savedAttempt on 503 before_dispatch so refresh fetches without rejected key', async () => {
    const getStatus = vi.fn()
      .mockResolvedValueOnce(makeStatus())
      .mockResolvedValueOnce(makeStatus({
        supportChannel: 'https://support.example.invalid',
        serviceNotice: 'support_channel_available',
      }));
    const executeHandover = vi.fn().mockRejectedValueOnce(
      new PartnerHandoverHttpError({
        status: 503,
        code: 'aifina.partner.service_unavailable',
        detail: 'handover paused before dispatch',
        phase: 'before_dispatch',
        commandDispatched: false,
        unavailableStep: 'handover_paused',
        serviceNotice: 'support_unavailable_no_sla',
      }),
    );
    const transport: PartnerHandoverTransport = {getStatus, executeHandover};

    const {el} = mountPanel({orgId: ORG_O, role: 'owner', transport});
    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();

    const check = el.querySelector<HTMLInputElement>('[data-af-partner-handover-confirm-check]');
    const submitBtn = el.querySelector<HTMLButtonElement>('[data-af-partner-handover-submit]');
    if (!check || !submitBtn) throw new Error('missing confirm controls');
    check.checked = true;
    check.dispatchEvent(new Event('change'));
    await flush();
    submitBtn.click();
    await flush();

    expect(executeHandover).toHaveBeenCalledTimes(1);
    expect(readSavedHandoverAttempt(ORG_O)).toBeNull();
    expect(el.querySelector('[data-af-partner-handover-unknown]')).toBeNull();
    expect(el.querySelector('[data-af-partner-handover-error-detail]')?.textContent).toContain('before dispatch');

    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-refresh]')?.click();
    await flush();
    expect(getStatus).toHaveBeenLastCalledWith(ORG_O, {}, expect.any(AbortSignal));
    expect(el.querySelector('[data-af-partner-handover-error]')).toBeNull();
    expect(el.querySelector('[data-af-partner-handover-active]')?.textContent).toContain('Фирма С');

    // Legacy pre-existing rejected entry in sessionStorage must also be ignored and cleared.
    window.sessionStorage.setItem(
      `aifina.partner_handover.attempt.v1:${ORG_O}`,
      JSON.stringify({
        idempotencyKey: 'legacy-rejected-key-1234',
        handoverId: '',
        expectedPartnerFirmId: FIRM_C,
        expectedGrantId: GRANT_C,
        expectedEngagementEpoch: 4,
        phase: 'rejected',
      }),
    );
    getStatus.mockResolvedValueOnce(makeStatus());
    const reopened = mountPanel({orgId: ORG_O, role: 'owner', transport});
    reopened.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();
    expect(getStatus).toHaveBeenLastCalledWith(ORG_O, {}, expect.any(AbortSignal));
    expect(readSavedHandoverAttempt(ORG_O)).toBeNull();
  });

  it('Z98/Z100: recovers lost response across unmount via GET status, marks legacy COMPLETED & historical-only', async () => {
    const executeHandover = vi.fn().mockRejectedValueOnce(new TypeError('network reset'));
    const getStatus = vi.fn()
      .mockResolvedValueOnce(makeStatus())
      .mockResolvedValueOnce(makeStatus({
        state: 'HANDOVER_FOUND',
        activeEngagement: {
          partnerFirmId: FIRM_H,
          grantId: 'grt_h',
          engagementEpoch: 6,
          partnerTitle: 'Фирма Н',
        },
        handover: {
          handoverId: HANDOVER_ID,
          idempotencyKey: 'persisted-key',
          intent: HANDOVER_INTENT,
          partnerFirmId: FIRM_C,
          revokedGrantId: GRANT_C,
          oldEngagementEpoch: 4,
          newEngagementEpoch: 5,
          status: 'COMPLETED',
          legacyStatusNote: 'COMPLETED_WITH_PENDING_EXTERNAL_STEPS',
          isHistoricalOnly: true,
          podRevoked: true,
          kekRewrappedFlag: true,
          directAxlicId: 'lic_1',
        },
        steps: [
          {
            stepName: 'POD_REVOKE',
            dbStatus: 'COMPLETED',
            effectiveStatus: 'CONFIRMED',
            receiptConfirmed: true,
            externalReceiptRequired: false,
            attemptCount: 1,
          },
          {
            stepName: 'KEK_REWRAP',
            dbStatus: 'COMPLETED',
            effectiveStatus: 'AWAITING_EXECUTOR_RECEIPT',
            receiptConfirmed: false,
            externalReceiptRequired: true,
            attemptCount: 1,
            detail: 'DB flag recorded without external KMS receipt',
          },
        ],
        mchdRevocation: {
          taskId: 'tsk_1',
          status: 'MCHD_REVOKE_PENDING',
          externalConfirmed: false,
        },
        licenseBasis: {
          graceBasisStatus: 'GRANTED',
          basisStartedAtSecs: 1_796_600_000,
          graceUntilSecs: 1_797_809_600,
          paidThroughSecs: 1_799_192_000,
          grantGraceMismatch: false,
          directAxlicId: 'lic_1',
          termVerified: true,
        },
        externalPending: true,
        lastConfirmedStep: 'DIRECT_AXLIC_ISSUE',
        lastConfirmedOperation: `${HANDOVER_ID}:DIRECT_AXLIC_ISSUE`,
        nextSafeAction: 'VERIFY_KEK_REWRAP_RECEIPT',
      }));

    const transport: PartnerHandoverTransport = {getStatus, executeHandover};
    const first = mountPanel({orgId: ORG_O, role: 'owner', transport});
    first.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();

    const check = first.el.querySelector<HTMLInputElement>('[data-af-partner-handover-confirm-check]');
    const submitBtn = first.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-submit]');
    if (!check || !submitBtn) throw new Error('missing confirm controls');
    check.checked = true;
    check.dispatchEvent(new Event('change'));
    await flush();
    submitBtn.click();
    await flush();

    // Unknown outcome saved before closing panel.
    const saved = readSavedHandoverAttempt(ORG_O);
    expect(saved?.phase).toBe('unknown_outcome');
    expect(first.el.querySelector('[data-af-partner-handover-unknown]')).not.toBeNull();
    first.app.unmount();
    first.el.remove();

    // Reopen panel (simulating browser return) -> reads GET with saved idempotencyKey, zero second POST.
    const reopened = mountPanel({orgId: ORG_O, role: 'owner', transport});
    reopened.el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();

    expect(executeHandover).toHaveBeenCalledTimes(1);
    expect(getStatus).toHaveBeenLastCalledWith(
      ORG_O,
      expect.objectContaining({idempotencyKey: saved?.idempotencyKey}),
      expect.any(AbortSignal),
    );
    expect(reopened.el.querySelector('[data-af-partner-handover-historical]')).not.toBeNull();
    expect(reopened.el.querySelector('[data-af-partner-handover-legacy-pending]')).not.toBeNull();
    expect(reopened.el.querySelector('[data-af-handover-step="KEK_REWRAP"]')?.textContent).toContain('квитанция исполнителя не получена');
    expect(reopened.el.querySelector('[data-af-partner-handover-mchd]')?.textContent).toContain('ожидает внешнего подтверждения');
    expect(reopened.el.querySelector('[data-af-partner-handover-license]')?.textContent).toContain('2026-12-20T23:33:20Z');
    expect(reopened.el.querySelector('[data-af-partner-handover-license]')?.textContent).toContain('2027-01-05T23:33:20Z');
    expect(reopened.el.querySelector('[data-af-partner-handover-archive]')).not.toBeNull();
    expect(reopened.el.querySelector('[data-af-partner-handover-active]')?.textContent).toContain('Фирма Н');
  });

  it('rejects cross-org response and isolates HTTP wire transport without isVerifiedEio', async () => {
    const transport: PartnerHandoverTransport = {
      getStatus: vi.fn().mockResolvedValue(makeStatus({orgId: ORG_O})),
      executeHandover: vi.fn(),
    };
    const {el} = mountPanel({orgId: ORG_B, role: 'owner', transport});
    el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]')?.click();
    await flush();
    expect(el.querySelector('[data-af-partner-handover-active]')).toBeNull();
    expect(el.querySelector('[data-af-partner-handover-error-detail]')?.textContent).toContain('другой организации');

    // Verify exact HTTP URLs, Idempotency-Key header, and absence of client isVerifiedEio.
    const fetchSpy = vi.fn().mockImplementation(async () =>
      new Response(JSON.stringify(makeStatus()), {status: 200, headers: {'content-type': 'application/json'}}),
    );
    const http = createHttpPartnerHandoverTransport({fetchImpl: fetchSpy as typeof fetch});
    await http.getStatus(ORG_O, {idempotencyKey: 'key-12345678901234'}, new AbortController().signal);
    expect(fetchSpy).toHaveBeenNthCalledWith(
      1,
      `/api/v1/partner/clients/${ORG_O}/handover/status?idempotencyKey=key-12345678901234`,
      expect.objectContaining({method: 'GET'}),
    );
    await http.executeHandover(
      ORG_O,
      {
        idempotencyKey: 'key-12345678901234',
        confirmedByOwner: true,
        intent: HANDOVER_INTENT,
        expectedPartnerFirmId: FIRM_C,
        expectedGrantId: GRANT_C,
        expectedEngagementEpoch: 4,
      },
      new AbortController().signal,
    );
    const [, postInit] = fetchSpy.mock.calls[1] as [string, RequestInit];
    const parsedBody = JSON.parse(String(postInit.body)) as Record<string, unknown>;
    expect(parsedBody['isVerifiedEio']).toBeUndefined();
    expect(parsedBody['confirmedByOwner']).toBe(true);
    expect(parsedBody['intent']).toBe(HANDOVER_INTENT);
    expect((postInit.headers as Record<string, string>)['Idempotency-Key']).toBe('key-12345678901234');
  });

  it('mounts cleanly inside AfPersonaShell owner workspace alongside OrgArchivePanel', async () => {
    window.history.replaceState(null, '', '/?role=owner&section=org_settings');
    const dest: Destination = {
      role: 'owner',
      title: 'Owner',
      screenKey: 'owner',
      navSections: ['cockpit', 'org_settings'],
    };
    const page: Page = {
      orgId: ORG_O,
      orgTitle: 'Организация О',
      role: 'owner',
      period: '2026-12-01 — 2026-12-31',
      freshness: '2026-12-28T00:00:00Z',
      permissionsVersion: 'p1',
      serverTimeSecs: 1_796_600_000,
      validToSecs: 1_796_603_600,
      screen: {
        document: {
          formKey: 'owner',
          version: 1,
          schemaSha256: '0'.repeat(64),
          schemaJson: {
            schemaVersion: 'aifina.ui/v2',
            schemaId: 'owner',
            title: 'owner',
            root: {component: 'AfPage', id: 'page_root', children: []},
          },
        },
        bindings: {},
      } as unknown as Page['screen'],
    };
    const nav: Navigation = {
      orgId: ORG_O,
      active: dest,
      destinations: [dest],
      permissionsVersion: 'p1',
      serverTimeSecs: 1_796_600_000,
      validToSecs: 1_796_603_600,
    };
    const api: PersonaTransport = {
      shell: vi.fn(async () => nav),
      screen: vi.fn(async () => page),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };
    const handoverTransport: PartnerHandoverTransport = {
      getStatus: vi.fn().mockResolvedValue(makeStatus()),
      executeHandover: vi.fn(),
    };
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_O, partnerHandoverTransport: handoverTransport});
    app.mount(el);
    mounted.push({app, el});
    await flush();
    await flush();
    await flush();

    const openBtn = el.querySelector<HTMLButtonElement>('[data-af-partner-handover-open]');
    expect(openBtn).not.toBeNull();
    openBtn?.click();
    await flush();
    expect(el.querySelector('[data-af-partner-handover-active]')?.textContent).toContain('Фирма С');
    expect(el.querySelector('[data-af-org-archive-open]')).not.toBeNull();
  });
});
