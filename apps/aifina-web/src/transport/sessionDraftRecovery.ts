// In-memory only draft recovery across a 401 re-authentication gate or logout/re-login
// inside the exact same (orgId, actorId) author scope.
// Never persists draft bodies, amounts, or tokens to Web Storage.
import type {UnsavedReceiptDraft} from '../workbench/queueHelpers';

interface OrgDraftSlot {
  actorBound: boolean;
  unsavedReceipt: UnsavedReceiptDraft | null;
  unsavedReceiptOwnerKey: string;
  formValues: Map<string, Record<string, string>>;
  targetPath: string;
}

const slots = new Map<string, OrgDraftSlot>();
let lastExpiredOrg = '';
let lastExpiredActor = '';
let lastExpiredTarget = '';
let globalDraftCleanupInstalled = false;

function normalizeOrg(orgId: string | undefined): string {
  return (orgId ?? '').trim() || '__default__';
}

function normalizeOwner(ownerKey: string | undefined): string {
  return (ownerKey ?? '').trim();
}

function slotKey(orgId: string | undefined, ownerKey?: string | undefined): string {
  const org = normalizeOrg(orgId);
  const owner = normalizeOwner(ownerKey);
  return owner ? `${org}::${owner}` : org;
}

function handleGlobalDraftSessionClose(event: Event): void {
  const reason = (event as CustomEvent<{reason?: string}> | undefined)?.detail?.reason;
  if (event.type === 'aifina:session-expired' && reason === 'expired') {
    return;
  }
  if (event.type === 'aifina:session-expired' && reason === 'logout') {
    // Keep strictly actor-bound slots hidden behind (orgId, actorId) for F8 return;
    // purge all unbound/shared slots immediately on logout.
    for (const [key, slot] of [...slots.entries()]) {
      if (!slot.actorBound) {
        slots.delete(key);
      }
    }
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

function ensureSlot(orgId: string | undefined, ownerKey?: string | undefined): OrgDraftSlot {
  const owner = normalizeOwner(ownerKey);
  const key = slotKey(orgId, owner);
  let slot = slots.get(key);
  if (!slot) {
    slot = {
      actorBound: Boolean(owner),
      unsavedReceipt: null,
      unsavedReceiptOwnerKey: '',
      formValues: new Map(),
      targetPath: '',
    };
    slots.set(key, slot);
  }
  return slot;
}

export function markSessionExpiredContext(
  orgId: string | undefined,
  targetPath: string,
  actorId?: string | undefined,
): void {
  lastExpiredOrg = (orgId ?? '').trim();
  lastExpiredActor = normalizeOwner(actorId);
  lastExpiredTarget = targetPath;
  ensureSlot(orgId, actorId).targetPath = targetPath;
}

export function consumeExpiredReturnTarget(
  orgId: string | undefined,
  actorId?: string | undefined,
): string | null {
  const normalizedOrg = (orgId ?? '').trim();
  const normalizedActor = normalizeOwner(actorId);
  if (!lastExpiredTarget) return null;
  if (lastExpiredOrg && normalizedOrg && lastExpiredOrg !== normalizedOrg) {
    clearOtherOrgDrafts(normalizedOrg);
    lastExpiredOrg = '';
    lastExpiredActor = '';
    lastExpiredTarget = '';
    return null;
  }
  if (lastExpiredActor && normalizedActor && lastExpiredActor !== normalizedActor) {
    lastExpiredOrg = '';
    lastExpiredActor = '';
    lastExpiredTarget = '';
    return null;
  }
  const target = lastExpiredTarget;
  lastExpiredTarget = '';
  return target;
}

export function clearOtherOrgDrafts(activeOrgId: string | undefined): void {
  const keepOrg = normalizeOrg(activeOrgId);
  for (const [key, slot] of [...slots.entries()]) {
    // Author-bound slots stay strictly hidden behind (orgId, actorId) so an authorized author
    // can resume after another employee signs in between (F8).
    if (slot.actorBound) continue;
    if (key !== keepOrg) {
      slots.delete(key);
    }
  }
  if (lastExpiredOrg && activeOrgId && lastExpiredOrg !== activeOrgId.trim()) {
    lastExpiredOrg = '';
    lastExpiredActor = '';
    lastExpiredTarget = '';
  }
}

export function saveUnsavedReceiptSnapshot(
  orgId: string | undefined,
  draft: UnsavedReceiptDraft,
  ownerKey?: string | undefined,
): void {
  const slot = ensureSlot(orgId, ownerKey);
  slot.unsavedReceipt = {
    ...draft,
    lines: draft.lines.map(l => ({...l})),
    resources: {...draft.resources},
  };
  slot.unsavedReceiptOwnerKey = normalizeOwner(ownerKey);
}

export function consumeUnsavedReceiptSnapshot(
  orgId: string | undefined,
  ownerKey?: string | undefined,
): UnsavedReceiptDraft | null {
  const slot = slots.get(slotKey(orgId, ownerKey));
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
  actorId?: string | undefined,
): void {
  if (!formSession || Object.keys(values).length === 0) return;
  ensureSlot(orgId, actorId).formValues.set(formSession, {...values});
}

export function consumeFormValuesSnapshot(
  orgId: string | undefined,
  formSession: string,
  actorId?: string | undefined,
): Record<string, string> | null {
  if (!formSession) return null;
  const slot = slots.get(slotKey(orgId, actorId));
  const saved = slot?.formValues.get(formSession) ?? null;
  if (saved) slot?.formValues.delete(formSession);
  return saved;
}

export function clearAllDraftSnapshots(): void {
  slots.clear();
  lastExpiredOrg = '';
  lastExpiredActor = '';
  lastExpiredTarget = '';
}
