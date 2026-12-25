// Seat lease lifecycle for protected web writes (RFC 8785 X-Seat-Grant).
// Lease bearer tokens stay strictly in closure memory and are never logged or rendered.
import {bff} from './bffClient';
import {canonicalBody} from './canonicalBody';
import {HttpProblem, isJsonContentType, readRequestId} from './http';
import {parseWireJson} from '../money/wireMoney';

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
}

export interface SeatLeaseApi {
  active(signal?: AbortSignal): Promise<SeatSummary[]>;
  acquire(executionContextId: string, signal?: AbortSignal): Promise<SeatLeaseGrant>;
  heartbeat(grant: SeatLeaseGrant, signal?: AbortSignal): Promise<SeatLeaseGrant>;
  release(grant: SeatLeaseGrant): Promise<void>;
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
  readonly errorCode: string;
  readonly requestId: string;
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
      out.push({
        leaseId: r['leaseId'],
        clientKind: r['clientKind'],
        expiresAtSecs: r['expiresAtSecs'],
      });
    }
  }
  return out;
}

export function seatGrantHeader(grant: SeatLeaseGrant): string {
  return canonicalBody(grant);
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
  };
}

function initialSnapshot(): SeatSnapshot {
  return {
    status: 'idle',
    expiresAtSecs: null,
    heartbeatAfterSec: null,
    occupiedCount: 0,
    earliestExpirySecs: null,
    errorCode: '',
    requestId: '',
  };
}

export function createSeatLeaseManager(options: {
  readonly api: SeatLeaseApi;
  readonly executionContextId?: string;
  readonly onChange?: (snapshot: SeatSnapshot) => void;
  readonly nowSecs?: () => number;
}) {
  const executionContextId = options.executionContextId ?? crypto.randomUUID();
  const nowSecs = options.nowSecs ?? (() => Math.floor(Date.now() / 1000));
  let current: SeatLeaseGrant | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let generation = 0;
  let inFlightRenew: {version: number; promise: Promise<SeatLeaseGrant>} | null = null;
  let snapshot: SeatSnapshot = initialSnapshot();

  function emit(next: SeatSnapshot) {
    snapshot = next;
    options.onChange?.(next);
  }

  function stopTimer() {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function scheduleHeartbeat(grant: SeatLeaseGrant, version: number) {
    stopTimer();
    timer = setTimeout(() => {
      if (version !== generation || current !== grant) return;
      void renew(grant, version).catch(() => {
        // State transition already emitted inside renew().
      });
    }, grant.heartbeatAfterSec * 1000);
  }

  async function loadOccupancy(version: number): Promise<{count: number; earliest: number | null}> {
    try {
      const list = await options.api.active();
      if (version !== generation) return {count: 0, earliest: null};
      const future = list.map(s => s.expiresAtSecs).filter(t => t > nowSecs());
      return {
        count: list.length,
        earliest: future.length > 0 ? Math.min(...future) : null,
      };
    } catch {
      return {count: 0, earliest: null};
    }
  }

  function statusForError(kind: SeatErrorKind, isRenewal: boolean): SeatLeaseStatus {
    if (kind === 'pool_exhausted') return 'exhausted';
    if (kind === 'slot_contested') return 'contested';
    if (kind === 'lease_invalid' || kind === 'license_invalid' || isRenewal) return 'revoked';
    return 'error';
  }

  async function applyFailure(error: unknown, version: number, isRenewal: boolean) {
    if (version !== generation) return;
    // Immediately invalidate the generation BEFORE any await so concurrent/late responses cannot revive the lease.
    const failVersion = ++generation;
    current = null;
    inFlightRenew = null;
    stopTimer();
    const kind = classifySeatError(error);
    const errorCode = error instanceof HttpProblem ? error.code : 'SEAT_UNAVAILABLE';
    const requestId = error instanceof HttpProblem ? error.requestId : '';
    const occupancy = kind === 'pool_exhausted'
      ? await loadOccupancy(failVersion)
      : {count: 0, earliest: null};
    if (failVersion !== generation) return;
    emit({
      status: statusForError(kind, isRenewal),
      expiresAtSecs: null,
      heartbeatAfterSec: null,
      occupiedCount: occupancy.count,
      earliestExpirySecs: occupancy.earliest,
      errorCode,
      requestId,
    });
  }

  function renew(grant: SeatLeaseGrant, version: number, signal?: AbortSignal): Promise<SeatLeaseGrant> {
    if (version !== generation) {
      return Promise.reject(new DOMException('Seat session changed', 'AbortError'));
    }
    if (inFlightRenew && inFlightRenew.version === version) {
      return inFlightRenew.promise;
    }
    stopTimer();
    const task = (async () => {
      try {
        const next = await options.api.heartbeat(grant, signal);
        if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
        current = next;
        emit({
          status: 'active',
          expiresAtSecs: next.expiresAtSecs,
          heartbeatAfterSec: next.heartbeatAfterSec,
          occupiedCount: 0,
          earliestExpirySecs: null,
          errorCode: '',
          requestId: '',
        });
        scheduleHeartbeat(next, version);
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
    const version = ++generation;
    inFlightRenew = null;
    stopTimer();
    emit({...snapshot, status: 'acquiring', errorCode: '', requestId: ''});
    try {
      const grant = await options.api.acquire(executionContextId, signal);
      if (version !== generation) throw new DOMException('Seat session changed', 'AbortError');
      current = grant;
      emit({
        status: 'active',
        expiresAtSecs: grant.expiresAtSecs,
        heartbeatAfterSec: grant.heartbeatAfterSec,
        occupiedCount: 0,
        earliestExpirySecs: null,
        errorCode: '',
        requestId: '',
      });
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

  function release(): Promise<void> {
    const grant = current;
    generation++;
    inFlightRenew = null;
    current = null;
    stopTimer();
    emit(initialSnapshot());
    if (!grant) return Promise.resolve();
    return options.api.release(grant).catch(() => {
      // Best effort: server already fences expired or revoked leases.
    });
  }

  function invalidate() {
    generation++;
    inFlightRenew = null;
    current = null;
    stopTimer();
    emit(initialSnapshot());
  }

  return {
    getSnapshot: (): SeatSnapshot => snapshot,
    hasActiveGrant: (): boolean => current !== null && current.expiresAtSecs > nowSecs(),
    acquire,
    ensureForWrite,
    handleWriteProblem,
    release,
    invalidate,
  };
}
