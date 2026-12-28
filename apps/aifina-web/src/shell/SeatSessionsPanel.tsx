import {defineComponent, nextTick, onBeforeUnmount, onMounted, ref, watch, type PropType} from 'vue';
import {HttpProblem} from '../transport/http';
import {
  formatSeatClientKind,
  formatSeatExpiry,
  isSeatEvictFreed,
  isUnknownEvictOutcome,
  type SeatLeaseApi,
  type SeatSummary,
} from '../transport/seatLease';
import {
  readPendingEvictions,
  writePendingEvictions,
  type PendingSeatEviction,
} from './seatSessionsStore';

export type {PendingSeatEviction} from './seatSessionsStore';

const ADMIN_SOFT_REASON = 'Администратор инициировал завершение сеанса';
const ADMIN_UNKNOWN_REASON = 'Ответ на запрос отзыва потерян — проверьте состояние повторным чтением';
const ADMIN_REREAD_REASON = 'Отзыв подтверждён сервером — требуется повторное чтение списка';

function safeOptionalFencing(seq: number | undefined): {fencingSeq: number} | Record<string, never> {
  return seq !== undefined ? {fencingSeq: seq} : {};
}

function safeOptionalExpiry(expiry: number | undefined): {expiresAtSecs: number} | Record<string, never> {
  return expiry !== undefined ? {expiresAtSecs: expiry} : {};
}

function safeOptionalRequestId(reqId: string | undefined): {requestId: string} | Record<string, never> {
  return reqId ? {requestId: reqId} : {};
}

function mergePendingWithServerList(
  current: Record<string, PendingSeatEviction>,
  list: SeatSummary[],
): {
  next: Record<string, PendingSeatEviction>;
  clearedLeaseIds: string[];
  reconciledActiveLeaseIds: string[];
} {
  const byId = new Map<string, SeatSummary>(list.map(s => [s.leaseId, s]));
  const next: Record<string, PendingSeatEviction> = {};
  const clearedLeaseIds: string[] = [];
  const reconciledActiveLeaseIds: string[] = [];
  for (const [id, entry] of Object.entries(current)) {
    const serverRow = byId.get(id);
    if (!serverRow) {
      clearedLeaseIds.push(id);
      continue;
    }
    if (serverRow.status === 'soft_evict_pending') {
      next[id] = {
        ...entry,
        phase: 'soft_evict_pending',
        status: 'soft_evict_pending',
        reason: serverRow.evictionReason ?? entry.reason ?? ADMIN_SOFT_REASON,
        expiresAtSecs: serverRow.expiresAtSecs,
        ...safeOptionalFencing(serverRow.fencingSeq ?? entry.fencingSeq),
      };
    } else if (serverRow.status === 'active') {
      // Server explicitly confirmed the lease is still active (e.g. lost evict never committed,
      // rolled back, or takeover happened): drop stale pending state so actual status and
      // «Завершить сеанс» action are shown without freeing the slot.
      reconciledActiveLeaseIds.push(id);
    } else {
      // Live S07a backend omits `status` (or server returned another non-terminal status):
      // keep pending/unknown_outcome/awaiting_reread so the slot is never falsely freed and
      // explicit «Подтвердить прекращение» (confirm: true) remains available.
      next[id] = {
        ...entry,
        expiresAtSecs: serverRow.expiresAtSecs,
        ...safeOptionalFencing(serverRow.fencingSeq ?? entry.fencingSeq),
      };
    }
  }
  return {next, clearedLeaseIds, reconciledActiveLeaseIds};
}

export const SeatSessionsPanel = defineComponent({
  name: 'SeatSessionsPanel',
  props: {
    seats: {type: Object as PropType<SeatLeaseApi | undefined>, default: undefined},
    scopeKey: {type: String, default: 'default'},
    ownLeaseId: {type: String, default: ''},
    onReleaseOwn: {type: Function as PropType<(() => Promise<void>) | undefined>, default: undefined},
    activeOrgId: {type: String, default: ''},
    activeRole: {type: String, default: ''},
  },
  setup(props) {
    const items = ref<SeatSummary[]>([]);
    const loading = ref(false);
    const error = ref('');
    const errorCode = ref('');
    const requestId = ref('');
    const confirmingLeaseId = ref('');
    const busyLeaseId = ref('');
    const pendingEvictions = ref<Record<string, PendingSeatEviction>>(readPendingEvictions(props.scopeKey));
    const notice = ref('');
    const recheckBtn = ref<HTMLButtonElement | null>(null);
    let disposed = false;
    let activeAbort: AbortController | null = null;
    let requestSeq = 0;

    function updatePending(next: Record<string, PendingSeatEviction>) {
      pendingEvictions.value = next;
      writePendingEvictions(props.scopeKey, next);
    }

    function restoreFocus(selector: string) {
      void nextTick(() => {
        if (disposed) return;
        const el = document.querySelector<HTMLElement>(selector);
        if (el) el.focus();
        else recheckBtn.value?.focus();
      });
    }

    async function loadActive(afterConfirm?: {
      readonly leaseId: string;
      readonly fencingSeq?: number;
      readonly kind: 'soft_evict' | 'confirmed_evict' | 'own_release';
    }): Promise<boolean> {
      if (!props.seats) {
        items.value = [];
        error.value = 'Источник активных сеансов не подключён.';
        errorCode.value = '';
        requestId.value = '';
        return false;
      }
      activeAbort?.abort();
      const ctrl = new AbortController();
      activeAbort = ctrl;
      const mySeq = ++requestSeq;
      const scopeAtStart = props.scopeKey;
      loading.value = true;
      error.value = '';
      errorCode.value = '';
      requestId.value = '';
      try {
        const list = await props.seats.active(ctrl.signal);
        if (disposed || ctrl.signal.aborted || mySeq !== requestSeq || scopeAtStart !== props.scopeKey) {
          return false;
        }
        items.value = list;
        const {next, clearedLeaseIds, reconciledActiveLeaseIds} = mergePendingWithServerList(pendingEvictions.value, list);
        updatePending(next);
        if (confirmingLeaseId.value && next[confirmingLeaseId.value]) {
          confirmingLeaseId.value = '';
        }

        if (afterConfirm) {
          const stillPresent = list.some(s => s.leaseId === afterConfirm.leaseId);
          if (afterConfirm.kind === 'soft_evict') {
            if (stillPresent) {
              const genText = afterConfirm.fencingSeq !== undefined ? ` (поколение ${afterConfirm.fencingSeq})` : '';
              notice.value = `Сеанс ${afterConfirm.leaseId}${genText} переведён в статус soft_evict_pending — не считается освобождением (список перечитан, занято мест: ${list.length}).`;
            } else {
              notice.value = `Сеанс ${afterConfirm.leaseId} отсутствует в списке активных (проверено повторным чтением).`;
            }
          } else if (stillPresent) {
            notice.value = afterConfirm.kind === 'own_release'
              ? `Своё место ${afterConfirm.leaseId} всё ещё отображается в списке активных. Проверьте снова.`
              : `Сеанс ${afterConfirm.leaseId} всё ещё присутствует в списке активных — место не считается освобождённым.`;
          } else if (afterConfirm.kind === 'own_release') {
            notice.value = `Своё место ${afterConfirm.leaseId} освобождено (список перечитан).`;
          } else {
            const genText = afterConfirm.fencingSeq !== undefined ? ` (поколение ${afterConfirm.fencingSeq})` : '';
            notice.value = `Сеанс ${afterConfirm.leaseId} завершён${genText}, список перечитан. Освобождённое место подтверждено.`;
          }
        } else if (clearedLeaseIds.length > 0 || reconciledActiveLeaseIds.length > 0) {
          const parts: string[] = [];
          if (clearedLeaseIds.length > 0 && !notice.value) {
            parts.push(`Сеанс ${clearedLeaseIds.join(', ')} отсутствует в списке активных (проверено повторным чтением).`);
          }
          if (reconciledActiveLeaseIds.length > 0) {
            parts.push(`Сеанс ${reconciledActiveLeaseIds.join(', ')} остаётся активным на сервере (проверено повторным чтением) — место не освобождено.`);
          }
          if (parts.length > 0) notice.value = parts.join(' ');
        }
        return true;
      } catch (e) {
        if (disposed || ctrl.signal.aborted || mySeq !== requestSeq || scopeAtStart !== props.scopeKey) {
          return false;
        }
        if (e instanceof HttpProblem) {
          errorCode.value = e.code;
          requestId.value = e.requestId;
          if (e.status === 403) {
            // Lost admin authority: never keep stale privileged rows visible or report a seat freed.
            items.value = [];
            error.value = `Недостаточно прав для просмотра активных сеансов (${e.code || 'HTTP 403'}). Занятость не изменена.`;
          } else {
            error.value = `Не удалось получить список активных сеансов (${e.code || `HTTP ${e.status}`}). Занятость не изменена.`;
          }
        } else {
          errorCode.value = 'SEAT_UNAVAILABLE';
          error.value = 'Не удалось получить список активных сеансов. Занятость не изменена.';
        }
        if (afterConfirm) {
          const genText = afterConfirm.fencingSeq !== undefined ? ` (поколение ${afterConfirm.fencingSeq})` : '';
          notice.value = afterConfirm.kind === 'own_release'
            ? `Запрос освобождения ${afterConfirm.leaseId} отправлен, но повторное чтение списка не удалось. Нажмите «Проверить снова».`
            : afterConfirm.kind === 'soft_evict'
              ? `Сеанс ${afterConfirm.leaseId}${genText} переведён в soft_evict_pending — не считается освобождением, повторное чтение списка не удалось. Нажмите «Проверить снова».`
              : `Отзыв сеанса ${afterConfirm.leaseId}${genText} подтверждён сервером, но повторное чтение списка не удалось. Нажмите «Проверить снова».`;
        }
        return false;
      } finally {
        if (!disposed && activeAbort === ctrl) {
          loading.value = false;
          activeAbort = null;
        }
      }
    }

    async function releaseOwnSeat(leaseId: string) {
      if (busyLeaseId.value || !props.onReleaseOwn) return;
      busyLeaseId.value = leaseId;
      error.value = '';
      errorCode.value = '';
      requestId.value = '';
      notice.value = '';
      try {
        await props.onReleaseOwn();
        if (disposed) return;
        await loadActive({leaseId, kind: 'own_release'});
      } catch (e) {
        if (disposed) return;
        if (e instanceof HttpProblem) {
          errorCode.value = e.code;
          requestId.value = e.requestId;
          error.value = `Не удалось освободить своё место ${leaseId} (${e.code || `HTTP ${e.status}`}).`;
        } else {
          errorCode.value = 'SEAT_UNAVAILABLE';
          error.value = `Не удалось освободить своё место ${leaseId}.`;
        }
      } finally {
        if (!disposed) busyLeaseId.value = '';
      }
    }

    async function runEvict(leaseId: string, confirm: boolean, expectedFencingSeq?: number) {
      if (!props.seats?.evict || busyLeaseId.value) return;
      busyLeaseId.value = leaseId;
      error.value = '';
      errorCode.value = '';
      requestId.value = '';
      notice.value = '';
      const row = items.value.find(s => s.leaseId === leaseId);
      const priorPending = pendingEvictions.value[leaseId];
      const seqToSend = expectedFencingSeq ?? row?.fencingSeq ?? priorPending?.fencingSeq;
      try {
        const opts: {confirm: boolean; expectedFencingSeq?: number} = {confirm};
        if (seqToSend !== undefined) opts.expectedFencingSeq = seqToSend;
        const result = await props.seats.evict(leaseId, opts);
        if (disposed) return;
        confirmingLeaseId.value = '';
        if (!isSeatEvictFreed(result)) {
          const nextEntry: PendingSeatEviction = {
            leaseId,
            phase: 'soft_evict_pending',
            status: result.status,
            clientGraceWindow: result.clientGraceWindow,
            reason: row?.evictionReason ?? priorPending?.reason ?? ADMIN_SOFT_REASON,
            ...safeOptionalFencing(result.fencingSeq ?? seqToSend),
            ...safeOptionalExpiry(row?.expiresAtSecs ?? priorPending?.expiresAtSecs),
          };
          updatePending({
            ...pendingEvictions.value,
            [leaseId]: nextEntry,
          });
          notice.value = `Сеанс ${leaseId} переведён в статус ${result.status} — не считается освобождением (льготное окно ${result.clientGraceWindow} с). Нажмите «Проверить снова» или подтвердите прекращение.`;
          busyLeaseId.value = '';
          const after: {leaseId: string; fencingSeq?: number; kind: 'soft_evict'} = {
            leaseId,
            kind: 'soft_evict',
          };
          const softSeq = result.fencingSeq ?? seqToSend;
          if (softSeq !== undefined) after.fencingSeq = softSeq;
          await loadActive(after);
          return;
        } else {
          const nextEntry: PendingSeatEviction = {
            leaseId,
            phase: 'awaiting_reread',
            status: result.status,
            clientGraceWindow: 0,
            reason: ADMIN_REREAD_REASON,
            ...safeOptionalFencing(result.fencingSeq ?? seqToSend),
            ...safeOptionalExpiry(row?.expiresAtSecs ?? priorPending?.expiresAtSecs),
          };
          updatePending({
            ...pendingEvictions.value,
            [leaseId]: nextEntry,
          });
          busyLeaseId.value = '';
          const after: {leaseId: string; fencingSeq?: number; kind: 'confirmed_evict'} = {
            leaseId,
            kind: 'confirmed_evict',
          };
          const confirmedSeq = result.fencingSeq ?? seqToSend;
          if (confirmedSeq !== undefined) after.fencingSeq = confirmedSeq;
          await loadActive(after);
          return;
        }
      } catch (e) {
        if (disposed) return;
        confirmingLeaseId.value = '';
        if (isUnknownEvictOutcome(e)) {
          const reqId = e instanceof HttpProblem ? e.requestId : '';
          const code = e instanceof HttpProblem ? e.code : 'SEAT_UNAVAILABLE';
          errorCode.value = code;
          requestId.value = reqId;
          error.value = `Исход отзыва сеанса ${leaseId} неизвестен (${code || 'сетевой сбой'}). Место не считается освобождённым — нажмите «Проверить снова».`;
          const nextEntry: PendingSeatEviction = {
            leaseId,
            phase: 'unknown_outcome',
            status: 'unknown_outcome',
            clientGraceWindow: priorPending?.clientGraceWindow ?? 0,
            reason: ADMIN_UNKNOWN_REASON,
            ...safeOptionalFencing(seqToSend),
            ...safeOptionalExpiry(row?.expiresAtSecs ?? priorPending?.expiresAtSecs),
            ...safeOptionalRequestId(reqId),
          };
          updatePending({
            ...pendingEvictions.value,
            [leaseId]: nextEntry,
          });
        } else if (e instanceof HttpProblem) {
          errorCode.value = e.code;
          requestId.value = e.requestId;
          if (e.status === 409 || e.code === 'SEAT_FENCING_MISMATCH') {
            error.value = `Поколение сеанса ${leaseId} изменилось (${e.code || 'HTTP 409'}). Перечитайте список перед повторным подтверждением.`;
          } else {
            error.value = `Не удалось завершить сеанс ${leaseId} (${e.code || `HTTP ${e.status}`}). Слот не освобождён.`;
          }
        } else {
          errorCode.value = 'SEAT_UNAVAILABLE';
          error.value = `Не удалось завершить сеанс ${leaseId}. Слот не освобождён.`;
        }
      } finally {
        if (!disposed) busyLeaseId.value = '';
      }
    }

    function cancelConfirm(leaseId: string) {
      confirmingLeaseId.value = '';
      restoreFocus(`[data-af-seat-evict-start="${leaseId}"]`);
    }

    function isRowPending(item: SeatSummary): PendingSeatEviction | undefined {
      const tracked = pendingEvictions.value[item.leaseId];
      if (tracked) return tracked;
      if (item.status === 'soft_evict_pending') {
        return {
          leaseId: item.leaseId,
          phase: 'soft_evict_pending',
          status: 'soft_evict_pending',
          clientGraceWindow: 900,
          reason: item.evictionReason ?? ADMIN_SOFT_REASON,
          expiresAtSecs: item.expiresAtSecs,
          ...safeOptionalFencing(item.fencingSeq),
        };
      }
      return undefined;
    }

    watch(
      () => [props.scopeKey, props.activeOrgId, props.activeRole] as const,
      () => {
        activeAbort?.abort();
        activeAbort = null;
        requestSeq++;
        items.value = [];
        confirmingLeaseId.value = '';
        busyLeaseId.value = '';
        error.value = '';
        errorCode.value = '';
        requestId.value = '';
        notice.value = '';
        pendingEvictions.value = readPendingEvictions(props.scopeKey);
        if (!disposed) void loadActive();
      },
    );

    onMounted(() => {
      void loadActive();
    });
    onBeforeUnmount(() => {
      disposed = true;
      activeAbort?.abort();
      // External store is intentionally NOT cleared on unmount so pending/unknown_outcome
      // survives screen/layout switches and panel close/reopen.
    });

    return () => {
      const pendingList = Object.values(pendingEvictions.value);
      const occupiedCount = items.value.length;
      const pendingRowCount = items.value.filter(i => Boolean(isRowPending(i))).length;
      return (
        <section aria-label="Активные сеансы" data-af-seat-sessions-panel="1">
          <p>Настройки → Рабочие места → Активные сеансы</p>
          <h2>Активные сеансы</h2>
          <p role="status" data-af-seat-occupancy="1">
            Занято мест: {occupiedCount}
            {pendingRowCount > 0
              ? ` (из них ожидают подтверждения отзыва: ${pendingRowCount} — не считаются освобождёнными)`
              : ''}
          </p>
          <div style={{display: 'flex', gap: '0.5rem', alignItems: 'center', marginBottom: '0.5rem'}}>
            <button
              ref={recheckBtn}
              type="button"
              data-af-seat-recheck
              disabled={loading.value}
              onClick={() => void loadActive()}
            >
              Проверить снова
            </button>
          </div>
          {loading.value && <p role="status">Загрузка активных сеансов…</p>}
          {error.value && (
            <div role="alert" data-af-seat-sessions-error="1">
              <p>{error.value}{requestId.value ? ` · Код обращения: ${requestId.value}` : ''}</p>
            </div>
          )}
          {notice.value && <p role="status" data-af-seat-sessions-notice="1">{notice.value}</p>}
          {pendingList.length > 0 && (
            <div role="status" data-af-seat-soft-evict="1">
              {pendingList.map(ev => (
                <p
                  key={ev.leaseId}
                  data-af-soft-evict-lease={ev.leaseId}
                  data-af-evict-phase={ev.phase}
                >
                  {ev.leaseId}: {ev.status}
                  {ev.phase === 'unknown_outcome'
                    ? ' — исход отзыва неизвестен, не считается освобождением до повторной проверки.'
                    : ev.phase === 'awaiting_reread'
                      ? ' — ожидается повторное чтение списка.'
                      : ` — не считается освобождением до подтверждения (окно черновика ${ev.clientGraceWindow} с).`}
                  {ev.reason ? ` Причина: ${ev.reason}.` : ''}
                  {ev.expiresAtSecs !== undefined ? ` Срок: до ${formatSeatExpiry(ev.expiresAtSecs)}.` : ''}
                  {ev.fencingSeq !== undefined ? ` Поколение: ${ev.fencingSeq}.` : ''}
                  {ev.requestId ? ` Код обращения: ${ev.requestId}.` : ''}
                </p>
              ))}
            </div>
          )}
          {!loading.value && !error.value && items.value.length === 0 && (
            <p role="status" data-af-seat-sessions-empty="1">Активных сеансов нет.</p>
          )}
          {items.value.length > 0 && (
            <ul style={{listStyle: 'none', padding: 0, display: 'grid', gap: '0.5rem'}}>
              {items.value.map(item => {
                const pending = isRowPending(item);
                const isOwn = Boolean(props.ownLeaseId && item.leaseId === props.ownLeaseId);
                const isConfirming = confirmingLeaseId.value === item.leaseId;
                const isBusy = busyLeaseId.value === item.leaseId;
                const participantLabel = item.principalId ?? 'Участник не передан сервером';
                const rowSeq = pending?.fencingSeq ?? item.fencingSeq;
                return (
                  <li key={item.leaseId} data-af-seat-row={item.leaseId}>
                    <span>
                      {item.leaseId} · {participantLabel} · {formatSeatClientKind(item.clientKind)} · до {formatSeatExpiry(item.expiresAtSecs)}
                      {rowSeq !== undefined ? ` · поколение ${rowSeq}` : ''}
                    </span>
                    {isOwn && (
                      <span data-af-seat-own-badge={item.leaseId}> · Этот сеанс</span>
                    )}
                    {pending && (
                      <span data-af-seat-row-status={pending.phase}>
                        {' '}· {pending.status} (не считается освобождением)
                      </span>
                    )}
                    {!pending && !isOwn && (
                      <span data-af-seat-row-status="active"> · активен</span>
                    )}
                    {isOwn && props.onReleaseOwn && (
                      <button
                        type="button"
                        data-af-seat-release-own={item.leaseId}
                        disabled={Boolean(busyLeaseId.value)}
                        onClick={() => void releaseOwnSeat(item.leaseId)}
                      >
                        Освободить своё место
                      </button>
                    )}
                    {!isOwn && props.seats?.evict && pending && (
                      <button
                        type="button"
                        data-af-seat-evict-confirm-final={item.leaseId}
                        disabled={Boolean(busyLeaseId.value)}
                        onClick={() => void runEvict(item.leaseId, true, rowSeq)}
                      >
                        Подтвердить прекращение
                      </button>
                    )}
                    {!isOwn && props.seats?.evict && !isConfirming && !pending && (
                      <button
                        type="button"
                        data-af-seat-evict-start={item.leaseId}
                        disabled={Boolean(busyLeaseId.value)}
                        onClick={() => { confirmingLeaseId.value = item.leaseId; }}
                      >
                        Завершить сеанс
                      </button>
                    )}
                    {!isOwn && isConfirming && (
                      <span data-af-seat-evict-confirm={item.leaseId} style={{marginLeft: '0.5rem', display: 'inline-flex', gap: '0.5rem'}}>
                        <button
                          type="button"
                          data-af-seat-evict-yes={item.leaseId}
                          disabled={isBusy}
                          onClick={() => void runEvict(item.leaseId, false, item.fencingSeq)}
                        >
                          Подтвердить завершение
                        </button>
                        <button
                          type="button"
                          data-af-seat-evict-cancel={item.leaseId}
                          disabled={isBusy}
                          onClick={() => cancelConfirm(item.leaseId)}
                        >
                          Отмена
                        </button>
                      </span>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      );
    };
  },
});
