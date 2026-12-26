// In-memory only draft recovery across a 401 re-authentication gate inside the same org.
// Never persists draft bodies, amounts, or tokens to Web Storage.
import type {UnsavedReceiptDraft} from '../workbench/queueHelpers';

interface OrgDraftSlot {
  unsavedReceipt: UnsavedReceiptDraft | null;
  unsavedReceiptOwnerKey: string;
  formValues: Map<string, Record<string, string>>;
  targetPath: string;
}

const slots = new Map<string, OrgDraftSlot>();
let lastExpiredOrg = '';
let lastExpiredTarget = '';
let globalDraftCleanupInstalled = false;

function normalizeOrg(orgId: string | undefined): string {
  return (orgId ?? '').trim() || '__default__';
}

function normalizeOwner(ownerKey: string | undefined): string {
  return (ownerKey ?? '').trim();
}

function handleGlobalDraftSessionClose(event: Event): void {
  const reason = (event as CustomEvent<{reason?: string}> | undefined)?.detail?.reason;
  if (event.type === 'aifina:session-expired' && reason === 'expired') {
    return;
  }
  clearAllDraftSnapshots();
}

function ensureGlobalDraftCleanup(): void {
  if (globalDraftCleanupInstalled || typeof window === 'undefined') return;
  globalDraftCleanupInstalled = true;
  window.addEventListener('aifina:logout', handleGlobalDraftSessionClose);
  window.addEventListener('aifina:session-expired', handleGlobalDraftSessionClose);
}

ensureGlobalDraftCleanup();

function ensureSlot(orgId: string | undefined): OrgDraftSlot {
  const key = normalizeOrg(orgId);
  let slot = slots.get(key);
  if (!slot) {
    slot = {unsavedReceipt: null, unsavedReceiptOwnerKey: '', formValues: new Map(), targetPath: ''};
    slots.set(key, slot);
  }
  return slot;
}

export function markSessionExpiredContext(orgId: string | undefined, targetPath: string): void {
  lastExpiredOrg = (orgId ?? '').trim();
  lastExpiredTarget = targetPath;
  ensureSlot(orgId).targetPath = targetPath;
}

export function consumeExpiredReturnTarget(orgId: string | undefined): string | null {
  const normalized = (orgId ?? '').trim();
  if (!lastExpiredTarget) return null;
  if (lastExpiredOrg && normalized && lastExpiredOrg !== normalized) {
    clearAllDraftSnapshots();
    return null;
  }
  const target = lastExpiredTarget;
  lastExpiredTarget = '';
  return target;
}

export function clearOtherOrgDrafts(activeOrgId: string | undefined): void {
  const keepKey = normalizeOrg(activeOrgId);
  for (const key of [...slots.keys()]) {
    if (key !== keepKey) {
      slots.delete(key);
    }
  }
  if (lastExpiredOrg && activeOrgId && lastExpiredOrg !== activeOrgId.trim()) {
    slots.clear();
    lastExpiredOrg = '';
    lastExpiredTarget = '';
  }
}

export function saveUnsavedReceiptSnapshot(
  orgId: string | undefined,
  draft: UnsavedReceiptDraft,
  ownerKey?: string,
): void {
  const slot = ensureSlot(orgId);
  slot.unsavedReceipt = {
    ...draft,
    lines: draft.lines.map(l => ({...l})),
    resources: {...draft.resources},
  };
  slot.unsavedReceiptOwnerKey = normalizeOwner(ownerKey);
}

export function consumeUnsavedReceiptSnapshot(
  orgId: string | undefined,
  ownerKey?: string,
): UnsavedReceiptDraft | null {
  const slot = slots.get(normalizeOrg(orgId));
  if (!slot?.unsavedReceipt) return null;
  const savedOwner = slot.unsavedReceiptOwnerKey;
  const reqOwner = normalizeOwner(ownerKey);
  const saved = slot.unsavedReceipt;
  slot.unsavedReceipt = null;
  slot.unsavedReceiptOwnerKey = '';
  if ((savedOwner || reqOwner) && savedOwner !== reqOwner) {
    return null;
  }
  return saved;
}

export function saveFormValuesSnapshot(
  orgId: string | undefined,
  formSession: string,
  values: Record<string, string>,
): void {
  if (!formSession || Object.keys(values).length === 0) return;
  ensureSlot(orgId).formValues.set(formSession, {...values});
}

export function consumeFormValuesSnapshot(
  orgId: string | undefined,
  formSession: string,
): Record<string, string> | null {
  if (!formSession) return null;
  const slot = slots.get(normalizeOrg(orgId));
  const saved = slot?.formValues.get(formSession) ?? null;
  if (saved) slot?.formValues.delete(formSession);
  return saved;
}

export function clearAllDraftSnapshots(): void {
  slots.clear();
  lastExpiredOrg = '';
  lastExpiredTarget = '';
}
