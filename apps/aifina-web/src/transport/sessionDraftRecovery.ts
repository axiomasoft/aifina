// In-memory only draft recovery across a 401 re-authentication gate or logout/re-login
// inside the exact same (orgId, actorId) author scope.
// Never persists draft bodies, amounts, or tokens to Web Storage.
import type {UnsavedReceiptDraft} from '../workbench/queueHelpers';

interface OrgDraftSlot {
  actorBound: boolean;
  unsavedReceipt: UnsavedReceiptDraft | null;
  formValues: Map<string, Record<string, string>>;
  targetPath: string;
}

const slots = new Map<string, OrgDraftSlot>();
let lastExpiredOrg = '';
let lastExpiredActor = '';
let lastExpiredTarget = '';

function normalizeOrg(orgId: string | undefined): string {
  return (orgId ?? '').trim() || '__default__';
}

function normalizeActor(actorId: string | undefined): string {
  return (actorId ?? '').trim();
}

function slotKey(orgId: string | undefined, actorId?: string | undefined): string {
  const org = normalizeOrg(orgId);
  const actor = normalizeActor(actorId);
  return actor ? `${org}::${actor}` : org;
}

function ensureSlot(orgId: string | undefined, actorId?: string | undefined): OrgDraftSlot {
  const actor = normalizeActor(actorId);
  const key = slotKey(orgId, actor);
  let slot = slots.get(key);
  if (!slot) {
    slot = {actorBound: Boolean(actor), unsavedReceipt: null, formValues: new Map(), targetPath: ''};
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
  lastExpiredActor = normalizeActor(actorId);
  lastExpiredTarget = targetPath;
  ensureSlot(orgId, actorId).targetPath = targetPath;
}

export function consumeExpiredReturnTarget(
  orgId: string | undefined,
  actorId?: string | undefined,
): string | null {
  const normalizedOrg = (orgId ?? '').trim();
  const normalizedActor = normalizeActor(actorId);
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
  actorId?: string | undefined,
): void {
  ensureSlot(orgId, actorId).unsavedReceipt = {
    ...draft,
    lines: draft.lines.map(l => ({...l})),
  };
}

export function consumeUnsavedReceiptSnapshot(
  orgId: string | undefined,
  actorId?: string | undefined,
): UnsavedReceiptDraft | null {
  const slot = slots.get(slotKey(orgId, actorId));
  if (!slot?.unsavedReceipt) return null;
  const saved = slot.unsavedReceipt;
  slot.unsavedReceipt = null;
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
