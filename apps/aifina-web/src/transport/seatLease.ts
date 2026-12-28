// Seat lease lifecycle for protected web writes (RFC 8785 X-Seat-Grant).
// Lease bearer tokens stay strictly in closure memory and are never logged or rendered.
import {bff} from './bffClient';
import {canonicalBody} from './canonicalBody';
import {HttpProblem, isJsonContentType, readRequestId} from './http';
import {parseWireJson} from '../money/wireMoney';
import {
  createSeatTabCoordinator,
  isFresherGrant,
  type SeatSyncMessage,
  type SeatTabCoordinator,
} from './seatTabCoordinator';

export const SEAT_PRODUCT_CODE = 'aifina';
export const SEAT_CLIENT_KIND = 'web_browser';

export interface SeatLeaseGrant {
  readonly leaseId: string;
  readonly leaseToken: string;
  readonly fencingSeq: number;
  readonly poolEpoch: number;
  readonly placementEpoch: number;
  readonly heartbeatAfterSec: number;
  readonly expiresAtSecs: number;
}

export interface SeatSummary {
  readonly leaseId: string;
  readonly clientKind: string;
  readonly expiresAtSecs: number;
  readonly principalId?: string;
  readonly status?: string;
  readonly fencingSeq?: number;
  readonly evictionReason?: string;
}

export interface SeatEvictOptions {
  readonly expectedFencingSeq?: number;
  readonly confirm?: boolean;
  readonly signal?: AbortSignal;
}

export interface SeatEvictResult {
  readonly status: string;
  readonly clientGraceWindow: number;
  readonly fencingSeq?: number;
  readonly released?: boolean;
}

export interface SeatLeaseApi {
  active(signal?: AbortSignal): Promise<SeatSummary[]>;
  acquire(executionContextId: string, signal?: AbortSignal): Promise<SeatLeaseGrant>;
  heartbeat(grant: SeatLeaseGrant, signal?: AbortSignal): Promise<SeatLeaseGrant>;
  release(grant: SeatLeaseGrant): Promise<void>;
  evict?(leaseId: string, options?: SeatEvictOptions | AbortSignal): Promise<SeatEvictResult>;
}

export type SeatLeaseStatus =
  | 'idle'
  | 'acquiring'
  | 'active'
  | 'exhausted'
  | 'contested'
  | 'revoked'
  | 'error';

export type SeatErrorKind =
  | 'pool_exhausted'
  | 'slot_contested'
  | 'lease_invalid'
  | 'license_invalid'
  | 'unavailable';

export interface SeatSnapshot {
  readonly status: SeatLeaseStatus;
  readonly expiresAtSecs: number | null;
  readonly heartbeatAfterSec: number | null;
  readonly occupiedCount: number;
  readonly earliestExpirySecs: number | null;
  readonly occupancyKnown?: boolean;
  readonly occupancyError?: boolean;
  readonly occupiedSeats?: readonly SeatSummary[];
  readonly errorCode: string;
  readonly requestId: string;
  readonly acquireUnknown?: boolean;
  readonly activeCheckedBeforeRetry?: boolean;
}

const LEASE_ID_RE = /^lse_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;

export function parseSeatLeaseGrant(raw: unknown, nowSecs = Math.floor(Date.now() / 1000)): SeatLeaseGrant {
  if (!raw || typeof raw !== 'object') throw new TypeError('Invalid seat lease grant');
  const r = raw as Record<string, unknown>;
  if (
    typeof r['leaseId'] !== 'string' || !LEASE_ID_RE.test(r['leaseId'])
    || typeof r['leaseToken'] !== 'string' || r['leaseToken'].length === 0
    || typeof r['fencingSeq'] !== 'number' || !Number.isSafeInteger(r['fencingSeq']) || r['fencingSeq'] < 0
    || typeof r['poolEpoch'] !== 'number' || !Number.isSafeInteger(r['poolEpoch']) || r['poolEpoch'] < 0
    || typeof r['placementEpoch'] !== 'number' || !Number.isSafeInteger(r['placementEpoch']) || r['placementEpoch'] < 0
    || typeof r['heartbeatAfterSec'] !== 'number' || !Number.isSafeInteger(r['heartbeatAfterSec']) || r['heartbeatAfterSec'] <= 0
    || typeof r['expiresAtSecs'] !== 'number' || !Number.isSafeInteger(r['expiresAtSecs']) || r['expiresAtSecs'] <= nowSecs
  ) {
    throw new TypeError('Invalid seat lease grant');
  }
  return {
    leaseId: r['leaseId'],
    leaseToken: r['leaseToken'],
    fencingSeq: r['fencingSeq'],
    poolEpoch: r['poolEpoch'],
    placementEpoch: r['placementEpoch'],
    heartbeatAfterSec: r['heartbeatAfterSec'],
    expiresAtSecs: r['expiresAtSecs'],
  };
}

function parseSeatSummaries(raw: unknown): SeatSummary[] {
  if (!Array.isArray(raw)) return [];
  const out: SeatSummary[] = [];
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue;
    const r = item as Record<string, unknown>;
    if (
      typeof r['leaseId'] === 'string'
      && typeof r['clientKind'] === 'string'
      && typeof r['expiresAtSecs'] === 'number'
      && Number.isSafeInteger(r['expiresAtSecs'])
    ) {
      // Strict whitelist: bearer tokens, hashes, slot keys, and context IDs are never retained.
      const entry: {
        leaseId: string;
        clientKind: string;
        expiresAtSecs: number;
        principalId?: string;
        status?: string;
        fencingSeq?: number;
        evictionReason?: string;
      } = {
        leaseId: r['leaseId'],
        clientKind: r['clientKind'],
        expiresAtSecs: r['expiresAtSecs'],
      };
      if (typeof r['principalId'] === 'string' && r['principalId'].trim().length > 0) {
        entry.principalId = r['principalId'].trim();
      }
      if (typeof r['status'] === 'string' && r['status'].trim().length > 0) {
        entry.status = r['status'].trim();
      }
      if (typeof r['fencingSeq'] === 'number' && Number.isSafeInteger(r['fencingSeq']) && r['fencingSeq'] >= 0) {
        entry.fencingSeq = r['fencingSeq'];
      }
      if (typeof r['evictionReason'] === 'string' && r['evictionReason'].trim().length > 0) {
        entry.evictionReason = r['evictionReason'].trim();
      }
      out.push(entry);
    }
  }
  return out;
}

export function seatGrantHeader(grant: SeatLeaseGrant): string {
  return canonicalBody(grant);
}

export function parseSeatEvictResult(raw: unknown): SeatEvictResult {
  if (!raw || typeof raw !== 'object') throw new TypeError('Invalid seat evict result');
  const r = raw as Record<string, unknown>;
  if (typeof r['status'] !== 'string' || r['status'].length === 0) {
    throw new TypeError('Invalid seat evict result');
  }
  const grace = r['clientGraceWindow'];
  const clientGraceWindow = typeof grace === 'number' && Number.isSafeInteger(grace) && grace >= 0 ? grace : 0;
  const out: {
    status: string;
    clientGraceWindow: number;
    fencingSeq?: number;
    released?: boolean;
  } = {status: r['status'], clientGraceWindow};
  if (r['fencingSeq'] !== undefined && r['fencingSeq'] !== null) {
    if (typeof r['fencingSeq'] !== 'number' || !Number.isSafeInteger(r['fencingSeq']) || r['fencingSeq'] < 0) {
      throw new TypeError('Invalid seat evict fencingSeq');
    }
    out.fencingSeq = r['fencingSeq'];
  }
  if (r['released'] !== undefined && r['released'] !== null) {
    if (typeof r['released'] !== 'boolean') {
      throw new TypeError('Invalid seat evict released flag');
    }
    out.released = r['released'];
  }
  return out;
}

/** Only confirmed server eviction (`status === 'evicted'` and `released === true`) frees a slot.
 *  `soft_evict_pending` only revokes write admission; it does NOT count as a freed pool slot. */
export function isSeatEvictFreed(result: SeatEvictResult): boolean {
  return result.status === 'evicted' && result.released === true;
}

export function isUnknownEvictOutcome(error: unknown): boolean {
  if ((error instanceof DOMException || error instanceof Error) && error.name === 'AbortError') {
    return false;
  }
  if (error instanceof TypeError) return true;
  if (error instanceof HttpProblem) {
    if (
      error.status === 400
      || error.status === 403
      || error.status === 409
      || error.status === 422
      || error.status === 429
    ) {
      return false;
    }
    return (
      error.status === 0
      || error.status === 408
      || error.status >= 500
      || error.code === 'aifina.transport.unexpected_content_type'
    );
  }
  return true;
}

const CLIENT_KIND_LABELS: Record<string, string> = {
  web_browser: 'Браузер (web_browser)',
  flutter_desktop: 'Настольный клиент (flutter_desktop)',
  flutter_mobile: 'Мобильный клиент (flutter_mobile)',
  kiosk_pos: 'Киоск / POS (kiosk_pos)',
};

export function formatSeatClientKind(clientKind: string): string {
  return CLIENT_KIND_LABELS[clientKind] ?? clientKind;
}

export function isUnknownAcquireOutcome(error: unknown): boolean {
  if ((error instanceof DOMException || error instanceof Error) && error.name === 'AbortError') {
    return false;
  }
  if (error instanceof TypeError) return true;
  if (error instanceof HttpProblem) {
    if (error.status === 429 || error.status === 409 || error.status === 403 || error.status === 400 || error.status === 422) {
      return false;
    }
    return (
      error.status === 0
      || error.status === 408
      || error.status >= 500
      || error.code === 'aifina.transport.unexpected_content_type'
    );
  }
  return true;
}

export function isSeatError(error: unknown): boolean {
  if (!(error instanceof HttpProblem)) return false;
  return (
    error.code === 'SEAT_POOL_EXHAUSTED'
    || error.code === 'SLOT_CONTESTED'
    || error.code === 'SEAT_LEASE_INVALID'
    || error.status === 429
  );
}

export function classifySeatError(error: unknown): SeatErrorKind {
  if (error instanceof HttpProblem) {
    if (error.code === 'SEAT_POOL_EXHAUSTED' || error.status === 429) return 'pool_exhausted';
    if (error.code === 'SLOT_CONTESTED' || error.status === 409) return 'slot_contested';
    if (error.code === 'SEAT_LEASE_INVALID') return 'lease_invalid';
    if (error.status === 403) return 'license_invalid';
  }
  return 'unavailable';
}

export function formatSeatExpiry(epochSecs: number | null): string {
  if (epochSecs === null) return '';
  return new Date(epochSecs * 1000).toISOString().slice(11, 19) + ' UTC';
}

export function createSeatLeaseApi(): SeatLeaseApi {
  async function sendJson(path: string, init: RequestInit): Promise<unknown> {
    const response = await bff.request(path, init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    return parseWireJson(await response.text());
  }

  return {
    async active(signal) {
      const init: RequestInit = {headers: {Accept: 'application/json'}};
      if (signal) init.signal = signal;
      return parseSeatSummaries(await sendJson('/api/v1/licensing/seats', init));
    },
    async acquire(executionContextId, signal) {
      const init: RequestInit = {
        method: 'POST',
        headers: {'Content-Type': 'application/json', Accept: 'application/json'},
        body: canonicalBody({
          productCode: SEAT_PRODUCT_CODE,
          executionContextId,
          clientKind: SEAT_CLIENT_KIND,
        }),
      };
      if (signal) init.signal = signal;
      return parseSeatLeaseGrant(await sendJson('/api/v1/licensing/seats/acquire', init));
    },
    async heartbeat(grant, signal) {
      const init: RequestInit = {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'X-Seat-Grant': seatGrantHeader(grant),
        },
        body: '{}',
      };
      if (signal) init.signal = signal;
      return parseSeatLeaseGrant(await sendJson('/api/v1/licensing/seats/heartbeat', init));
    },
    async release(grant) {
      await bff.request('/api/v1/licensing/seats/release', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'X-Seat-Grant': seatGrantHeader(grant),
        },
        body: '{}',
      });
    },
    async evict(leaseId, optionsOrSignal) {
      if (!LEASE_ID_RE.test(leaseId)) throw new TypeError('Invalid leaseId');
      let opts: SeatEvictOptions;
      if (typeof AbortSignal !== 'undefined' && optionsOrSignal instanceof AbortSignal) {
        opts = {signal: optionsOrSignal};
      } else {
        opts = (optionsOrSignal ?? {}) as SeatEvictOptions;
      }
      const payload: Record<string, unknown> = {leaseId};
      if (opts.expectedFencingSeq !== undefined) {
        if (!Number.isSafeInteger(opts.expectedFencingSeq) || opts.expectedFencingSeq < 0) {
          throw new TypeError('Invalid expectedFencingSeq');
        }
        payload['expectedFencingSeq'] = opts.expectedFencingSeq;
      }
      if (opts.confirm !== undefined) {
        if (typeof opts.confirm !== 'boolean') {
          throw new TypeError('Invalid confirm flag');
        }
        payload['confirm'] = opts.confirm;
      }
      const init: RequestInit = {
        method: 'POST',
        headers: {'Content-Type': 'application/json', Accept: 'application/json'},
        body: canonicalBody(payload),
      };
      if (opts.signal) init.signal = opts.signal;
      return parseSeatEvictResult(await sendJson('/api/v1/licensing/seats/evict', init));
    },
  };
}

function initialSnapshot(): SeatSnapshot {
  return {
    status: 'idle',
    expiresAtSecs: null,
    heartbeatAfterSec: null,
    occupiedCount: 0,
    earliestExpirySecs: null,
    occupancyKnown: false,
    occupancyError: false,
    occupiedSeats: [],
    errorCode: '',
    requestId: '',
    acquireUnknown: false,
    activeCheckedBeforeRetry: false,
  };
}

interface OccupancyRead {
  readonly count: number;
  readonly earliest: number | null;
  readonly seats: readonly SeatSummary[];
  readonly ok: boolean;
}

export function createSeatLeaseManager(options: {
  readonly api: SeatLeaseApi;
  readonly executionContextId?: string;
  readonly scopeKey?: string;
  readonly coordinator?: SeatTabCoordinator | null;
  readonly onChange?: (snapshot: SeatSnapshot) => void;
  readonly nowSecs?: () => number;
}) {
  const nowSecs = options.nowSecs ?? (() => Math.floor(Date.now() / 1000));
  let current: SeatLeaseGrant | null = null;
  let lastKnownExpirySecs: number | null = null;
  let isOwner = false;
  let acquireUnknown = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let expiryTimer: ReturnType<typeof setTimeout> | null = null;
  let generation = 0;
  let inFlightRenew: {version: number; promise: Promise<SeatLeaseGrant>} | null = null;
  let snapshot: SeatSnapshot = initialSnapshot();

  function emit(next: SeatSnapshot) {
    snapshot = next;
    options.onChange?.(next);
  }

  function stopTimers() {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (expiryTimer !== null) {
      clearTimeout(expiryTimer);
      expiryTimer = null;
    }
  }

  function armExpiryTransition(grant: SeatLeaseGrant, version: number) {
    if (expiryTimer !== null) {
      clearTimeout(expiryTimer);
      expiryTimer = null;
    }
    const remainingMs = Math.max(0, (grant.expiresAtSecs - nowSecs()) * 1000);
    expiryTimer = setTimeout(() => {
      if (version !== generation) return;
      const expiredLeaseId = grant.leaseId;
      const expiredSeq = grant.fencingSeq;
      generation++;
      current = null;
      lastKnownExpirySecs = null;
      isOwner = false;
      inFlightRenew = null;
      stopTimers();
      coordinator?.broadcastRevoked({
        leaseId: expiredLeaseId,
        fencingSeq: expiredSeq,
        errorCode: 'SEAT_LEASE_EXPIRED',
        requestId: '',
      });
      emit({
        status: 'revoked',
        expiresAtSecs: null,
        heartbeatAfterSec: null,
        occupiedCount: snapshot.occupiedCount,
        earliestExpirySecs: snapshot.earliestExpirySecs,
        occupancyKnown: Boolean(snapshot.occupancyKnown),
        occupancyError: Boolean(snapshot.occupancyError),
        occupiedSeats: snapshot.occupiedSeats ?? [],
        errorCode: 'SEAT_LEASE_EXPIRED',
        requestId: '',
        acquireUnknown: false,
        activeCheckedBeforeRetry: false,
      });
    }, remainingMs);
  }

  function scheduleHeartbeat(grant: SeatLeaseGrant, version: number) {
    stopTimers();
    if (!isOwner) return;
    timer = setTimeout(() => {
      if (version !== generation || current !== grant || !isOwner) return;
      void renew(grant, version).catch(() => {
        // State transition already emitted inside renew().
      });
    }, grant.heartbeatAfterSec * 1000);
  }

  function adoptRemoteGrant(grant: SeatLeaseGrant, becomeOwner: boolean) {
    if (grant.expiresAtSecs <= nowSecs()) return;
    if (!isFresherGrant(current, grant)) return;
    // Do not clear a renewal error with a sibling copy of the exact same unrenewed grant.
    if (
      snapshot.status === 'error'
      && current !== null
      && current.leaseId === grant.leaseId
      && current.fencingSeq === grant.fencingSeq
      && current.expiresAtSecs === grant.expiresAtSecs
    ) {
      if (becomeOwner) isOwner = true;
      return;
    }
    const version = ++generation;
    current = grant;
    lastKnownExpirySecs = grant.expiresAtSecs;
    acquireUnknown = false;
    inFlightRenew = null;
    if (becomeOwner) isOwner = true;
    emit({
      status: 'active',
      expiresAtSecs: grant.expiresAtSecs,
      heartbeatAfterSec: grant.heartbeatAfterSec,
      occupiedCount: 0,
      earliestExpirySecs: null,
      occupancyKnown: false,
      occupancyError: false,
      occupiedSeats: [],
      errorCode: '',
      requestId: '',
      acquireUnknown: false,
      activeCheckedBeforeRetry: false,
    });
    if (isOwner) {
      scheduleHeartbeat(grant, version);
    } else {
      stopTimers();
    }
  }

  function onSyncMessage(msg: SeatSyncMessage) {
    if (msg.type === 'sync_request') {
      if (isOwner && current && current.expiresAtSecs > nowSecs()) {
        coordinator?.broadcastGrant(current);
      }
      return;
    }
    if (msg.type === 'grant') {
      adoptRemoteGrant(msg.grant, false);
      return;
    }
    if (msg.type === 'owner_handoff') {
      const becomeOwner = coordinator?.tabId === msg.nextOwnerTabId;
      adoptRemoteGrant(msg.grant, becomeOwner);
      return;
    }
    if (msg.type === 'revoked') {
      if (
        msg.leaseId !== null
        && current !== null
        && current.leaseId === msg.leaseId
        && msg.fencingSeq !== null
        && current.fencingSeq > msg.fencingSeq
      ) {
        return;
      }
      generation++;
      current = null;
      lastKnownExpirySecs = null;
      isOwner = false;
      acquireUnknown = false;
      inFlightRenew = null;
      stopTimers();
      emit({
        status: 'revoked',
        expiresAtSecs: null,
        heartbeatAfterSec: null,
        occupiedCount: 0,
        earliestExpirySecs: null,
        occupancyKnown: false,
        occupancyError: false,
        occupiedSeats: [],
        errorCode: msg.errorCode || 'SEAT_LEASE_INVALID',
        requestId: msg.requestId,
        acquireUnknown: false,
        activeCheckedBeforeRetry: false,
      });
    }
  }

  const coordinator: SeatTabCoordinator | null = options.coordinator !== undefined
    ? options.coordinator
    : options.scopeKey !== undefined
      ? createSeatTabCoordinator({
        scopeKey: options.scopeKey,
        parseGrant: raw => parseSeatLeaseGrant(raw, nowSecs()),
        onMessage: onSyncMessage,
      })
      : null;
  const executionContextId = options.executionContextId ?? coordinator?.executionContextId ?? crypto.randomUUID();

  async function loadOccupancy(version: number, signal?: AbortSignal): Promise<OccupancyRead> {
    try {
      const list = await options.api.active(signal);
      if (version !== generation) return {count: 0, earliest: null, seats: [], ok: false};
      const future = list.map(s => s.expiresAtSecs).filter(t => t > nowSecs());
      return {
        count: list.length,
        earliest: future.length > 0 ? Math.min(...future) : null,
        seats: list,
        ok: true,
      };
    } catch {
      return {count: 0, earliest: null, seats: [], ok: false};
    }
  }

  async function refreshOccupancy(signal?: AbortSignal): Promise<boolean> {
    const version = generation;
    try {
      const list = await options.api.active(signal);
      if (version !== generation) return false;
      const future = list.map(s => s.expiresAtSecs).filter(t => t > nowSecs());
      emit({
        ...snapshot,
        occupiedCount: list.length,
        earliestExpirySecs: future.length > 0 ? Math.min(...future) : null,
        occupancyKnown: true,
        occupancyError: false,
        occupiedSeats: list,
      });
      return true;
    } catch (error) {
      if ((error instanceof DOMException || error instanceof Error) && error.name === 'AbortError') {
        return false;
      }
      if (version !== generation) return false;
      // An unreachable server MUST NOT be interpreted as a freed slot.
      emit({
        ...snapshot,
        occupancyKnown: false,
        occupancyError: true,
        occupiedSeats: [],
      });
      return false;
    }
  }

  function statusForError(kind: SeatErrorKind, isRenewal: boolean, beforeExpiry: boolean): SeatLeaseStatus {
    if (kind === 'pool_exhausted') return 'exhausted';
    if (kind === 'slot_contested') return 'contested';
    if (kind === 'lease_invalid' || kind === 'license_invalid') return 'revoked';
    if (isRenewal) return beforeExpiry ? 'error' : 'revoked';
    return 'error';
  }

  async function applyFailure(error: unknown, version: number, isRenewal: boolean) {
    if (version !== generation) return;
    const prevGrant = current;
    const kind = classifySeatError(error);
    const unknownAcquire = !isRenewal && isUnknownAcquireOutcome(error);
    const beforeExpiry = Boolean(
      isRenewal
      && kind === 'unavailable'
      && prevGrant
      && prevGrant.expiresAtSecs > nowSecs(),
    );
    // Immediately invalidate the generation BEFORE any await so concurrent/late responses cannot revive the lease.
    const failVersion = ++generation;
    current = beforeExpiry ? prevGrant : null;
    inFlightRenew = null;
    stopTimers();
    if (unknownAcquire) acquireUnknown = true;
    const nextStatus = statusForError(kind, isRenewal, beforeExpiry);
    if (nextStatus === 'revoked') {
      isOwner = false;
      lastKnownExpirySecs = null;
      acquireUnknown = false;
      coordinator?.broadcastRevoked({
        leaseId: prevGrant?.leaseId ?? null,
        fencingSeq: prevGrant?.fencingSeq ?? null,
        errorCode: error instanceof HttpProblem ? error.code : 'SEAT_LEASE_INVALID',
        requestId: error instanceof HttpProblem ? error.requestId : '',
      });
    } else if (beforeExpiry && prevGrant) {
      lastKnownExpirySecs = prevGrant.expiresAtSecs;
      armExpiryTransition(prevGrant, failVersion);
    }
    const errorCode = error instanceof HttpProblem ? error.code : 'SEAT_UNAVAILABLE';
    const requestId = error instanceof HttpProblem ? error.requestId : '';
    const shouldLoadOccupancy = kind === 'pool_exhausted' || unknownAcquire || isRenewal;
    const occupancy = shouldLoadOccupancy
      ? await loadOccupancy(failVersion)
      : {count: 0, earliest: null, seats: [], ok: false};
    if (failVersion !== generation) return;
    emit({
      status: nextStatus,
      expiresAtSecs: beforeExpiry && prevGrant ? prevGrant.expiresAtSecs : null,
      heartbeatAfterSec: null,
      occupiedCount: occupancy.ok ? occupancy.count : 0,
      earliestExpirySecs: occupancy.ok ? occupancy.earliest : null,
      occupancyKnown: shouldLoadOccupancy ? occupancy.ok : false,
      occupancyError: shouldLoadOccupancy ? !occupancy.ok : false,
      occupiedSeats: occupancy.ok ? occupancy.seats : [],
      errorCode,
      requestId,
      acquireUnknown,
      activeCheckedBeforeRetry: unknownAcquire && occupancy.ok,
    });
  }

  function renew(grant: SeatLeaseGrant, version: number, signal?: AbortSignal): Promise<SeatLeaseGrant> {
    if (version !== generation) {
      return Promise.reject(new DOMException('Seat session changed', 'AbortError'));
    }
    if (inFlightRenew && inFlightRenew.version === version) {
      return inFlightRenew.promise;
    }
    stopTimers();
    const task = (async () => {
      try {
        const next = await options.api.heartbeat(grant, signal);
        if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
        current = next;
        lastKnownExpirySecs = next.expiresAtSecs;
        acquireUnknown = false;
        emit({
          status: 'active',
          expiresAtSecs: next.expiresAtSecs,
          heartbeatAfterSec: next.heartbeatAfterSec,
          occupiedCount: 0,
          earliestExpirySecs: null,
          occupancyKnown: false,
          occupancyError: false,
          occupiedSeats: [],
          errorCode: '',
          requestId: '',
          acquireUnknown: false,
          activeCheckedBeforeRetry: false,
        });
        coordinator?.touch();
        coordinator?.broadcastGrant(next);
        if (isOwner) scheduleHeartbeat(next, version);
        return next;
      } catch (error) {
        if ((error instanceof DOMException || error instanceof Error) && error.name === 'AbortError') {
          throw error;
        }
        if (version === generation) {
          await applyFailure(error, version, true);
        }
        throw error;
      }
    })();
    const tracked = {version, promise: task};
    inFlightRenew = tracked;
    const clearTracked = () => {
      if (inFlightRenew === tracked) inFlightRenew = null;
    };
    task.then(clearTracked, clearTracked);
    return task;
  }

  async function acquire(signal?: AbortSignal): Promise<SeatLeaseGrant> {
    const run = async (): Promise<SeatLeaseGrant> => {
      const mustCheckActiveFirst = acquireUnknown;
      if (!mustCheckActiveFirst && coordinator && current && current.expiresAtSecs > nowSecs() && snapshot.status === 'active') {
        return current;
      }
      const version = ++generation;
      inFlightRenew = null;
      stopTimers();
      emit({
        ...snapshot,
        status: 'acquiring',
        errorCode: '',
        requestId: '',
      });

      // Ask sibling tabs for an existing active grant before issuing POST /acquire.
      if (!mustCheckActiveFirst && coordinator) {
        coordinator.touch();
        await coordinator.requestSync();
        if (current && current.expiresAtSecs > nowSecs() && snapshot.status === 'active') {
          return current;
        }
        if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
      }

      // Unknown prior acquire outcome: MUST check active() BEFORE retrying acquire().
      let checkedOccupancy: OccupancyRead | null = null;
      if (mustCheckActiveFirst) {
        try {
          const list = await options.api.active(signal);
          if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
          const future = list.map(s => s.expiresAtSecs).filter(t => t > nowSecs());
          checkedOccupancy = {
            count: list.length,
            earliest: future.length > 0 ? Math.min(...future) : null,
            seats: list,
            ok: true,
          };
          acquireUnknown = false;
        } catch (activeError) {
          if ((activeError instanceof DOMException || activeError instanceof Error) && activeError.name === 'AbortError') {
            throw activeError;
          }
          if (version === generation) {
            const failVersion = ++generation;
            current = null;
            isOwner = false;
            inFlightRenew = null;
            stopTimers();
            const kind = classifySeatError(activeError);
            const errorCode = activeError instanceof HttpProblem ? activeError.code : 'SEAT_UNAVAILABLE';
            const requestId = activeError instanceof HttpProblem ? activeError.requestId : '';
            emit({
              status: kind === 'license_invalid' || kind === 'lease_invalid' ? 'revoked' : 'error',
              expiresAtSecs: null,
              heartbeatAfterSec: null,
              occupiedCount: 0,
              earliestExpirySecs: null,
              occupancyKnown: false,
              occupancyError: true,
              occupiedSeats: [],
              errorCode,
              requestId,
              acquireUnknown: kind !== 'license_invalid' && kind !== 'lease_invalid',
              activeCheckedBeforeRetry: false,
            });
            if (failVersion !== generation) throw new DOMException('Seat session changed', 'AbortError');
          }
          throw activeError;
        }
      }

      try {
        const grant = await options.api.acquire(executionContextId, signal);
        if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
        current = grant;
        lastKnownExpirySecs = grant.expiresAtSecs;
        isOwner = true;
        acquireUnknown = false;
        emit({
          status: 'active',
          expiresAtSecs: grant.expiresAtSecs,
          heartbeatAfterSec: grant.heartbeatAfterSec,
          occupiedCount: checkedOccupancy?.count ?? 0,
          earliestExpirySecs: checkedOccupancy?.earliest ?? null,
          occupancyKnown: Boolean(checkedOccupancy?.ok),
          occupancyError: false,
          occupiedSeats: checkedOccupancy?.seats ?? [],
          errorCode: '',
          requestId: '',
          acquireUnknown: false,
          activeCheckedBeforeRetry: Boolean(checkedOccupancy?.ok),
        });
        coordinator?.touch();
        coordinator?.broadcastGrant(grant);
        scheduleHeartbeat(grant, version);
        return grant;
      } catch (error) {
        if ((error instanceof DOMException || error instanceof Error) && error.name === 'AbortError') {
          throw error;
        }
        if (version === generation) {
          await applyFailure(error, version, false);
        }
        throw error;
      }
    };
    return coordinator ? coordinator.withAcquireLock(run) : run();
  }

  async function ensureForWrite(signal?: AbortSignal): Promise<SeatLeaseGrant> {
    if (current && current.expiresAtSecs > nowSecs()) {
      return renew(current, generation, signal);
    }
    return acquire(signal);
  }

  async function handleWriteProblem(error: unknown): Promise<void> {
    await applyFailure(error, generation, true);
  }

  function release(releaseOptions?: {readonly force?: boolean}): Promise<void> {
    const grant = current;
    const wasOwner = isOwner;
    const force = releaseOptions?.force === true;
    generation++;
    inFlightRenew = null;
    current = null;
    lastKnownExpirySecs = null;
    isOwner = false;
    acquireUnknown = false;
    stopTimers();
    emit(initialSnapshot());
    if (coordinator) {
      if (force) {
        coordinator.broadcastRevoked({
          leaseId: grant?.leaseId ?? null,
          fencingSeq: grant?.fencingSeq ?? null,
          errorCode: 'SEAT_LEASE_INVALID',
          requestId: '',
        });
        coordinator.dispose();
        if (!grant) return Promise.resolve();
        return options.api.release(grant).catch(() => {
          // Best effort: server already fences expired or revoked leases.
        });
      }
      const remaining = wasOwner && grant
        ? coordinator.handoffOwner(grant)
        : coordinator.unregisterRemaining();
      coordinator.dispose();
      if (!grant || remaining.length > 0) return Promise.resolve();
      return options.api.release(grant).catch(() => {
        // Best effort: server already fences expired or revoked leases.
      });
    }
    if (!grant) return Promise.resolve();
    return options.api.release(grant).catch(() => {
      // Best effort: server already fences expired or revoked leases.
    });
  }

  function invalidate() {
    generation++;
    inFlightRenew = null;
    current = null;
    lastKnownExpirySecs = null;
    isOwner = false;
    acquireUnknown = false;
    stopTimers();
    emit(initialSnapshot());
  }

  return {
    executionContextId,
    getSnapshot: (): SeatSnapshot => snapshot,
    hasActiveGrant: (): boolean => current !== null && current.expiresAtSecs > nowSecs(),
    isOwner: (): boolean => isOwner,
    getLastKnownExpirySecs: (): number | null => lastKnownExpirySecs,
    acquire,
    ensureForWrite,
    handleWriteProblem,
    refreshOccupancy,
    release,
    invalidate,
  };
}
