import { defineComponent, type PropType } from 'vue';
import { formatMoneyDto, parseMoneyDto } from '../transport/apiClient';
import { nodes, type Screen } from '../shell/personaTransport';
import {
  extractOwnerSignalDetails,
  formatCashDayRu,
  resolveFirstGapDay,
  resolveMinimumDay,
  type CashDayDrilldownTarget,
  type ForecastSnapshot,
  type OwnerSignalActionTarget,
} from './cashDaySnapshot';

export interface AfOwnerCockpitProps {
  screen: Screen;
  snapshot?: ForecastSnapshot | null;
  activeSignalId?: string;
  onOpenDay?: (target: CashDayDrilldownTarget) => void;
  onOpenBasis?: (signalId: string, basisDocId: string) => void;
}

export const AfOwnerCockpitView = defineComponent({
  name: 'AfOwnerCockpitView',
  props: {
    screen: {
      type: Object as PropType<Screen>,
      required: true,
    },
    snapshot: {
      type: Object as PropType<ForecastSnapshot | null>,
      default: null,
    },
    activeSignalId: {
      type: String,
      default: '',
    },
    onOpenDay: {
      type: Function as PropType<(target: CashDayDrilldownTarget) => void>,
      default: undefined,
    },
    onOpenBasis: {
      type: Function as PropType<(signalId: string, basisDocId: string) => void>,
      default: undefined,
    },
  },
  setup(props) {
    const money = (raw: unknown) => formatMoneyDto(parseMoneyDto(raw));

    const openTarget = (signalId: string, day: string, dayKind: 'first_gap' | 'minimum') => {
      const snapshot = props.snapshot;
      if (!snapshot || !props.onOpenDay) return;
      props.onOpenDay({
        signalId,
        day,
        dayKind,
        snapshotId: snapshot.id,
        asOfDay: snapshot.asOfDay,
        horizonDays: snapshot.horizonDays,
        currency: snapshot.currency,
        ...(snapshot.permissionsVersion ? { permissionsVersion: snapshot.permissionsVersion } : {}),
      });
    };

    const openFromTarget = (target: OwnerSignalActionTarget) => {
      if (!props.onOpenDay) return;
      props.onOpenDay({
        signalId: 'forecast_minimum',
        day: target.day,
        dayKind: target.isFirstGap ? 'first_gap' : 'minimum',
        snapshotId: target.snapshotId,
        asOfDay: target.asOfDay,
        horizonDays: target.horizonDays,
        currency: target.currency,
        ...(target.permissionsVersion ? { permissionsVersion: target.permissionsVersion } : {}),
      });
    };

    return () => {
      const { screen, snapshot, activeSignalId, onOpenDay, onOpenBasis } = props;
      const signalDetails = extractOwnerSignalDetails(screen, 'forecast_minimum');
      const serverUnavailable = signalDetails?.state === 'unavailable';
      const firstGapTarget = signalDetails?.firstGapTarget ?? null;
      const minimumTarget = signalDetails?.minimumTarget ?? null;
      const hasServerTargets = Boolean(firstGapTarget || minimumTarget);

      const firstGapDay = !hasServerTargets && !serverUnavailable && snapshot ? resolveFirstGapDay(snapshot) : null;
      const minimumDay = !hasServerTargets && !serverUnavailable && snapshot ? resolveMinimumDay(snapshot) : null;
      const firstGapPoint =
        snapshot && firstGapDay
          ? snapshot.dailySeries.find(p => p.day === firstGapDay) ?? null
          : null;
      const minimumPoint =
        snapshot && minimumDay
          ? snapshot.dailySeries.find(p => p.day === minimumDay) ?? null
          : null;
      const hasDistinctRiskDays = Boolean(firstGapDay && minimumDay && firstGapDay !== minimumDay);
      const hasDistinctServerDays = Boolean(firstGapTarget && minimumTarget && firstGapTarget.day !== minimumTarget.day);
      const metaSnapshotId = signalDetails?.snapshotId ?? (snapshot ? (snapshot.legacyBare ? 'без версии' : snapshot.id || 'не указан') : '');
      const metaAsOfDay = signalDetails?.asOfDay ?? snapshot?.asOfDay ?? '';
      const metaCurrency = signalDetails?.currency ?? snapshot?.currency ?? '';

      return (
        <section>
          <h2>{screen.document.schemaJson.title}</h2>
          {(snapshot || signalDetails) && (
            <p data-af-cockpit-snapshot-meta>
              Снимок: {metaSnapshotId || 'не указан'} · Дата
              расчёта: {metaAsOfDay} · Валюта: {metaCurrency}
            </p>
          )}
          {nodes(screen.document.schemaJson.root).map(n => {
            const b = screen.bindings[n.id];
            if (b?.kind === 'AxfNarrativeData') {
              return (
                <p key={n.id} data-intent={b.intent}>
                  {b.text}
                </p>
              );
            }
            if (b?.kind === 'AxfSignalData') {
              const isForecastMin = n.id === 'forecast_minimum';
              const isOrigin = activeSignalId === n.id;
              return (
                <article
                  key={n.id}
                  data-intent={b.intent}
                  data-af-cockpit-signal={n.id}
                  data-af-signal-origin={isOrigin ? 'true' : undefined}
                >
                  <h3>{n.label}</h3>
                  <strong>{money(b.value)}</strong>
                  <p>Comparison {money(b.comparison)}</p>
                  {b.scheduledDays?.join(' / ')}
                  {b.basisDocId && onOpenBasis && (
                    <button
                      type="button"
                      data-af-signal-basis={n.id}
                      data-af-basis-doc={b.basisDocId}
                      onClick={() => onOpenBasis(n.id, b.basisDocId!)}
                    >
                      Открыть основание
                    </button>
                  )}
                  {isForecastMin && serverUnavailable && (
                    <p role="status" data-af-cockpit-unavailable>
                      Запрошенная версия снимка недоступна. Раскрытие остановлено до полного обновления.
                    </p>
                  )}
                  {isForecastMin && hasServerTargets && onOpenDay && (
                    <div class="af-cockpit-day-links">
                      {firstGapTarget && (
                        <button
                          type="button"
                          data-af-signal-trigger={n.id}
                          data-af-open-first-gap={firstGapTarget.day}
                          onClick={() => openFromTarget(firstGapTarget)}
                        >
                          {firstGapTarget.label}
                        </button>
                      )}
                      {minimumTarget && (hasDistinctServerDays || !firstGapTarget) && (
                        <button
                          type="button"
                          data-af-signal-trigger={!firstGapTarget ? n.id : undefined}
                          data-af-open-minimum={minimumTarget.day}
                          onClick={() => openFromTarget(minimumTarget)}
                        >
                          {minimumTarget.label}
                        </button>
                      )}
                    </div>
                  )}
                  {isForecastMin && !hasServerTargets && !serverUnavailable && snapshot && onOpenDay && (firstGapDay || minimumDay) && (
                    <div class="af-cockpit-day-links">
                      {firstGapDay && (
                        <button
                          type="button"
                          data-af-signal-trigger={n.id}
                          data-af-open-first-gap={firstGapDay}
                          onClick={() => openTarget(n.id, firstGapDay, 'first_gap')}
                        >
                          Первый разрыв: {formatCashDayRu(firstGapDay)}
                          {firstGapPoint ? ` · ${formatMoneyDto(firstGapPoint.p50)}` : ''}
                        </button>
                      )}
                      {minimumDay && (hasDistinctRiskDays || !firstGapDay) && (
                        <button
                          type="button"
                          data-af-signal-trigger={!firstGapDay ? n.id : undefined}
                          data-af-open-minimum={minimumDay}
                          onClick={() => openTarget(n.id, minimumDay, 'minimum')}
                        >
                          Минимум: {formatCashDayRu(minimumDay)}
                          {minimumPoint ? ` · ${formatMoneyDto(minimumPoint.p50)}` : ''}
                        </button>
                      )}
                    </div>
                  )}
                </article>
              );
            }
            return null;
          })}
        </section>
      );
    };
  },
});
