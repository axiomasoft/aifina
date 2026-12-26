import {defineComponent} from 'vue';
import type {SupplierMatchCandidate} from '../shell/personaTransport';
import {
  hasPendingOrUncertainSupplier,
  isSupplierBusy,
  type SupplierPickerState,
} from './supplierPicker';

export const SupplierPickerPanel = defineComponent((props:{
  state:SupplierPickerState;
  onNameChange:(val:string)=>void;
  onFingerprintChange:(val:string)=>void;
  onMatch:()=>void;
  onCreate:()=>void;
  onConfirmCreate:()=>void;
  onReconcile:()=>void;
  onRetrySameKey:()=>void;
  onSelectCandidate:(candidate:SupplierMatchCandidate)=>void;
  onCancel:()=>void;
}) => {
  return () => {
    const s = props.state;
    const busy = isSupplierBusy(s);
    const unresolved = hasPendingOrUncertainSupplier(s);
    const isAuth = s.status === 'auth_denied';
    const isLegacy = s.status === 'legacy_fallback' || s.legacyBlocked;
    const hasConflict = s.status === 'duplicate_candidate' || s.status === 'duplicate_detected';
    const hasInput = Boolean(s.searchName.trim() || s.dedupFingerprint.trim());
    const lockInputs = unresolved && s.attemptPayloadKnown;
    const hideSensitiveInputs = isAuth && s.hasUnresolvedWrite;
    const canShowReconcile = (s.status === 'uncertain' || (isAuth && s.hasUnresolvedWrite)) && Boolean(s.attemptKey);
    const canShowRetrySameKey = s.status === 'uncertain'
      && s.reconcileCheckedMissing
      && s.attemptPayloadKnown
      && Boolean(s.attemptKey)
      && !isAuth
      && !isLegacy;
    const canShowCreate = !hasConflict && !unresolved && !isAuth && !isLegacy;
    const canShowConfirmCreate = s.status === 'duplicate_candidate' && !unresolved && !isAuth && !isLegacy;

    return <section
      aria-label="Подбор поставщика"
      data-af-supplier-picker="1"
      data-af-supplier-status={s.status}
      data-af-supplier-unresolved={unresolved ? '1' : undefined}
      style={{
        display:'grid',
        gap:'0.5rem',
        padding:'0.75rem',
        border:'1px solid currentColor',
        marginTop:'0.5rem',
      }}
    >
      <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
        <strong>Подбор поставщика</strong>
        {(s.status === 'uncertain' || (isAuth && s.hasUnresolvedWrite)) && (
          <span role="status" data-af-supplier-uncertain-badge="1">Проверяем результат</span>
        )}
        {s.status === 'registering' && (
          <span role="status" data-af-supplier-registering-badge="1">Регистрация…</span>
        )}
      </div>

      {!hideSensitiveInputs && <div style={{display:'grid',gap:'0.5rem',maxWidth:'28rem'}}>
        <label>
          Название поставщика{' '}
          <input
            data-af-supplier-field="name"
            disabled={lockInputs}
            value={s.searchName}
            onInput={e => props.onNameChange((e.target as HTMLInputElement).value)}
          />
        </label>
        <label>
          Идентификатор (ИНН / ключ дубля){' '}
          <input
            data-af-supplier-field="fingerprint"
            disabled={lockInputs}
            value={s.dedupFingerprint}
            onInput={e => props.onFingerprintChange((e.target as HTMLInputElement).value)}
          />
        </label>
      </div>}

      <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem'}}>
        {!hideSensitiveInputs && <button
          type="button"
          data-af-supplier-match
          disabled={busy || !hasInput}
          onClick={props.onMatch}
        >
          Найти поставщика
        </button>}
        {canShowCreate && <button
          type="button"
          data-af-supplier-create
          disabled={busy || !s.searchName.trim()}
          onClick={props.onCreate}
        >
          Создать поставщика
        </button>}
        {canShowConfirmCreate && <button
          type="button"
          data-af-supplier-confirm-create
          disabled={busy}
          onClick={props.onConfirmCreate}
        >
          Подтвердить создание новой карточки
        </button>}
        <button
          type="button"
          data-af-supplier-cancel
          onClick={props.onCancel}
        >
          Отмена
        </button>
      </div>

      {canShowReconcile && <div role="alert" data-af-supplier-uncertain="1">
        <p>{isAuth
          ? 'Доступ к сверке ограничен. Исход прежней попытки сохранён — повторите сверку после восстановления прав.'
          : 'Ответ регистрации оборван — повторная запись не выполнялась.'}</p>
        <p data-af-supplier-attempt-key={s.attemptKey}>Ключ операции · {s.attemptKey}</p>
        {s.supportRef && <p>Код обращения · {s.supportRef}</p>}
        {s.note && <p>{s.note}</p>}
        <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem'}}>
          <button
            type="button"
            data-af-supplier-reconcile
            disabled={s.reconciling}
            onClick={props.onReconcile}
          >
            Сверить попытку
          </button>
          {canShowRetrySameKey && <button
            type="button"
            data-af-supplier-retry-same-key
            disabled={s.reconciling}
            onClick={props.onRetrySameKey}
          >
            Повторить с тем же ключом
          </button>}
        </div>
      </div>}

      {hasConflict && !isAuth && <p role="alert" data-af-supplier-duplicate-warning={s.status === 'duplicate_detected' ? 'detected' : 'candidate'}>
        {s.status === 'duplicate_detected'
          ? 'Найден дубль поставщика по уникальному ключу. Выберите подтверждённую карточку.'
          : 'Найдены похожие поставщики. Выберите подходящую карточку либо подтвердите создание новой.'}
      </p>}

      {s.status === 'legacy_fallback' && !isAuth && <p role="status" data-af-supplier-legacy-warning="1">
        {s.note || 'Сервер вернул упрощённый ответ без проверки дублей. Создание отключено — вернитесь в форму.'}
      </p>}

      {s.lastReceiptId && !isAuth && <p role="status" data-af-supplier-receipt={s.lastReceiptId}>
        Квитанция · {s.lastReceiptId}{s.lastIdempotencyReplayed ? ' (повтор ключа)' : ''}
      </p>}

      {s.unappliedCreated && !isAuth && <div role="status" data-af-supplier-unapplied="1">
        <p>Регистрация завершилась после закрытия подбора. Выберите карточку, чтобы применить её к форме.</p>
      </div>}

      {s.errorMessage && <div role="alert" data-af-supplier-error={isAuth ? 'auth' : 'error'}>
        <p>{s.errorMessage}</p>
        {s.supportRef && <p>Код обращения · {s.supportRef}</p>}
      </div>}

      {!isAuth && s.candidates.length > 0 && <div data-af-supplier-candidates="1">
        <p>Найденные поставщики:</p>
        <ul style={{listStyle:'none',padding:0,margin:'0.25rem 0',display:'grid',gap:'0.25rem'}}>
          {s.candidates.map(c => <li key={c.partyId}>
            <button
              type="button"
              data-af-supplier-candidate={c.partyId}
              onClick={() => props.onSelectCandidate(c)}
            >
              {c.name} · {c.partyId}{c.matchReason ? ` · ${c.matchReason}` : ''}
            </button>
          </li>)}
        </ul>
      </div>}

      {!isAuth && s.status === 'idle' && s.note && <p role="status" data-af-supplier-note="1">{s.note}</p>}
    </section>;
  };
}, {
  props:[
    'state',
    'onNameChange',
    'onFingerprintChange',
    'onMatch',
    'onCreate',
    'onConfirmCreate',
    'onReconcile',
    'onRetrySameKey',
    'onSelectCandidate',
    'onCancel',
  ],
});
