// Same-profile cross-tab seat lease coordination.
// Only opaque executionContextId and tab heartbeat timestamps touch localStorage;
// SeatLeaseGrant bearer tokens stay strictly in memory (BroadcastChannel same-origin memory).
import type {SeatLeaseGrant} from './seatLease';

export const SEAT_PROFILE_CTX_KEY = 'aifina.seat.ctx.v1';
export const SEAT_TABS_KEY_PREFIX = 'aifina.seat.tabs.v1.';
export const SEAT_CHANNEL_NAME = 'aifina:seat-lease:v1';
export const TAB_STALE_MS = 120_000;

export interface ChannelLike {
  postMessage(message: unknown): void;
  addEventListener(type: 'message', listener: (event: MessageEvent<unknown>) => void): void;
  removeEventListener(type: 'message', listener: (event: MessageEvent<unknown>) => void): void;
  close(): void;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export interface LockManagerLike {
  request<T>(name: string, callback: () => Promise<T>): Promise<T>;
}

export type SeatSyncMessage =
  | {readonly type: 'sync_request'; readonly scopeKey: string; readonly fromTabId: string}
  | {readonly type: 'grant'; readonly scopeKey: string; readonly ownerTabId: string; readonly grant: SeatLeaseGrant}
  | {
    readonly type: 'owner_handoff';
    readonly scopeKey: string;
    readonly fromTabId: string;
    readonly nextOwnerTabId: string;
    readonly grant: SeatLeaseGrant;
  }
  | {
    readonly type: 'revoked';
    readonly scopeKey: string;
    readonly fromTabId: string;
    readonly leaseId: string | null;
    readonly fencingSeq: number | null;
    readonly errorCode: string;
    readonly requestId: string;
  };

export interface SeatTabCoordinatorOptions {
  readonly scopeKey: string;
  readonly storage?: StorageLike | null | undefined;
  readonly channelFactory?: ((name: string) => ChannelLike) | null | undefined;
  readonly locks?: LockManagerLike | null | undefined;
  readonly nowMs?: (() => number) | undefined;
  readonly tabId?: string | undefined;
  readonly staleMs?: number | undefined;
  readonly syncWaitMs?: number | undefined;
  readonly parseGrant: (raw: unknown) => SeatLeaseGrant;
  readonly onMessage: (msg: SeatSyncMessage) => void;
}

export interface SeatTabCoordinator {
  readonly tabId: string;
  readonly scopeKey: string;
  readonly executionContextId: string;
  touch(): void;
  hasLiveSiblings(): boolean;
  broadcastGrant(grant: SeatLeaseGrant): void;
  broadcastRevoked(info: {
    readonly leaseId: string | null;
    readonly fencingSeq: number | null;
    readonly errorCode: string;
    readonly requestId: string;
  }): void;
  handoffOwner(grant: SeatLeaseGrant): string[];
  unregisterRemaining(): string[];
  requestSync(): Promise<void>;
  withAcquireLock<T>(fn: () => Promise<T>): Promise<T>;
  dispose(): void;
}

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;

function defaultStorage(): StorageLike | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

function defaultChannelFactory(): ((name: string) => ChannelLike) | null {
  if (typeof BroadcastChannel === 'undefined') return null;
  return name => new BroadcastChannel(name);
}

function defaultLocks(): LockManagerLike | null {
  if (typeof navigator === 'undefined') return null;
  const maybeLocks = (navigator as Navigator & {locks?: LockManagerLike}).locks;
  return maybeLocks && typeof maybeLocks.request === 'function' ? maybeLocks : null;
}

function makeUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `ctx-${Date.now()}-${Math.random().toString(36).slice(2, 12)}`;
}

function safeScopeSuffix(scopeKey: string): string {
  const cleaned = scopeKey.trim().replace(/[^A-Za-z0-9._:-]/g, '_');
  return cleaned.length > 0 ? cleaned.slice(0, 96) : 'default';
}

export function seatProfileContextKey(scopeKey: string): string {
  return `${SEAT_PROFILE_CTX_KEY}.${safeScopeSuffix(scopeKey)}`;
}

function getOrCreateScopedContextId(storage: StorageLike | null, scopeKey: string): string {
  const storageKey = seatProfileContextKey(scopeKey);
  if (storage) {
    try {
      const existing = storage.getItem(storageKey);
      if (existing && SAFE_ID_RE.test(existing)) return existing;
    } catch {
      // Ignore storage read errors in restricted contexts.
    }
  }
  const fresh = makeUuid();
  if (storage) {
    try {
      storage.setItem(storageKey, fresh);
    } catch {
      // Ignore storage write errors in restricted contexts.
    }
  }
  return fresh;
}

function readRegistry(storage: StorageLike | null, key: string, now: number, staleMs: number): Record<string, number> {
  if (!storage) return {};
  try {
    const raw = storage.getItem(key);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const out: Record<string, number> = {};
    for (const [id, ts] of Object.entries(parsed as Record<string, unknown>)) {
      if (SAFE_ID_RE.test(id) && typeof ts === 'number' && Number.isFinite(ts) && now - ts < staleMs) {
        out[id] = ts;
      }
    }
    return out;
  } catch {
    return {};
  }
}

function writeRegistry(storage: StorageLike | null, key: string, map: Record<string, number>): void {
  if (!storage) return;
  try {
    if (Object.keys(map).length === 0) storage.removeItem(key);
    else storage.setItem(key, JSON.stringify(map));
  } catch {
    // Ignore storage write errors in restricted contexts.
  }
}

export function isFresherGrant(current: SeatLeaseGrant | null, incoming: SeatLeaseGrant): boolean {
  if (!current) return true;
  if (incoming.leaseId === current.leaseId) {
    if (incoming.fencingSeq > current.fencingSeq) return true;
    return incoming.fencingSeq === current.fencingSeq && incoming.expiresAtSecs >= current.expiresAtSecs;
  }
  if (incoming.poolEpoch !== current.poolEpoch) return incoming.poolEpoch > current.poolEpoch;
  if (incoming.placementEpoch !== current.placementEpoch) return incoming.placementEpoch > current.placementEpoch;
  return incoming.expiresAtSecs >= current.expiresAtSecs;
}

export function createSeatTabCoordinator(options: SeatTabCoordinatorOptions): SeatTabCoordinator {
  const scopeKey = options.scopeKey || 'default';
  const storage = options.storage === undefined ? defaultStorage() : options.storage;
  const channelFactory = options.channelFactory === undefined ? defaultChannelFactory() : options.channelFactory;
  const locks = options.locks === undefined ? defaultLocks() : options.locks;
  const nowMs = options.nowMs ?? (() => Date.now());
  const staleMs = options.staleMs ?? TAB_STALE_MS;
  const syncWaitMs = options.syncWaitMs ?? 40;
  const tabId = options.tabId ?? makeUuid();
  const suffix = safeScopeSuffix(scopeKey);
  const registryKey = SEAT_TABS_KEY_PREFIX + suffix;
  const executionContextId = getOrCreateScopedContextId(storage, scopeKey);

  let disposed = false;
  let channel: ChannelLike | null = null;
  try {
    channel = channelFactory ? channelFactory(SEAT_CHANNEL_NAME) : null;
  } catch {
    channel = null;
  }

  function touch(): void {
    if (disposed) return;
    const now = nowMs();
    const map = readRegistry(storage, registryKey, now, staleMs);
    map[tabId] = now;
    writeRegistry(storage, registryKey, map);
  }

  function remainingIds(): string[] {
    const now = nowMs();
    const map = readRegistry(storage, registryKey, now, staleMs);
    delete map[tabId];
    return Object.keys(map).sort();
  }

  function unregisterRemaining(): string[] {
    const now = nowMs();
    const map = readRegistry(storage, registryKey, now, staleMs);
    delete map[tabId];
    writeRegistry(storage, registryKey, map);
    return Object.keys(map).sort();
  }

  function post(msg: SeatSyncMessage): void {
    if (!channel) return;
    try {
      channel.postMessage(msg);
    } catch {
      // Ignore closed/unavailable channel.
    }
  }

  const onChannelMessage = (event: MessageEvent<unknown>): void => {
    if (disposed) return;
    const data = event.data;
    if (!data || typeof data !== 'object') return;
    const r = data as Record<string, unknown>;
    if (r['scopeKey'] !== scopeKey) return;
    const type = r['type'];
    if (type === 'sync_request') {
      if (typeof r['fromTabId'] !== 'string' || r['fromTabId'] === tabId) return;
      options.onMessage({type: 'sync_request', scopeKey, fromTabId: r['fromTabId']});
      return;
    }
    if (type === 'grant') {
      if (typeof r['ownerTabId'] !== 'string' || r['ownerTabId'] === tabId) return;
      try {
        const grant = options.parseGrant(r['grant']);
        options.onMessage({type: 'grant', scopeKey, ownerTabId: r['ownerTabId'], grant});
      } catch {
        // Ignore malformed or expired grant frames.
      }
      return;
    }
    if (type === 'owner_handoff') {
      if (
        typeof r['fromTabId'] !== 'string'
        || r['fromTabId'] === tabId
        || typeof r['nextOwnerTabId'] !== 'string'
      ) return;
      try {
        const grant = options.parseGrant(r['grant']);
        options.onMessage({
          type: 'owner_handoff',
          scopeKey,
          fromTabId: r['fromTabId'],
          nextOwnerTabId: r['nextOwnerTabId'],
          grant,
        });
      } catch {
        // Ignore malformed or expired grant frames.
      }
      return;
    }
    if (type === 'revoked') {
      if (typeof r['fromTabId'] !== 'string' || r['fromTabId'] === tabId) return;
      options.onMessage({
        type: 'revoked',
        scopeKey,
        fromTabId: r['fromTabId'],
        leaseId: typeof r['leaseId'] === 'string' ? r['leaseId'] : null,
        fencingSeq: typeof r['fencingSeq'] === 'number' && Number.isSafeInteger(r['fencingSeq']) ? r['fencingSeq'] : null,
        errorCode: typeof r['errorCode'] === 'string' ? r['errorCode'] : 'SEAT_LEASE_INVALID',
        requestId: typeof r['requestId'] === 'string' ? r['requestId'] : '',
      });
    }
  };

  channel?.addEventListener('message', onChannelMessage);
  touch();

  return {
    tabId,
    scopeKey,
    executionContextId,
    touch,
    hasLiveSiblings(): boolean {
      return remainingIds().length > 0;
    },
    broadcastGrant(grant: SeatLeaseGrant): void {
      touch();
      post({type: 'grant', scopeKey, ownerTabId: tabId, grant});
    },
    broadcastRevoked(info): void {
      post({
        type: 'revoked',
        scopeKey,
        fromTabId: tabId,
        leaseId: info.leaseId,
        fencingSeq: info.fencingSeq,
        errorCode: info.errorCode,
        requestId: info.requestId,
      });
    },
    handoffOwner(grant: SeatLeaseGrant): string[] {
      const remaining = unregisterRemaining();
      const nextOwnerTabId = remaining[0];
      if (nextOwnerTabId) {
        post({type: 'owner_handoff', scopeKey, fromTabId: tabId, nextOwnerTabId, grant});
      }
      return remaining;
    },
    unregisterRemaining,
    async requestSync(): Promise<void> {
      if (!channel || remainingIds().length === 0) return;
      post({type: 'sync_request', scopeKey, fromTabId: tabId});
      if (syncWaitMs > 0) {
        await new Promise<void>(resolve => setTimeout(resolve, syncWaitMs));
      }
    },
    async withAcquireLock<T>(fn: () => Promise<T>): Promise<T> {
      if (!locks) return fn();
      return locks.request(`aifina-seat-acquire:${suffix}`, fn);
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      unregisterRemaining();
      channel?.removeEventListener('message', onChannelMessage);
      try {
        channel?.close();
      } catch {
        // Ignore close errors.
      }
      channel = null;
    },
  };
}
