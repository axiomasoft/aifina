// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfOcrMatchPanel } from './AfOcrMatchPanel';
import {
  createOcrMatchReviewController,
  formatOcrMoney,
  type OcrDraftRecord,
  type OcrMatchTransportPort,
  type OcrReviewScope,
  type OcrTransportError,
} from './ocrMatchReview';
import { httpOcrMatchTransport } from './ocrMatchReviewHttp';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const money = (minor: string, currency: CurrencyCode = RUB): MoneyDto => ({
  minor: minor as MoneyDto['minor'],
  currency,
});

const SCOPE_A_P7: OcrReviewScope = {
  orgId: 'org_a',
  actorId: 'usr_acc',
  roleId: 'primary_accountant',
  permissionVersion: 'p7',
  sessionExpired: false,
  canDraft: true,
  canRead: true,
  canResolvePair: true,
  canPost: true,
};

const SCOPE_B_P7: OcrReviewScope = {
  ...SCOPE_A_P7,
  orgId: 'org_b',
};

function makeBaseDraft(overrides: Partial<OcrDraftRecord> = {}): OcrDraftRecord {
  return {
    orgId: 'org_a',
    draftId: 'doc_01J0000000000000000000001D',
    sourceBlobRef: 'vault://sha256/pdf-d-bytes',
    contentDigestSha256: 'pdf-d-sha256',
    filename: 'invoice-d.pdf',
    sourceKind: 'pdf',
    revision: 1,
    lastConfirmedRevision: 0,
    factsHash: 'facts-v1',
    posted: false,
    postingGroupCount: 0,
    ocrHistoryCount: 1,
    latestOcrProposedMinor: '125900',
    verifiedFields: {
      gross_total: {
        fieldName: 'gross_total',
        page: 1,
        sourceBlobRef: 'vault://sha256/pdf-d-bytes',
        proposedValue: '125900',
        confirmedValue: '125900',
        currency: RUB,
        authorId: 'ocr_engine',
        confirmedRevision: 0,
        confirmedAtSecs: 1700000000,
      },
    },
    artifacts: [
      {
        artifactId: 'art_scan_d',
        kind: 'scan',
        sourceBlobRef: 'vault://sha256/pdf-d-bytes',
        filename: 'invoice-d.pdf',
        previewLabel: 'Скан PDF D (стр. 1)',
        viewable: true,
      },
    ],
    events: [
      {
        eventId: 'evt_ocr_1',
        eventKind: 'ocr_extracted',
        source: 'scan',
        recordedAtSecs: 1700000001,
        idempotentReplay: false,
      },
    ],
    pendingPair: null,
    lastConfirmedVersion: 'v1',
    thumbnailUrl: 'data:image/png;base64,stub-thumb-safe',
    permissionVersion: 'p7',
    manualDocPath: '/primary_docs/doc_01J0000000000000000000001D',
    ...overrides,
  };
}

let mountedApp: ReturnType<typeof createApp> | null = null;
let rootEl: HTMLDivElement | null = null;

function mountPanel(ctrl: ReturnType<typeof createOcrMatchReviewController>, onOpenManualDoc?: (p: string) => void) {
  rootEl = document.createElement('div');
  document.body.appendChild(rootEl);
  mountedApp = createApp({
    render: () =>
      h(AfOcrMatchPanel, {
        controller: ctrl,
        ...(onOpenManualDoc ? { onOpenManualDoc } : {}),
      }),
  });
  mountedApp.mount(rootEl);
  return rootEl;
}

function unmountPanel() {
  mountedApp?.unmount();
  mountedApp = null;
  rootEl?.remove();
  rootEl = null;
}

afterEach(() => {
  unmountPanel();
  window.history.replaceState(null, '', '/');
});

describe('B60b OCR review and scan-EDO match in Vue', () => {
  it('Z148: corrects OCR 125900 -> 125000, survives disconnect and re-upload under new name, handles photo copy and unreadable file replacement', async () => {
    let clock = 10_000;
    let stored = makeBaseDraft();
    let failSaveDisconnect = true;
    let unreadableOnce = false;
    const savedByDigest = new Map<string, OcrDraftRecord>([[stored.contentDigestSha256, stored]]);

    const transport: OcrMatchTransportPort = {
      async intakeFile(req) {
        if (unreadableOnce) {
          unreadableOnce = false;
          throw {
            status: 422,
            code: 'aifina.ocr.unreadable_file',
            message: 'Не удалось прочитать изображение. Замените файл.',
          } satisfies OcrTransportError;
        }
        const existing = savedByDigest.get(req.contentDigestSha256);
        if (existing) {
          // Late re-OCR never overwrites author-confirmed 125000.
          return { ...existing, filename: req.filename, ocrHistoryCount: existing.ocrHistoryCount + 1 };
        }
        const created = makeBaseDraft({
          draftId: `doc_photo_${req.contentDigestSha256}`,
          sourceKind: req.sourceKind,
          filename: req.filename,
          sourceBlobRef: req.sourceBlobRef,
          contentDigestSha256: req.contentDigestSha256,
        });
        savedByDigest.set(req.contentDigestSha256, created);
        return created;
      },
      async loadDraft() {
        return stored;
      },
      async saveField(req) {
        const nextField = {
          ...stored.verifiedFields.gross_total!,
          confirmedValue: req.confirmedValueMinor,
          authorId: 'usr_acc',
          confirmedRevision: stored.revision + 1,
        };
        stored = {
          ...stored,
          revision: stored.revision + 1,
          lastConfirmedRevision: stored.revision + 1,
          lastConfirmedVersion: `v${stored.revision + 1}`,
          verifiedFields: { gross_total: nextField },
        };
        savedByDigest.set(stored.contentDigestSha256, stored);
        if (failSaveDisconnect) {
          failSaveDisconnect = false;
          throw {
            status: 0,
            code: 'aifina.network.disconnected',
            message: 'Обрыв связи после сохранения.',
            retryable: true,
          } satisfies OcrTransportError;
        }
        return stored;
      },
      async reconcileAttempt() {
        clock += 240;
        return stored;
      },
      async resolvePair() {
        return stored;
      },
      async postDocument() {
        return stored;
      },
    };

    const ctrl = createOcrMatchReviewController({
      transport,
      initialScope: SCOPE_A_P7,
      clockMs: () => clock,
    });
    const el = mountPanel(ctrl);

    expect(
      await ctrl.intakeUpload({
        filename: 'invoice-d.pdf',
        sourceKind: 'pdf',
        sourceBlobRef: 'vault://sha256/pdf-d-bytes',
        contentDigestSha256: 'pdf-d-sha256',
        attemptKey: 'att-z148-pdf',
      }),
    ).toBe(true);
    await nextTick();
    expect(el.querySelector('[data-af-ocr-proposal]')?.textContent).toContain('1');
    expect(el.querySelector('[data-af-ocr-proposal]')?.textContent).toContain('259');

    // Fix 125900 -> 125000 before saving; save disconnects after server persisted it.
    ctrl.updateEditedValue('125000');
    expect(await ctrl.saveConfirmedField('att-z148-save')).toBe(false);
    await nextTick();
    expect(ctrl.status.value).toBe('pending_recovery');
    expect(ctrl.pendingAttempt.value?.attemptKey).toBe('att-z148-save');

    // Destroy & remount panel (layout resize/nav) — pending attempt & draft survive in controller.
    unmountPanel();
    const elAfterResize = mountPanel(ctrl);
    expect(ctrl.pendingAttempt.value?.editedMinor).toBe('125000');

    // Recover draft by attemptKey after disconnect.
    expect(await ctrl.reconcileAfterDisconnect('att-z148-save')).toBe(true);
    await nextTick();
    expect(Number.parseFloat(ctrl.recoveryDurationSecs.value)).toBeGreaterThanOrEqual(0);
    expect(ctrl.draft.value?.verifiedFields.gross_total?.confirmedValue).toBe('125000');
    expect(ctrl.draft.value?.verifiedFields.gross_total?.proposedValue).toBe('125900');
    expect(ctrl.draft.value?.postingGroupCount).toBe(0);
    expect(elAfterResize.querySelector('[data-af-ocr-confirmed-value]')?.textContent).toContain('1');
    expect(elAfterResize.querySelector('[data-af-ocr-confirmed-value]')?.textContent).toContain('250');

    // Re-upload identical bytes under a new filename -> same single draft, manual edit preserved.
    expect(
      await ctrl.intakeUpload({
        filename: 'invoice-d-renamed.pdf',
        sourceKind: 'pdf',
        sourceBlobRef: 'vault://sha256/pdf-d-bytes',
        contentDigestSha256: 'pdf-d-sha256',
        attemptKey: 'att-z148-rename',
      }),
    ).toBe(true);
    expect(ctrl.draft.value?.draftId).toBe(stored.draftId);
    expect(ctrl.draft.value?.verifiedFields.gross_total?.confirmedValue).toBe('125000');
    expect(ctrl.draft.value?.verifiedFields.gross_total?.proposedValue).toBe('125900');
    expect(ctrl.draft.value?.postingGroupCount).toBe(0);

    // Unreadable file shows error and allows replacement.
    unreadableOnce = true;
    expect(
      await ctrl.intakeUpload({
        filename: 'blurry.jpg',
        sourceKind: 'photo',
        sourceBlobRef: 'vault://sha256/blurry',
        contentDigestSha256: 'blurry-sha',
        attemptKey: 'att-z148-blurry',
      }),
    ).toBe(false);
    await nextTick();
    expect(ctrl.status.value).toBe('ocr_error');
    expect(elAfterResize.querySelector('[data-af-ocr-replace]')).not.toBeNull();
    expect(
      await ctrl.replaceUnreadableFile({
        filename: 'clear-photo.jpg',
        sourceKind: 'photo',
        sourceBlobRef: 'vault://sha256/clear-photo',
        contentDigestSha256: 'clear-photo-sha',
        attemptKey: 'att-z148-photo',
      }),
    ).toBe(true);
    expect(ctrl.draft.value?.sourceKind).toBe('photo');
    ctrl.dispose();
  });

  it('Z149: separates scan, EDO original, and printed view; deduplicates replay event; posts only via explicit command', async () => {
    let postCalls = 0;
    let state = makeBaseDraft({
      verifiedFields: {
        gross_total: {
          fieldName: 'gross_total',
          page: 1,
          sourceBlobRef: 'vault://sha256/pdf-d-bytes',
          proposedValue: '125900',
          confirmedValue: '125000',
          currency: RUB,
          authorId: 'usr_acc',
          confirmedRevision: 2,
          confirmedAtSecs: 1700000010,
        },
      },
      artifacts: [
        { artifactId: 'art_scan', kind: 'scan', sourceBlobRef: 'vault://sha256/scan', filename: 'scan.pdf', previewLabel: 'Скан', viewable: true },
        { artifactId: 'art_edo', kind: 'edo_original', sourceBlobRef: 'vault://sha256/edo-xml', filename: 'orig.xml', previewLabel: 'Оригинал ЭДО', viewable: true },
        { artifactId: 'art_print', kind: 'printed_view', sourceBlobRef: 'vault://sha256/print-pdf', filename: 'print.pdf', previewLabel: 'Печатное представление', viewable: true },
      ],
      events: [
        { eventId: 'ev_1', eventKind: 'edo_received', source: 'edo', recordedAtSecs: 10, idempotentReplay: false },
        { eventId: 'ev_1_replay', eventKind: 'edo_received', source: 'edo', recordedAtSecs: 11, idempotentReplay: true },
        { eventId: 'ev_2', eventKind: 'edo_buyer_title', source: 'edo', recordedAtSecs: 12, idempotentReplay: false },
      ],
      pendingPair: {
        pairId: 'pair_z149',
        existingDocId: 'doc_01J0000000000000000000001D',
        existingRevision: 2,
        existingSource: 'scan',
        existingTotal: money('125000'),
        existingNumber: 'INV-1',
        candidateDocId: 'doc_edo_exact',
        candidateRevision: 1,
        candidateSource: 'edo',
        candidateTotal: money('125000'),
        candidateNumber: 'INV-1',
        dedupAction: 'attach_edo_original_to_existing_record',
        blockReason: null,
        lineCount: 1,
        resolvedBasisDocId: 'doc_01J0000000000000000000001D',
        resolvedReason: 'Exact economic match',
        resolvedBy: 'usr_acc',
        resolvedAtSecs: 1700000020,
        groupCount: 1,
      },
    });

    const ctrl = createOcrMatchReviewController({
      transport: {
        intakeFile: async () => state,
        loadDraft: async () => state,
        saveField: async () => state,
        reconcileAttempt: async () => state,
        resolvePair: async () => state,
        postDocument: async () => {
          postCalls++;
          state = { ...state, posted: true, postingGroupCount: 1 };
          return state;
        },
      },
      initialScope: SCOPE_A_P7,
    });
    const el = mountPanel(ctrl);

    expect(await ctrl.openDraft(state.draftId)).toBe(true);
    await nextTick();
    expect(postCalls).toBe(0);
    expect(el.querySelectorAll('[data-af-ocr-artifact]')).toHaveLength(3);
    ctrl.selectArtifact('art_edo');
    await nextTick();
    expect(el.querySelector('[data-af-ocr-active-artifact]')?.getAttribute('data-af-ocr-active-artifact')).toBe('edo_original');
    ctrl.selectArtifact('art_print');
    await nextTick();
    expect(el.querySelector('[data-af-ocr-active-artifact]')?.getAttribute('data-af-ocr-active-artifact')).toBe('printed_view');
    expect(el.querySelector('[data-af-ocr-pair-groups]')?.textContent).toContain('1');
    expect(el.querySelectorAll('[data-af-ocr-event]')).toHaveLength(3);

    expect(await ctrl.postSeparately('att-post-z149')).toBe(true);
    await nextTick();
    expect(postCalls).toBe(1);
    expect(ctrl.draft.value?.posted).toBe(true);
    expect((el.querySelector('[data-af-ocr-input-minor]') as HTMLInputElement).disabled).toBe(true);
    expect((el.querySelector('[data-af-ocr-save]') as HTMLButtonElement).disabled).toBe(true);
    ctrl.dispose();
  });

  it('Z150: halts auto-merge on 125001 vs 125000, handles concurrent conflict, resolves basis, and scrubs thumbnail/values/links on p7->p8 revocation', async () => {
    let state = makeBaseDraft({
      revision: 2,
      pendingPair: {
        pairId: 'pair_z150',
        existingDocId: 'doc_scan_125000',
        existingRevision: 2,
        existingSource: 'scan',
        existingTotal: money('125000'),
        existingNumber: 'INV-1',
        candidateDocId: 'doc_edo_125001',
        candidateRevision: 1,
        candidateSource: 'edo',
        candidateTotal: money('125001'),
        candidateNumber: 'INV-1',
        dedupAction: 'possible_duplicate_hard_block',
        blockReason: 'POSSIBLE_DUPLICATE_HARD_BLOCK',
        lineCount: 1,
        resolvedBasisDocId: null,
        resolvedReason: null,
        resolvedBy: null,
        resolvedAtSecs: null,
        groupCount: 1,
      },
    });
    let conflictOnce = true;

    const ctrl = createOcrMatchReviewController({
      transport: {
        intakeFile: async () => state,
        loadDraft: async () => state,
        saveField: async () => {
          if (conflictOnce) {
            conflictOnce = false;
            throw {
              status: 409,
              code: 'aifina.ocr.revision_conflict',
              message: 'Редакция изменена с другого устройства.',
              currentVersion: 'v3-remote',
              currentFieldValueMinor: '125001',
            } satisfies OcrTransportError;
          }
          return state;
        },
        reconcileAttempt: async () => state,
        resolvePair: async (req) => {
          state = {
            ...state,
            pendingPair: {
              ...state.pendingPair!,
              resolvedBasisDocId: req.chosenDocId,
              resolvedReason: req.rationale,
              resolvedBy: 'usr_acc',
              resolvedAtSecs: 1700000099,
              groupCount: 1,
            },
          };
          return state;
        },
        postDocument: async () => state,
      },
      initialScope: SCOPE_A_P7,
    });
    const el = mountPanel(ctrl);

    expect(await ctrl.openDraft(state.draftId)).toBe(true);
    await nextTick();
    expect(el.querySelector('[data-af-ocr-pair-reason]')?.textContent).toContain('POSSIBLE_DUPLICATE_HARD_BLOCK');

    // Concurrent edit returns 409 conflict showing attemptKey, last confirmed version, and comparison.
    ctrl.updateEditedValue('125000');
    expect(await ctrl.saveConfirmedField('att-z150-concurrent')).toBe(false);
    await nextTick();
    expect(ctrl.status.value).toBe('conflict');
    expect(el.querySelector('[data-af-ocr-conflict-attempt]')?.textContent).toBe('att-z150-concurrent');
    expect(el.querySelector('[data-af-ocr-conflict-current]')?.textContent).toBe('v3-remote');

    // Resolve pair basis manually — still 1 group, no second group created.
    expect(
      await ctrl.resolvePairConflict('doc_edo_125001', 'Подтверждено по оригиналу ЭДО', 'att-z150-pair'),
    ).toBe(true);
    await nextTick();
    expect(el.querySelector('[data-af-ocr-pair-resolved]')?.textContent).toContain('doc_edo_125001');
    expect(el.querySelector('[data-af-ocr-pair-groups]')?.textContent).toContain('1');

    // Revocation p7 -> p8 MUST scrub thumbnail, field values, and links completely.
    ctrl.scrubForRevocation('Права отозваны (p8).', 'p8');
    await nextTick();
    expect(ctrl.status.value).toBe('forbidden');
    expect(el.querySelector('[data-af-ocr-thumbnail]')).toBeNull();
    expect(el.querySelector('[data-af-ocr-input-minor]')).toBeNull();
    expect(el.querySelector('[data-af-ocr-manual-link]')).toBeNull();
    expect(el.querySelector('[data-af-ocr-pair]')).toBeNull();
    expect(el.querySelector('[data-af-ocr-perm-version]')?.textContent).toContain('p8');
    ctrl.dispose();
  });

  it('guards 403/503 before & after entry, forbids auto-substitution on 404, isolates org switches, restores expired session focus only in allowed org, and supports rollback mode', async () => {
    let mode: 'ok' | '403' | '503' | '404' = '503';
    const manualOpened: string[] = [];
    const doc = makeBaseDraft();
    const ctrl = createOcrMatchReviewController({
      transport: {
        intakeFile: async () => doc,
        loadDraft: async () => {
          if (mode === '403') throw { status: 403, code: 'aifina.auth.access_denied', message: 'Forbidden' };
          if (mode === '503') throw { status: 503, code: 'aifina.infra.upstream_unavailable', message: 'Unavailable' };
          if (mode === '404') throw { status: 404, code: 'aifina.docs.not_found', message: 'Missing' };
          return doc;
        },
        saveField: async () => doc,
        reconcileAttempt: async () => doc,
        resolvePair: async () => doc,
        postDocument: async () => doc,
      },
      initialScope: SCOPE_A_P7,
      rollbackMode: true,
    });
    const el = mountPanel(ctrl, (p) => manualOpened.push(p));

    // 503 before entry
    expect(await ctrl.openDraft(doc.draftId)).toBe(false);
    expect(ctrl.status.value).toBe('unavailable');

    // Ok + rollback mode keeps preview and manual doc link
    mode = 'ok';
    expect(await ctrl.openDraft(doc.draftId)).toBe(true);
    await nextTick();
    expect(el.querySelector('[data-af-ocr-rollback]')).not.toBeNull();
    (el.querySelector('[data-af-ocr-manual-link]') as HTMLButtonElement).click();
    expect(manualOpened).toEqual([doc.manualDocPath]);
    expect(await ctrl.saveConfirmedField('att-rb')).toBe(false);

    // 404 never auto-substitutes another object
    mode = '404';
    expect(await ctrl.openDraft('doc_missing')).toBe(false);
    expect(ctrl.status.value).toBe('not_found');
    expect(ctrl.draft.value).toBeNull();

    // Session expiration keeps focusKey strictly in org_a; restoring into org_b clears it.
    mode = 'ok';
    expect(await ctrl.openDraft(doc.draftId)).toBe(true);
    ctrl.expireSession();
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.draft.value).toBeNull();
    expect(ctrl.focusTargetKey.value).toBe('field:gross_total');

    expect(await ctrl.restoreSession(SCOPE_B_P7)).toBe(false);
    expect(ctrl.scope.value.orgId).toBe('org_b');
    expect(ctrl.draft.value).toBeNull();
    expect(ctrl.focusTargetKey.value).toBe('');

    // 403 after entry scrubs state
    ctrl.switchScope(SCOPE_A_P7);
    expect(await ctrl.openDraft(doc.draftId)).toBe(true);
    mode = '403';
    expect(await ctrl.openDraft(doc.draftId)).toBe(false);
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.draft.value).toBeNull();
    ctrl.dispose();
  });

  it('B60B-02 + canonical money: scrubs pendingAttempt on revocation and rejects non-canonical i64 minors', async () => {
    const doc = makeBaseDraft({
      draftId: 'doc_rev_pending',
      filename: 'scan.pdf',
      sourceBlobRef: 'vault://sha256/rev',
      contentDigestSha256: 'rev',
      latestOcrProposedMinor: '125900',
    });
    const ctrl = createOcrMatchReviewController({
      transport: {
        intakeFile: async () => doc,
        loadDraft: async () => doc,
        saveField: async () => {
          throw { status: 0, code: 'aifina.network.disconnected', message: 'drop', retryable: true };
        },
        reconcileAttempt: async () => doc,
        resolvePair: async () => doc,
        postDocument: async () => doc,
      },
      initialScope: SCOPE_A_P7,
    });
    const el = mountPanel(ctrl);
    expect(await ctrl.openDraft(doc.draftId)).toBe(true);
    ctrl.updateEditedValue('125000');
    expect(await ctrl.saveConfirmedField('att-active-drop')).toBe(false);
    expect(ctrl.pendingAttempt.value?.attemptKey).toBe('att-active-drop');
    await nextTick();
    expect(el.querySelector('[data-af-ocr-recover]')).not.toBeNull();

    ctrl.scrubForRevocation('Отозвано p7->p8', 'p8');
    await nextTick();
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.pendingAttempt.value).toBeNull();
    expect(el.querySelector('[data-af-ocr-recover]')).toBeNull();
    expect(el.querySelector('[data-af-ocr-thumbnail]')).toBeNull();

    // Non-canonical i64 values must render safely as '—' without throwing.
    expect(formatOcrMoney('0125000', RUB)).toBe('—');
    expect(formatOcrMoney('-0', RUB)).toBe('—');
    expect(formatOcrMoney('99999999999999999999', RUB)).toBe('—');
    expect(formatOcrMoney('125000', RUB)).toContain('1');
    ctrl.dispose();
  });

  it('B60B-01: httpOcrMatchTransport targets live primary_docs OCR routes and replacement uses real file input', async () => {
    const calls: { url: string; method: string; body: string }[] = [];
    const fetchMock = vi.fn<typeof globalThis.fetch>(async (input, init) => {
      const url = String(input);
      calls.push({ url, method: String(init?.method ?? 'GET'), body: String(init?.body ?? '') });
      if (url.endsWith('/api/v1/docs/ocr/intake')) {
        return new Response(JSON.stringify({ data: { draftId: 'doc_http_1', orgId: 'org_a', sourceBlobRef: 'vault://sha256/abc', revision: 1, latestOcrProposedMinor: '125900', verifiedFields: {} } }), {
          status: 201,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/pairs/resolution')) {
        return new Response(JSON.stringify({ data: { pairKey: 'p1', existingDocumentId: 'doc_http_1', candidateDocumentId: 'doc_edo_1', chosenDocId: 'doc_edo_1', justification: 'ok', groupCount: 1 } }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ data: { draftId: 'doc_http_1', orgId: 'org_a', sourceBlobRef: 'vault://sha256/abc', revision: 2, latestOcrProposedMinor: '125900', verifiedFields: { gross_total: { fieldName: 'gross_total', page: 1, sourceBlobRef: 'vault://sha256/abc', proposedValue: '125900', confirmedValue: '125000', currency: 'RUB', authorId: 'act_1', confirmedRevision: 2, confirmedAt: 100 } } } }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });

    const http = httpOcrMatchTransport({ fetchImpl: fetchMock });
    const loaded = await http.intakeFile({
      orgId: 'org_a',
      filename: 'scan.pdf',
      sourceKind: 'pdf',
      sourceBlobRef: 'vault://sha256/abc',
      contentDigestSha256: 'abc',
      attemptKey: 'att-http-1',
    });
    expect(loaded.draftId).toBe('doc_http_1');
    const saved = await http.saveField({
      orgId: 'org_a',
      draftId: 'doc_http_1',
      fieldName: 'gross_total',
      expectedRevision: 1,
      confirmedValueMinor: '125000',
      currency: RUB,
      attemptKey: 'att-http-save',
    });
    expect(saved.verifiedFields['gross_total']?.confirmedValue).toBe('125000');
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      'POST /api/v1/docs/ocr/intake',
      'GET /api/v1/docs/ocr/drafts/doc_http_1/verified',
      'POST /api/v1/docs/ocr/drafts/doc_http_1/confirm-field',
    ]);

    let capturedFilename = '';
    const ctrl = createOcrMatchReviewController({
      transport: {
        intakeFile: async (req) => {
          capturedFilename = req.filename;
          return loaded;
        },
        loadDraft: async () => {
          throw { status: 422, code: 'aifina.ocr.unreadable', message: 'Unreadable PDF' };
        },
        saveField: async () => loaded,
        reconcileAttempt: async () => loaded,
        resolvePair: async () => loaded,
        postDocument: async () => loaded,
      },
      initialScope: SCOPE_A_P7,
    });
    const el = mountPanel(ctrl, undefined);
    expect(await ctrl.openDraft('doc_bad')).toBe(false);
    expect(ctrl.status.value).toBe('ocr_error');
    await nextTick();
    const fileInput = el.querySelector('[data-af-ocr-replace-input]') as HTMLInputElement;
    expect(fileInput).not.toBeNull();
    expect(capturedFilename).toBe('');
    ctrl.dispose();
  });
});
