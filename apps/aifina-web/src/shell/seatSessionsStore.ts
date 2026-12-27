// Scope-keyed store for pending / unknown-outcome admin seat evictions.
// Kept strictly outside the panel component so unmount/remount, screen switch, or resize
// never drops an in-progress or ambiguous eviction outcome and never frees a slot implicitly.
// Never stores lease tokens, hashes, or other bearer material.

export type PendingEvictionPhase = 'soft_evict_pending' | 'unknown_outcome' | 'awaiting_reread';

export interface PendingSeatEviction {
  readonly leaseId: string;
  readonly phase: PendingEvictionPhase;
  readonly status: string;
  readonly clientGraceWindow: number;
  readonly fencingSeq?: number;
  readonly reason: string;
  readonly expiresAtSecs?: number;
  readonly requestId?: string;
}

const pendingByScope = new Map<string, Record<string, PendingSeatEviction>>();

export function readPendingEvictions(scopeKey: string): Record<string, PendingSeatEviction> {
  return {...(pendingByScope.get(scopeKey) ?? {})};
}

export function writePendingEvictions(
  scopeKey: string,
  next: Record<string, PendingSeatEviction>,
): void {
  if (Object.keys(next).length === 0) {
    pendingByScope.delete(scopeKey);
    return;
  }
  pendingByScope.set(scopeKey, {...next});
}

export function resetSeatSessionsScope(scopeKey: string): void {
  pendingByScope.delete(scopeKey);
}

export function clearAllSeatSessionsStores(): void {
  pendingByScope.clear();
}
