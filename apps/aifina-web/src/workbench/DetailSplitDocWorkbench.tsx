import {registryKey} from '../ui-schema/UiDirectiveRegistry';
import {inject,nextTick,onBeforeUnmount,withDirectives,defineComponent, shallowRef, watch, watchEffect} from 'vue';
import {state} from '../state';
import {
  nodes,
  PersonaProblem,
  readQueueRoute,
  writeQueueRoute,
  type Draft,
  type DraftHandoffState,
  type Item,
  type Page,
  type PersonaTransport,
  type ReconcileResult,
  type SupplierMatchCandidate,
} from '../shell/personaTransport';
import {formatMoneyDto,parseMoneyDto} from '../transport/apiClient';
import {
  createSeatLeaseManager,
  formatSeatExpiry,
  isSeatError,
  type SeatLeaseGrant,
  type SeatSnapshot,
} from '../transport/seatLease';
import {
  extractLineFieldErrors,
  hasAnyAssignedWarehouse,
  makeFreshPostKey,
  matchOcrBoxForLine,
  ocrBoxKey,
  ocrBoxTargetLineId,
  parseAndValidateDimensionTsv,
  parseDecimalMoneyInput,
  safeResourcesOf,
  sumLineAmounts,
  warehouseErrorForLine,
} from './lineDimensions';
import {
  CMD_RECEIPT_RE,
  attemptStatusText,
  clearAllStoredAttempts,
  isDefinitivePostRejection,
  isValidPostReceipt,
  loadStoredAttempts,
  saveStoredAttempts,
  type PostAttempt,
} from './postAttempts';
import {
  clearAllDraftSnapshots,
  clearOtherOrgDrafts,
  consumeUnsavedReceiptSnapshot,
  saveUnsavedReceiptSnapshot,
} from '../transport/sessionDraftRecovery';
import {
  canCreateReceipt,
  classifyReadError,
  countBlockingAttempts,
  createEmptyReceiptDraft,
  describeReadError,
  draftLabel,
  formatAttentionSummary,
  formatQueueCompleteness,
  getDraftAttentionLine,
  hasDraftAttention,
  hasUnsavedContent,
  isAbortError,
  isAccessOrSchemaError,
  isAuthProblem,
  isQueueEmptyConfirmed,
  lineNumberOf,
  mergeDraftResources,
  resolveQueueState,
  type ReadErrorKind,
  type UnsavedReceiptDraft,
} from './queueHelpers';
import {SupplierPickerPanel} from './SupplierPickerPanel';
import {
  clearAllStoredSupplierAttempts,
  clearStoredSupplierAttempt,
  createEmptySupplierPickerState,
  hasPendingOrUncertainSupplier,
  isDefinitiveSupplierRejection,
  isSupplierBusy,
  isSupplierDuplicateCandidate,
  isSupplierDuplicateDetected,
  isValidPartyId,
  loadStoredSupplierAttempt,
  makeSupplierAttemptKey,
  normalizeMatchCandidates,
  parseSupplierCandidatesFromProblem,
  saveStoredSupplierAttempt,
  type SupplierPickerState,
} from './supplierPicker';

type FailedQueueOp =
  | {readonly kind:'open'; readonly docId:string; readonly label:string; readonly pushHistory:boolean}
  | {readonly kind:'refresh'}
  | {readonly kind:'search'; readonly term:string};

type PendingDraftSave = {
  readonly idempotencyKey: string;
  readonly docId: string;
  readonly orgId: string;
  readonly number: string;
  readonly status: 'pending' | 'uncertain' | 'rejected';
  readonly receiptId: string;
  readonly reason: string;
  readonly supportRef: string;
};

type SavedDraftReceipt = {
  readonly docId: string;
  readonly receiptId: string;
  readonly revision: number;
  readonly idempotencyKey: string;
};

function isSeatBlockedStatus(status:SeatSnapshot['status']):boolean {
  return status==='exhausted' || status==='contested' || status==='revoked' || status==='error';
}

function seatScopeKey(orgId:string|undefined, actorId:string|undefined):string {
  const org = (orgId ?? '').trim();
  const actor = (actorId ?? '').trim();
  return actor ? `${org}::${actor}` : org;
}

function seatMessage(snap:SeatSnapshot):string {
  const expiry = snap.earliestExpirySecs ? ` Освобождение ожидается около ${formatSeatExpiry(snap.earliestExpirySecs)}.` : '';
  const code = snap.errorCode ? ` (${snap.errorCode})` : '';
  const occupancyNote = snap.occupancyError
    ? ' Список занятых мест недоступен: недоступный сервер не означает освобождение.'
    : snap.occupancyKnown
      ? (snap.occupiedCount > 0
        ? ` Занято мест: ${snap.occupiedCount}.`
        : ' Активных аренд по данным сервера сейчас нет.')
      : '';
  if (snap.status==='exhausted') {
    return `Все рабочие места заняты${code}.${occupancyNote}${expiry} Чтение и поиск остаются доступны; заблокировано только проведение, требующее места.`;
  }
  if (snap.status==='contested') {
    return `Слишком частые попытки перехвата места${code}.${occupancyNote} Повторите позже. Чтение остаётся доступным.`;
  }
  if (snap.status==='revoked') {
    if (snap.errorCode==='SEAT_LEASE_EXPIRED') {
      return `Срок аренды рабочего места истёк${code}.${occupancyNote} Отправка остановлена, локальный черновик сохранён.`;
    }
    return `Аренда рабочего места отозвана или истекла${code}.${occupancyNote} Отправка остановлена, локальный черновик сохранён.`;
  }
  if (snap.status==='error') {
    if (snap.acquireUnknown) {
      const activeInfo = snap.activeCheckedBeforeRetry
        ? ` Активные места сверены (занято: ${snap.occupiedCount}).`
        : ' Список занятых мест недоступен: недоступный сервер не означает освобождение.';
      return `Исход выдачи рабочего места неизвестен${code}.${activeInfo}${expiry} Отправка остановлена, локальный черновик сохранён.`;
    }
    if (snap.expiresAtSecs) {
      return `Не удалось продлить аренду рабочего места${code}. Текущий срок до ${formatSeatExpiry(snap.expiresAtSecs)}.${occupancyNote} Отправка остановлена до продления, локальный черновик сохранён.`;
    }
    return `Не удалось подтвердить аренду рабочего места${code}.${occupancyNote} Отправка остановлена, локальный черновик сохранён.`;
  }
  return '';
}

function cloneUnsavedDraft(draft: UnsavedReceiptDraft): UnsavedReceiptDraft {
  return {
    ...draft,
    lines: draft.lines.map(l => ({...l})),
    resources: {...draft.resources},
  };
}

export const DetailSplitDocWorkbench = defineComponent((props:{
  page:Page;
  api:PersonaTransport;
  active:boolean;
  bookmark:(id:string)=>void;
  orgId?:string|undefined;
  orgTitle?:string|undefined;
  actorId?:string|undefined;
  actorScope?:string|undefined;
  period?:string|undefined;
  initialFilter?:string|undefined;
  onFilterChange?:((filter:string)=>void)|undefined;
  onFieldError?:((info:{docId:string;lineId:string;lineIndex:number;field:string;message:string;confirmed:boolean}|null)=>void)|undefined;
  suppressAutoOpen?:boolean|undefined;
}, {expose}) => {
  const registry=inject(registryKey,null);
  const ownerKey = () => (props.actorScope ?? props.actorId ?? props.page.actorId ?? '').trim();
  const initialAttempts = loadStoredAttempts(props.orgId??'', undefined, ownerKey());
  const initialDrafts = (props.page.drafts??[]).filter(d=>!initialAttempts[d.id]&&(!props.orgId||!d.orgId||d.orgId===props.orgId));
  const initialRouteDoc = readQueueRoute().docId;
  const initialMatchedDoc = initialRouteDoc ? initialDrafts.find(d=>d.id===initialRouteDoc) : undefined;
  const hasPendingInitialFilter = Boolean((props.initialFilter ?? '').trim()) && !initialRouteDoc;
  const [queueRef,setQueue]=state<Draft[]>(initialDrafts);
  const [selectedIdRef,setSelectedId]=state<string>((props.suppressAutoOpen || hasPendingInitialFilter)?'':(initialMatchedDoc?.id ?? initialDrafts[0]?.id ?? ''));
  const [highlightedIdRef,setHighlightedId]=state<string>((props.suppressAutoOpen || hasPendingInitialFilter)?'':(initialMatchedDoc?.id ?? initialDrafts[0]?.id ?? ''));
  const [inDetailViewRef,setInDetailView]=state<boolean>(!(props.suppressAutoOpen || hasPendingInitialFilter) && initialDrafts.length>0);
  const [statusesRef,setStatuses]=state<Record<string,string>>({});
  const [attemptsRef,setAttempts]=state<Record<string,PostAttempt>>(initialAttempts);
  const [postedDraftsRef,setPostedDrafts]=state<Record<string,Draft>>({});
  const [reconcilingRef,setReconciling]=state<Record<string,boolean>>({});
  const [selectedResultRef,setSelectedResult]=state<string>('');
  const [paletteRef,setPalette]=state(false),[itemsRef,setItems]=state<Item[]>([]);
  const [searchedFilterRef,setSearchedFilter]=state<string|null>(null);
  const [filterRef,setFilter]=state(props.initialFilter??'');
  const [lookupRef,setLookup]=state(false),[errorRef,setError]=state('');
  const [errorKindRef,setErrorKind]=state<''|ReadErrorKind>('');
  const [accessDeniedRef,setAccessDenied]=state(false);
  const [queueNeedsRefreshRef,setQueueNeedsRefresh]=state(false);
  const [schemaRef,setSchema]=state(props.page.screen.document.schemaJson);
  const [currentRoleRef,setCurrentRole]=state<string>(props.page.role ?? 'chief_accountant');
  const [lastFailedOpRef,setLastFailedOp]=state<FailedQueueOp|null>(null);
  const [missingNoticeRef,setMissingNotice]=state('');
  const [accessRequestNoticeRef,setAccessRequestNotice]=state('');
  const [loadingRef,setLoading]=state(false);
  const [queueCountRef,setQueueCount]=state<number|undefined>(props.page.queueCount);
  const [attentionCountRef,setAttentionCount]=state<number|undefined>(props.page.attentionCount);
  const [emptyConfirmedFlagRef,setEmptyConfirmedFlag]=state<boolean|undefined>(props.page.queueEmptyConfirmed);
  const [queueCompleteFlagRef,setQueueCompleteFlag]=state<boolean|undefined>(props.page.queueComplete);
  const [turnoverZeroFlagRef,setTurnoverZeroFlag]=state<boolean|undefined>(props.page.turnoverZero);
  const [canCreateFlagRef,setCanCreateFlag]=state<boolean|undefined>(props.page.canCreateDraft);
  const [navigationRef,setNavigation]=state<Page['navigation']>(props.page.navigation);
  const [asOfRef,setAsOf]=state<string>(props.page.asOf ?? props.page.freshness ?? (Array.isArray(props.page.drafts) ? new Date().toISOString() : ''));
  const [hasDraftsArrayRef,setHasDraftsArray]=state<boolean>(Array.isArray(props.page.drafts));
  const restoredUnsaved = consumeUnsavedReceiptSnapshot(props.orgId??'', ownerKey());
  const [unsavedOpenRef,setUnsavedOpen]=state(Boolean(restoredUnsaved));
  const [unsavedDraftRef,setUnsavedDraft]=state<UnsavedReceiptDraft>(restoredUnsaved ?? createEmptyReceiptDraft());
  const [unsavedLookupRef,setUnsavedLookup]=state(false);
  const [unsavedFocusedLineIdRef,setUnsavedFocusedLineId]=state('');
  const [unsavedLineErrorsRef,setUnsavedLineErrors]=state<Record<string,string>>({});
  const [unsavedTsvOpenRef,setUnsavedTsvOpen]=state(false);
  const [unsavedTsvTextRef,setUnsavedTsvText]=state('');
  const [unsavedTsvErrorRef,setUnsavedTsvError]=state('');
  const [draftSaveAttemptRef,setDraftSaveAttempt]=state<PendingDraftSave|null>(null);
  const [draftSaveBusyRef,setDraftSaveBusy]=state(false);
  const [savedDraftReceiptsRef,setSavedDraftReceipts]=state<Record<string,SavedDraftReceipt>>({});
  const [handoffStateByDocRef,setHandoffStateByDoc]=state<Record<string,DraftHandoffState>>({});
  const [handoffCaseKeyRef,setHandoffCaseKey]=state('P');
  const [handoffBusyRef,setHandoffBusy]=state(false);
  const [handoffErrorRef,setHandoffError]=state('');
  const draftSaveEpoch=shallowRef(0);
  const handoffEpoch=shallowRef(0);
  const initialSupplierAttempt = loadStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
  const [supplierPickerOpenRef,setSupplierPickerOpen]=state(false);
  const [supplierStateRef,setSupplierState]=state<SupplierPickerState>(initialSupplierAttempt ?? createEmptySupplierPickerState());
  const [supplierReceiptRef,setSupplierReceipt]=state<{receiptId:string;replayed:boolean}|null>(null);
  const supplierEpoch=shallowRef(0);
  const supplierApplyEpoch=shallowRef(0);
  let sessionCleared=false;
  let supplierSavedUnsavedSnapshot=false;
  const [sectionRef,setSection]=state('');
  const [focusedLineIdRef,setFocusedLineId]=state('');
  const [highlightedOcrKeyRef,setHighlightedOcrKey]=state('');
  const [lineErrorsRef,setLineErrors]=state<Record<string,Record<string,string>>>({});
  const [dirtyDraftIdsRef,setDirtyDraftIds]=state<Record<string,boolean>>({});
  const [tsvOpenRef,setTsvOpen]=state(false);
  const [tsvTextRef,setTsvText]=state('');
  const [tsvErrorRef,setTsvError]=state('');
  const rejectedPostKeys = new Map<string,string>();
  const [seatRef,setSeat]=state<SeatSnapshot>({
    status:'idle',expiresAtSecs:null,heartbeatAfterSec:null,occupiedCount:0,earliestExpirySecs:null,occupancyKnown:false,occupancyError:false,occupiedSeats:[],errorCode:'',requestId:'',
  });
  const [seatBusyRef,setSeatBusy]=state(false);
  const [seatConfirmRef,setSeatConfirm]=state(false);
  const [seatRecoveryLockRef,setSeatRecoveryLock]=state(false);
  const [staleBlockedDocIdsRef,setStaleBlockedDocIds]=state<Record<string,boolean>>({});
  const [seatNoticeRef,setSeatNotice]=state('');
  const chord=shallowRef(false),searchEpoch=shallowRef(0),queueEpoch=shallowRef(0);
  let accessEpoch=0;
  const userSelectedDocRef=shallowRef(Boolean(readQueueRoute().docId));
  const sent=shallowRef(new Set<string>(Object.keys(initialAttempts))),host=shallowRef<HTMLElement|null>(null);
  const attemptDrafts = new Map<string,Draft>();
  let suspendedUnsaved: {orgId:string; role:string; draft:UnsavedReceiptDraft} | null = null;
  let disposed=false;
  function currentDraft():Draft|undefined {
    if(!inDetailViewRef.value)return undefined;
    const list=queueRef.value;
    if(selectedIdRef.value){
      const match=list.find(d=>d.id===selectedIdRef.value);
      if(match)return match;
    }
    return list[0];
  }
  function syncPageMeta(p:Page){
    if(p.screen?.document?.schemaJson){
      setSchema(p.screen.document.schemaJson);
    }
    if(p.role){
      setCurrentRole(p.role);
    }
    setHasDraftsArray(Array.isArray(p.drafts));
    setQueueCount(p.queueCount);
    setAttentionCount(p.attentionCount);
    setEmptyConfirmedFlag(p.queueEmptyConfirmed);
    setQueueCompleteFlag(p.queueComplete);
    setTurnoverZeroFlag(p.turnoverZero);
    setCanCreateFlag(p.canCreateDraft);
    setNavigation(p.navigation);
    setAsOf(p.asOf ?? p.freshness ?? (Array.isArray(p.drafts) ? new Date().toISOString() : ''));
  }
  function restoreSuspendedUnsavedIfAllowed(org:string, role:string){
    if(!suspendedUnsaved)return;
    if(suspendedUnsaved.orgId !== org || (suspendedUnsaved.role && role && suspendedUnsaved.role !== role)){
      suspendedUnsaved = null;
      return;
    }
    if(!hasUnsavedContent(unsavedDraftRef.value)){
      setUnsavedDraft(cloneUnsavedDraft(suspendedUnsaved.draft));
    }
    suspendedUnsaved = null;
  }
  function clearScopedData(clearUnsaved:boolean, preserveUnsavedForSameOrg = false){
    props.onFieldError?.(null);
    ++queueEpoch.value;
    ++searchEpoch.value;
    if(clearUnsaved)++accessEpoch;
    userSelectedDocRef.value=false;
    setQueue([]);
    setItems([]);
    setSearchedFilter(null);
    setSelectedId('');
    setHighlightedId('');
    setInDetailView(false);
    setSelectedResult('');
    setMissingNotice('');
    setAccessRequestNotice('');
    setPalette(false);
    setLookup(false);
    setLoading(false);
    setFocusedLineId('');
    setHighlightedOcrKey('');
    setTsvOpen(false);
    setTsvText('');
    setTsvError('');
    chord.value=false;
    if(clearUnsaved){
      if(preserveUnsavedForSameOrg){
        if(hasUnsavedContent(unsavedDraftRef.value)){
          suspendedUnsaved = {
            orgId: props.orgId ?? '',
            role: currentRoleRef.value,
            draft: cloneUnsavedDraft(unsavedDraftRef.value),
          };
        }
      } else {
        suspendedUnsaved = null;
      }
      ++supplierEpoch.value;
      ++supplierApplyEpoch.value;
      ++handoffEpoch.value;
      setLineErrors({});
      setDirtyDraftIds({});
      if(!preserveUnsavedForSameOrg){
        ++draftSaveEpoch.value;
        setPostedDrafts({});
        setDraftSaveAttempt(null);
        setDraftSaveBusy(false);
      }
      setSavedDraftReceipts({});
      setHandoffStateByDoc({});
      setHandoffError('');
      setHandoffBusy(false);
      setReconciling({});
      rejectedPostKeys.clear();
      setUnsavedOpen(false);
      setUnsavedDraft(createEmptyReceiptDraft());
      setUnsavedLookup(false);
      setUnsavedFocusedLineId('');
      setUnsavedLineErrors({});
      setUnsavedTsvOpen(false);
      setUnsavedTsvText('');
      setUnsavedTsvError('');
      setSupplierPickerOpen(false);
      setSupplierReceipt(null);
      setSupplierState(createEmptySupplierPickerState());
    }
  }
  function handleAccessError(e:unknown){
    const isMismatch = e instanceof PersonaProblem && e.code === 'aifina.auth.org_mismatch';
    const isAuth = isAuthProblem(e) || isMismatch;
    if(isAuth){
      setAccessDenied(true);
      if(isMismatch){
        clearAllDraftSnapshots();
        clearScopedData(true, false);
      } else {
        clearScopedData(true, true);
      }
    } else if(isAccessOrSchemaError(e)){
      clearScopedData(true, false);
    }
  }
  function updateAttempts(updater:(prev:Record<string,PostAttempt>)=>Record<string,PostAttempt>){
    const next = updater(attemptsRef.value);
    setAttempts(next);
    saveStoredAttempts(props.orgId??'', next);
  }
  function handleSeatSnapshot(s:SeatSnapshot){
    if(disposed)return;
    setSeat(s);
    if(isSeatBlockedStatus(s.status)){
      setSeatRecoveryLock(true);
    }
  }
  let seatManager = props.api.seats
    ? createSeatLeaseManager({api:props.api.seats, scopeKey:seatScopeKey(props.orgId, ownerKey()), onChange:handleSeatSnapshot})
    : null;
  function releaseSeat(force = false){
    void seatManager?.release(force ? {force:true} : undefined);
    if(!disposed){setSeatConfirm(false);setSeatRecoveryLock(false);setStaleBlockedDocIds({});setSeatNotice('');}
  }
  function rebindSeatManager(nextSeats:PersonaTransport['seats'], nextOrgId:string|undefined, nextActorId:string|undefined){
    releaseSeat(false);
    seatManager = nextSeats
      ? createSeatLeaseManager({
        api:nextSeats,
        scopeKey:seatScopeKey(nextOrgId, nextActorId),
        onChange:handleSeatSnapshot,
      })
      : null;
    if(!seatManager){
      setSeat({status:'idle',expiresAtSecs:null,heartbeatAfterSec:null,occupiedCount:0,earliestExpirySecs:null,occupancyKnown:false,occupancyError:false,occupiedSeats:[],errorCode:'',requestId:''});
    }
  }
  async function refreshSeatOccupancy(){
    if(!seatManager || seatBusyRef.value)return;
    setSeatBusy(true);
    try{
      await seatManager.refreshOccupancy();
    }finally{
      if(!disposed)setSeatBusy(false);
    }
  }
  const onReleaseEvent = () => releaseSeat(true);
  const onPageHideEvent = () => releaseSeat(false);
  const onSessionExpired = (event:Event) => {
    const reason = (event as CustomEvent<{reason?:string}>).detail?.reason;
    clearAllStoredSupplierAttempts();
    supplierSavedUnsavedSnapshot = false;
    if(reason==='expired' || reason==='logout'){
      const draftToSave = hasUnsavedContent(unsavedDraftRef.value)
        ? unsavedDraftRef.value
        : (suspendedUnsaved && suspendedUnsaved.orgId === (props.orgId ?? '') ? suspendedUnsaved.draft : null);
      if(draftToSave){
        if(reason==='expired' || ownerKey()){
          saveUnsavedReceiptSnapshot(props.orgId??'', draftToSave, ownerKey());
        }
      }
      releaseSeat();
      if(!disposed){
        ++accessEpoch;
        ++supplierEpoch.value;
        ++supplierApplyEpoch.value;
        attemptDrafts.clear();
        rejectedPostKeys.clear();
        sent.value = new Set();
        setAttempts({});
        setReconciling({});
        setSelectedResult('');
        setLineErrors({});
        setDirtyDraftIds({});
        setAccessDenied(true);
        clearScopedData(true, false);
        setError('');
        setErrorKind('auth');
        setLastFailedOp(null);
      }
      return;
    }
    sessionCleared = true;
    clearAllDraftSnapshots();
    clearAllStoredAttempts();
    releaseSeat();
    if(!disposed){
      ++accessEpoch;
      ++supplierEpoch.value;
      ++supplierApplyEpoch.value;
      attemptDrafts.clear();
      rejectedPostKeys.clear();
      sent.value = new Set();
      setAttempts({});
      setReconciling({});
      setSelectedResult('');
      setLineErrors({});
      setDirtyDraftIds({});
      setAccessDenied(false);
      clearScopedData(true, false);
      setError('');
      setErrorKind('');
      setLastFailedOp(null);
    }
  };
  const onPopState = () => {
    if(disposed || !props.active)return;
    const route = readQueueRoute();
    const prevFilter = filterRef.value;
    setFilter(route.filter);
    props.onFilterChange?.(route.filter);
    if(!route.docId){
      ++queueEpoch.value;
      setLoading(false);
      userSelectedDocRef.value=false;
      const focusTarget = selectedIdRef.value || highlightedIdRef.value;
      setInDetailView(false);
      setPalette(false);
      setLookup(false);
      setUnsavedOpen(false);
      if(focusTarget){
        setHighlightedId(focusTarget);
        void nextTick(()=>host.value?.querySelector<HTMLButtonElement>(`[data-af-queue-row="${CSS.escape(focusTarget)}"]`)?.focus());
      }
      if(route.filter.trim() && (route.filter !== prevFilter || searchedFilterRef.value !== route.filter.trim())){
        void runSearch(route.filter, false);
      } else if(!route.filter && searchedFilterRef.value !== null){
        setItems([]);
        setSearchedFilter(null);
      }
      return;
    }
    void openDraftById(route.docId, route.docId, false);
  };
  async function runSearch(term:string, syncRoute = true){
    setFilter(term);
    if(syncRoute)props.onFilterChange?.(term);
    const epoch=++searchEpoch.value;
    const org=props.orgId;
    try{
      const result=await props.api.search(term);
      if(disposed || epoch!==searchEpoch.value || props.orgId!==org)return;
      setItems(result);
      setSearchedFilter(term.trim());
      if(accessDeniedRef.value){
        setAccessDenied(false);
        restoreSuspendedUnsavedIfAllowed(org ?? '', currentRoleRef.value);
      }
      if(lastFailedOpRef.value?.kind==='search'){
        setError('');
        setErrorKind('');
        setLastFailedOp(null);
      }
    }catch(e){
      if(isAbortError(e)||disposed||epoch!==searchEpoch.value||props.orgId!==org)return;
      const kind = classifyReadError(e);
      handleAccessError(e);
      setErrorKind(kind);
      setLastFailedOp({kind:'search', term});
      setError(describeReadError(e));
    }
  }
  async function openDraftById(docId:string, label:string, pushHistory:boolean){
    if(disposed)return;
    const epoch=++queueEpoch.value;
    const org=props.orgId;
    const schema=schemaRef.value;
    setLoading(true);
    setError('');
    setErrorKind('');
    setAccessRequestNotice('');
    setLastFailedOp(null);
    setUnsavedOpen(false);
    try{
      const data=await props.api.screen(schema.schemaId,'='+docId);
      if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
      const incoming=data.drafts??[];
      if(org && ((data.orgId && data.orgId!==org) || incoming.some(d=>d.orgId && d.orgId!==org))){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true, false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      const found=incoming.find(d=>d.id===docId);
      if(!found){
        // Before reporting disappearance, check if this document was already posted
        // (e.g. session expired before reconciling an uncertain post attempt).
        if(props.api.reconcilePost){
          try{
            const rec=await props.api.reconcilePost(docId, 0, '');
            if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
            if(rec.outcome==='posted'){
              const recDraft=rec.draft;
              if(org && recDraft?.orgId && recDraft.orgId!==org){
                setAccessDenied(true);
                clearAllDraftSnapshots();
                clearScopedData(true, false);
                setErrorKind('auth');
                setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
                return;
              }
              const journalEntryId=rec.journalEntryId ?? null;
              const cmdReceiptId=rec.cmdReceiptId ?? '';
              setQueueNeedsRefresh(true);
              setAttempts(prev=>({
                ...prev,
                [docId]:{
                  docId,
                  orgId:recDraft?.orgId ?? org ?? '',
                  revision:recDraft?.revision ?? 0,
                  idempotencyKey:recDraft?.idempotencyKey ?? '',
                  cmdId:recDraft?.cmdId ?? '',
                  state:'posted',
                  cmdReceiptId,
                  journalEntryId,
                  reason:'',
                  requestId:'',
                },
              }));
              if(recDraft){
                setPostedDrafts(prev=>({...prev, [docId]:recDraft}));
              }
              setStatuses(s=>({...s, [docId]:['POSTED', journalEntryId].filter(Boolean).join(' ')}));
              setSelectedResult(docId);
              setMissingNotice('');
              setPalette(false);
              setLookup(false);
              return;
            }
          }catch(recErr){
            if(isAbortError(recErr)||disposed||epoch!==queueEpoch.value||props.orgId!==org)return;
            if(isAccessOrSchemaError(recErr)){
              handleAccessError(recErr);
              setErrorKind(isAuthProblem(recErr)?'auth':'schema');
              setError(describeReadError(recErr));
              return;
            }
          }
        }
        // Document disappeared: do NOT auto-substitute another document and do NOT treat
        // a positional `after='=docId'` slice as proof of global queue emptiness.
        userSelectedDocRef.value=false;
        setInDetailView(false);
        setSelectedId('');
        setHighlightedId('');
        setPalette(false);
        setLookup(false);
        props.bookmark('');
        writeQueueRoute({docId:'', filter:filterRef.value},'replace');
        const baseData=await props.api.screen(schema.schemaId,'');
        if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
        const baseIncoming=baseData.drafts??[];
        if(org && ((baseData.orgId && baseData.orgId!==org) || baseIncoming.some(d=>d.orgId && d.orgId!==org))){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        syncPageMeta(baseData);
        setQueueNeedsRefresh(false);
        setAccessDenied(false);
        restoreSuspendedUnsavedIfAllowed(org ?? '', baseData.role ?? currentRoleRef.value);
        setQueue(baseIncoming.filter(d=>d.id!==docId && !sent.value.has(d.id) && !attemptsRef.value[d.id]));
        const activeFilter=filterRef.value.trim();
        setMissingNotice(`Документ ${label||docId} больше не найден в очереди. Показаны оставшиеся задачи${activeFilter?' по текущему фильтру':''}.`);
        if(activeFilter){
          const refreshed=await props.api.search(filterRef.value);
          if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
          setItems(refreshed);
          setSearchedFilter(activeFilter);
        } else {
          setItems([]);
          setSearchedFilter(null);
        }
        return;
      }
      syncPageMeta(data);
      setAccessDenied(false);
      restoreSuspendedUnsavedIfAllowed(org ?? '', data.role ?? currentRoleRef.value);
      const existingSameRev=queueRef.value.find(d=>d.id===found.id && d.orgId===found.orgId && d.revision===found.revision);
      const existingDirty=dirtyDraftIdsRef.value[found.id]
        ? queueRef.value.find(d=>d.id===found.id && d.orgId===found.orgId)
        : undefined;
      const existingLocal=existingSameRev ?? existingDirty;
      const merged=mergeDraftResources(found, existingLocal);
      const revisionChangedWithEdits=Boolean(existingDirty && existingDirty.revision!==found.revision);
      if(revisionChangedWithEdits){
        if(seatManager)setSeatConfirm(true);
        setSeatNotice(`Редакция документа изменилась на сервере (была r${existingDirty!.revision}, стала r${found.revision}). Локальные правки сохранены; сверьте версию перед проведением.`);
      }
      setQueue(old=>{
        const idx=old.findIndex(d=>d.id===merged.id);
        if(idx>=0){
          const copy=[...old];
          copy[idx]=merged;
          return copy;
        }
        return [merged, ...old.filter(d=>!sent.value.has(d.id)&&!attemptsRef.value[d.id])];
      });
      if(pushHistory){
        writeQueueRoute({docId:merged.id, filter:filterRef.value},'push');
      }
      userSelectedDocRef.value=true;
      setSelectedId(merged.id);
      setHighlightedId(merged.id);
      setInDetailView(true);
      setMissingNotice('');
      setPalette(false);
      setLookup(false);
      props.bookmark(merged.id);
      const issue=getDraftAttentionLine(merged);
      void nextTick(()=>{
        if(issue){
          host.value?.querySelector<HTMLElement>(`[data-af-line-no="${issue.lineNo}"]`)?.focus();
        } else {
          host.value?.querySelector<HTMLElement>('[data-af-detail-pane]')?.focus();
        }
      });
    }catch(e){
      if(isAbortError(e)||disposed||epoch!==queueEpoch.value||props.orgId!==org)return;
      const kind = classifyReadError(e);
      handleAccessError(e);
      setErrorKind(kind);
      setLastFailedOp({kind:'open', docId, label, pushHistory});
      setError(describeReadError(e));
    }finally{
      if(!disposed && epoch===queueEpoch.value)setLoading(false);
    }
  }
  async function refreshQueue(){
    if(disposed)return;
    const epoch=++queueEpoch.value;
    const org=props.orgId;
    const schema=schemaRef.value;
    const previouslyOpenId=inDetailViewRef.value?selectedIdRef.value:'';
    const previouslyOpenLabel=previouslyOpenId
      ? (()=>{const d=queueRef.value.find(x=>x.id===previouslyOpenId); return d?draftLabel(d):previouslyOpenId;})()
      : '';
    setLoading(true);
    setError('');
    setErrorKind('');
    setAccessRequestNotice('');
    setLastFailedOp(null);
    try{
      const data=await props.api.screen(schema.schemaId,'');
      if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
      const incoming=data.drafts??[];
      if(org && ((data.orgId && data.orgId!==org) || incoming.some(d=>d.orgId && d.orgId!==org))){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true, false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      syncPageMeta(data);
      setQueueNeedsRefresh(false);
      setAccessDenied(false);
      restoreSuspendedUnsavedIfAllowed(org ?? '', data.role ?? currentRoleRef.value);
      const nextQueue=incoming
        .filter(d=>!sent.value.has(d.id)&&!attemptsRef.value[d.id])
        .map(d=>{
          const saved=queueRef.value.find(old=>old.id===d.id && old.orgId===d.orgId && old.revision===d.revision);
          return saved?mergeDraftResources(d,saved):d;
        });
      let openStillExists = !previouslyOpenId || nextQueue.some(d=>d.id===previouslyOpenId);
      let finalQueue = nextQueue;
      if(previouslyOpenId && !openStillExists){
        // Verify beyond page 1 with a positional check before reporting disappearance.
        const check=await props.api.screen(schema.schemaId,'='+previouslyOpenId);
        if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
        const checkIncoming=check.drafts??[];
        if(org && ((check.orgId && check.orgId!==org) || checkIncoming.some(d=>d.orgId && d.orgId!==org))){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        const foundBeyond=checkIncoming.find(d=>d.id===previouslyOpenId && !sent.value.has(d.id) && !attemptsRef.value[d.id]);
        if(foundBeyond){
          openStillExists=true;
          const saved=queueRef.value.find(old=>old.id===foundBeyond.id && old.orgId===foundBeyond.orgId && old.revision===foundBeyond.revision);
          const merged=saved?mergeDraftResources(foundBeyond,saved):foundBeyond;
          finalQueue=[merged, ...nextQueue.filter(d=>d.id!==merged.id)];
        }
      }
      setQueue(finalQueue);
      if(previouslyOpenId && !openStillExists){
        userSelectedDocRef.value=false;
        setInDetailView(false);
        setSelectedId('');
        setHighlightedId('');
        props.bookmark('');
        writeQueueRoute({docId:'', filter:filterRef.value},'replace');
        setMissingNotice(`Документ ${previouslyOpenLabel} больше не найден в очереди. Показаны оставшиеся задачи${filterRef.value.trim()?' по текущему фильтру':''}.`);
      } else {
        setMissingNotice('');
      }
      if(filterRef.value.trim()){
        const refreshed=await props.api.search(filterRef.value);
        if(disposed || epoch!==queueEpoch.value || props.orgId!==org)return;
        setItems(refreshed);
        setSearchedFilter(filterRef.value.trim());
      }
    }catch(e){
      if(isAbortError(e)||disposed||epoch!==queueEpoch.value||props.orgId!==org)return;
      const kind = classifyReadError(e);
      handleAccessError(e);
      setErrorKind(kind);
      setLastFailedOp({kind:'refresh'});
      setError(describeReadError(e));
    }finally{
      if(!disposed && epoch===queueEpoch.value)setLoading(false);
    }
  }
  window.addEventListener('aifina:seat-release-requested', onReleaseEvent);
  window.addEventListener('aifina:session-expired', onSessionExpired);
  window.addEventListener('pagehide', onPageHideEvent);
  window.addEventListener('popstate', onPopState);
  if(props.active && filterRef.value.trim()){
    void runSearch(filterRef.value, false);
  }
  if(
    props.active
    && initialRouteDoc
    && !props.suppressAutoOpen
    && !initialDrafts.some(d=>d.id===initialRouteDoc)
    && !initialAttempts[initialRouteDoc]
  ){
    void openDraftById(initialRouteDoc, initialRouteDoc, false);
  }
  onBeforeUnmount(() => {
    if(
      !sessionCleared
      && hasPendingOrUncertainSupplier(supplierStateRef.value)
      && hasUnsavedContent(unsavedDraftRef.value)
    ){
      saveUnsavedReceiptSnapshot(props.orgId??'', unsavedDraftRef.value, ownerKey());
    }
    disposed=true;
    suspendedUnsaved=null;
    window.removeEventListener('aifina:seat-release-requested', onReleaseEvent);
    window.removeEventListener('aifina:session-expired', onSessionExpired);
    window.removeEventListener('pagehide', onPageHideEvent);
    window.removeEventListener('popstate', onPopState);
    releaseSeat(false);
  });
  watch(() => props.api.seats, nextSeats => {
    rebindSeatManager(nextSeats, props.orgId, ownerKey());
  });
  watch(() => props.active, isActive => {
    if(isActive && filterRef.value.trim() && searchedFilterRef.value !== filterRef.value.trim() && !errorRef.value && !loadingRef.value && !accessDeniedRef.value){
      void runSearch(filterRef.value, false);
    }
  });
  watch(() => props.initialFilter, next => {
    if (next !== undefined && next !== filterRef.value) {
      setFilter(next);
      if (props.active && next.trim() && !accessDeniedRef.value) {
        void runSearch(next, false);
      } else if (!next.trim()) {
        setItems([]);
        setSearchedFilter(null);
      }
    }
  });
  watch(() => [props.orgId, props.actorId, props.actorScope] as const, ([nextOrg]) => {
    ++supplierEpoch.value;
    ++supplierApplyEpoch.value;
    suspendedUnsaved = null;
    clearOtherOrgDrafts(nextOrg);
    attemptDrafts.clear();
    const nextOwner = ownerKey();
    const restored = loadStoredAttempts(nextOrg??'', undefined, nextOwner);
    const restoredSupplier = loadStoredSupplierAttempt(nextOrg??'', undefined, nextOwner);
    sent.value = new Set(Object.keys(restored));
    rebindSeatManager(props.api.seats, nextOrg, nextOwner);
    setAttempts(restored);
    setReconciling({});
    setStatuses({});
    setError('');
    setErrorKind('');
    setAccessDenied(false);
    setQueueNeedsRefresh(false);
    setLastFailedOp(null);
    setFilter('');
    clearScopedData(true, false);
    if(restoredSupplier){
      setSupplierState(restoredSupplier);
    }
  });
  watch(() => props.page, page => {
    ++queueEpoch.value;
    syncPageMeta(page);
    setQueueNeedsRefresh(false);
    setAccessDenied(false);
    restoreSuspendedUnsavedIfAllowed(props.orgId ?? '', page.role ?? currentRoleRef.value);
    setLoading(false);
    setError('');
    setErrorKind('');
    setAccessRequestNotice('');
    setLastFailedOp(null);
    const nextDrafts=(page.drafts??[])
      .filter(d=>!sent.value.has(d.id)&&!attemptsRef.value[d.id]&&(!props.orgId||!d.orgId||d.orgId===props.orgId))
      .map(d=>{
        const saved=queueRef.value.find(old=>old.id===d.id && old.orgId===d.orgId && old.revision===d.revision);
        return saved?{...d,resources:saved.resources}:d;
      });
    setQueue(nextDrafts);
    if(nextDrafts.length>0){
      const keepSelected=nextDrafts.find(d=>d.id===selectedIdRef.value);
      if(keepSelected){
        setSelectedId(keepSelected.id);
        if(!highlightedIdRef.value)setHighlightedId(keepSelected.id);
        setInDetailView(true);
        setUnsavedOpen(false);
      } else if(props.suppressAutoOpen && !userSelectedDocRef.value){
        setSelectedId('');
        setInDetailView(false);
      } else {
        setSelectedId(nextDrafts[0]!.id);
        if(!highlightedIdRef.value)setHighlightedId(nextDrafts[0]!.id);
        setInDetailView(true);
        setUnsavedOpen(false);
      }
    } else {
      setSelectedId('');
      setInDetailView(false);
    }
    setPalette(false);setLookup(false);chord.value=false;
  });
  watchEffect(()=>{
    const activeDoc=currentDraft();
    if(props.active && activeDoc && userSelectedDocRef.value)props.bookmark(activeDoc.id);
  });
  watchEffect(()=>{if(props.active)host.value?.focus();},{flush:"post"});
  expose({
    hasUnsaved: () => hasUnsavedContent(unsavedDraftRef.value),
    getUnsavedDraft: () => ({...unsavedDraftRef.value}),
    hasUncertainAttempt: () =>
      countBlockingAttempts(attemptsRef.value) > 0
      || hasPendingOrUncertainSupplier(supplierStateRef.value)
      || draftSaveAttemptRef.value?.status === 'uncertain',
    reopenUnsaved: (focus = false) => {
      if (hasUnsavedContent(unsavedDraftRef.value)) {
        setUnsavedOpen(true);
        setInDetailView(false);
        if (focus) {
          void nextTick(() => {
            host.value?.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.focus();
          });
        }
      }
    },
    discardUnsaved: () => {
      setSupplierPickerOpen(false);
      setUnsavedDraft(createEmptyReceiptDraft());
      setUnsavedOpen(false);
    },
    focusLineField: (field: string): boolean => {
      const draft = currentDraft();
      if (!draft || draft.lines.length === 0) return false;
      const match = /^lines\[(\d+)\]/.exec(field.trim());
      const line = match
        ? draft.lines[Number(match[1])]
        : draft.lines.find(l => l.id === field.trim());
      if (!line) return false;
      setFocusedLineId(line.id);
      setLookup(true);
      void nextTick(() => {
        const selectEl = host.value?.querySelector<HTMLSelectElement>(`[data-af-dim-select="${CSS.escape(line.id)}"]`);
        if (selectEl) {
          selectEl.focus();
          return;
        }
        host.value?.querySelector<HTMLElement>(`[data-af-line-id="${CSS.escape(line.id)}"]`)?.focus();
      });
      return true;
    },
  });
  return () => {
    const queue = queueRef.value;
    const statuses = statusesRef.value;
    const attempts = attemptsRef.value;
    const reconciling = reconcilingRef.value;
    const selectedResultId = selectedResultRef.value;
    const palette = paletteRef.value;
    const items = itemsRef.value;
    const searchedFilter = searchedFilterRef.value;
    const filter = filterRef.value;
    const lookup = lookupRef.value;
    const error = errorRef.value;
    const errorKind = errorKindRef.value;
    const isAuthError = errorKind === 'auth';
    const isAccessBlocked = isAuthError || accessDeniedRef.value;
    const missingNotice = missingNoticeRef.value;
    const accessRequestNotice = accessRequestNoticeRef.value;
    const loading = loadingRef.value;
    const unsavedOpen = unsavedOpenRef.value;
    const unsavedDraft = unsavedDraftRef.value;
    const supplierPickerOpen = supplierPickerOpenRef.value;
    const supplierState = supplierStateRef.value;
    const highlightedId = highlightedIdRef.value;
    const inDetailView = inDetailViewRef.value;
    const section = sectionRef.value;
    const seat = seatRef.value;
    const seatBusy = seatBusyRef.value;
    const seatNeedsConfirm = seatConfirmRef.value;
    const seatRecoveryLock = seatRecoveryLockRef.value;
    const staleBlockedDocIds = staleBlockedDocIdsRef.value;
    const seatNotice = seatNoticeRef.value;
    const seatBlocked = Boolean(seatManager) && isSeatBlockedStatus(seat.status);
  const {page,api,active}=props;
  const current=currentDraft(),schema=schemaRef.value;
  const all=nodes(schema.root);
  const canPost=all.some(n=>n.id==='posting_toolbar');
  const canCreate=canCreateReceipt(canCreateFlagRef.value);
  const attemptEntries = Object.values(attempts);
  const blockingAttemptCount = countBlockingAttempts(attempts);
  const currentBlockedByAttempt = Boolean(current && attempts[current.id]);
  const currentBlockedByRecovery = Boolean(seatManager) && (seatRecoveryLock || Boolean(current && staleBlockedDocIds[current.id]));
  const selectedResult = !isAccessBlocked && selectedResultId ? attempts[selectedResultId] : undefined;
  const selectedPostedDraft = selectedResult && selectedResult.state==='posted'
    ? postedDraftsRef.value[selectedResult.docId]
    : undefined;
  const selectedPostedTotal = selectedPostedDraft ? sumLineAmounts(selectedPostedDraft.lines) : null;
  const trimmedFilter = filter.trim();
  const hasFilter = trimmedFilter.length > 0;
  const filterPending = hasFilter && searchedFilter !== trimmedFilter;
  const emptyConfirmed = isQueueEmptyConfirmed(
    {
      hasDraftsArray: hasDraftsArrayRef.value,
      queueCount: queueCountRef.value,
      queueEmptyConfirmed: emptyConfirmedFlagRef.value,
      queueComplete: queueCompleteFlagRef.value,
      queueNeedsRefresh: queueNeedsRefreshRef.value,
    },
    queue.length,
    blockingAttemptCount,
    Boolean(error) || isAccessBlocked,
    loading || filterPending,
    hasFilter,
  );
  const loadedAttentionCount = queue.filter(hasDraftAttention).length;
  const displayedQueueCount = typeof queueCountRef.value === 'number' ? queueCountRef.value : queue.length;
  const displayedAttentionCount = typeof attentionCountRef.value === 'number' ? attentionCountRef.value : loadedAttentionCount;
  const visibleRows:Array<{id:string; label:string; draft?:Draft|undefined}> = (() => {
    if (hasFilter) {
      if (filterPending) return [];
      const seen = new Set<string>();
      const out:Array<{id:string; label:string; draft?:Draft|undefined}> = [];
      for (const item of items) {
        if (sent.value.has(item.id) || attempts[item.id] || seen.has(item.id)) continue;
        seen.add(item.id);
        const match = queue.find(d => d.id === item.id);
        out.push({id: item.id, label: match ? draftLabel(match) : item.label, draft: match});
      }
      return out;
    }
    return queue.map(d => ({id: d.id, label: draftLabel(d), draft: d}));
  })();
  const queueState = resolveQueueState({
    hasError: Boolean(error) || isAccessBlocked,
    loading,
    hasFilter,
    filterPending,
    visibleQueueCount: queue.length,
    blockingAttemptsCount: blockingAttemptCount,
    emptyConfirmed,
    turnoverZero: turnoverZeroFlagRef.value,
    filteredRowsCount: visibleRows.length,
  });
  const unconfirmedEmpty = queueState === 'unconfirmed';
  const completenessLabel = formatQueueCompleteness(queueState, {
    queueComplete: queueCompleteFlagRef.value,
    queueEmptyConfirmed: emptyConfirmedFlagRef.value,
    queueCount: queueCountRef.value,
    loadedCount: queue.length,
  });
  const timestampLabel = asOfRef.value || props.page.freshness || '';
  const currentAttentionLine = current ? getDraftAttentionLine(current) : null;
  const currentAttentionSummary = current ? formatAttentionSummary(current) : '';
  const hasLocalUnsaved = hasUnsavedContent(unsavedDraft);
  function returnToQueue(){
    const closingId = current?.id || selectedIdRef.value || highlightedIdRef.value;
    userSelectedDocRef.value=false;
    setInDetailView(false);
    setLookup(false);
    setPalette(false);
    if(closingId)setHighlightedId(closingId);
    props.bookmark('');
    writeQueueRoute({docId:'', filter:filterRef.value}, 'replace');
    if(closingId){
      void nextTick(()=>host.value?.querySelector<HTMLButtonElement>(`[data-af-queue-row="${CSS.escape(closingId)}"]`)?.focus());
    }
  }
  function openUnsavedReceipt(){
    if(isAccessBlocked)return;
    if(draftSaveAttemptRef.value?.status==='uncertain'){
      setUnsavedOpen(true);
      setInDetailView(false);
      return;
    }
    if(!hasLocalUnsaved && (!emptyConfirmed || !canCreate))return;
    setUnsavedOpen(true);
    setInDetailView(false);
    void nextTick(()=>host.value?.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.focus());
  }
  async function openSavedDraftByReceipt(
    docId:string,
    receiptId:string,
    revision:number,
    idempotencyKey:string,
    fallbackDraft?:Draft,
    capturedResources?:Record<string,{scopeKind:string;warehouseId:string;itemVariantId:string}>,
  ){
    const org=props.orgId??'';
    const nextReceipt:SavedDraftReceipt={docId,receiptId,revision,idempotencyKey};
    setSavedDraftReceipts(prev=>({...prev,[docId]:nextReceipt}));
    let resolved:Draft|undefined=fallbackDraft;
    if(!resolved){
      const data=await props.api.screen(schemaRef.value.schemaId,'='+docId);
      if(disposed || (props.orgId??'')!==org)return false;
      if(org && ((data.orgId && data.orgId!==org) || (data.drafts??[]).some(d=>d.orgId && d.orgId!==org))){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true,false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Черновик скрыт.');
        return false;
      }
      resolved=(data.drafts??[]).find(d=>d.id===docId);
    }
    if(!resolved)return false;
    if(org && resolved.orgId && resolved.orgId!==org){
      setAccessDenied(true);
      clearAllDraftSnapshots();
      clearScopedData(true,false);
      setErrorKind('auth');
      setError('Контекст компании не совпадает с выбранной областью. Черновик скрыт.');
      return false;
    }
    const merged:Draft=
      Object.keys(safeResourcesOf(resolved)).length===0 && capturedResources && Object.keys(capturedResources).length>0
        ? {...resolved,resources:{...capturedResources}}
        : resolved;
    const deduped=[merged,...queueRef.value.filter(d=>d.id!==merged.id)];
    setQueue(deduped);
    setQueueCount(deduped.length);
    setEmptyConfirmedFlag(false);
    setQueueCompleteFlag(true);
    setSelectedId(merged.id);
    setHighlightedId(merged.id);
    userSelectedDocRef.value=true;
    setInDetailView(true);
    setUnsavedOpen(false);
    setUnsavedDraft(createEmptyReceiptDraft());
    setUnsavedLookup(false);
    setUnsavedFocusedLineId('');
    setUnsavedLineErrors({});
    setSupplierPickerOpen(false);
    setDraftSaveAttempt(null);
    setMissingNotice('');
    writeQueueRoute({docId:merged.id,filter:filterRef.value},'push');
    props.bookmark(merged.id);
    void nextTick(()=>host.value?.querySelector<HTMLElement>(`[data-af-detail-pane="${CSS.escape(merged.id)}"]`)?.focus());
    return true;
  }
  async function submitUnsavedDraft(){
    const saveFn=props.api.saveDraft;
    if(!saveFn || draftSaveBusyRef.value || isAccessBlocked)return;
    const existing=draftSaveAttemptRef.value;
    if(existing && (existing.status==='pending' || existing.status==='uncertain'))return;
    const d=unsavedDraftRef.value;
    const validLines=d.lines.filter(l=>l.amountText.trim().length>0 && parseDecimalMoneyInput(l.amountText)!==null);
    if(validLines.length===0 && !parseDecimalMoneyInput(d.sumText)){
      setDraftSaveAttempt({
        idempotencyKey:existing?.idempotencyKey||'',
        docId:existing?.docId??'',
        orgId:props.orgId??'',
        number:d.number,
        status:'rejected',
        receiptId:'',
        reason:'Укажите корректную сумму хотя бы для одной строки.',
        supportRef:'',
      });
      return;
    }
    const org=props.orgId??'';
    const epoch=++draftSaveEpoch.value;
    const idempotencyKey=existing?.idempotencyKey || makeFreshPostKey();
    const totalDto=validLines.length>0
      ? sumLineAmounts(validLines.map((l,i)=>({id:`l_${i}`,amount:parseDecimalMoneyInput(l.amountText)!})))
      : parseDecimalMoneyInput(d.sumText);
    const sumText=totalDto ? `${(BigInt(totalDto.minor)/100n).toString()}.${(BigInt(totalDto.minor)%100n).toString().padStart(2,'0')}` : d.sumText;
    const resourcesSnapshot:{[k:string]:{scopeKind:string;warehouseId:string;itemVariantId:string}}={...d.resources};
    setDraftSaveBusy(true);
    setDraftSaveAttempt({
      idempotencyKey,
      docId:existing?.docId??'',
      orgId:org,
      number:d.number,
      status:'pending',
      receiptId:'',
      reason:'Сохраняем черновик…',
      supportRef:'',
    });
    try{
      const ack=await saveFn({
        number:d.number,
        date:d.date,
        counterparty:d.counterparty,
        ...(d.counterpartyId?{counterpartyId:d.counterpartyId}:{}),
        sumText,
        note:d.note,
        ...(existing?.docId?{docId:existing.docId}:{}),
        ...(org?{orgId:org}:{}),
        lines:d.lines.map(l=>({id:l.id,description:l.description,amountText:l.amountText})),
        resources:resourcesSnapshot,
      }, idempotencyKey);
      if(disposed || epoch!==draftSaveEpoch.value || (props.orgId??'')!==org)return;
      if(org && ack.orgId && ack.orgId!==org){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true,false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Операция остановлена.');
        return;
      }
      const docId=(ack.aggregateId??'').trim();
      const receiptId=(ack.cmdReceiptId??'').trim();
      if(!docId || !receiptId){
        setDraftSaveAttempt({
          idempotencyKey,
          docId:docId||existing?.docId||'',
          orgId:org,
          number:d.number,
          status:'uncertain',
          receiptId,
          reason:'Получена неполная квитанция сохранения. Сверьте по ключу перед повтором.',
          supportRef:'',
        });
        return;
      }
      const opened=await openSavedDraftByReceipt(docId, receiptId, ack.revision ?? 1, idempotencyKey, undefined, resourcesSnapshot);
      if(!opened && !disposed && epoch===draftSaveEpoch.value && (props.orgId??'')===org && !accessDeniedRef.value){
        setDraftSaveAttempt({
          idempotencyKey,
          docId,
          orgId:org,
          number:d.number,
          status:'uncertain',
          receiptId,
          reason:'Квитанция получена, но повторное чтение не вернуло черновик. Сверьте по ключу без повтора.',
          supportRef:'',
        });
      }
    }catch(e){
      if(isAbortError(e) || disposed || epoch!==draftSaveEpoch.value || (props.orgId??'')!==org)return;
      if(isAuthProblem(e) || (e instanceof PersonaProblem && e.code==='aifina.auth.org_mismatch')){
        handleAccessError(e);
        setErrorKind('auth');
        setError(describeReadError(e));
        return;
      }
      const supportRef=e instanceof PersonaProblem ? (e.requestId ?? '') : '';
      if(isDefinitivePostRejection(e)){
        setDraftSaveAttempt({
          idempotencyKey,
          docId:existing?.docId??'',
          orgId:org,
          number:d.number,
          status:'rejected',
          receiptId:'',
          reason:'Сохранение отклонено сервером. Правки сохранены локально.',
          supportRef,
        });
      } else {
        setDraftSaveAttempt({
          idempotencyKey,
          docId:existing?.docId??'',
          orgId:org,
          number:d.number,
          status:'uncertain',
          receiptId:'',
          reason:'Ответ на сохранение потерян. Сверьте результат по ключу — повтор создания заблокирован.',
          supportRef,
        });
      }
    }finally{
      if(!disposed && epoch===draftSaveEpoch.value)setDraftSaveBusy(false);
    }
  }
  async function reconcilePendingDraftSave(){
    const attempt=draftSaveAttemptRef.value;
    const reconcileFn=props.api.reconcileDraft;
    if(!attempt || attempt.status!=='uncertain' || !reconcileFn || draftSaveBusyRef.value || isAccessBlocked)return;
    const org=props.orgId??'';
    const epoch=++draftSaveEpoch.value;
    setDraftSaveBusy(true);
    try{
      const outcome=await reconcileFn(attempt.docId, attempt.idempotencyKey);
      if(disposed || epoch!==draftSaveEpoch.value || (props.orgId??'')!==org)return;
      const outOrg=outcome.outcome==='posted'?(outcome.orgId??outcome.draft?.orgId):(outcome.outcome==='draft'?outcome.draft?.orgId:undefined);
      if(org && outOrg && outOrg!==org){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true,false);
        setErrorKind('auth');
        setError('Ответ сверки относится к другой компании. Данные скрыты.');
        return;
      }
      if(outcome.outcome==='posted'){
        const docId=(outcome.docId || outcome.draft?.id || attempt.docId).trim();
        const receiptId=(outcome.cmdReceiptId || attempt.receiptId).trim();
        if(!docId || !receiptId){
          setDraftSaveAttempt({
            ...attempt,
            ...(docId?{docId}:{}),
            ...(receiptId?{receiptId}:{}),
            reason:'Квитанция сверки неполна. Повтор создания остаётся заблокированным.',
          });
          return;
        }
        const resourcesSnapshot:{[k:string]:{scopeKind:string;warehouseId:string;itemVariantId:string}}={...unsavedDraftRef.value.resources};
        const opened=await openSavedDraftByReceipt(
          docId,
          receiptId,
          outcome.revision ?? outcome.draft?.revision ?? 1,
          attempt.idempotencyKey,
          outcome.draft,
          resourcesSnapshot,
        );
        if(!opened && !disposed && epoch===draftSaveEpoch.value && (props.orgId??'')===org && !accessDeniedRef.value){
          setDraftSaveAttempt({
            ...attempt,
            docId,
            receiptId,
            reason:'Квитанция подтверждена, но документ не найден при чтении очереди. Повтор заблокирован.',
          });
        }
        return;
      }
      if(outcome.outcome==='draft'){
        if(outcome.draft){
          const docId=outcome.draft.id.trim();
          const receiptId=attempt.receiptId;
          if(receiptId){
            const resourcesSnapshot:{[k:string]:{scopeKind:string;warehouseId:string;itemVariantId:string}}={...unsavedDraftRef.value.resources};
            await openSavedDraftByReceipt(docId, receiptId, outcome.revision ?? outcome.draft.revision ?? 1, attempt.idempotencyKey, outcome.draft, resourcesSnapshot);
            return;
          }
        }
        setDraftSaveAttempt(null);
        return;
      }
      setDraftSaveAttempt({
        ...attempt,
        reason:outcome.reason || 'Исход создания черновика ещё не подтверждён. Повтор заблокирован.',
      });
    }catch(e){
      if(isAbortError(e) || disposed || epoch!==draftSaveEpoch.value || (props.orgId??'')!==org)return;
      if(isAuthProblem(e) || (e instanceof PersonaProblem && e.code==='aifina.auth.org_mismatch')){
        handleAccessError(e);
        setErrorKind('auth');
        setError(describeReadError(e));
        return;
      }
      setDraftSaveAttempt({
        ...attempt,
        reason:'Не удалось сверить квитанцию сохранения. Повтор создания остаётся заблокированным.',
        supportRef:e instanceof PersonaProblem ? (e.requestId ?? '') : '',
      });
    }finally{
      if(!disposed && epoch===draftSaveEpoch.value)setDraftSaveBusy(false);
    }
  }
  async function submitHandoff(draft:Draft){
    const submitFn=props.api.submitDraftHandoff;
    if(!submitFn || handoffBusyRef.value || isAccessBlocked)return;
    const org=props.orgId??'';
    const epoch=++handoffEpoch.value;
    const totalDto=sumLineAmounts(draft.lines) ?? parseMoneyDto({minor:'0',currency:'RUB'});
    const resMap=safeResourcesOf(draft);
    const lineWarehouses:Record<string,string>={};
    draft.lines.forEach((l,idx)=>{
      const wh=resMap[l.id]?.warehouseId;
      if(wh)lineWarehouses[String(lineNumberOf(l,idx))]=wh;
    });
    const caseKey=(handoffCaseKeyRef.value||'P').trim()||'P';
    const deliveryKey=makeFreshPostKey();
    setHandoffBusy(true);
    setHandoffError('');
    try{
      const result=await submitFn(draft.id,{
        caseKey,
        revision:Math.max(1,draft.revision||1),
        recipientRole:'chief_accountant',
        total:{minor:totalDto.minor,currency:totalDto.currency},
        lineWarehouses,
        submittedAt:draft.date || new Date().toISOString().slice(0,10),
        deliveryKey,
        receiptKind:'HANDOFF_ACK',
      }, deliveryKey);
      if(disposed || epoch!==handoffEpoch.value || (props.orgId??'')!==org)return;
      if(org && result.orgId && result.orgId!==org){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true,false);
        setErrorKind('auth');
        setError('Ответ передачи относится к другой компании. Данные скрыты.');
        return;
      }
      if(result.receiptKind!=='HANDOFF_ACK'){
        setHandoffError('Квитанция проведения не может подтверждать передачу черновика на проверку.');
        return;
      }
      setHandoffStateByDoc(prev=>({...prev,[draft.id]:result}));
    }catch(e){
      if(isAbortError(e) || disposed || epoch!==handoffEpoch.value || (props.orgId??'')!==org)return;
      if(isAuthProblem(e) || (e instanceof PersonaProblem && e.code==='aifina.auth.org_mismatch')){
        handleAccessError(e);
        setErrorKind('auth');
        setError(describeReadError(e));
        return;
      }
      setHandoffError(describeReadError(e));
    }finally{
      if(!disposed && epoch===handoffEpoch.value)setHandoffBusy(false);
    }
  }
  async function refreshHandoff(draft:Draft){
    const getFn=props.api.getDraftHandoff;
    if(!getFn || handoffBusyRef.value || isAccessBlocked)return;
    const org=props.orgId??'';
    const epoch=++handoffEpoch.value;
    setHandoffBusy(true);
    setHandoffError('');
    try{
      const result=await getFn(draft.id, draft.revision || 1);
      if(disposed || epoch!==handoffEpoch.value || (props.orgId??'')!==org)return;
      if(org && result?.orgId && result.orgId!==org){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true,false);
        setErrorKind('auth');
        setError('Ответ передачи относится к другой компании. Данные скрыты.');
        return;
      }
      if(result){
        if(result.receiptKind!=='HANDOFF_ACK'){
          setHandoffError('Получена недопустимая квитанция передачи.');
          return;
        }
        setHandoffStateByDoc(prev=>({...prev,[draft.id]:result}));
      }
    }catch(e){
      if(isAbortError(e) || disposed || epoch!==handoffEpoch.value || (props.orgId??'')!==org)return;
      if(isAuthProblem(e) || (e instanceof PersonaProblem && e.code==='aifina.auth.org_mismatch')){
        handleAccessError(e);
        setErrorKind('auth');
        setError(describeReadError(e));
        return;
      }
      setHandoffError(describeReadError(e));
    }finally{
      if(!disposed && epoch===handoffEpoch.value)setHandoffBusy(false);
    }
  }
  function requestAccess(){
    // Non-mutating request-access hint: never creates a document and never switches roles.
    const scopeText = props.orgTitle || props.orgId || 'текущей компании';
    setAccessRequestNotice(`Запрос доступа для ${scopeText} подготовлен без смены роли. Документ не создан.`);
  }
  function closeUnsavedReceipt(){
    setSupplierPickerOpen(false);
    setUnsavedOpen(false);
  }
  function discardUnsavedReceipt(){
    suspendedUnsaved = null;
    setSupplierPickerOpen(false);
    setSupplierReceipt(null);
    setUnsavedDraft(createEmptyReceiptDraft());
    setUnsavedLookup(false);
    setUnsavedFocusedLineId('');
    setUnsavedLineErrors({});
    setUnsavedTsvOpen(false);
    setUnsavedTsvText('');
    setUnsavedTsvError('');
    if(!hasPendingOrUncertainSupplier(supplierStateRef.value)){
      clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
      setSupplierState(createEmptySupplierPickerState());
    }
    setUnsavedOpen(false);
  }
  function focusUnsavedLineById(lineId:string){
    if(!lineId)return;
    setUnsavedFocusedLineId(lineId);
    void nextTick(()=>{
      host.value?.querySelector<HTMLElement>(`[data-af-unsaved-line="${CSS.escape(lineId)}"]`)?.focus();
    });
  }
  function openUnsavedLookup(){
    setUnsavedLookup(true);
    const lines = unsavedDraftRef.value.lines;
    const errs = unsavedLineErrorsRef.value;
    const targetId = unsavedFocusedLineIdRef.value
      || Object.keys(errs)[0]
      || lines.find(l => !(unsavedDraftRef.value.resources[l.id]?.warehouseId))?.id
      || lines[0]?.id
      || '';
    if(targetId){
      setUnsavedFocusedLineId(targetId);
      void nextTick(()=>{
        host.value?.querySelector<HTMLSelectElement>(`[data-af-unsaved-dim-select="${CSS.escape(targetId)}"]`)?.focus();
      });
    }
  }
  function unsavedDraftLinesAsDraftLines(d:UnsavedReceiptDraft){
    return d.lines.map(l => ({
      id: l.id,
      lineNo: l.lineNo,
      description: l.description,
      amount: parseDecimalMoneyInput(l.amountText) ?? parseMoneyDto({minor: '0', currency: 'RUB'}),
    }));
  }
  function applyUnsavedDimensionTsv(){
    const currentUnsaved = unsavedDraftRef.value;
    const asDraftLines = unsavedDraftLinesAsDraftLines(currentUnsaved);
    const parsed = parseAndValidateDimensionTsv(unsavedTsvTextRef.value, asDraftLines);
    if(!parsed.ok){
      setUnsavedTsvError(parsed.message);
      if(Object.keys(parsed.rowErrors).length > 0){
        setUnsavedLineErrors(prev => ({...prev, ...parsed.rowErrors}));
      }
      if(parsed.focusLineId)focusUnsavedLineById(parsed.focusLineId);
      return;
    }
    setUnsavedTsvError('');
    setUnsavedDraft(d => ({...d, resources: {...d.resources, ...parsed.updates}}));
    setUnsavedLineErrors(prev => {
      const copy = {...prev};
      for(const id of parsed.updatedLineIds)delete copy[id];
      return copy;
    });
    setUnsavedTsvText('');
    setUnsavedTsvOpen(false);
    const targetId = parsed.updatedLineIds.at(-1) ?? '';
    if(targetId)focusUnsavedLineById(targetId);
  }
  function clearSupplierSavedUnsavedSnapshot(){
    if(supplierSavedUnsavedSnapshot){
      consumeUnsavedReceiptSnapshot(props.orgId??'', ownerKey());
      supplierSavedUnsavedSnapshot = false;
    }
  }
  function updateSupplierState(next:SupplierPickerState){
    setSupplierState(next);
    const owner = ownerKey();
    saveStoredSupplierAttempt(props.orgId??'', next, undefined, owner);
    if(!sessionCleared && hasPendingOrUncertainSupplier(next) && hasUnsavedContent(unsavedDraftRef.value)){
      saveUnsavedReceiptSnapshot(props.orgId??'', unsavedDraftRef.value, owner);
      supplierSavedUnsavedSnapshot = true;
    } else if(!hasPendingOrUncertainSupplier(next)){
      clearSupplierSavedUnsavedSnapshot();
    }
  }
  function openSupplierPicker(){
    if(isAccessBlocked)return;
    const prev = supplierStateRef.value;
    if(prev.status==='auth_denied' && prev.hasUnresolvedWrite && prev.attemptKey){
      // Keep the unresolved attempt intact so reconciliation can run once access is restored.
    } else if(!hasPendingOrUncertainSupplier(prev) && !prev.unappliedCreated && !prev.searchName.trim() && unsavedDraftRef.value.counterparty.trim()){
      updateSupplierState({...createEmptySupplierPickerState(unsavedDraftRef.value.counterparty.trim())});
    } else if(prev.status==='auth_denied' || prev.status==='failed'){
      updateSupplierState({
        ...createEmptySupplierPickerState(prev.searchName || unsavedDraftRef.value.counterparty.trim()),
        dedupFingerprint: prev.dedupFingerprint,
      });
    }
    setSupplierPickerOpen(true);
    void nextTick(()=>host.value?.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')?.focus());
  }
  function closeSupplierPicker(){
    // Prevent any in-flight createSupplier from auto-applying to the form after cancel,
    // while keeping its command outcome tracked under `supplierEpoch`.
    ++supplierApplyEpoch.value;
    if(supplierStateRef.value.status === 'matching'){
      ++supplierEpoch.value;
      updateSupplierState({
        ...supplierStateRef.value,
        status: 'idle',
        note: '',
      });
    }
    setSupplierPickerOpen(false);
    void nextTick(()=>host.value?.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')?.focus());
  }
  function selectSupplierCandidate(
    candidate:SupplierMatchCandidate,
    receiptMeta?:{receiptId?:string; replayed?:boolean},
  ){
    if(!isValidPartyId(candidate.partyId))return;
    clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
    clearSupplierSavedUnsavedSnapshot();
    setUnsavedDraft(d=>({
      ...d,
      counterparty:candidate.name || candidate.partyId,
      counterpartyId:candidate.partyId,
    }));
    const receiptId = receiptMeta?.receiptId ?? supplierStateRef.value.lastReceiptId ?? '';
    const replayed = receiptMeta?.replayed ?? supplierStateRef.value.lastIdempotencyReplayed ?? false;
    setSupplierReceipt(receiptId ? {receiptId, replayed} : null);
    setSupplierState({
      ...createEmptySupplierPickerState(candidate.name || candidate.partyId),
      lastReceiptId: receiptId,
      lastIdempotencyReplayed: replayed,
    });
    setSupplierPickerOpen(false);
    void nextTick(()=>host.value?.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')?.focus());
  }
  function handleSupplierFailure(e:unknown, base:SupplierPickerState, isWrite:boolean){
    const reqId = e instanceof PersonaProblem ? e.requestId : '';
    if(isAuthProblem(e)){
      // A 403/401 on a read/reconcile NEVER proves an earlier write failed.
      // Only a non-retryable 403 on the write itself is a definitive rejection.
      const keepUnresolved = isWrite
        ? !isDefinitiveSupplierRejection(e)
        : (base.hasUnresolvedWrite || (Boolean(base.attemptKey) && (base.status === 'uncertain' || base.reconciling)));
      if(!keepUnresolved){
        clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
      }
      const status = e instanceof PersonaProblem ? e.status : 403;
      updateSupplierState({
        ...base,
        status: 'auth_denied',
        attemptKey: keepUnresolved ? base.attemptKey : '',
        hasUnresolvedWrite: keepUnresolved,
        candidates: [],
        reconciling: false,
        reconcileCheckedMissing: false,
        supportRef: reqId,
        errorMessage: status === 401
          ? 'Сессия не подтверждена. Выполните вход заново.'
          : 'Недостаточно прав для работы со справочником поставщиков. Черновик поступления сохранён.',
        note: keepUnresolved
          ? 'Неопределённый ключ предыдущей попытки сохранён до восстановления доступа.'
          : '',
      });
      return;
    }
    if(isWrite && isSupplierDuplicateDetected(e)){
      clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
      updateSupplierState({
        ...base,
        status: 'duplicate_detected',
        attemptKey: '',
        hasUnresolvedWrite: false,
        confirmCreate: false,
        reconciling: false,
        reconcileCheckedMissing: false,
        candidates: parseSupplierCandidatesFromProblem(e),
        supportRef: reqId,
        errorMessage: '',
        note: '',
      });
      return;
    }
    if(isWrite && isSupplierDuplicateCandidate(e)){
      clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
      updateSupplierState({
        ...base,
        status: 'duplicate_candidate',
        attemptKey: '',
        hasUnresolvedWrite: false,
        reconciling: false,
        reconcileCheckedMissing: false,
        candidates: parseSupplierCandidatesFromProblem(e),
        supportRef: reqId,
        errorMessage: '',
        note: '',
      });
      return;
    }
    if(isWrite && !isDefinitiveSupplierRejection(e)){
      updateSupplierState({
        ...base,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        reconciling: false,
        reconcileCheckedMissing: false,
        supportRef: reqId,
        errorMessage: '',
        note: 'Связь прервана или ответ неполный. Сверьте попытку перед повтором.',
      });
      return;
    }
    clearStoredSupplierAttempt(props.orgId??'', undefined, ownerKey());
    updateSupplierState({
      ...base,
      status: 'failed',
      attemptKey: isWrite ? '' : base.attemptKey,
      hasUnresolvedWrite: isWrite ? false : base.hasUnresolvedWrite,
      reconciling: false,
      reconcileCheckedMissing: false,
      supportRef: reqId,
      errorMessage: e instanceof PersonaProblem
        ? `Не удалось выполнить запрос к справочнику поставщиков (${e.code || `HTTP ${e.status}`}). Черновик сохранён.`
        : 'Нет связи со справочником поставщиков. Повторите попытку; черновик сохранён.',
      note: '',
    });
  }
  function applyUnexpectedWriteResult(
    base:SupplierPickerState,
    result:import('../shell/personaTransport').SupplierMatchResult,
  ){
    const validCandidate = result.unexpectedWrite && isValidPartyId(result.unexpectedWrite.partyId)
      ? result.unexpectedWrite
      : null;
    updateSupplierState({
      ...base,
      status: 'uncertain',
      attemptKey: base.attemptKey || result.attemptKey || '',
      hasUnresolvedWrite: true,
      attemptPayloadKnown: base.hasUnresolvedWrite ? base.attemptPayloadKnown : false,
      legacyBlocked: true,
      reconciling: false,
      reconcileCheckedMissing: false,
      candidates: validCandidate ? [validCandidate] : [],
      lastReceiptId: result.cmdReceiptId ?? base.lastReceiptId,
      lastIdempotencyReplayed: result.idempotencyReplayed === true || base.lastIdempotencyReplayed,
      errorMessage: '',
      note: validCandidate
        ? 'Поиск вернул неожиданный ответ записи (HTTP 201). Повторное создание заблокировано — выберите созданную карточку или сверьте исход.'
        : 'Поиск вернул неожиданный ответ записи. Повторное создание заблокировано до сверки.',
    });
  }
  async function matchSuppliers(){
    const s = supplierStateRef.value;
    if(isSupplierBusy(s) || (hasPendingOrUncertainSupplier(s) && s.attemptPayloadKnown))return;
    const name = s.searchName.trim();
    const fp = s.dedupFingerprint.trim();
    if(!name && !fp)return;
    if(props.page.capabilities?.supplierMatch === false){
      updateSupplierState({
        ...s,
        status: 'legacy_fallback',
        legacyBlocked: true,
        candidates: [],
        note: 'Сервер не подтвердил поддержку безопасного поиска поставщиков (matchOnly). Поисковый POST не отправлялся; создание отключено.',
      });
      return;
    }
    if(!api.matchSuppliers){
      updateSupplierState({
        ...s,
        status: 'legacy_fallback',
        legacyBlocked: true,
        candidates: [],
        note: 'Сервис проверки дублей недоступен в текущей конфигурации. Создание отключено; черновик сохранён.',
      });
      return;
    }
    if(hasPendingOrUncertainSupplier(s) && !s.attemptPayloadKnown){
      await reconcileSupplierAttempt();
      return;
    }
    const epoch = ++supplierEpoch.value;
    const org = props.orgId;
    const owner = ownerKey();
    const nextBase:SupplierPickerState = {
      ...s,
      status: 'matching',
      candidates: [],
      unappliedCreated: null,
      errorMessage: '',
      supportRef: '',
      note: '',
      reconcileCheckedMissing: false,
    };
    updateSupplierState(nextBase);
    try{
      const result = await api.matchSuppliers({
        name,
        ...(fp ? {dedupFingerprint: fp} : {}),
        ...(name ? {searchQuery: name} : {}),
      });
      if(disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      const latest = supplierStateRef.value;
      if(latest.searchName.trim() !== name || latest.dedupFingerprint.trim() !== fp)return;
      if(result.unexpectedWrite || result.unexpectedWriteOutcome === 'unknown'){
        applyUnexpectedWriteResult(latest, result);
        return;
      }
      if(result.legacyResponse){
        updateSupplierState({
          ...latest,
          status: 'legacy_fallback',
          legacyBlocked: true,
          candidates: [],
          note: result.reason || 'Сервер вернул прежний формат ответа без проверки дублей. Создание отключено; черновик сохранён.',
        });
        return;
      }
      const candidates = normalizeMatchCandidates(result);
      const hasExact = candidates.some(c => c.matchReason === 'dedup_fingerprint');
      updateSupplierState({
        ...latest,
        status: hasExact ? 'duplicate_detected' : (candidates.length > 0 ? 'duplicate_candidate' : 'idle'),
        legacyBlocked: false,
        candidates,
        note: candidates.length === 0 ? 'Совпадения не найдены. Можно создать нового поставщика.' : '',
      });
    }catch(e){
      if(isAbortError(e) || disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      const latest = supplierStateRef.value;
      if(latest.searchName.trim() !== name || latest.dedupFingerprint.trim() !== fp)return;
      handleSupplierFailure(e, latest, false);
    }
  }
  async function submitSupplierCreate(confirmCreate:boolean, reuseKey = ''){
    const s = supplierStateRef.value;
    if(isSupplierBusy(s) || s.legacyBlocked || s.status === 'legacy_fallback')return;
    if(props.page.capabilities?.supplierMatch === false)return;
    if(hasPendingOrUncertainSupplier(s) && !reuseKey)return;
    const name = s.searchName.trim();
    const fp = s.dedupFingerprint.trim();
    if(!name)return;
    if(!api.createSupplier){
      updateSupplierState({
        ...s,
        status: 'legacy_fallback',
        legacyBlocked: true,
        note: 'Создание поставщика недоступно в текущей конфигурации. Черновик сохранён.',
      });
      return;
    }
    const attemptKey = reuseKey || makeSupplierAttemptKey();
    const epoch = ++supplierEpoch.value;
    const applyEpoch = supplierApplyEpoch.value;
    const org = props.orgId;
    const owner = ownerKey();
    const nextBase:SupplierPickerState = {
      ...s,
      status: 'registering',
      attemptKey,
      confirmCreate,
      hasUnresolvedWrite: true,
      attemptPayloadKnown: true,
      unappliedCreated: null,
      reconciling: false,
      reconcileCheckedMissing: false,
      errorMessage: '',
      supportRef: '',
      note: '',
    };
    updateSupplierState(nextBase);
    try{
      const created = await api.createSupplier({
        name,
        ...(fp ? {dedupFingerprint: fp} : {}),
        checkDuplicates: true,
        ...(confirmCreate ? {confirmCreate: true} : {}),
        idempotencyKey: attemptKey,
      });
      if(disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      if(!isValidPartyId(created.partyId)){
        updateSupplierState({
          ...nextBase,
          status: 'uncertain',
          hasUnresolvedWrite: true,
          reconcileCheckedMissing: false,
          note: 'Получен неполный ответ создания. Сверьте попытку перед повтором.',
        });
        return;
      }
      const createdCandidate:SupplierMatchCandidate = {
        partyId: created.partyId,
        name: created.name || name,
        kind: created.kind,
      };
      const receiptId = created.cmdReceiptId ?? '';
      const replayed = created.idempotencyReplayed === true;
      // Separate command outcome accounting from form application:
      // if the user cancelled/closed the picker while in flight, DO NOT overwrite the form.
      if(applyEpoch !== supplierApplyEpoch.value || !supplierPickerOpenRef.value){
        clearStoredSupplierAttempt(props.orgId??'', undefined, owner);
        updateSupplierState({
          ...nextBase,
          status: 'idle',
          attemptKey: '',
          hasUnresolvedWrite: false,
          reconciling: false,
          reconcileCheckedMissing: false,
          candidates: [createdCandidate],
          unappliedCreated: createdCandidate,
          lastReceiptId: receiptId,
          lastIdempotencyReplayed: replayed,
          note: 'Регистрация завершилась после отмены подбора. Выберите поставщика, чтобы применить его к форме.',
        });
        return;
      }
      selectSupplierCandidate(createdCandidate, {receiptId, replayed});
    }catch(e){
      if(isAbortError(e) || disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      handleSupplierFailure(e, nextBase, true);
    }
  }
  async function reconcileSupplierAttempt(){
    const s = supplierStateRef.value;
    const canReconcile = s.status === 'uncertain' || (s.status === 'auth_denied' && s.hasUnresolvedWrite);
    if(!canReconcile || !s.attemptKey || s.reconciling)return;
    if(props.page.capabilities?.supplierMatch === false){
      updateSupplierState({
        ...s,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        legacyBlocked: true,
        reconcileCheckedMissing: false,
        note: 'Сервер не подтвердил поддержку безопасного поиска (matchOnly). Повтор заблокирован до сверки.',
      });
      return;
    }
    if(!api.matchSuppliers){
      updateSupplierState({
        ...s,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        reconcileCheckedMissing: s.attemptPayloadKnown,
        note: s.attemptPayloadKnown
          ? 'Проверка списка недоступна. Можно повторить отправку с исходным ключом.'
          : 'Проверка списка недоступна. Повтор невозможен без параметров попытки.',
      });
      return;
    }
    const epoch = ++supplierEpoch.value;
    const org = props.orgId;
    const owner = ownerKey();
    const busyBase:SupplierPickerState = {
      ...s,
      reconciling: true,
      hasUnresolvedWrite: true,
      errorMessage: '',
    };
    updateSupplierState(busyBase);
    try{
      const result = await api.matchSuppliers({
        name: s.searchName.trim(),
        ...(s.dedupFingerprint.trim() ? {dedupFingerprint: s.dedupFingerprint.trim()} : {}),
        ...(s.searchName.trim() ? {searchQuery: s.searchName.trim()} : {}),
      });
      if(disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      if(result.unexpectedWrite || result.unexpectedWriteOutcome === 'unknown'){
        applyUnexpectedWriteResult(busyBase, result);
        return;
      }
      if(result.legacyResponse){
        // Legacy response without match list does NOT prove the write is absent.
        updateSupplierState({
          ...busyBase,
          status: 'uncertain',
          hasUnresolvedWrite: true,
          legacyBlocked: true,
          reconciling: false,
          reconcileCheckedMissing: false,
          note: result.reason || 'Сервер вернул упрощённый ответ без списка совпадений. Повтор заблокирован до безопасной сверки.',
        });
        return;
      }
      const candidates = normalizeMatchCandidates(result);
      if(candidates.length > 0){
        const hasExact = candidates.some(c => c.matchReason === 'dedup_fingerprint');
        if(hasExact){
          // Exact unique-key match forbids creating a second card; keep attemptKey
          // stored until the user selects the confirmed winner card.
          updateSupplierState({
            ...busyBase,
            status: 'duplicate_detected',
            hasUnresolvedWrite: true,
            reconciling: false,
            reconcileCheckedMissing: false,
            candidates,
            note: 'Найдена подтверждённая карточка поставщика по уникальному ключу. Выберите её для возврата в форму.',
          });
          return;
        }
        // Fuzzy / normalized_name match NEVER proves our attempt failed to commit!
        // Keep `status: 'uncertain'` and the original `attemptKey` so confirmCreate
        // cannot trigger a second registration with a new key.
        updateSupplierState({
          ...busyBase,
          status: 'uncertain',
          hasUnresolvedWrite: true,
          reconciling: false,
          reconcileCheckedMissing: s.attemptPayloadKnown,
          candidates,
          note: 'Найдены похожие поставщики по имени. Повторите попытку с исходным ключом для проверки её исхода либо выберите подтверждённую карточку.',
        });
        return;
      }
      updateSupplierState({
        ...busyBase,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        reconciling: false,
        reconcileCheckedMissing: s.attemptPayloadKnown,
        candidates: [],
        note: s.attemptPayloadKnown
          ? 'Поставщик ещё не найден в справочнике. Можно повторить с тем же ключом.'
          : 'Поставщик не найден по введённым данным. Повтор со старым ключом недоступен без исходных параметров.',
      });
    }catch(e){
      if(isAbortError(e) || disposed || epoch !== supplierEpoch.value || props.orgId !== org || ownerKey() !== owner)return;
      if(isAuthProblem(e)){
        handleSupplierFailure(e, busyBase, false);
        return;
      }
      updateSupplierState({
        ...busyBase,
        status: 'uncertain',
        hasUnresolvedWrite: true,
        reconciling: false,
        reconcileCheckedMissing: false,
        supportRef: e instanceof PersonaProblem ? e.requestId : '',
        note: 'Не удалось сверить попытку из-за недоступности сервера. Повтор не выполнялся.',
      });
    }
  }
  function retryFailedOp(){
    const failed = lastFailedOpRef.value;
    if(!failed){
      void refreshQueue();
      return;
    }
    if(failed.kind==='open'){
      void openDraftById(failed.docId, failed.label, failed.pushHistory);
    } else if(failed.kind==='search'){
      void runSearch(failed.term, false);
    } else {
      void refreshQueue();
    }
  }
  function resetFilter(){
    ++searchEpoch.value;
    setFilter('');
    setItems([]);
    setSearchedFilter(null);
    setMissingNotice('');
    if(!isAccessBlocked && lastFailedOpRef.value?.kind==='search'){
      setError('');
      setErrorKind('');
      setLastFailedOp(null);
    }
    props.onFilterChange?.('');
    writeQueueRoute({filter:''}, 'replace');
  }
  async function search(term:string){
    await runSearch(term, true);
  }
  async function fetchPage(after:string,replace:boolean){
    const epoch=++queueEpoch.value;
    const org=props.orgId;
    try{
      const data=await api.screen(schema.schemaId,after);
      if(disposed||epoch!==queueEpoch.value||props.orgId!==org)return;
      const incoming=data.drafts??[];
      if(org && ((data.orgId && data.orgId!==org) || incoming.some(d=>d.orgId && d.orgId!==org))){
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true, false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      setQueueNeedsRefresh(true);
      setQueue(old=>{
        const drafts=replace?[]:old;
        const seen=new Set(drafts.map(d=>d.id));
        return [...drafts,...incoming.filter(d=>!seen.has(d.id)&&!sent.value.has(d.id)&&!attemptsRef.value[d.id])].slice(0,3);
      });
    }catch(e){
      if(isAbortError(e)||disposed||epoch!==queueEpoch.value||props.orgId!==org)return;
      const kind = classifyReadError(e);
      handleAccessError(e);
      setErrorKind(kind);
      setError(describeReadError(e));
    }
  }
  function focusLineById(lineId:string){
    if(!lineId)return;
    setFocusedLineId(lineId);
    void nextTick(()=>{
      host.value?.querySelector<HTMLElement>(`[data-af-line-id="${CSS.escape(lineId)}"]`)?.focus();
    });
  }
  function clearDocEditState(docId:string){
    rejectedPostKeys.delete(docId);
    setLineErrors(prev=>{
      if(!(docId in prev))return prev;
      const copy={...prev};
      delete copy[docId];
      return copy;
    });
    setDirtyDraftIds(prev=>{
      if(!(docId in prev))return prev;
      const copy={...prev};
      delete copy[docId];
      return copy;
    });
    setHighlightedOcrKey('');
    setTsvOpen(false);
    setTsvText('');
    setTsvError('');
    props.onFieldError?.(null);
  }
  function updateDraftResources(docId:string, updater:(res:Record<string,import('../shell/personaTransport').Resource>)=>Record<string,import('../shell/personaTransport').Resource>, clearedLineIds:string[]){
    const rejectedKey = rejectedPostKeys.get(docId);
    setQueue(q=>q.map(d=>{
      if(d.id!==docId)return d;
      const nextRes = updater(safeResourcesOf(d));
      const rotateKey = Boolean(rejectedKey && d.idempotencyKey === rejectedKey);
      if(rotateKey)rejectedPostKeys.delete(docId);
      return {
        ...d,
        resources: nextRes,
        ...(rotateKey ? {idempotencyKey: makeFreshPostKey()} : {}),
      };
    }));
    setDirtyDraftIds(prev=>prev[docId]?prev:{...prev,[docId]:true});
    if(clearedLineIds.length>0){
      setLineErrors(prev=>{
        const existing=prev[docId];
        if(!existing)return prev;
        const copy={...existing};
        for(const id of clearedLineIds)delete copy[id];
        if(Object.keys(copy).length===0)props.onFieldError?.(null);
        return {...prev,[docId]:copy};
      });
    }
  }
  function applyDimensionTsv(draft:Draft){
    const parsed=parseAndValidateDimensionTsv(tsvTextRef.value, draft.lines);
    if(!parsed.ok){
      setTsvError(parsed.message);
      if(Object.keys(parsed.rowErrors).length>0){
        setLineErrors(prev=>({
          ...prev,
          [draft.id]:{...(prev[draft.id]??{}), ...parsed.rowErrors},
        }));
      }
      if(parsed.focusLineId)focusLineById(parsed.focusLineId);
      return;
    }
    setTsvError('');
    updateDraftResources(
      draft.id,
      res=>({...res, ...parsed.updates}),
      parsed.updatedLineIds,
    );
    setTsvText('');
    setTsvOpen(false);
    const targetId = parsed.updatedLineIds.at(-1) ?? '';
    if(targetId)focusLineById(targetId);
  }
  function restoreDraftToQueue(draft:Draft){
    if(disposed || errorKindRef.value==='auth' || accessDeniedRef.value || (props.orgId && draft.orgId && draft.orgId!==props.orgId))return;
    setQueue(q=>[draft,...q.filter(d=>d.id!==draft.id)].slice(0,3));
    setSelectedId(draft.id);
    setHighlightedId(draft.id);
    setInDetailView(true);
  }
  function clearAttempt(docId:string){
    sent.value.delete(docId);
    attemptDrafts.delete(docId);
    updateAttempts(prev=>{
      const copy = {...prev};
      delete copy[docId];
      return copy;
    });
    if(selectedResultRef.value===docId)setSelectedResult('');
  }
  function markUncertain(draft:Draft, reason:string, requestId='', cmdReceiptId=''){
    attemptDrafts.set(draft.id, draft);
    sent.value.add(draft.id);
    const actor = ownerKey();
    updateAttempts(prev=>({
      ...prev,
      [draft.id]:{
        docId:draft.id,
        orgId:draft.orgId,
        ...(actor ? {actorId:actor} : {}),
        revision:draft.revision,
        idempotencyKey:draft.idempotencyKey,
        cmdId:draft.cmdId,
        state:'uncertain',
        cmdReceiptId,
        journalEntryId:null,
        reason,
        requestId,
      },
    }));
    setStatuses(s=>({...s,[draft.id]:'UNCERTAIN'}));
  }
  async function defaultReconcile(attempt:PostAttempt):Promise<ReconcileResult>{
    if(api.reconcilePost){
      return api.reconcilePost(attempt.docId, attempt.revision, attempt.idempotencyKey);
    }
    return {
      outcome:'unknown',
      reason:'Сервис проверки квитанции исходной попытки недоступен. Повтор заблокирован.',
    };
  }
  async function reconcileAttempt(docId:string){
    const attempt = attemptsRef.value[docId];
    if(!attempt || reconcilingRef.value[docId])return;
    const sentAccessEpoch = accessEpoch;
    const org = props.orgId;
    setReconciling(prev=>({...prev,[docId]:true}));
    setError('');
    try{
      const result = await defaultReconcile(attempt);
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
      if(result.outcome==='posted'){
        if(result.docId && result.docId!==attempt.docId){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Квитанция относится к другому документу. Повтор заблокирован.'},
          }));
          return;
        }
        if(result.orgId && result.orgId!==(org || attempt.orgId)){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        if(org && result.draft?.orgId && result.draft.orgId!==org){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        if(result.subjectId && ownerKey() && result.subjectId!==ownerKey()){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Квитанция относится к другому получателю. Документ не открыт.');
          return;
        }
        if(result.idempotencyKey && attempt.idempotencyKey && result.idempotencyKey!==attempt.idempotencyKey){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Ключ квитанции не совпадает с исходной попыткой. Повтор заблокирован.'},
          }));
          return;
        }
        if(result.revision!==undefined && result.revision>0 && result.revision!==attempt.revision){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:`Редакция квитанции не совпадает с исходной попыткой (ожидалась r${attempt.revision}, получена r${result.revision}). Повтор заблокирован.`},
          }));
          return;
        }
        const incomingReceipt = result.cmdReceiptId ?? '';
        if(incomingReceipt && !CMD_RECEIPT_RE.test(incomingReceipt)){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Получена неполная квитанция сверки. Повтор заблокирован.'},
          }));
          return;
        }
        const cmdReceiptId = incomingReceipt || attempt.cmdReceiptId;
        if(attempt.idempotencyKey && (!cmdReceiptId || !CMD_RECEIPT_RE.test(cmdReceiptId))){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Исход не подтверждён квитанцией исходной попытки. Повтор заблокирован.'},
          }));
          return;
        }
        const journalEntryId = result.journalEntryId ?? attempt.journalEntryId ?? null;
        const restoredDraft = result.draft ?? attemptDrafts.get(docId);
        attemptDrafts.delete(docId);
        setQueueNeedsRefresh(true);
        if(restoredDraft){
          setPostedDrafts(prev=>({...prev, [docId]:restoredDraft}));
        }
        updateAttempts(prev=>({
          ...prev,
          [docId]:{
            ...attempt,
            state:'posted',
            cmdReceiptId,
            journalEntryId,
            reason:'',
          },
        }));
        setStatuses(s=>({...s,[docId]:['POSTED', journalEntryId].filter(Boolean).join(' ')}));
      } else if(result.outcome==='draft'){
        if(result.docId && result.docId!==attempt.docId){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Квитанция относится к другому документу. Повтор заблокирован.'},
          }));
          return;
        }
        if(result.orgId && result.orgId!==(org || attempt.orgId)){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        if(result.subjectId && ownerKey() && result.subjectId!==ownerKey()){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Квитанция относится к другому получателю. Документ не открыт.');
          return;
        }
        if(result.idempotencyKey && attempt.idempotencyKey && result.idempotencyKey!==attempt.idempotencyKey){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Ключ квитанции не совпадает с исходной попыткой. Повтор заблокирован.'},
          }));
          return;
        }
        const serverDraft = result.draft;
        if(!serverDraft){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{...attempt, state:'uncertain', reason:'Отказ подтверждён, но черновик ещё не прочитан с сервера. Повтор заблокирован.'},
          }));
          return;
        }
        if(serverDraft.revision !== attempt.revision){
          updateAttempts(prev=>({
            ...prev,
            [docId]:{
              ...attempt,
              state:'uncertain',
              reason:`Редакция документа изменилась (была r${attempt.revision}, стала r${serverDraft.revision}). Исход прежней попытки не доказан — повтор заблокирован.`,
            },
          }));
          return;
        }
        const local = attemptDrafts.get(docId);
        if(org && serverDraft.orgId && serverDraft.orgId!==org){
          setAccessDenied(true);
          clearAllDraftSnapshots();
          clearScopedData(true, false);
          setErrorKind('auth');
          setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
          return;
        }
        clearAttempt(docId);
        const restored:Draft = {...mergeDraftResources(serverDraft, local), idempotencyKey: attempt.idempotencyKey, cmdId: attempt.cmdId};
        restoreDraftToQueue(restored);
        setSeatNotice('Подтверждено: документ не проведён. Черновик восстановлен с прежним ключом попытки.');
        setStatuses(s=>{const copy={...s};delete copy[docId];return copy;});
      } else {
        updateAttempts(prev=>({
          ...prev,
          [docId]:{...attempt, state:'uncertain', reason:result.reason},
        }));
      }
    }catch(e){
      if(isAbortError(e)||disposed||sentAccessEpoch!==accessEpoch||props.orgId!==org)return;
      if(isAccessOrSchemaError(e)){
        handleAccessError(e);
        const ref = e instanceof PersonaProblem && e.requestId ? ` · Код обращения: ${e.requestId}` : '';
        setErrorKind(isAuthProblem(e)?'auth':'other');
        setError(`${String(e)}${ref}`);
      } else {
        setError(String(e));
      }
      updateAttempts(prev=>({
        ...prev,
        [docId]:{...attempt, state:'uncertain', reason:'Не удалось подтвердить исход на сервере. Повтор остановлен.'},
      }));
    }finally{
      if(!disposed && sentAccessEpoch===accessEpoch && props.orgId===org){
        setReconciling(prev=>{const copy={...prev};delete copy[docId];return copy;});
      }
    }
  }
  async function openResult(docId:string){
    setSelectedResult(docId);
    const attempt = attemptsRef.value[docId];
    if(!attempt || attempt.state!=='posted')return;
    const sentAccessEpoch = accessEpoch;
    const org = props.orgId;
    if(api.readJournalGroup){
      try{
        const read = await api.readJournalGroup(docId,{
          ...(attempt.orgId?{expectedOrgId:attempt.orgId}:{}),
          ...(attempt.cmdReceiptId?{expectedReceiptId:attempt.cmdReceiptId}:{}),
        });
        if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
        updateAttempts(prev=>{
          const cur = prev[docId] ?? attempt;
          const nextEntryId = read.status==='found' ? (read.journalEntryId ?? cur.journalEntryId) : cur.journalEntryId;
          return {
            ...prev,
            [docId]:{
              ...cur,
              // Keep confirmed posting state and cmdReceiptId untouched on journal read errors.
              state:'posted',
              cmdReceiptId:cur.cmdReceiptId,
              journalEntryId:nextEntryId,
              journalReadStatus:read.status,
              journalEntries:read.entries,
              ...(read.postingGroupId?{journalPostingGroupId:read.postingGroupId}:{}),
              ...(read.requestId?{journalRequestId:read.requestId}:{}),
              ...(read.reason && read.status!=='found'?{journalReason:read.reason}:{}),
            },
          };
        });
        if(read.status==='found' && read.journalEntryId){
          setStatuses(s=>({...s,[docId]:['POSTED',read.journalEntryId].filter(Boolean).join(' ')}));
        }
      }catch(e){
        if(isAbortError(e)||disposed||sentAccessEpoch!==accessEpoch||props.orgId!==org)return;
        if(isAccessOrSchemaError(e)){
          handleAccessError(e);
          setErrorKind(isAuthProblem(e)?'auth':'schema');
        }
        setError(describeReadError(e));
      }
      return;
    }
    if(!api.lookupJournal)return;
    try{
      const journalEntryId = await api.lookupJournal(docId);
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
      if(journalEntryId && journalEntryId!==attempt.journalEntryId){
        updateAttempts(prev=>({
          ...prev,
          [docId]:{...attempt, journalEntryId},
        }));
        setStatuses(s=>({...s,[docId]:['POSTED',journalEntryId].filter(Boolean).join(' ')}));
      }
    }catch(e){
      if(isAbortError(e)||disposed||sentAccessEpoch!==accessEpoch||props.orgId!==org)return;
      if(isAccessOrSchemaError(e)){
        handleAccessError(e);
        setErrorKind(isAuthProblem(e)?'auth':'schema');
      }
      setError(describeReadError(e));
    }
  }
  function dispatchPost(draft:Draft, grant:SeatLeaseGrant|undefined){
    if(disposed||sent.value.has(draft.id)||attemptsRef.value[draft.id])return;
    attemptDrafts.set(draft.id, draft);
    sent.value.add(draft.id);
    setQueueNeedsRefresh(true);
    setSeatConfirm(false);
    setSeatNotice('');
    // Persist attempt identity (no body/amounts/tokens) BEFORE sending the command.
    const actor = ownerKey();
    updateAttempts(prev=>({
      ...prev,
      [draft.id]:{
        docId:draft.id,
        orgId:draft.orgId,
        ...(actor ? {actorId:actor} : {}),
        revision:draft.revision,
        idempotencyKey:draft.idempotencyKey,
        cmdId:draft.cmdId,
        state:'pending',
        cmdReceiptId:'',
        journalEntryId:null,
        reason:'',
        requestId:'',
      },
    }));
    setStatuses(s=>({...s,[draft.id]:'PENDING_SERVER_ACK'}));
    setQueue(q=>q.filter(d=>d.id!==draft.id));
    setLookup(false);host.value?.focus();
    const tail = queueRef.value.at(-1);
    if(tail)void fetchPage(tail.id,false);
    const sentAccessEpoch = accessEpoch;
    const sentOrg = props.orgId;
    const requestPromise = grant ? api.post(draft, grant) : api.post(draft);
    void requestPromise.then(ack=>{
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==sentOrg || errorKindRef.value==='auth' || accessDeniedRef.value)return;
      if(!ack.foreignReceipt && isValidPostReceipt(draft, ack)){
        attemptDrafts.delete(draft.id);
        clearDocEditState(draft.id);
        setQueueNeedsRefresh(true);
        const readStatus = ack.journalReadStatus;
        updateAttempts(prev=>({
          ...prev,
          [draft.id]:{
            docId:draft.id,
            orgId:draft.orgId,
            ...(actor ? {actorId:actor} : {}),
            revision:draft.revision,
            idempotencyKey:draft.idempotencyKey,
            cmdId:draft.cmdId,
            state:'posted',
            cmdReceiptId:ack.cmdReceiptId,
            journalEntryId:ack.journalEntryId ?? null,
            reason:'',
            requestId:'',
            ...(readStatus?{journalReadStatus:readStatus}:{}),
            ...(ack.journalEntries?{journalEntries:ack.journalEntries}:{}),
            ...(ack.journalPostingGroupId?{journalPostingGroupId:ack.journalPostingGroupId}:{}),
            ...(ack.journalRequestId?{journalRequestId:ack.journalRequestId}:{}),
            ...(ack.journalReason?{journalReason:ack.journalReason}:{}),
          },
        }));
        setStatuses(s=>({...s,[draft.id]:['POSTED',ack.journalEntryId].filter(Boolean).join(' ')}));
      } else {
        // Incomplete, malformed, or foreign receipt never confirms posting or enables retry.
        markUncertain(draft, 'Получена неполная или несогласованная квитанция. Сверьте результат перед повтором.');
      }
    }).catch(e=>{
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==sentOrg || errorKindRef.value==='auth' || accessDeniedRef.value){
        if(!disposed && props.orgId===sentOrg && isDefinitivePostRejection(e) && isAuthProblem(e)){
          clearAttempt(draft.id);
        }
        return;
      }
      if(seatManager && isSeatError(e)){
        clearAttempt(draft.id);
        setSeatRecoveryLock(true);
        void seatManager.handleWriteProblem(e);
        setSeatConfirm(true);
        setStatuses(s=>({...s,[draft.id]:'Posting failed'}));
        restoreDraftToQueue(draft);
        return;
      }
      if(isDefinitivePostRejection(e)){
        clearAttempt(draft.id);
        const ref = e instanceof PersonaProblem && e.requestId ? ` · Код обращения: ${e.requestId}` : '';
        if(isAuthProblem(e)){
          handleAccessError(e);
          setErrorKind('auth');
          setError(`Недостаточно прав для проведения (${e instanceof PersonaProblem ? (e.code||'HTTP 403') : 'HTTP 403'})${ref}.`);
          setStatuses(s=>({...s,[draft.id]:'Posting failed'}));
          return;
        }
        const fieldErrors = extractLineFieldErrors(e);
        const fieldErrKeys = Object.keys(fieldErrors);
        if(fieldErrKeys.length > 0){
          setLineErrors(prev=>({...prev, [draft.id]:{...(prev[draft.id]??{}), ...fieldErrors}}));
          setDirtyDraftIds(prev=>prev[draft.id]?prev:{...prev, [draft.id]:true});
          rejectedPostKeys.set(draft.id, draft.idempotencyKey);
        }
        const msg = e instanceof PersonaProblem && e.status===426
          ? `Требуется обновление клиента (${e.code||'HTTP 426'})${ref}. Черновик сохранён; обновите страницу перед повтором проведения.`
          : e instanceof PersonaProblem && e.status===409
            ? `Конфликт редакции документа (${e.code||'HTTP 409'})${ref}. Обновите черновик перед повтором.`
            : `${String(e)}${ref}`;
        setError(msg);
        setStatuses(s=>({...s,[draft.id]:'Posting failed'}));
        restoreDraftToQueue(draft);
        if(fieldErrKeys.length > 0){
          const firstErrLine = draft.lines.find(l => l.id in fieldErrors)?.id ?? fieldErrKeys[0]!;
          const lineIndex = draft.lines.findIndex(l => l.id === firstErrLine);
          props.onFieldError?.({
            docId: draft.id,
            lineId: firstErrLine,
            lineIndex: Math.max(lineIndex, 0),
            field: `lines[${Math.max(lineIndex, 0)}].warehouseId`,
            message: fieldErrors[firstErrLine] ?? 'Не указан склад',
            confirmed: true,
          });
          focusLineById(firstErrLine);
        }
        return;
      }
      // Network drop, timeout, 5xx, 401, unexpected content-type: outcome is uncertain!
      const reqId = e instanceof PersonaProblem ? e.requestId : '';
      markUncertain(draft, 'Ответ на команду не получен. Сверьте результат перед повтором.', reqId);
    });
  }
  async function recoverSeatAndDraft(){
    const manager = seatManager;
    if(!manager || seatBusyRef.value)return;
    const targetDraft = current;
    const org = props.orgId;
    const sentAccessEpoch = accessEpoch;
    setSeatBusy(true);
    setSeatRecoveryLock(true);
    setError('');
    setSeatNotice('');
    try{
      await manager.acquire();
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
      const nav = await api.shell();
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
      const allowed = nav.destinations.some(d=>d.role===currentRoleRef.value || d.role==='chief_accountant' || d.screenKey===schema.schemaId);
      if(!allowed){
        releaseSeat();
        setAccessDenied(true);
        clearScopedData(true, true);
        setErrorKind('auth');
        setError('Право проведения отозвано. Доступ к документу ограничен.');
        return;
      }
      if(!targetDraft){
        setSeatRecoveryLock(false);
        setSeatNotice('Рабочее место получено.');
        return;
      }
      const refreshed = await api.screen(schema.schemaId, '='+targetDraft.id);
      if(disposed || sentAccessEpoch!==accessEpoch || props.orgId!==org)return;
      const serverDoc = (refreshed.drafts??[]).find(d=>d.id===targetDraft.id);
      if(!serverDoc){
        setStaleBlockedDocIds(prev=>({...prev,[targetDraft.id]:true}));
        setSeatRecoveryLock(true);
        setSeatConfirm(true);
        setSeatNotice(`Документ ${targetDraft.id} больше не в очереди черновиков. Отправка устаревшего черновика заблокирована; сверьте исход перед повтором.`);
        return;
      }
      if(org && serverDoc.orgId && serverDoc.orgId!==org){
        releaseSeat();
        setAccessDenied(true);
        clearAllDraftSnapshots();
        clearScopedData(true, false);
        setErrorKind('auth');
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      const merged = mergeDraftResources(serverDoc, targetDraft);
      setQueue(q=>[merged, ...q.filter(d=>d.id!==merged.id)].slice(0,3));
      setSelectedId(merged.id);
      setHighlightedId(merged.id);
      setInDetailView(true);
      setStaleBlockedDocIds(prev=>{
        if(!(merged.id in prev))return prev;
        const copy={...prev};
        delete copy[merged.id];
        return copy;
      });
      setSeatRecoveryLock(false);
      setSeatConfirm(true);
      if(serverDoc.revision !== targetDraft.revision){
        setSeatNotice(`Редакция документа изменилась на сервере (была r${targetDraft.revision}, стала r${serverDoc.revision}). Черновик обновлён с сохранением ваших правок; требуется новое подтверждение проведения.`);
      } else {
        setSeatNotice(`Место получено, права и редакция r${serverDoc.revision} сверены. Локальный черновик восстановлен; подтвердите проведение заново.`);
      }
    }catch(e){
      if(isAbortError(e)||disposed||sentAccessEpoch!==accessEpoch||props.orgId!==org)return;
      if(isAccessOrSchemaError(e)){
        releaseSeat();
        handleAccessError(e);
        setErrorKind(isAuthProblem(e)?'auth':'other');
        setError(String(e));
      } else {
        setSeatRecoveryLock(true);
        setSeatConfirm(true);
        if(!isSeatError(e)){
          setError(`Не удалось сверить права и редакцию документа. Отправка заблокирована до повторной сверки: ${String(e)}`);
        }
      }
    }finally{
      if(!disposed)setSeatBusy(false);
    }
  }
  function post(explicitConfirm = false){
    if(!current||!canPost||sent.value.has(current.id)||attemptsRef.value[current.id]||seatBusyRef.value)return;
    if(!seatManager){
      dispatchPost(current, undefined);
      return;
    }
    if(isSeatBlockedStatus(seatRef.value.status)||seatRecoveryLockRef.value||staleBlockedDocIdsRef.value[current.id])return;
    if(seatConfirmRef.value && !explicitConfirm)return;
    const draft = current;
    const org = props.orgId;
    const sentAccessEpoch = accessEpoch;
    setSeatBusy(true);
    setError('');
    void seatManager.ensureForWrite().then(grant=>{
      if(
        disposed
        || sentAccessEpoch!==accessEpoch
        || props.orgId!==org
        || seatRecoveryLockRef.value
        || staleBlockedDocIdsRef.value[draft.id]
        || isSeatBlockedStatus(seatRef.value.status)
      )return;
      const live = queueRef.value.find(d=>d.id===draft.id && d.revision===draft.revision);
      if(!live)return;
      dispatchPost(live, grant);
    }).catch(e=>{
      if(isAbortError(e)||disposed||sentAccessEpoch!==accessEpoch||props.orgId!==org)return;
      if(isSeatError(e)){
        setSeatRecoveryLock(true);
        setSeatConfirm(true);
      } else {
        setError(String(e));
      }
    }).finally(()=>{
      if(!disposed)setSeatBusy(false);
    });
  }
  function keys(e:KeyboardEvent){
    if(e.isComposing)return;
    if(e.ctrlKey&&e.key.toLowerCase()==='k'){e.preventDefault();setPalette(true);void search(filterRef.value);return;}
    if(e.key==='Escape'){
      if(supplierPickerOpenRef.value){closeSupplierPicker();return;}
      if(unsavedOpenRef.value){
        if(unsavedLookupRef.value){
          setUnsavedLookup(false);
          const returnId = unsavedFocusedLineIdRef.value;
          if(returnId){focusUnsavedLineById(returnId);}else{host.value?.focus();}
          return;
        }
        if(unsavedTsvOpenRef.value){
          setUnsavedTsvOpen(false);
          setUnsavedTsvError('');
          const returnId = unsavedFocusedLineIdRef.value;
          if(returnId){focusUnsavedLineById(returnId);}else{host.value?.focus();}
          return;
        }
        closeUnsavedReceipt();return;
      }
      if(lookupRef.value){
        setLookup(false);
        const returnId=focusedLineIdRef.value;
        if(returnId){focusLineById(returnId);}else{host.value?.focus();}
        return;
      }
      if(highlightedOcrKeyRef.value){
        setHighlightedOcrKey('');
        const returnId=focusedLineIdRef.value;
        if(returnId){focusLineById(returnId);}else{host.value?.focus();}
        return;
      }
      setPalette(false);host.value?.focus();return;
    }
    if(palette)return;
    if(unsavedOpenRef.value){
      if(e.key==='F4'){
        e.preventDefault();
        openUnsavedLookup();
      }
      return;
    }
    if(e.ctrlKey&&e.key==='Enter'){e.preventDefault();if(!e.repeat)post(false);return;}
    if(e.key==='F4'){
      e.preventDefault();
      setLookup(true);
      const live=currentDraft();
      const targetId=focusedLineIdRef.value
        || (live ? (Object.keys(lineErrorsRef.value[live.id]??{})[0] ?? live.lines[0]?.id ?? '') : '');
      if(targetId){
        void nextTick(()=>{
          host.value?.querySelector<HTMLSelectElement>(`[data-af-dim-select="${CSS.escape(targetId)}"]`)?.focus();
        });
      }
      return;
    }
    if(e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement || e.target instanceof HTMLTextAreaElement){chord.value=false;return;}
    if(e.key==='F2'){e.preventDefault();host.value?.querySelector<HTMLInputElement>('[data-field]')?.focus();return;}
    const key=e.key.toUpperCase();
    if(chord.value)setSection(page.screen.bindings.page_root?.sectionChords?.['G '+key]??'');
    chord.value=key==='G';
  }
  if(!active)return null;
  const seatBannerText = seatMessage(seat);
  const showSeatRecoveryBanner = Boolean(seatBannerText) || currentBlockedByRecovery;
  const postLabel = seatNeedsConfirm ? 'Подтвердить проведение' : 'Post document';
  const postButton=<button disabled={seatBlocked||seatBusy||currentBlockedByAttempt||currentBlockedByRecovery} onClick={()=>post(true)}>{postLabel}</button>;
  return <section ref={host} tabindex={0} onKeydown={keys} aria-label={schema.title} data-af-queue-state={queueState} data-af-screen-id={navigationRef.value?.screenId||undefined}>
    <h2>{schema.title}</h2>
    {navigationRef.value?.content&&<p data-af-screen-content="1">{navigationRef.value.content}</p>}
    <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
      {!isAccessBlocked&&<button onClick={()=>{setPalette(true);void search(filter);}}>Command palette</button>}
      <button type="button" data-af-queue-refresh disabled={loading} onClick={()=>void refreshQueue()}>Обновить очередь</button>
      {inDetailView&&current&&<button type="button" data-af-back-to-queue onClick={returnToQueue}>Вернуться к очереди</button>}
    </div>
    <p data-af-queue-status-bar="1" style={{display:'flex',flexWrap:'wrap',gap:'0.75rem',margin:'0.25rem 0',fontSize:'0.9rem'}}>
      <span data-af-queue-completeness={completenessLabel}>Полнота: {completenessLabel}</span>
      {timestampLabel&&<span data-af-queue-timestamp={timestampLabel}>Время: {timestampLabel}</span>}
    </p>
    {(loading||filterPending)&&!error&&!isAccessBlocked&&<p role="status" data-af-queue-loading="1">{filterPending?'Применяется фильтр…':'Загрузка очереди…'}</p>}
    {seatManager&&seat.status==='active'&&seat.expiresAtSecs&&<p role="status" data-af-seat-status="active">Место активно до {formatSeatExpiry(seat.expiresAtSecs)}</p>}
    {showSeatRecoveryBanner&&<div role="alert" data-af-seat-status={seatBannerText?seat.status:'reconcile_required'} data-af-seat-occupancy-state={seat.occupancyError?'unavailable':seat.occupancyKnown?'known':'unknown'}>
      <p>{seatBannerText || 'Требуется сверка прав, редакции и исхода документа перед отправкой.'}</p>
      {seat.occupancyKnown&&seat.occupiedSeats&&seat.occupiedSeats.length>0&&<ul data-af-seat-occupied-list="1" style={{margin:'0.25rem 0',paddingLeft:'1.25rem',fontSize:'0.85rem'}}>
        {seat.occupiedSeats.map(s=><li key={s.leaseId} data-af-seat-occupied-id={s.leaseId}>{s.leaseId} · {s.clientKind} · до {formatSeatExpiry(s.expiresAtSecs)}{s.status?` · ${s.status}`:''}</li>)}
      </ul>}
      <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem'}}>
        <button type="button" disabled={seatBusy} onClick={()=>void recoverSeatAndDraft()}>Проверить место и обновить черновик</button>
        {seatManager&&<button type="button" data-af-seat-refresh-occupancy="1" disabled={seatBusy} onClick={()=>void refreshSeatOccupancy()}>Обновить список мест</button>}
      </div>
    </div>}
    {seatNotice&&<p role="status" data-af-seat-notice="1">{seatNotice}</p>}
    {!isAccessBlocked&&attemptEntries.length>0&&<section aria-label="Отправленные операции" data-af-attempts="1">
      {attemptEntries.map(a=><article key={a.docId} data-af-attempt-doc={a.docId} data-af-attempt-state={a.state} data-af-journal-read-status={a.journalReadStatus}>
        <p role="status">{a.docId} · r{a.revision} · {attemptStatusText(a)}{a.cmdReceiptId?` · ${a.cmdReceiptId}`:''}{a.journalEntryId?` · ${a.journalEntryId}`:''}{a.requestId?` · Код обращения: ${a.requestId}`:''}{a.journalRequestId?` · Код обращения: ${a.journalRequestId}`:''}</p>
        {a.state==='uncertain'&&<button type="button" disabled={Boolean(reconciling[a.docId])} onClick={()=>void reconcileAttempt(a.docId)}>Проверить результат</button>}
        {a.state==='posted'&&a.journalReadStatus==='unavailable'&&<button type="button" data-af-retry-journal-read={a.docId} onClick={()=>void openResult(a.docId)}>Повторить чтение журнала</button>}
        {a.state==='posted'&&a.journalReadStatus!=='unavailable'&&<button type="button" onClick={()=>void openResult(a.docId)}>Открыть результат</button>}
      </article>)}
      {selectedResult&&<aside aria-label="Результат проведения" data-af-post-result={selectedResult.docId}>
        <p>Документ: {selectedResult.docId}</p>
        {selectedResult.cmdReceiptId&&<p data-af-post-receipt={selectedResult.cmdReceiptId}>Квитанция: {selectedResult.cmdReceiptId}</p>}
        {selectedResult.journalReadStatus==='forbidden'
          ?<p role="alert" data-af-journal-forbidden="1">Нет полномочий для чтения журнала.{selectedResult.journalReason?` ${selectedResult.journalReason}`:''}{selectedResult.journalRequestId?` Код обращения: ${selectedResult.journalRequestId}`:''}</p>
          :selectedResult.journalReadStatus==='unavailable'
            ?<div role="status" data-af-journal-unavailable="1">
              <p>Квитанция сохранена. Не удалось прочитать журнал.{selectedResult.journalRequestId?` Код обращения: ${selectedResult.journalRequestId}`:''}</p>
              <button type="button" data-af-retry-journal-read={selectedResult.docId} onClick={()=>void openResult(selectedResult.docId)}>Повторить чтение журнала</button>
            </div>
            :selectedResult.journalEntries&&selectedResult.journalEntries.length>0
              ?<div data-af-journal-group={selectedResult.journalPostingGroupId??''}>
                {selectedResult.journalPostingGroupId&&<p>Группа проводок: {selectedResult.journalPostingGroupId}</p>}
                {selectedResult.journalEntries.map(e=><p key={e.journalEntryId} data-af-journal-entry={e.journalEntryId} data-af-journal-book={e.bookCode??''}>Проводка{e.bookCode?` (${e.bookCode})`:''}: {e.journalEntryId}</p>)}
              </div>
              :<p data-af-journal-not-found={selectedResult.journalReadStatus==='not_found'?'1':undefined}>{selectedResult.journalEntryId?`Проводка: ${selectedResult.journalEntryId}`:'Проводки обновляются'}</p>}
        {selectedPostedDraft&&<div data-af-posted-lines={selectedResult.docId}>
          {selectedPostedDraft.lines.map(l=>{
            const res = safeResourcesOf(selectedPostedDraft)[l.id];
            return <p key={l.id} data-af-posted-line-id={l.id}>
              <span>{l.id} {formatMoneyDto(parseMoneyDto(l.amount))}{l.description?` · ${l.description}`:''}</span>
              <span> · {res?.warehouseId ? `${res.warehouseId} / ${res.itemVariantId}` : 'без склада'}</span>
            </p>;
          })}
          {selectedPostedTotal&&<strong data-af-posted-total={selectedPostedTotal.minor}>Итого: {formatMoneyDto(selectedPostedTotal)}</strong>}
        </div>}
      </aside>}
    </section>}
    {isAccessBlocked&&attemptEntries.length>0&&<p role="status" data-af-attempts-hidden="1">Сведения об отправленных операциях скрыты до подтверждения доступа.</p>}
    {!isAccessBlocked&&palette&&<aside aria-label="Command palette"><input autofocus aria-label="Search drafts" value={filter} onInput={e=>void search((e.target as HTMLInputElement).value)}/>
      {items.map(i=><button key={i.id} onClick={()=>void openDraftById(i.id, i.label, true)}>{i.label}</button>)}
      <button onClick={()=>setPalette(false)}>Close</button></aside>}
    {(error||isAccessBlocked)&&<div role="alert" data-af-workbench-error={errorKind||(isAccessBlocked?'auth':'other')}>
      <p>{error || 'Доступ к очереди не подтверждён. Повторите проверку.'}</p>
      <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem'}}>
        <button type="button" data-af-workbench-retry disabled={loading} onClick={retryFailedOp}>Повторить</button>
        {hasFilter&&<button type="button" data-af-error-filter-reset onClick={resetFilter}>Сбросить фильтр</button>}
        {isAccessBlocked&&<button type="button" data-af-request-access onClick={requestAccess}>Запросить доступ</button>}
      </div>
    </div>}
    {accessRequestNotice&&<p role="status" data-af-access-requested="1">{accessRequestNotice}</p>}
    {missingNotice&&<p role="status" data-af-doc-missing="1">{missingNotice}</p>}
    {!unsavedOpen&&draftSaveAttemptRef.value?.status==='uncertain'&&!isAccessBlocked&&<aside role="status" data-af-draft-save-uncertain="1" style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
      <span>{draftSaveAttemptRef.value.reason}</span>
      <code data-af-draft-save-key={draftSaveAttemptRef.value.idempotencyKey}>{draftSaveAttemptRef.value.idempotencyKey}</code>
      {props.api.reconcileDraft&&<button type="button" data-af-draft-save-reconcile="1" disabled={draftSaveBusyRef.value} onClick={()=>void reconcilePendingDraftSave()}>Сверить по ключу</button>}
      <button type="button" data-af-resume-unsaved onClick={openUnsavedReceipt}>Открыть попытку</button>
    </aside>}
    {!unsavedOpen&&hasLocalUnsaved&&!isAccessBlocked&&!emptyConfirmed&&draftSaveAttemptRef.value?.status!=='uncertain'&&<aside role="status" data-af-unsaved-resume="1" style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
      <span>Есть локальный несохранённый черновик поступления.</span>
      <button type="button" data-af-resume-unsaved onClick={openUnsavedReceipt}>Продолжить несохранённое поступление</button>
      <button type="button" data-af-discard-unsaved-inline onClick={discardUnsavedReceipt}>Отбросить черновик</button>
    </aside>}
    {!unsavedOpen&&!isAccessBlocked&&(queue.length>0||hasFilter)&&<nav aria-label="Очередь документов" data-af-doc-queue="1">
      <div data-af-queue-summary="1" style={{display:'flex',flexWrap:'wrap',gap:'0.75rem',alignItems:'center',margin:'0.5rem 0'}}>
        <span data-af-queue-count={String(displayedQueueCount)}>В очереди: {displayedQueueCount}</span>
        {(typeof attentionCountRef.value==='number'||loadedAttentionCount>0)&&<span data-af-attention-count={String(displayedAttentionCount)}>Требуют внимания: {displayedAttentionCount}</span>}
        <label>Фильтр очереди <input data-af-queue-filter aria-label="Фильтр очереди" value={filter} onInput={e=>void search((e.target as HTMLInputElement).value)}/></label>
        {hasFilter&&<button type="button" data-af-filter-reset onClick={resetFilter}>Сбросить фильтр</button>}
      </div>
      {visibleRows.length>0?<ul style={{listStyle:'none',padding:0,margin:'0.25rem 0',display:'grid',gap:'0.25rem'}}>
        {visibleRows.map(row=>{
          const attention=row.draft?hasDraftAttention(row.draft):false;
          const summary=row.draft?formatAttentionSummary(row.draft):'';
          const isSelected=Boolean(inDetailView&&current?.id===row.id);
          const isHighlighted=highlightedId===row.id;
          return <li key={row.id}>
            <button type="button" data-af-queue-row={row.id}
              data-af-highlighted={isHighlighted?'true':undefined}
              data-af-row-attention={attention?'true':undefined}
              aria-pressed={isSelected}
              aria-current={isHighlighted?'true':undefined}
              onClick={()=>void openDraftById(row.id,row.label,true)}>
              {row.label}{row.draft?.date?` · ${row.draft.date}`:''}{attention?` · Требует внимания${summary?`: ${summary}`:''}`:''}
            </button>
          </li>;
        })}
      </ul>:hasFilter&&!filterPending&&!error&&!loading&&<p role="status" data-af-filtered-empty="1">По фильтру «{trimmedFilter}» документы не найдены. <button type="button" onClick={resetFilter}>Сбросить фильтр</button></p>}
    </nav>}
    {!unsavedOpen&&emptyConfirmed&&<section aria-label="Пустая очередь" data-af-empty-queue="1" data-af-zero-turnover={turnoverZeroFlagRef.value?'1':undefined}>
      <p>{turnoverZeroFlagRef.value?'Очередь документов пуста. За период зафиксирован нулевой оборот (0,00 RUB).':'Очередь документов пуста.'}{props.orgTitle||props.orgId?` Компания: ${props.orgTitle||props.orgId}.`:''}{props.period?` Период: ${props.period}.`:''}</p>
      {canCreate
        ? <><p>{draftSaveAttemptRef.value?.status==='uncertain'?'Есть неподтверждённая попытка создания — сверьте её по ключу.':hasLocalUnsaved?'Есть локальный несохранённый черновик поступления.':`Подтверждено: документов к проверке нет. ${navigationRef.value?.whenEmpty || 'Создать первый документ'}.`}</p>
          <button type="button" data-af-create-receipt onClick={openUnsavedReceipt}>{draftSaveAttemptRef.value?.status==='uncertain'?'Сверить попытку создания':hasLocalUnsaved?'Продолжить несохранённое поступление':(navigationRef.value?.primary?.label || 'Создать поступление')}</button></>
        : <div role="status" data-af-create-denied="1">
          <p>Создание недоступно: у текущей роли нет права на создание поступления. Запросите доступ без смены роли.</p>
          <button type="button" data-af-request-access onClick={requestAccess}>Запросить доступ</button>
        </div>}
    </section>}
    {!unsavedOpen&&unconfirmedEmpty&&<p role="status" data-af-queue-unconfirmed="1">Состояние очереди не подтверждено сервером. Создание скрыто до подтверждения.</p>}
    {unsavedOpen&&<section aria-label="Новое поступление" data-af-unsaved-draft="true" data-af-unsaved-org={props.orgId||''} tabindex={-1}>
      <h3>Новое поступление</h3>
      <p role="status" data-af-unsaved-badge="true">Не сохранено</p>
      <p>Форма открыта локально и ещё не сохранена на сервере.{props.orgTitle||props.orgId?` Компания: ${props.orgTitle||props.orgId}.`:''}{props.period?` Период: ${props.period}.`:''}</p>
      <div style={{display:'grid',gap:'0.5rem',maxWidth:'28rem'}}>
        <label>Номер документа <input data-af-unsaved-field="number" value={unsavedDraft.number} onInput={e=>setUnsavedDraft(d=>({...d,number:(e.target as HTMLInputElement).value}))}/></label>
        <label>Дата документа <input type="date" data-af-unsaved-field="date" value={unsavedDraft.date} onInput={e=>setUnsavedDraft(d=>({...d,date:(e.target as HTMLInputElement).value}))}/></label>
        <label>Контрагент <input data-af-unsaved-field="counterparty" value={unsavedDraft.counterparty} onInput={e=>{
          const val=(e.target as HTMLInputElement).value;
          if(val!==unsavedDraft.counterparty)setSupplierReceipt(null);
          setUnsavedDraft(d=>({...d,counterparty:val,counterpartyId:val===d.counterparty?(d.counterpartyId??''):''}));
        }}/></label>
        <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
          <button type="button" data-af-open-supplier-picker onClick={openSupplierPicker}>Выбрать поставщика</button>
          {unsavedDraft.counterpartyId&&<span data-af-unsaved-counterparty-id={unsavedDraft.counterpartyId}>Выбран: {unsavedDraft.counterpartyId}</span>}
          {supplierReceiptRef.value&&unsavedDraft.counterpartyId&&<span data-af-unsaved-counterparty-receipt={supplierReceiptRef.value.receiptId} data-af-unsaved-counterparty-replayed={supplierReceiptRef.value.replayed?'true':undefined}>Квитанция: {supplierReceiptRef.value.receiptId}</span>}
          {!supplierPickerOpen&&hasPendingOrUncertainSupplier(supplierState)&&<span role="status" data-af-supplier-pending-hint="1">Есть незавершённая попытка регистрации поставщика — откройте подбор для сверки.</span>}
          {!supplierPickerOpen&&!hasPendingOrUncertainSupplier(supplierState)&&supplierState.unappliedCreated&&<span role="status" data-af-supplier-unapplied-hint="1">Регистрация завершилась после отмены — откройте подбор, чтобы применить карточку.</span>}
        </div>
        {supplierPickerOpen&&<SupplierPickerPanel
          state={supplierState}
          onNameChange={val=>{
            const prev=supplierStateRef.value;
            if(hasPendingOrUncertainSupplier(prev) && prev.attemptPayloadKnown)return;
            if(prev.status==='matching')++supplierEpoch.value;
            if(prev.status==='uncertain' && !prev.attemptPayloadKnown){
              updateSupplierState({
                ...prev,
                searchName:val,
                errorMessage:'',
              });
              return;
            }
            const resetConflict=prev.status==='matching'||prev.status==='duplicate_candidate'||prev.status==='duplicate_detected'||prev.status==='legacy_fallback'||prev.status==='failed';
            updateSupplierState({
              ...prev,
              status:resetConflict?'idle':prev.status,
              candidates:resetConflict?[]:prev.candidates,
              unappliedCreated:resetConflict?null:prev.unappliedCreated,
              confirmCreate:resetConflict?false:prev.confirmCreate,
              legacyBlocked:prev.legacyBlocked,
              searchName:val,
              errorMessage:resetConflict?'':prev.errorMessage,
              note:'',
            });
          }}
          onFingerprintChange={val=>{
            const prev=supplierStateRef.value;
            if(hasPendingOrUncertainSupplier(prev) && prev.attemptPayloadKnown)return;
            if(prev.status==='matching')++supplierEpoch.value;
            if(prev.status==='uncertain' && !prev.attemptPayloadKnown){
              updateSupplierState({
                ...prev,
                dedupFingerprint:val,
                errorMessage:'',
              });
              return;
            }
            const resetConflict=prev.status==='matching'||prev.status==='duplicate_candidate'||prev.status==='duplicate_detected'||prev.status==='legacy_fallback'||prev.status==='failed';
            updateSupplierState({
              ...prev,
              status:resetConflict?'idle':prev.status,
              candidates:resetConflict?[]:prev.candidates,
              unappliedCreated:resetConflict?null:prev.unappliedCreated,
              confirmCreate:resetConflict?false:prev.confirmCreate,
              legacyBlocked:prev.legacyBlocked,
              dedupFingerprint:val,
              errorMessage:resetConflict?'':prev.errorMessage,
              note:'',
            });
          }}
          onMatch={()=>void matchSuppliers()}
          onCreate={()=>void submitSupplierCreate(false)}
          onConfirmCreate={()=>void submitSupplierCreate(true)}
          onReconcile={()=>void reconcileSupplierAttempt()}
          onRetrySameKey={()=>void submitSupplierCreate(supplierStateRef.value.confirmCreate, supplierStateRef.value.attemptKey)}
          onSelectCandidate={selectSupplierCandidate}
          onCancel={closeSupplierPicker}
        />}
        <label>Сумма (строкой, RUB) <input data-af-unsaved-field="sumText" value={unsavedDraft.sumText} onInput={e=>setUnsavedDraft(d=>({...d,sumText:(e.target as HTMLInputElement).value}))}/></label>
        <label>Примечание <input data-af-unsaved-field="note" value={unsavedDraft.note} onInput={e=>setUnsavedDraft(d=>({...d,note:(e.target as HTMLInputElement).value}))}/></label>
      </div>
      {(()=>{
        const asDraftLines = unsavedDraftLinesAsDraftLines(unsavedDraft);
        const anyLineHasWh = hasAnyAssignedWarehouse(asDraftLines, unsavedDraft.resources);
        const parsedLineDtos = unsavedDraft.lines
          .filter(l => l.amountText.trim().length > 0)
          .map(l => parseDecimalMoneyInput(l.amountText));
        const allLinesValid = parsedLineDtos.length > 0 && parsedLineDtos.every(x => x !== null);
        const unsavedTotal = allLinesValid
          ? sumLineAmounts(parsedLineDtos.map((dto, i) => ({id: `t_${i}`, amount: dto!})))
          : null;
        const unsavedLookup = unsavedLookupRef.value;
        const unsavedTsvOpen = unsavedTsvOpenRef.value;
        const unsavedTsvText = unsavedTsvTextRef.value;
        const unsavedTsvError = unsavedTsvErrorRef.value;
        const unsavedLineErrors = unsavedLineErrorsRef.value;
        const unsavedFocusedLineId = unsavedFocusedLineIdRef.value;
        return <div data-af-unsaved-lines="1" style={{marginTop:'0.75rem',display:'grid',gap:'0.5rem'}}>
          <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
            <strong>Позиции документа</strong>
            {unsavedTotal&&<strong data-af-unsaved-total={unsavedTotal.minor}>Итого: {formatMoneyDto(unsavedTotal)}</strong>}
          </div>
          {unsavedDraft.lines.map(l => {
            const draftLine = {
              id: l.id,
              lineNo: l.lineNo,
              description: l.description,
              amount: parseDecimalMoneyInput(l.amountText) ?? parseMoneyDto({minor: '0', currency: 'RUB'}),
            };
            const whErr = warehouseErrorForLine(draftLine, unsavedDraft.resources, unsavedLineErrors, anyLineHasWh);
            const res = unsavedDraft.resources[l.id];
            const resLabel = res?.warehouseId ? `${res.warehouseId} / ${res.itemVariantId}` : '';
            const isFocused = unsavedFocusedLineId === l.id;
            return <div key={l.id} data-af-unsaved-line={l.id} data-af-line-no={String(l.lineNo)}
              data-af-line-issue={whErr?'true':undefined}
              data-af-line-focused={isFocused?'true':undefined}
              tabindex={-1}
              onFocus={()=>setUnsavedFocusedLineId(l.id)}
              onClick={()=>setUnsavedFocusedLineId(l.id)}
              style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
              <span>{l.id}</span>
              <input aria-label={`Товар строки ${l.lineNo}`} placeholder="Товар / описание"
                data-af-unsaved-line-desc={l.id}
                value={l.description}
                onFocus={()=>setUnsavedFocusedLineId(l.id)}
                onInput={e=>{
                  const val=(e.target as HTMLInputElement).value;
                  setUnsavedDraft(d=>({...d,lines:d.lines.map(x=>x.id===l.id?{...x,description:val}:x)}));
                }}/>
              <input aria-label={`Сумма строки ${l.lineNo}`} placeholder="0,00"
                data-af-unsaved-line-amount={l.id}
                value={l.amountText}
                onFocus={()=>setUnsavedFocusedLineId(l.id)}
                onInput={e=>{
                  const val=(e.target as HTMLInputElement).value;
                  setUnsavedDraft(d=>({...d,lines:d.lines.map(x=>x.id===l.id?{...x,amountText:val}:x)}));
                }}/>
              {resLabel&&<span data-af-unsaved-line-resource={l.id}>{resLabel}</span>}
              {whErr&&<span role="alert" data-af-unsaved-line-error={l.id}>{whErr}</span>}
            </div>;
          })}
          <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem'}}>
            <button type="button" data-af-unsaved-open-lookup="1" onClick={openUnsavedLookup}>Склады и товары (F4)</button>
            <button type="button" data-af-unsaved-tsv-toggle="1" onClick={()=>{setUnsavedTsvOpen(!unsavedTsvOpen);setUnsavedTsvError('');}}>
              {unsavedTsvOpen?'Скрыть TSV':'Вставить TSV'}
            </button>
          </div>
          {unsavedTsvOpen&&<fieldset data-af-unsaved-tsv-panel="1">
            <legend>TSV: строка, склад, товар</legend>
            <textarea rows={4} data-af-unsaved-tsv-input="1" aria-label="TSV строк нового документа"
              placeholder={'line_1\twh_1\tsku_1\nline_2\twh_2\tsku_2'}
              value={unsavedTsvText}
              onInput={e=>setUnsavedTsvText((e.target as HTMLTextAreaElement).value)}/>
            {unsavedTsvError&&<p role="alert" data-af-unsaved-tsv-error="1">{unsavedTsvError}</p>}
            <div style={{display:'flex',gap:'0.5rem'}}>
              <button type="button" data-af-unsaved-tsv-apply="1" onClick={applyUnsavedDimensionTsv}>Применить TSV</button>
              <button type="button" data-af-unsaved-tsv-cancel="1" onClick={()=>{
                setUnsavedTsvOpen(false);setUnsavedTsvError('');
                if(unsavedFocusedLineId)focusUnsavedLineById(unsavedFocusedLineId);
              }}>Отмена</button>
            </div>
          </fieldset>}
          {unsavedLookup&&<fieldset data-af-unsaved-lookup-panel="1"><legend>Line dimensions</legend>{unsavedDraft.lines.map(l=>{
            const res = unsavedDraft.resources[l.id];
            const selectVal = res?.warehouseId && res?.itemVariantId ? `${res.warehouseId}/${res.itemVariantId}` : '';
            return <label key={l.id}>{l.id}<select data-af-unsaved-dim-select={l.id} aria-label={'Stock dimension '+l.id}
              value={selectVal}
              onFocus={()=>setUnsavedFocusedLineId(l.id)}
              onChange={e=>{
                setUnsavedFocusedLineId(l.id);
                const rawVal=(e.target as HTMLSelectElement).value;
                if(!rawVal){
                  setUnsavedDraft(d=>{
                    const copy={...d.resources};
                    delete copy[l.id];
                    return {...d, resources:copy};
                  });
                  setUnsavedLineErrors(prev=>({...prev, [l.id]:'Не указан склад'}));
                  return;
                }
                const option=page.dimensions?.find(r=>r.warehouse+'/'+r.variant===rawVal);
                if(!option)return;
                const resource={scopeKind:'STOCK_SKU' as const, warehouseId:option.warehouse, itemVariantId:option.variant};
                setUnsavedDraft(d=>({...d, resources:{...d.resources, [l.id]:resource}}));
                setUnsavedLineErrors(prev=>{
                  if(!(l.id in prev))return prev;
                  const copy={...prev};
                  delete copy[l.id];
                  return copy;
                });
              }}><option value="">Select dimension</option>{page.dimensions?.map(r=>
                <option key={r.warehouse+'/'+r.variant} value={r.warehouse+'/'+r.variant}>{r.warehouse} / {r.variant}</option>)}</select></label>;
          })}</fieldset>}
        </div>;
      })()}
      {draftSaveAttemptRef.value&&draftSaveAttemptRef.value.status==='uncertain'&&<div role="status" data-af-draft-save-uncertain="1" style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center',margin:'0.5rem 0'}}>
        <span>{draftSaveAttemptRef.value.reason}</span>
        <code data-af-draft-save-key={draftSaveAttemptRef.value.idempotencyKey}>{draftSaveAttemptRef.value.idempotencyKey}</code>
        {draftSaveAttemptRef.value.supportRef&&<span>Код: {draftSaveAttemptRef.value.supportRef}</span>}
        {props.api.reconcileDraft&&<button type="button" data-af-draft-save-reconcile="1" disabled={draftSaveBusyRef.value} onClick={()=>void reconcilePendingDraftSave()}>Сверить по ключу</button>}
      </div>}
      {draftSaveAttemptRef.value&&draftSaveAttemptRef.value.status==='rejected'&&<div role="alert" data-af-draft-save-rejected="1" style={{margin:'0.5rem 0'}}>
        <span>{draftSaveAttemptRef.value.reason}</span>
        {draftSaveAttemptRef.value.supportRef&&<span> Код: {draftSaveAttemptRef.value.supportRef}</span>}
      </div>}
      <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',marginTop:'0.5rem'}}>
        {props.api.saveDraft&&<button type="button" data-af-unsaved-save="1" disabled={draftSaveBusyRef.value||draftSaveAttemptRef.value?.status==='uncertain'||draftSaveAttemptRef.value?.status==='pending'} onClick={()=>void submitUnsavedDraft()}>Сохранить черновик</button>}
        <button type="button" data-af-unsaved-back onClick={closeUnsavedReceipt}>Вернуться к очереди</button>
        <button type="button" data-af-unsaved-discard disabled={draftSaveAttemptRef.value?.status==='uncertain'||draftSaveBusyRef.value} onClick={discardUnsavedReceipt}>Отбросить черновик</button>
      </div>
    </section>}
    {!unsavedOpen&&inDetailView&&current&&(()=>{
      const currentResources = safeResourcesOf(current);
      const docServerErrors = lineErrorsRef.value[current.id];
      const anyLineHasWh = hasAnyAssignedWarehouse(current.lines, currentResources);
      const totalMoney = sumLineAmounts(current.lines);
      const isDirtyDraft = Boolean(dirtyDraftIdsRef.value[current.id]);
      const focusedLineId = focusedLineIdRef.value;
      const highlightedOcrKey = highlightedOcrKeyRef.value;
      const tsvOpen = tsvOpenRef.value;
      const tsvText = tsvTextRef.value;
      const tsvError = tsvErrorRef.value;
      return <div key={current.id} data-af-detail-pane={current.id} data-af-detail-number={current.number} tabindex={-1} style={{display:'grid',gridTemplateColumns:'1fr 2fr',gap:'1rem'}}>
        <aside data-af-source-pane="1">
          <h3>Source document</h3>
          {current.ocrBoxes.map((b,i)=>{
            const boxKey = ocrBoxKey(b, i);
            const targetLineId = ocrBoxTargetLineId(b, current.lines);
            const isHighlighted = highlightedOcrKey === boxKey;
            return <button key={boxKey} type="button" data-af-ocr-box={boxKey}
              data-af-ocr-line-id={targetLineId||undefined}
              aria-current={isHighlighted?'true':undefined}
              onClick={()=>{
                if(targetLineId){
                  setHighlightedOcrKey(boxKey);
                  focusLineById(targetLineId);
                } else {
                  document.getElementById('axf-'+b.field)?.focus();
                }
              }}>{b.label}</button>;
          })}
          {highlightedOcrKey&&focusedLineId&&<button type="button" data-af-return-to-line={focusedLineId}
            onClick={()=>{
              setHighlightedOcrKey('');
              focusLineById(focusedLineId);
            }}>Вернуться к строке {focusedLineId}</button>}
        </aside>
        <section>
          <p style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
            <span>{current.id}</span>
            <span role="status" data-af-detail-draft-status={isDirtyDraft?'unsaved':'loaded'} data-af-detail-dirty={isDirtyDraft?'true':undefined}>{isDirtyDraft?'Не сохранено':`Черновик r${current.revision}`}</span>
            {savedDraftReceiptsRef.value[current.id]&&<span data-af-detail-receipt={savedDraftReceiptsRef.value[current.id]!.receiptId}>Квитанция создания: {savedDraftReceiptsRef.value[current.id]!.receiptId}</span>}
            {totalMoney&&<strong data-af-detail-total={totalMoney.minor}>Итого: {formatMoneyDto(totalMoney)}</strong>}
          </p>
          {currentAttentionSummary&&<p role="note" data-af-doc-attention={current.id}>
            Требует внимания: {currentAttentionSummary}
            {currentAttentionLine&&<button type="button" data-af-focus-issue-line={String(currentAttentionLine.lineNo)}
              onClick={()=>{
                if(currentAttentionLine.lineId){focusLineById(currentAttentionLine.lineId);}
                else{host.value?.querySelector<HTMLElement>(`[data-af-line-no="${currentAttentionLine.lineNo}"]`)?.focus();}
              }}>
              К строке {currentAttentionLine.lineNo}
            </button>}
          </p>}
          {all.filter(n=>n.id==='doc_date'||n.id==='doc_number').map(n=><label key={n.id}>{n.label}
            <input data-field id={'axf-'+n.id} readonly value={n.id==='doc_date'?current.date:current.number}/></label>)}
          {current.lines.map((l,idx)=>{
            const lineNo=lineNumberOf(l,idx);
            const whError=warehouseErrorForLine(l, currentResources, docServerErrors, anyLineHasWh);
            const isAttentionIssue=Boolean(currentAttentionLine && (
              (currentAttentionLine.lineId && l.id===currentAttentionLine.lineId)
              || (!currentAttentionLine.lineId && lineNo===currentAttentionLine.lineNo)
            )) || Boolean(l.issueReason);
            const isIssue=isAttentionIssue || Boolean(whError);
            const reasonText=whError || l.issueReason || (isAttentionIssue?currentAttentionLine?.reason:'') || '';
            const res=currentResources[l.id];
            const resLabel=res?.warehouseId ? `${res.warehouseId} / ${res.itemVariantId}` : '';
            const matchedBox=matchOcrBoxForLine(current.ocrBoxes, l.id);
            const isFocused=focusedLineId===l.id;
            return <p key={l.id} id={'axf-'+l.id} data-af-line-id={l.id} data-af-line-no={String(lineNo)}
              data-af-line-issue={isIssue?'true':undefined}
              data-af-line-focused={isFocused?'true':undefined}
              aria-current={isIssue?'true':undefined}
              tabindex={-1}
              onFocus={()=>setFocusedLineId(l.id)}
              onClick={()=>setFocusedLineId(l.id)}>
              <span>{l.id} {formatMoneyDto(parseMoneyDto(l.amount))}{l.description?` · ${l.description}`:''}</span>
              {resLabel&&<span data-af-line-resource={resLabel}> · {resLabel}</span>}
              {reasonText&&<span data-af-line-error={whError?l.id:undefined} role={whError?'alert':undefined}> · {reasonText}</span>}
              {matchedBox&&<button type="button" data-af-open-source={l.id}
                onClick={ev=>{
                  ev.stopPropagation();
                  setFocusedLineId(l.id);
                  setHighlightedOcrKey(matchedBox.key);
                  void nextTick(()=>{
                    host.value?.querySelector<HTMLButtonElement>(`[data-af-ocr-box="${CSS.escape(matchedBox.key)}"]`)?.focus();
                  });
                }}>Открыть основание</button>}
            </p>;
          })}
          <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',margin:'0.5rem 0'}}>
            <button type="button" data-af-open-lookup="1" onClick={()=>{
              setLookup(true);
              const targetId=focusedLineId || Object.keys(docServerErrors??{})[0] || current.lines[0]?.id || '';
              if(targetId){
                void nextTick(()=>{
                  host.value?.querySelector<HTMLSelectElement>(`[data-af-dim-select="${CSS.escape(targetId)}"]`)?.focus();
                });
              }
            }}>Склады и товары (F4)</button>
            <button type="button" data-af-tsv-toggle="1" onClick={()=>{setTsvOpen(!tsvOpen);setTsvError('');}}>
              {tsvOpen?'Скрыть TSV':'Вставить TSV'}
            </button>
          </div>
          {tsvOpen&&<fieldset data-af-tsv-panel="1">
            <legend>TSV: строка, склад, товар</legend>
            <textarea rows={4} data-af-tsv-input="1" aria-label="TSV строк"
              placeholder={'line_1\twh_1\tsku_1\nline_2\twh_2\tsku_2'}
              value={tsvText}
              onInput={e=>setTsvText((e.target as HTMLTextAreaElement).value)}/>
            {tsvError&&<p role="alert" data-af-tsv-error="1">{tsvError}</p>}
            <div style={{display:'flex',gap:'0.5rem'}}>
              <button type="button" data-af-tsv-apply="1" onClick={()=>applyDimensionTsv(current)}>Применить TSV</button>
              <button type="button" data-af-tsv-cancel="1" onClick={()=>{
                setTsvOpen(false);setTsvError('');
                if(focusedLineId)focusLineById(focusedLineId);
              }}>Отмена</button>
            </div>
          </fieldset>}
          {lookup&&<fieldset data-af-lookup-panel="1"><legend>Line dimensions</legend>{current.lines.map(l=>{
            const res=currentResources[l.id];
            const selectVal=res?.warehouseId && res?.itemVariantId ? `${res.warehouseId}/${res.itemVariantId}` : '';
            return <label key={l.id}>{l.id}<select data-af-dim-select={l.id} aria-label={'Stock dimension '+l.id}
              value={selectVal}
              onFocus={()=>setFocusedLineId(l.id)}
              onChange={e=>{
                setFocusedLineId(l.id);
                const rawVal=(e.target as HTMLSelectElement).value;
                if(!rawVal){
                  updateDraftResources(current.id, prev=>{
                    const copy={...prev};
                    delete copy[l.id];
                    return copy;
                  }, []);
                  setLineErrors(prev=>({...prev,[current.id]:{...(prev[current.id]??{}),[l.id]:'Не указан склад'}}));
                  return;
                }
                const option=page.dimensions?.find(r=>r.warehouse+'/'+r.variant===rawVal);
                if(!option)return;
                const resource={scopeKind:'STOCK_SKU',warehouseId:option.warehouse,itemVariantId:option.variant};
                updateDraftResources(current.id, prev=>({...prev,[l.id]:resource}), [l.id]);
              }}><option value="">Select dimension</option>{page.dimensions?.map(r=>
                <option key={r.warehouse+'/'+r.variant} value={r.warehouse+'/'+r.variant}>{r.warehouse} / {r.variant}</option>)}</select></label>;
          })}</fieldset>}
          {all.filter(n=>n.id.endsWith('_preview')).map(n=><table aria-label={n.id} key={n.id}><thead>
            <tr>{n.columns?.map(c=><th key={c.key}>{c.title}</th>)}</tr></thead><tbody>
              {(current[n.id as 'rsbu_preview'|'mgmt_preview']??[]).map((row,i)=><tr key={i}>
                {n.columns?.map(c=><td key={c.key}>{c.key==='amount'?formatMoneyDto(parseMoneyDto(row[c.key])):String(row[c.key])}</td>)}
              </tr>)}</tbody></table>)}
          {canPost&&(registry?withDirectives(postButton,[[registry.bind,'doc.primary.post']]):postButton)}
          {!canPost&&(currentRoleRef.value==='primary_accountant'||Boolean(props.api.submitDraftHandoff)||Boolean(props.api.getDraftHandoff))&&(()=>{
            const handoff=handoffStateByDocRef.value[current.id];
            const hErr=handoffErrorRef.value;
            return <section aria-label="Передача на проверку" data-af-handoff-section={current.id} style={{marginTop:'0.75rem',display:'grid',gap:'0.4rem'}}>
              <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
                <strong>Передача на проверку</strong>
                <span data-af-handoff-no-posting="1">Новых движений нет</span>
              </div>
              <div style={{display:'flex',flexWrap:'wrap',gap:'0.5rem',alignItems:'center'}}>
                <label>Номер дела <input data-af-handoff-case-key value={handoffCaseKeyRef.value} onInput={e=>setHandoffCaseKey((e.target as HTMLInputElement).value)}/></label>
                {props.api.submitDraftHandoff&&<button type="button" data-af-handoff-submit={current.id} disabled={handoffBusyRef.value} onClick={()=>void submitHandoff(current)}>Передать на проверку</button>}
                {props.api.getDraftHandoff&&<button type="button" data-af-handoff-refresh={current.id} disabled={handoffBusyRef.value} onClick={()=>void refreshHandoff(current)}>Проверить статус передачи</button>}
              </div>
              {hErr&&<p role="alert" data-af-handoff-error="1">{hErr}</p>}
              {handoff&&<div role="status" data-af-handoff-status={handoff.status} data-af-handoff-ack={handoff.receiptKind} data-af-handoff-recipient={handoff.recipientRole} data-af-handoff-case={handoff.caseKey} data-af-handoff-revision={String(handoff.currentRevision)} data-af-handoff-doc-status={handoff.documentStatus}>
                <span>Статус: {handoff.status==='returned'?'Возвращён на доработку':'Передан на проверку'}</span>
                <span> · Получатель: {handoff.recipientRole}</span>
                <span> · Дело: {handoff.caseKey}</span>
                <span> · v{handoff.currentRevision}</span>
                <span> · Квитанция: {handoff.receiptKind}</span>
                <span> · Документ: {handoff.documentStatus}</span>
                {handoff.returnedReason&&<span> · Причина: {handoff.returnedReason}</span>}
              </div>}
            </section>;
          })()}
        </section></div>;
    })()}
    {!isAccessBlocked&&<><output>{section}</output>{Object.entries(statuses).map(([id,status])=><p role="status" key={id}>{id} {status}</p>)}</>}
  </section>;
  };
}, {props:['page','api','active','bookmark','orgId','orgTitle','actorId','actorScope','period','initialFilter','onFilterChange','onFieldError','suppressAutoOpen']});
