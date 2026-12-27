import { defineComponent, nextTick, ref, watch, type PropType } from 'vue';
import {
  formatOcrMoney,
  type OcrIntakeRequest,
  type OcrMatchReviewController,
  type OcrSourceKind,
} from './ocrMatchReview';
import type { CurrencyCode } from '../transport/apiClient';

async function sha256Hex(file: File): Promise<string> {
  const bytes = await file.arrayBuffer();
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
}

function inferSourceKind(file: File): OcrSourceKind {
  if (file.type === 'application/pdf' || file.name.toLowerCase().endsWith('.pdf')) {
    return 'pdf';
  }
  return 'photo';
}

export const AfOcrMatchPanel = defineComponent({
  name: 'AfOcrMatchPanel',
  props: {
    controller: {
      type: Object as PropType<OcrMatchReviewController>,
      required: true,
    },
    title: {
      type: String,
      default: 'Документы → Загрузить',
    },
    onOpenManualDoc: {
      type: Function as PropType<(path: string) => void>,
      default: undefined,
    },
    onUploadReplacementFile: {
      type: Function as PropType<(file: File) => Promise<Pick<OcrIntakeRequest, 'filename' | 'sourceKind' | 'sourceBlobRef' | 'contentDigestSha256'>>>,
      default: undefined,
    },
  },
  setup(props) {
    const replaceInputRef = ref<HTMLInputElement | null>(null);
    const focusByKey = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-ocr-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    const handleReplacementPicked = async (event: Event): Promise<void> => {
      const input = event.target as HTMLInputElement | null;
      const file = input?.files?.[0];
      if (!file) return;
      const attemptKey = `replace-${props.controller.draft.value?.draftId ?? 'upload'}-${Date.now()}`;
      try {
        const prepared = props.onUploadReplacementFile
          ? await props.onUploadReplacementFile(file)
          : await (async () => {
              const digest = await sha256Hex(file);
              return {
                filename: file.name,
                sourceKind: inferSourceKind(file),
                sourceBlobRef: `vault://sha256/${digest}`,
                contentDigestSha256: digest,
              };
            })();
        await props.controller.replaceUnreadableFile({
          ...prepared,
          attemptKey,
        });
      } finally {
        if (input) input.value = '';
      }
    };

    watch(
      () => [props.controller.status.value, props.controller.focusTargetKey.value] as const,
      ([st, key]) => {
        if (key && (st === 'ready' || st === 'conflict' || st === 'ocr_error')) {
          void focusByKey(key);
        }
      },
    );

    return () => {
      const ctrl = props.controller;
      const st = ctrl.status.value;
      const rec = ctrl.draft.value;
      const curField = ctrl.activeFieldName.value;
      const overlay = rec?.verifiedFields[curField];
      const fieldCurrency = (overlay?.currency ?? 'RUB') as CurrencyCode;
      const pair = rec?.pendingPair ?? null;
      const activeArtifact =
        rec?.artifacts.find((a) => a.artifactId === ctrl.selectedArtifactId.value && a.viewable) ??
        null;
      const pending = ctrl.pendingAttempt.value;
      const conf = ctrl.conflict.value;

      return (
        <section
          class="af-ocr-match-panel"
          data-af-ocr-panel
          data-af-ocr-status={st}
          aria-label={props.title}
        >
          <header data-af-ocr-header>
            <h2>{props.title}</h2>
            <p data-af-ocr-perm-version>Версия прав: {ctrl.scope.value.permissionVersion || '—'}</p>
            {ctrl.historyStack.value.length > 0 && (
              <button
                type="button"
                data-af-ocr-back
                onClick={() => void ctrl.goBackHistory()}
              >
                Назад
              </button>
            )}
          </header>

          {ctrl.rollbackMode.value && (
            <div role="status" data-af-ocr-rollback>
              Режим отката: доступны разрешённый просмотр файла и ручной переход к документу.
            </div>
          )}

          {ctrl.noticeMessage.value && (
            <div role="status" data-af-ocr-notice>
              {ctrl.noticeMessage.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-ocr-error data-af-ocr-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {st === 'ocr_error' && (
                <>
                  <input
                    ref={replaceInputRef}
                    type="file"
                    accept="application/pdf,image/*"
                    data-af-ocr-replace-input
                    style="display:none"
                    onChange={(e) => void handleReplacementPicked(e)}
                  />
                  <button
                    type="button"
                    data-af-ocr-focus="upload:replace"
                    data-af-ocr-replace
                    onClick={() => replaceInputRef.value?.click()}
                  >
                    Заменить файл
                  </button>
                </>
              )}
              {pending && st !== 'forbidden' && (
                <button
                  type="button"
                  data-af-ocr-recover
                  onClick={() => void ctrl.reconcileAfterDisconnect(pending.attemptKey)}
                >
                  Найти прежний черновик ({pending.attemptKey})
                </button>
              )}
            </div>
          )}

          {conf && (
            <section role="alert" data-af-ocr-conflict>
              <h3>Конфликт версий поля «{conf.fieldName}»</h3>
              <p>
                Ключ попытки: <code data-af-ocr-conflict-attempt>{conf.attemptKey}</code>
              </p>
              <p>
                Последняя подтверждённая версия:{' '}
                <code data-af-ocr-conflict-confirmed>{conf.lastConfirmedVersion || '—'}</code> ·
                Актуальная версия:{' '}
                <code data-af-ocr-conflict-current>{conf.currentVersion || '—'}</code>
              </p>
              <p data-af-ocr-conflict-compare>
                Ваша правка: {formatOcrMoney(conf.localEditedMinor, fieldCurrency)} · Актуальное
                значение: {formatOcrMoney(conf.remoteCurrentMinor, fieldCurrency)}
              </p>
              <button
                type="button"
                data-af-ocr-reload-current
                onClick={() => {
                  if (rec) void ctrl.openDraft(rec.draftId);
                }}
              >
                Перечитать актуальную редакцию
              </button>
            </section>
          )}

          {st !== 'forbidden' && rec && (
            <div class="af-ocr-layout" data-af-ocr-content>
              <div class="af-ocr-source-column" data-af-ocr-source-pane>
                <h3>Источник и вложения</h3>
                {rec.thumbnailUrl && (
                  <img
                    data-af-ocr-thumbnail
                    src={rec.thumbnailUrl}
                    alt={`Миниатюра ${rec.filename}`}
                  />
                )}
                <p data-af-ocr-source-meta>
                  Файл: {rec.filename} ({rec.sourceKind}) · Источник: {rec.sourceBlobRef}
                </p>
                <p data-af-ocr-draft-meta>
                  Черновик: {rec.draftId} · Редакция: {rec.revision} · Проведён:{' '}
                  {rec.posted ? 'да' : 'нет'} · Групп проведения: {rec.postingGroupCount}
                </p>
                <div role="tablist" aria-label="Связанные файлы" data-af-ocr-artifacts>
                  {rec.artifacts.map((art) => (
                    <button
                      key={art.artifactId}
                      type="button"
                      role="tab"
                      aria-selected={activeArtifact?.artifactId === art.artifactId}
                      disabled={!art.viewable}
                      data-af-ocr-artifact={art.artifactId}
                      data-af-ocr-artifact-kind={art.kind}
                      onClick={() => ctrl.selectArtifact(art.artifactId)}
                    >
                      {art.kind === 'scan'
                        ? 'Скан'
                        : art.kind === 'edo_original'
                          ? 'Оригинал ЭДО'
                          : 'Печатное представление'}
                      : {art.filename}
                    </button>
                  ))}
                </div>
                {activeArtifact && (
                  <div data-af-ocr-active-artifact={activeArtifact.kind}>
                    {activeArtifact.previewLabel} · {activeArtifact.sourceBlobRef}
                  </div>
                )}
                {rec.manualDocPath && (
                  <button
                    type="button"
                    data-af-ocr-manual-link
                    onClick={() => props.onOpenManualDoc?.(rec.manualDocPath)}
                  >
                    Открыть документ вручную
                  </button>
                )}
              </div>

              <div class="af-ocr-fields-column" data-af-ocr-fields-pane>
                <h3>Проверка распознавания</h3>
                <p data-af-ocr-proposal>
                  Исходное предложение OCR:{' '}
                  <strong>
                    {formatOcrMoney(
                      overlay?.proposedValue ?? rec.latestOcrProposedMinor,
                      fieldCurrency,
                    )}
                  </strong>
                </p>
                <p data-af-ocr-confirmed-value>
                  Подтверждённое значение:{' '}
                  <strong>
                    {overlay
                      ? formatOcrMoney(overlay.confirmedValue, fieldCurrency)
                      : 'не подтверждено'}
                  </strong>
                </p>
                <label>
                  Сумма (младшие единицы {fieldCurrency})
                  <input
                    type="text"
                    data-af-ocr-focus={`field:${curField}`}
                    data-af-ocr-input-minor
                    value={ctrl.editedMinor.value}
                    disabled={rec.posted || ctrl.rollbackMode.value}
                    onInput={(e) => ctrl.updateEditedValue((e.target as HTMLInputElement).value)}
                  />
                </label>
                <div class="af-ocr-actions">
                  <button
                    type="button"
                    data-af-ocr-save
                    disabled={rec.posted || ctrl.rollbackMode.value || st === 'saving'}
                    onClick={() =>
                      void ctrl.saveConfirmedField(
                        pending?.attemptKey || `ocr-save-${rec.draftId}-r${rec.revision}`,
                      )
                    }
                  >
                    Сохранить правку
                  </button>
                  <button
                    type="button"
                    data-af-ocr-post
                    disabled={
                      rec.posted ||
                      ctrl.rollbackMode.value ||
                      !ctrl.scope.value.canPost ||
                      st === 'saving'
                    }
                    onClick={() =>
                      void ctrl.postSeparately(`ocr-post-${rec.draftId}-r${rec.revision}`)
                    }
                  >
                    Провести документ
                  </button>
                </div>

                <h4>История событий ({rec.events.length})</h4>
                <ul data-af-ocr-events>
                  {rec.events.map((ev) => (
                    <li
                      key={ev.eventId}
                      data-af-ocr-event={ev.eventId}
                      data-af-ocr-event-source={ev.source}
                    >
                      {ev.eventKind} · {ev.source}
                      {ev.idempotentReplay ? ' (повтор)' : ''}
                    </li>
                  ))}
                </ul>
              </div>

              {pair && (
                <section class="af-ocr-pair-pane" data-af-ocr-pair={pair.pairId}>
                  <h3>Проверить совпадение</h3>
                  <p data-af-ocr-pair-reason>
                    {pair.dedupAction === 'possible_duplicate_hard_block'
                      ? `Автоматическое объединение остановлено (${pair.blockReason ?? 'POSSIBLE_DUPLICATE_HARD_BLOCK'}).`
                      : pair.dedupAction === 'attach_edo_original_to_existing_record'
                        ? 'Точное совпадение: оригинал ЭДО прикреплён к записи скана.'
                        : 'Документы экономически различны.'}
                  </p>
                  <p data-af-ocr-pair-groups>Групп: {pair.groupCount}</p>
                  <div data-af-ocr-pair-compare>
                    <label>
                      <input
                        type="radio"
                        name={`pair-${pair.pairId}`}
                        data-af-ocr-choose-existing
                        checked={ctrl.chosenBasisDocId.value === pair.existingDocId}
                        onChange={() => {
                          ctrl.chosenBasisDocId.value = pair.existingDocId;
                        }}
                      />
                      {pair.existingSource === 'edo' ? 'ЭДО' : 'Скан'} · {pair.existingDocId} ·{' '}
                      {formatOcrMoney(pair.existingTotal.minor, pair.existingTotal.currency)} (ред.{' '}
                      {pair.existingRevision})
                    </label>
                    <label>
                      <input
                        type="radio"
                        name={`pair-${pair.pairId}`}
                        data-af-ocr-choose-candidate
                        checked={ctrl.chosenBasisDocId.value === pair.candidateDocId}
                        onChange={() => {
                          ctrl.chosenBasisDocId.value = pair.candidateDocId;
                        }}
                      />
                      {pair.candidateSource === 'edo' ? 'ЭДО' : 'Скан'} · {pair.candidateDocId} ·{' '}
                      {formatOcrMoney(pair.candidateTotal.minor, pair.candidateTotal.currency)}{' '}
                      (ред. {pair.candidateRevision})
                    </label>
                  </div>
                  {pair.resolvedBasisDocId ? (
                    <p data-af-ocr-pair-resolved>
                      Подтверждённое основание: {pair.resolvedBasisDocId} · Причина:{' '}
                      {pair.resolvedReason}
                    </p>
                  ) : (
                    <>
                      <label>
                        Основание ручного решения
                        <input
                          type="text"
                          data-af-ocr-pair-rationale
                          value={ctrl.pairRationale.value}
                          onInput={(e) => {
                            ctrl.pairRationale.value = (e.target as HTMLInputElement).value;
                          }}
                        />
                      </label>
                      <button
                        type="button"
                        data-af-ocr-pair-confirm
                        disabled={!ctrl.scope.value.canResolvePair || st === 'saving'}
                        onClick={() =>
                          void ctrl.resolvePairConflict(
                            ctrl.chosenBasisDocId.value,
                            ctrl.pairRationale.value,
                            `pair-resolve-${pair.pairId}`,
                          )
                        }
                      >
                        Подтвердить основание
                      </button>
                    </>
                  )}
                </section>
              )}
            </div>
          )}
        </section>
      );
    };
  },
});
