import {defineComponent, onBeforeUnmount, onMounted, ref, type PropType} from 'vue';
import {HttpProblem} from '../transport/http';
import {
  formatSeatExpiry,
  isSeatEvictFreed,
  type SeatLeaseApi,
  type SeatSummary,
} from '../transport/seatLease';

export interface PendingSeatEviction {
  readonly leaseId: string;
  readonly status: string;
  readonly clientGraceWindow: number;
}

export const SeatSessionsPanel = defineComponent({
  name: 'SeatSessionsPanel',
  props: {
    seats: {type: Object as PropType<SeatLeaseApi | undefined>, default: undefined},
  },
  setup(props) {
    const items = ref<SeatSummary[]>([]);
    const loading = ref(false);
    const error = ref('');
    const errorCode = ref('');
    const requestId = ref('');
    const confirmingLeaseId = ref('');
    const busyLeaseId = ref('');
    const pendingEvictions = ref<Record<string, PendingSeatEviction>>({});
    const notice = ref('');
    let disposed = false;
    let activeAbort: AbortController | null = null;

    async function loadActive() {
      if (!props.seats) {
        items.value = [];
        error.value = 'Источник активных сеансов не подключён.';
        errorCode.value = '';
        requestId.value = '';
        return;
      }
      activeAbort?.abort();
      const ctrl = new AbortController();
      activeAbort = ctrl;
      loading.value = true;
      error.value = '';
      errorCode.value = '';
      requestId.value = '';
      try {
        const list = await props.seats.active(ctrl.signal);
        if (disposed || ctrl.signal.aborted) return;
        items.value = list;
        const stillActive = new Set(list.map(s => s.leaseId));
        const nextPending: Record<string, PendingSeatEviction> = {};
        for (const [id, entry] of Object.entries(pendingEvictions.value)) {
          if (stillActive.has(id)) {
            nextPending[id] = entry;
          }
        }
        pendingEvictions.value = nextPending;
      } catch (e) {
        if (disposed || ctrl.signal.aborted) return;
        if (e instanceof HttpProblem) {
          errorCode.value = e.code;
          requestId.value = e.requestId;
          error.value = e.status === 403
            ? `Недостаточно прав для просмотра активных сеансов (${e.code || 'HTTP 403'}).`
            : `Не удалось получить список активных сеансов (${e.code || `HTTP ${e.status}`}).`;
        } else {
          errorCode.value = 'SEAT_UNAVAILABLE';
          error.value = 'Не удалось получить список активных сеансов.';
        }
      } finally {
        if (!disposed && activeAbort === ctrl) {
          loading.value = false;
          activeAbort = null;
        }
      }
    }

    async function confirmEvict(leaseId: string) {
      if (!props.seats?.evict || busyLeaseId.value) return;
      busyLeaseId.value = leaseId;
      error.value = '';
      errorCode.value = '';
      requestId.value = '';
      notice.value = '';
      try {
        const result = await props.seats.evict(leaseId);
        if (disposed) return;
        confirmingLeaseId.value = '';
        if (!isSeatEvictFreed(result)) {
          pendingEvictions.value = {
            ...pendingEvictions.value,
            [leaseId]: {
              leaseId,
              status: result.status,
              clientGraceWindow: result.clientGraceWindow,
            },
          };
          notice.value = `Сеанс ${leaseId} переведён в статус ${result.status} — не считается освобождением (льготное окно ${result.clientGraceWindow} с). Нажмите «Проверить снова».`;
        } else {
          const copy = {...pendingEvictions.value};
          delete copy[leaseId];
          pendingEvictions.value = copy;
          notice.value = `Сеанс ${leaseId} освобождён.`;
        }
      } catch (e) {
        if (disposed) return;
        confirmingLeaseId.value = '';
        if (e instanceof HttpProblem) {
          errorCode.value = e.code;
          requestId.value = e.requestId;
          error.value = `Не удалось завершить сеанс ${leaseId} (${e.code || `HTTP ${e.status}`}). Слот не освобождён.`;
        } else {
          errorCode.value = 'SEAT_UNAVAILABLE';
          error.value = `Не удалось завершить сеанс ${leaseId}. Слот не освобождён.`;
        }
      } finally {
        if (!disposed) busyLeaseId.value = '';
      }
    }

    onMounted(() => {
      void loadActive();
    });
    onBeforeUnmount(() => {
      disposed = true;
      activeAbort?.abort();
    });

    return () => {
      const pendingList = Object.values(pendingEvictions.value);
      return (
        <section aria-label="Активные сеансы" data-af-seat-sessions-panel="1">
          <p>Настройки → Рабочие места → Активные сеансы</p>
          <h2>Активные сеансы</h2>
          <div style={{display: 'flex', gap: '0.5rem', alignItems: 'center', marginBottom: '0.5rem'}}>
            <button type="button" data-af-seat-recheck disabled={loading.value} onClick={() => void loadActive()}>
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
                <p key={ev.leaseId} data-af-soft-evict-lease={ev.leaseId}>
                  {ev.leaseId}: {ev.status} — не считается освобождением до повторной проверки (окно черновика {ev.clientGraceWindow} с).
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
                const pending = pendingEvictions.value[item.leaseId];
                const isConfirming = confirmingLeaseId.value === item.leaseId;
                const isBusy = busyLeaseId.value === item.leaseId;
                return (
                  <li key={item.leaseId} data-af-seat-row={item.leaseId}>
                    <span>{item.leaseId} · {item.clientKind} · до {formatSeatExpiry(item.expiresAtSecs)}</span>
                    {pending && (
                      <span data-af-seat-row-status="soft_evict_pending"> · {pending.status} (не считается освобождением)</span>
                    )}
                    {props.seats?.evict && !isConfirming && !pending && (
                      <button
                        type="button"
                        data-af-seat-evict-start={item.leaseId}
                        disabled={Boolean(busyLeaseId.value)}
                        onClick={() => { confirmingLeaseId.value = item.leaseId; }}
                      >
                        Завершить сеанс
                      </button>
                    )}
                    {isConfirming && (
                      <span data-af-seat-evict-confirm={item.leaseId} style={{marginLeft: '0.5rem', display: 'inline-flex', gap: '0.5rem'}}>
                        <button
                          type="button"
                          data-af-seat-evict-yes={item.leaseId}
                          disabled={isBusy}
                          onClick={() => void confirmEvict(item.leaseId)}
                        >
                          Подтвердить завершение
                        </button>
                        <button
                          type="button"
                          data-af-seat-evict-cancel={item.leaseId}
                          disabled={isBusy}
                          onClick={() => { confirmingLeaseId.value = ''; }}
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
