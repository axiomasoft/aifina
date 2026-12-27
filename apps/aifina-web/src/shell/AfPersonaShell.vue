<script setup lang="ts">
import {provide,computed,nextTick,onBeforeUnmount,onWatcherCleanup,ref,shallowRef,watch} from 'vue';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {AfCashDayPanel,type CashDayPanelState} from '../cockpit/AfCashDayPanel';
import {
  formatCashDayRu,
  parseForecastSnapshot,
  readCashDayRoute,
  resolveFirstGapDay,
  resolveMinimumDay,
  verifyCashDaySnapshot,
  writeCashDayRoute,
  type CashDayDrilldownTarget,
  type CashDayKind,
  type ForecastSnapshot,
} from '../cockpit/cashDaySnapshot';
import {AfLogisticsVariancePanel,type LogisticsPanelState,type LogisticsPeriodSelection} from '../analytics/AfLogisticsVariancePanel';
import {
  evaluateLogisticsComparison,
  parseLogisticsAlert,
  readLogisticsRoute,
  writeLogisticsRoute,
  type LogisticsVarianceAlert,
  type LogisticsVarianceQuery,
} from '../analytics/logisticsVariance';
const DEFAULT_LOGISTICS_CURRENCY='RUB' as CurrencyCode;
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {PersonaProblem,readQueueRoute,readRoleRoute,writeQueueRoute,writeRoleRoute,type Destination,type DraftSaveInput,type Page,type PersonaTransport} from './personaTransport';
import {
  OWNER_FILTER_LABELS,
  OWNER_NAV_BY_KEY,
  isOwnerRouteKey,
  readOwnerRoute,
  resolveOwnerRoute,
  searchOwnerNav,
  writeOwnerRoute,
  type OwnerRouteKey,
  type OwnerSearchEntry,
} from './ownerNavigation';
import {formatMoneyDto,parseMoneyDto,type CurrencyCode} from '../transport/apiClient';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';
import AfHitlApprovalDrawer,{type Handoff} from '../renderers/AfHitlApprovalDrawer.vue';
import WormReversalWizard from '../workbench/WormReversalWizard.vue';
import TrialBalance from '../workbench/TrialBalance.vue';
import {mock_wave1,type SigningBridgePort,type SigningIntentEnvelope} from '../crypto/SigningBridgePort';
import {formatMoneyMinor} from '../money/wireMoney';
import ChatDrawer from '../ai-chat/ChatDrawer.vue';
import {UiDirectiveRegistry,registryKey,type Directive} from '../ui-schema/UiDirectiveRegistry';
import {ContributionRegistry,type Contribution,type Catalogue,type Epoch} from '../extensions/ContributionRegistry';
import {
  applyStoredReconcileOutcome,
  isDefinitivePostRejection,
  isValidPostReceipt,
  resolveReconcileOutcome,
} from '../workbench/postAttempts';
import {
  LOCAL_HELP_LINES,
  LOCAL_HELP_MODE_NETWORK,
  LOCAL_HELP_TITLE,
  safeSupportRef as safeRef,
} from './localHelp';
import {bff} from '../transport/bffClient';
import {isJsonContentType,readRequestId} from '../transport/http';
import {
  approvalRolePrefix,
  approvalStatusLabel,
  describeApprovalHttpFailure,
  sanitizeApprovalRef,
  type ApprovalAttempt,
  type ApprovalStatusCheckResult,
} from './approvalAttempts';
import {
  ACTION_CANCELLED_MESSAGE,
  EXTENSION_DISABLED_MESSAGE,
  MISSING_FORM_HANDLER_MESSAGE,
  classifyActionError,
  type FormActionHandler,
  type FormActionOutcome,
  type FormActionRequest,
} from './formActionRouter';
import {
  clampTimeoutMs,
  computeServerOffsetMs,
  isExpiredAt,
  pickEarliestValidToSecs,
  readPermissionsVersion,
  readServerTimeSecs,
  readValidToSecs,
  safeOpaqueRef,
} from './accessGuard';
import {
  GlobalPalettePanel,
  SEARCH_SCHEMA_V1,
  isSearchTargetAllowed,
  mergePaletteItems,
  parseSearchV1Response,
  type GlobalPaletteItem,
  type GlobalPaletteScope,
  type GlobalPaletteStatus,
} from './globalPaletteSearch';
import {
  ORG_PLUGINS_DISABLED_MESSAGE,
  ORG_PLUGINS_FORBIDDEN_MESSAGE,
  OrgAdminPluginsPanel,
  isPluginActionAllowed,
  mergeOrgPlugins,
  readOrgAdminRoute,
  writeOrgAdminRoute,
  type OrgPluginItem,
  type OrgPluginsStatus,
} from './orgAdminPlugins';
import {
  ORG_STUDIO_FORBIDDEN_MESSAGE,
  ORG_STUDIO_PROD_REFUSED_MESSAGE,
  ORG_STUDIO_REVOKED_MESSAGE,
  OrgAdminStudioPanel,
  isIsolatedSandboxTarget,
  mergeOrgSandboxes,
  readOrgStudioRoute,
  writeOrgStudioRoute,
  type OrgStudioSandboxItem,
  type OrgStudioStatus,
} from './orgAdminStudio';
import {
  INSTANCE_PLUGINS_FORBIDDEN_MESSAGE,
  INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE,
  INSTANCE_PLUGINS_MISSING_LINK_MESSAGE,
  InstanceAdminPluginsPanel,
  mergeInstancePlugins,
  readInstallationId,
  readInstanceAdminRoute,
  writeInstanceAdminRoute,
  type InstancePluginItem,
  type InstancePluginsStatus,
} from './instanceAdminPlugins';
import {
  WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE,
  WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE,
  WAREHOUSE_STOCK_FORBIDDEN_MESSAGE,
  WAREHOUSE_STOCK_REVOKED_MESSAGE,
  WarehouseStockPanel,
  computeLotReconciliation,
  mergeStockLots,
  mergeStockMoves,
  readWarehouseStockRoute,
  writeWarehouseStockRoute,
  type LotReconciliation,
  type StockLotMove,
  type WarehouseStockLot,
  type WarehouseStockStatus,
} from './warehouseStock';
import {
  WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE,
  WAREHOUSE_SELLERS_DIRECTION_MISMATCH_MESSAGE,
  WAREHOUSE_SELLERS_FORBIDDEN_MESSAGE,
  WAREHOUSE_SELLERS_REVOKED_MESSAGE,
  WarehouseSellersPanel,
  computeSellerReconciliation,
  mergeSellerLines,
  mergeSellerReports,
  readWarehouseSellersRoute,
  writeWarehouseSellersRoute,
  type SellerReportListItem,
  type SellerReportReconciliation,
  type SellerReportStatus,
  type SellerReportSummary,
} from './warehouseSellers';
import {
  MONTH_CLOSE_EXPORT_REVOKED_MESSAGE,
  MONTH_CLOSE_FORBIDDEN_MESSAGE,
  MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
  MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
  findingRowKey,
  parsePreflightPayload,
  readMonthCloseRoute,
  writeMonthCloseRoute,
  type McBookOption,
  type McCandidateItem,
  type McDrilldownDetail,
  type McDrilldownStatus,
  type McExportArtifact,
  type McExportStatus,
  type McFindingItem,
  type McReadinessSnapshot,
  type McReadinessStatus,
  type McSourceFilter,
  type McTab,
} from './monthCloseReadiness';
import {MonthCloseReadinessPanel} from './MonthCloseReadinessPanel';
import {
  MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE,
  MONTH_CLOSE_UNKNOWN_OUTCOME_MESSAGE,
  MONTH_CLOSE_WRITE_DISABLED_MESSAGE,
  buildMonthCloseRunPayload,
  resolveRoleCapabilities,
  type McConsentDraft,
  type McPendingAttemptState,
  type McRunRecord,
  type McWarningAck,
} from './monthCloseConsent';
import {MonthCloseConsentPanel} from './MonthCloseConsentPanel';
import {AfBudgetRequestReviewPanel} from '../bank/AfBudgetRequestReviewPanel';
import {AfBankHistoryPanel} from '../bank/AfBankHistoryPanel';
import {AfBankSettlementPanel} from '../bank/AfBankSettlementPanel';
import {useBankHistoryShell} from '../bank/useBankHistoryShell';
import type {BankHistoryLoader,ScopeSignature} from '../bank/bankHistory';
import type {BankDraftClient} from '../bank/bankDraftAction';
import type {BankSettlementClient,PaymentRequestBasis,SettlementMovementFact} from '../bank/bankSettlement';
import {
  createBudgetRequestReviewController,
  readReviewRoute,
  type ReviewScope,
  type BudgetReviewTransportPort,
} from '../bank/budgetRequestReview';
import {createBudgetRequestReviewHttpTransport} from '../bank/budgetRequestReviewHttp';

const roles=['owner','cfo','chief_accountant','primary_accountant','bank_treasury_operator',
  'hr_payroll','warehouse_marketplace','external_auditor','org_admin','instance_admin'] as const;
type PersonaId=typeof roles[number];
type Workspace=Page & {
  catalogue?:Catalogue; directives?:Directive[]; cancelledDirectiveIds?:string[]; toolbarSlot?:string;
  approvals?:Handoff[];signingIntent?:SigningIntentEnvelope;formSession?:string};
type Panel='inspector'|'chat'|'review'|'reverse'|'';
const props=withDefaults(defineProps<{api:PersonaTransport;signer?:SigningBridgePort|undefined;registry?:ContributionRegistry|undefined;orgId?:string|undefined;orgTitle?:string|undefined;installationId?:string|undefined;formAction?:FormActionHandler|undefined;clock?:(()=>number)|undefined;budgetReviewTransport?:BudgetReviewTransportPort|undefined;showBudgetReviewApprovalActions?:boolean|undefined;bankHistoryLoader?:BankHistoryLoader|undefined;bankDraftClient?:BankDraftClient|undefined;bankSettlementClient?:BankSettlementClient|undefined;bankSettlementBasis?:{movement:SettlementMovementFact|null;request:PaymentRequestBasis|null}|undefined;bankAllowEditing?:boolean|undefined;bankAllowDraftCreation?:boolean|undefined;bankAllowSettlementMatching?:boolean|undefined;onNavigateBankDocument?:((href:string)=>void)|undefined}>(),{bankAllowEditing:true,bankAllowDraftCreation:true,bankAllowSettlementMatching:true});
const emit=defineEmits<{signed:[signature:string];action:[command:string,id:string];change:[field:string,value:string|boolean];scopeChange:[scope:{orgId:string;orgTitle:string;role:string}];returnToCompanies:[]}>();
const choices=shallowRef<Destination[]>([]),active=shallowRef<Destination>(),page=shallowRef<Workspace>();
const actionResult=shallowRef<FormActionOutcome|null>(null);
const pendingActionConfirm=shallowRef<{request:FormActionRequest;prompt:string;triggerEl:HTMLElement|null}|null>(null);
const actionBusy=ref(false);
let actionInitiatorEl:HTMLElement|null=null;
const chief=shallowRef<Page>(),entry=ref(''),panel=ref<Panel>(''),section=ref(''),error=ref('');
const domain=ref(''),busy=ref(false),reload=ref(0),reversed=ref(false),mismatch=ref(false);
const WIDE_BREAKPOINT_PX=1366;
const SAFE_DAY_RE=/^\d{4}-\d{2}-\d{2}$/;
type ActionStatus='pending'|'committed'|'rejected'|'uncertain';
type LastActionState={
  goal:string;
  status:ActionStatus;
  attemptKey:string;
  docId:string;
  revision:number;
  idempotencyKey:string;
  receiptRef:string;
  journalEntryId:string|null;
  supportRef:string;
  note:string;
};
function isAuthFailure(e:unknown):boolean {
  return e instanceof PersonaProblem && (
    e.status===401 || e.status===403 || e.code.startsWith('aifina.auth.') || e.code.startsWith('axioma.auth.')
  );
}
function isNetworkFailure(e:unknown):boolean {
  if(e instanceof TypeError)return true;
  if(e instanceof PersonaProblem){
    if(isAuthFailure(e))return false;
    return e.retryable
      || e.status===0
      || e.status===408
      || e.status===429
      || e.status>=500
      || e.code.includes('network')
      || e.code.includes('timeout')
      || e.code.includes('unavailable')
      || e.code==='aifina.transport.unexpected_content_type';
  }
  return false;
}
function isEditableElement(el:EventTarget|null):boolean {
  if(!(el instanceof HTMLElement))return false;
  if(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement)return true;
  if(el.isContentEditable)return true;
  return Boolean(el.closest('[contenteditable="true"], [contenteditable=""], [role="textbox"], [role="searchbox"], [role="combobox"]'));
}
const SECTION_LABELS:Record<string,string>={
  cockpit:'Обзор',
  cash:'Деньги',
  taxes:'Налоги',
  pnl:'Прибыль',
  consolidation:'Группа компаний',
  approvals:'Согласования',
  ledger:'Учёт',
  primary_docs:'Документы',
  edo:'Электронные документы',
  assets_stock:'Активы и склад',
  close:'Закрытие месяца',
  reports:'Отчёты',
  roles:'Сотрудники и доступ',
  plugins:'Расширения',
  studio:'Разработка',
  org_settings:'Компания',
  licensing:'Лицензии',
  system:'Система',
  stock:'Остатки',
  movements:'Движения',
  stocktakes:'Инвентаризация',
  sellers:'Площадки',
  statements:'Выписки',
  bank_statements:'Выписки',
};
const sectionLabel=(key:string):string=>SECTION_LABELS[key]??key;
const navSectionLabel=(key:string):string=>
  active.value?.role==='instance_admin' && key==='plugins' ? 'Пакеты установки' : sectionLabel(key);
function readMetaString(source:object|undefined,keys:readonly string[]):string {
  if(!source)return '';
  const rec=source as Record<string,unknown>;
  for(const k of keys){
    const v=rec[k];
    if(typeof v==='string' && v.trim())return v.trim();
  }
  return '';
}
function readDetailRoute():{day:string;detail:Panel} {
  if(typeof window==='undefined')return {day:'',detail:''};
  const params=new URLSearchParams(window.location.search);
  const rawDay=(params.get('day')??'').trim();
  const day=SAFE_DAY_RE.test(rawDay)?rawDay:'';
  const rawDetail=(params.get('detail')??'').trim();
  const detail:Panel=rawDetail==='inspector'||rawDetail==='chat'||rawDetail==='review'||rawDetail==='reverse'?rawDetail:'';
  return {day,detail};
}
function writeDetailRoute(next:{day?:string;detail?:Panel},mode:'push'|'replace'='replace'):void {
  if(typeof window==='undefined')return;
  const url=new URL(window.location.href);
  let changed=false;
  if('day' in next){
    const val=next.day && SAFE_DAY_RE.test(next.day)?next.day:'';
    const prev=url.searchParams.get('day')??'';
    if(val!==prev){
      if(val)url.searchParams.set('day',val);
      else url.searchParams.delete('day');
      changed=true;
    }
  }
  if('detail' in next){
    const val=next.detail??'';
    const prev=url.searchParams.get('detail')??'';
    if(val!==prev){
      if(val)url.searchParams.set('detail',val);
      else url.searchParams.delete('detail');
      changed=true;
    }
  }
  if(changed){
    const target=`${url.pathname}${url.search}${url.hash}`;
    const existing=(typeof window.history.state==='object' && window.history.state!==null)
      ? (window.history.state as Record<string,unknown>)
      : {};
    if(mode==='push')window.history.pushState({
      ...existing,
      afDetail:next.detail??'',
      afContextGen:contextGen,
      afDetailOrg:activeOrg.value,
      afDetailRole:active.value?.role??'',
    },'',target);
    else window.history.replaceState(window.history.state,'',target);
  }
}
function isHistoryDetailStateCurrent():boolean {
  if(typeof window==='undefined')return true;
  const st=window.history.state;
  if(!st || typeof st!=='object')return true;
  const rec=st as Record<string,unknown>;
  if(typeof rec.afContextGen==='number' && rec.afContextGen!==contextGen)return false;
  if(typeof rec.afDetailOrg==='string' && rec.afDetailOrg!==activeOrg.value)return false;
  if(typeof rec.afDetailRole==='string' && rec.afDetailRole!==(active.value?.role??''))return false;
  return true;
}
const activeOrg=ref(props.orgId??''),activeOrgTitle=ref(props.orgTitle??''),attemptedRole=ref('');
const activePeriod=ref(''),activeFreshness=ref(''),activeDay=ref('');
const protectedViewLocked=ref(false),resumeVerificationPending=ref(false);
const activePermissionsVersion=ref(''),activeValidToSecs=ref<number|null>(null);
let serverOffsetMs:number|null=null;
let lastNavPermissionsVersion='';
let lastNavValidToSecs:number|null=null;
let expiryTimer:ReturnType<typeof setTimeout>|null=null;
function nowEpochMs():number {
  return props.clock?props.clock():Date.now();
}
function effectiveNowSecs():number {
  return Math.floor((nowEpochMs()+(serverOffsetMs??0))/1000);
}
function updateServerClock(source:object|undefined){
  const srv=readServerTimeSecs(source);
  if(srv===null)return;
  const offset=computeServerOffsetMs(srv,nowEpochMs());
  if(offset!==null)serverOffsetMs=offset;
}
function clearExpiryTimer(){
  if(expiryTimer!==null){
    clearTimeout(expiryTimer);
    expiryTimer=null;
  }
}
function isCurrentAssignmentExpired():boolean {
  return isExpiredAt(activeValidToSecs.value,effectiveNowSecs());
}
function stripReceiptsForLock(){
  const nextActions:Record<string,LastActionState>={};
  for(const [k,act] of Object.entries(lastActionsByScope.value)){
    nextActions[k]={...act,note:'',journalEntryId:null};
  }
  lastActionsByScope.value=nextActions;
  const nextSaves:Record<string,PendingSaveAttempt>={};
  for(const [k,s] of Object.entries(pendingSaveAttemptsByScope.value)){
    nextSaves[k]={...s,note:''};
  }
  pendingSaveAttemptsByScope.value=nextSaves;
  const nextApprovals:Record<string,ApprovalAttempt>={};
  for(const [k,a] of Object.entries(approvalAttempts.value)){
    nextApprovals[k]={...a,reason:''};
  }
  approvalAttempts.value=nextApprovals;
  approvalDraftAccounts.value={};
  approvalDoneMap.value={};
}
function resetGlobalPalette(clearQuery=true){
  paletteAbort?.abort();
  paletteAbort=null;
  paletteRequestSeq++;
  paletteContextEpoch++;
  paletteOpen.value=false;
  paletteReturnActive.value=false;
  paletteItems.value=[];
  paletteNextCursor.value=null;
  paletteStatus.value='idle';
  paletteError.value='';
  paletteSupportRef.value='';
  paletteSelectedKey.value='';
  paletteFocusTargetKey.value='';
  paletteScope.value=null;
  if(clearQuery)paletteQuery.value='';
}
const paletteOpen=ref(false);
const paletteQuery=ref('');
const paletteItems=shallowRef<GlobalPaletteItem[]>([]);
const paletteNextCursor=ref<string|null>(null);
const paletteStatus=ref<GlobalPaletteStatus>('idle');
const paletteError=ref('');
const paletteSupportRef=ref('');
const paletteSelectedKey=ref('');
const paletteFocusTargetKey=ref('');
const paletteReturnActive=ref(false);
const paletteScope=shallowRef<GlobalPaletteScope|null>(null);
let paletteRequestSeq=0;
let paletteContextEpoch=0;
let paletteAbort:AbortController|null=null;
const adminPluginsStatus=ref<OrgPluginsStatus>('idle');
const adminPluginsItems=shallowRef<OrgPluginItem[]>([]);
const adminPluginSelected=shallowRef<OrgPluginItem|null>(null);
const adminPluginsCanRead=ref(false);
const adminPluginsCanEnable=ref(false);
const adminPluginsComplete=ref(false);
const adminPluginsNextCursor=ref<string|null>(null);
const adminPluginsError=ref('');
const adminPluginsSupportRef=ref('');
const adminPluginsNotice=ref('');
const adminPluginsFocusModuleId=ref('');
let adminPluginsRequestSeq=0;
let adminPluginsAbort:AbortController|null=null;
function resetAdminPluginsState(clearUrl=false){
  adminPluginsAbort?.abort();
  adminPluginsAbort=null;
  adminPluginsRequestSeq++;
  adminPluginsStatus.value='idle';
  adminPluginsItems.value=[];
  adminPluginSelected.value=null;
  adminPluginsCanRead.value=false;
  adminPluginsCanEnable.value=false;
  adminPluginsComplete.value=false;
  adminPluginsNextCursor.value=null;
  adminPluginsError.value='';
  adminPluginsSupportRef.value='';
  adminPluginsNotice.value='';
  adminPluginsFocusModuleId.value='';
  if(clearUrl)writeOrgAdminRoute({section:'',pluginId:''},'replace');
}
async function loadOrgPlugins(opts:{cursor?:string;resetSelected?:boolean;requestedPluginId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!props.api.listOrgPlugins){
    adminPluginsStatus.value='unconfigured';
    adminPluginsItems.value=[];
    adminPluginSelected.value=null;
    adminPluginsCanRead.value=false;
    adminPluginsCanEnable.value=false;
    adminPluginsComplete.value=false;
    adminPluginsNextCursor.value=null;
    adminPluginsError.value='';
    adminPluginsSupportRef.value='';
    return;
  }
  adminPluginsAbort?.abort();
  const controller=new AbortController();
  adminPluginsAbort=controller;
  const reqSeq=++adminPluginsRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  adminPluginsStatus.value=isAppend?'loading_more':'loading';
  adminPluginsError.value='';
  adminPluginsSupportRef.value='';
  if(!isAppend){
    adminPluginsNotice.value='';
    if(opts.resetSelected!==false)adminPluginSelected.value=null;
  }
  try{
    const resp=await props.api.listOrgPlugins(
      {orgId:org,...(opts.cursor?{cursor:opts.cursor}:{}),limit:20},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==adminPluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetAdminPluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetAdminPluginsState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    adminPluginsCanRead.value=resp.canReadCatalog;
    adminPluginsCanEnable.value=resp.canEnableOrg;
    if(!resp.canReadCatalog){
      adminPluginsItems.value=[];
      adminPluginSelected.value=null;
      adminPluginsComplete.value=false;
      adminPluginsNextCursor.value=null;
      adminPluginsStatus.value='forbidden';
      adminPluginsError.value=ORG_PLUGINS_FORBIDDEN_MESSAGE;
      return;
    }
    const merged=isAppend?mergeOrgPlugins(adminPluginsItems.value,resp.items):[...resp.items];
    const normalized=merged.map(item=>isModuleEpochActive(item.moduleId,item.generation)?item:{
      ...item,
      mode:'DISABLED' as const,
      unavailableReason:item.unavailableReason||ORG_PLUGINS_DISABLED_MESSAGE,
    });
    adminPluginsItems.value=normalized;
    adminPluginsComplete.value=resp.complete;
    adminPluginsNextCursor.value=resp.nextCursor??null;
    adminPluginsStatus.value=normalized.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedPluginId??'';
    if(wanted){
      const match=normalized.find(i=>i.moduleId===wanted);
      if(match){
        adminPluginSelected.value=match;
      } else {
        // Never auto-substitute another module when requested plugin is gone.
        adminPluginSelected.value=null;
        adminPluginsNotice.value='Запрошенный модуль недоступен в каталоге компании.';
      }
    } else if(adminPluginSelected.value){
      const cur=adminPluginSelected.value;
      const refreshed=normalized.find(i=>i.moduleId===cur.moduleId);
      adminPluginSelected.value=refreshed??null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==adminPluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      adminPluginsItems.value=[];
      adminPluginSelected.value=null;
      adminPluginsCanRead.value=false;
      adminPluginsCanEnable.value=false;
      adminPluginsComplete.value=false;
      adminPluginsNextCursor.value=null;
      adminPluginsNotice.value='';
      adminPluginsStatus.value='forbidden';
      adminPluginsError.value=ORG_PLUGINS_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)adminPluginsSupportRef.value=safeRef(e.requestId);
      return;
    }
    adminPluginsStatus.value='error';
    adminPluginsError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить каталог модулей компании.';
    adminPluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAppend && adminPluginsFocusModuleId.value===''){
      adminPluginsFocusModuleId.value=adminPluginsItems.value[0]?.moduleId??'';
    }
  }finally{
    if(adminPluginsAbort===controller)adminPluginsAbort=null;
  }
}
async function reviewOrgPlugin(moduleId:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!adminPluginsCanRead.value){
    adminPluginsStatus.value='forbidden';
    adminPluginsError.value=ORG_PLUGINS_FORBIDDEN_MESSAGE;
    return;
  }
  const existing=adminPluginsItems.value.find(i=>i.moduleId===moduleId);
  if(!props.api.reviewOrgPlugin){
    if(existing){
      adminPluginSelected.value=existing;
      adminPluginsFocusModuleId.value=moduleId;
      writeOrgAdminRoute({section:'plugins',pluginId:moduleId},'push');
    }
    return;
  }
  const seq=scopeSeq.value;
  const reqSeq=++adminPluginsRequestSeq;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const signal=session.value?.signal;
  try{
    const res=await props.api.reviewOrgPlugin(
      {orgId:org,moduleId,...(existing?{version:existing.version}:{})},
      signal,
    );
    if(signal?.aborted||reqSeq!==adminPluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && res.orgId && res.orgId!==org) || (org && res.module.orgId && res.module.orgId!==org)){
      resetAdminPluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetAdminPluginsState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    const mod=isModuleEpochActive(res.module.moduleId,res.module.generation)?res.module:{
      ...res.module,
      mode:'DISABLED' as const,
      unavailableReason:res.module.unavailableReason||ORG_PLUGINS_DISABLED_MESSAGE,
    };
    adminPluginsItems.value=adminPluginsItems.value.some(i=>i.moduleId===mod.moduleId)
      ? adminPluginsItems.value.map(i=>i.moduleId===mod.moduleId?mod:i)
      : [...adminPluginsItems.value,mod];
    adminPluginSelected.value=mod;
    adminPluginsNotice.value=mod.mode==='DISABLED'?(mod.unavailableReason||ORG_PLUGINS_DISABLED_MESSAGE):'';
    adminPluginsFocusModuleId.value=mod.moduleId;
    writeOrgAdminRoute({section:'plugins',pluginId:mod.moduleId},'push');
  }catch(e){
    if(signal?.aborted||reqSeq!==adminPluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      adminPluginsItems.value=[];
      adminPluginSelected.value=null;
      adminPluginsCanRead.value=false;
      adminPluginsCanEnable.value=false;
      adminPluginsNotice.value='';
      adminPluginsStatus.value='forbidden';
      adminPluginsError.value=ORG_PLUGINS_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)adminPluginsSupportRef.value=safeRef(e.requestId);
      return;
    }
    adminPluginsNotice.value=e instanceof PersonaProblem?e.message:'Не удалось проверить модуль компании.';
    adminPluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    adminPluginsFocusModuleId.value=moduleId;
  }
}
function runOrgPluginAction(moduleId:string){
  const item=adminPluginsItems.value.find(i=>i.moduleId===moduleId)??adminPluginSelected.value;
  if(!item||!isPluginActionAllowed(item)||!isModuleEpochActive(item.moduleId,item.generation)){
    adminPluginsNotice.value=item?.unavailableReason||ORG_PLUGINS_DISABLED_MESSAGE;
    adminPluginsFocusModuleId.value=moduleId;
    return;
  }
  actionResult.value={
    status:'ok',
    receiver:'extension',
    message:`Действие «${item.actionLabel??item.actionId??'review'}» доступно для модуля «${item.title}».`,
  };
  emit('action',item.actionId??'review_module',item.moduleId);
}
function closeOrgPluginDetail(){
  const prevId=adminPluginSelected.value?.moduleId??'';
  adminPluginSelected.value=null;
  writeOrgAdminRoute({section:'plugins',pluginId:''},'replace');
  if(prevId){
    adminPluginsFocusModuleId.value='';
    void nextTick(()=>{
      adminPluginsFocusModuleId.value=prevId;
    });
  }
}
function openOrgPluginsCatalog(){
  if(!adminPluginsCanRead.value||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  void loadOrgPlugins({resetSelected:true});
}
const activeInstallationId=ref(props.installationId??'');
const instancePluginsStatus=ref<InstancePluginsStatus>('idle');
const instancePluginsItems=shallowRef<InstancePluginItem[]>([]);
const instancePluginSelected=shallowRef<InstancePluginItem|null>(null);
const instancePluginsCanReadCatalog=ref(false);
const instancePluginsCanReadVersions=ref(false);
const instancePluginsComplete=ref(false);
const instancePluginsNextCursor=ref<string|null>(null);
const instancePluginsError=ref('');
const instancePluginsSupportRef=ref('');
const instancePluginsNotice=ref('');
const instancePluginsFocusTarget=ref('');
let instancePluginsRequestSeq=0;
let instancePluginsAbort:AbortController|null=null;
function resetInstancePluginsState(clearUrl=false){
  instancePluginsAbort?.abort();
  instancePluginsAbort=null;
  instancePluginsRequestSeq++;
  instancePluginsStatus.value='idle';
  instancePluginsItems.value=[];
  instancePluginSelected.value=null;
  instancePluginsCanReadCatalog.value=false;
  instancePluginsCanReadVersions.value=false;
  instancePluginsComplete.value=false;
  instancePluginsNextCursor.value=null;
  instancePluginsError.value='';
  instancePluginsSupportRef.value='';
  instancePluginsNotice.value='';
  instancePluginsFocusTarget.value='';
  if(clearUrl)writeInstanceAdminRoute({section:'',pkgId:'',instId:''},'replace');
}
async function loadInstancePlugins(opts:{cursor?:string;resetSelected?:boolean;requestedPkgId?:string;requestedInstId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  const reqInst=(opts.requestedInstId??activeInstallationId.value??'').trim();
  if(!props.api.listInstancePlugins){
    instancePluginsStatus.value='unconfigured';
    instancePluginsItems.value=[];
    instancePluginSelected.value=null;
    instancePluginsCanReadCatalog.value=false;
    instancePluginsCanReadVersions.value=false;
    instancePluginsComplete.value=false;
    instancePluginsNextCursor.value=null;
    instancePluginsError.value='';
    instancePluginsSupportRef.value='';
    instancePluginsNotice.value='';
    return;
  }
  instancePluginsAbort?.abort();
  const controller=new AbortController();
  instancePluginsAbort=controller;
  const reqSeq=++instancePluginsRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  instancePluginsStatus.value=isAppend?'loading_more':'loading';
  instancePluginsError.value='';
  instancePluginsSupportRef.value='';
  if(!isAppend){
    instancePluginsNotice.value='';
    if(opts.resetSelected!==false)instancePluginSelected.value=null;
  }
  try{
    const resp=await props.api.listInstancePlugins(
      {
        installationId:reqInst,
        ...(org?{orgId:org}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==instancePluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(activeInstallationId.value && reqInst && reqInst!==activeInstallationId.value)return;
    if(reqInst && resp.installationId && resp.installationId!==reqInst){
      resetInstancePluginsState(false);
      instancePluginsStatus.value='error';
      instancePluginsError.value=INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE;
      return;
    }
    if(resp.items.some(i=>reqInst && i.installationId && i.installationId!==reqInst)){
      resetInstancePluginsState(false);
      instancePluginsStatus.value='error';
      instancePluginsError.value=INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE;
      return;
    }
    if(org && resp.orgId && resp.orgId!==org){
      resetInstancePluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetInstancePluginsState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(!activeInstallationId.value && resp.installationId){
      activeInstallationId.value=resp.installationId;
    }
    instancePluginsCanReadCatalog.value=resp.canReadCatalog;
    instancePluginsCanReadVersions.value=resp.canReadVersions;
    if(!resp.canReadCatalog || !resp.canReadVersions){
      instancePluginsItems.value=[];
      instancePluginSelected.value=null;
      instancePluginsComplete.value=false;
      instancePluginsNextCursor.value=null;
      instancePluginsNotice.value='';
      instancePluginsStatus.value='forbidden';
      instancePluginsError.value=INSTANCE_PLUGINS_FORBIDDEN_MESSAGE;
      writeInstanceAdminRoute({pkgId:''},'replace');
      return;
    }
    const merged=isAppend?mergeInstancePlugins(instancePluginsItems.value,resp.items):[...resp.items];
    instancePluginsItems.value=merged;
    instancePluginsComplete.value=resp.complete;
    instancePluginsNextCursor.value=resp.nextCursor??null;
    instancePluginsStatus.value=merged.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedPkgId??'';
    if(wanted){
      const match=merged.find(i=>i.moduleId===wanted);
      if(match){
        instancePluginSelected.value=match;
      } else {
        // Never auto-substitute another package when requested link target is gone.
        instancePluginSelected.value=null;
        instancePluginsNotice.value=INSTANCE_PLUGINS_MISSING_LINK_MESSAGE;
      }
    } else if(instancePluginSelected.value){
      const cur=instancePluginSelected.value;
      const refreshed=merged.find(i=>i.moduleId===cur.moduleId && i.installationId===cur.installationId);
      instancePluginSelected.value=refreshed??null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==instancePluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      instancePluginsItems.value=[];
      instancePluginSelected.value=null;
      instancePluginsCanReadCatalog.value=false;
      instancePluginsCanReadVersions.value=false;
      instancePluginsComplete.value=false;
      instancePluginsNextCursor.value=null;
      instancePluginsNotice.value='';
      instancePluginsStatus.value='forbidden';
      instancePluginsError.value=INSTANCE_PLUGINS_FORBIDDEN_MESSAGE;
      instancePluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      writeInstanceAdminRoute({pkgId:''},'replace');
      return;
    }
    instancePluginsStatus.value='error';
    instancePluginsError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить зависимости пакетов установки.';
    instancePluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    instancePluginsFocusTarget.value='';
    void nextTick(()=>{
      instancePluginsFocusTarget.value=isAppend?'__load_more__':'__reload__';
    });
  }finally{
    if(instancePluginsAbort===controller)instancePluginsAbort=null;
  }
}
async function checkInstancePluginCompatibility(moduleId:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!instancePluginsCanReadCatalog.value || !instancePluginsCanReadVersions.value){
    instancePluginsItems.value=[];
    instancePluginSelected.value=null;
    instancePluginsNotice.value='';
    instancePluginsStatus.value='forbidden';
    instancePluginsError.value=INSTANCE_PLUGINS_FORBIDDEN_MESSAGE;
    return;
  }
  const existing=instancePluginsItems.value.find(i=>i.moduleId===moduleId);
  const reqInst=existing?.installationId||activeInstallationId.value;
  if(!props.api.checkInstancePluginCompatibility){
    if(existing){
      instancePluginSelected.value=existing;
      instancePluginsFocusTarget.value=moduleId;
      writeInstanceAdminRoute({section:'plugins',pkgId:moduleId,...(reqInst?{instId:reqInst}:{})},'push');
    }
    return;
  }
  const seq=scopeSeq.value;
  const reqSeq=++instancePluginsRequestSeq;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const signal=session.value?.signal;
  try{
    const res=await props.api.checkInstancePluginCompatibility(
      {
        installationId:reqInst,
        moduleId,
        ...(existing?{version:existing.version}:{}),
        ...(org?{orgId:org}:{}),
      },
      signal,
    );
    if(signal?.aborted||reqSeq!==instancePluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(activeInstallationId.value && reqInst && reqInst!==activeInstallationId.value)return;
    if(reqInst && ((res.installationId && res.installationId!==reqInst) || (res.plugin.installationId && res.plugin.installationId!==reqInst))){
      resetInstancePluginsState(false);
      instancePluginsStatus.value='error';
      instancePluginsError.value=INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE;
      return;
    }
    if(org && res.orgId && res.orgId!==org){
      resetInstancePluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetInstancePluginsState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    const plugin=res.plugin;
    instancePluginsItems.value=instancePluginsItems.value.some(i=>i.moduleId===plugin.moduleId && i.installationId===plugin.installationId)
      ? instancePluginsItems.value.map(i=>i.moduleId===plugin.moduleId && i.installationId===plugin.installationId?plugin:i)
      : [...instancePluginsItems.value,plugin];
    instancePluginSelected.value=plugin;
    instancePluginsNotice.value='';
    instancePluginsFocusTarget.value=moduleId;
    writeInstanceAdminRoute({section:'plugins',pkgId:plugin.moduleId,...(plugin.installationId?{instId:plugin.installationId}:{})},'push');
  }catch(e){
    if(signal?.aborted||reqSeq!==instancePluginsRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      instancePluginsItems.value=[];
      instancePluginSelected.value=null;
      instancePluginsCanReadCatalog.value=false;
      instancePluginsCanReadVersions.value=false;
      instancePluginsComplete.value=false;
      instancePluginsNextCursor.value=null;
      instancePluginsNotice.value='';
      instancePluginsStatus.value='forbidden';
      instancePluginsError.value=INSTANCE_PLUGINS_FORBIDDEN_MESSAGE;
      instancePluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      writeInstanceAdminRoute({pkgId:''},'replace');
      return;
    }
    instancePluginsNotice.value=e instanceof PersonaProblem?e.message:'Не удалось проверить совместимость пакета.';
    instancePluginsSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    instancePluginsFocusTarget.value='';
    void nextTick(()=>{
      instancePluginsFocusTarget.value=moduleId;
    });
  }
}
function closeInstancePluginDetail(){
  const prevId=instancePluginSelected.value?.moduleId??'';
  instancePluginSelected.value=null;
  writeInstanceAdminRoute({section:'plugins',pkgId:''},'replace');
  if(prevId){
    instancePluginsFocusTarget.value='';
    void nextTick(()=>{
      instancePluginsFocusTarget.value=prevId;
    });
  }
}
function chooseInstancePackage(){
  if(!instancePluginsCanReadCatalog.value||!instancePluginsCanReadVersions.value||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  void loadInstancePlugins({resetSelected:true});
}
const wmsStockStatus=ref<WarehouseStockStatus>('idle');
const wmsDirectionId=ref('');
const wmsWarehouseId=ref('');
const wmsAllowedWarehouses=shallowRef<{id:string;label:string}[]>([]);
const wmsStockItems=shallowRef<WarehouseStockLot[]>([]);
const wmsSelectedLot=shallowRef<WarehouseStockLot|null>(null);
const wmsMovesStatus=ref<WarehouseStockStatus>('idle');
const wmsMoves=shallowRef<StockLotMove[]>([]);
const wmsMovesComplete=ref(false);
const wmsMovesNextCursor=ref<string|null>(null);
const wmsMovesOpeningQty=ref('');
const wmsMovesOpeningCost=shallowRef<{minor:string;currency:string}|null>(null);
const wmsReconciliation=shallowRef<LotReconciliation|null>(null);
const wmsCanReadStock=ref(false);
const wmsCanReadBasis=ref(false);
const wmsStockComplete=ref(false);
const wmsStockNextCursor=ref<string|null>(null);
const wmsStockError=ref('');
const wmsStockSupportRef=ref('');
const wmsMovesError=ref('');
const wmsMovesSupportRef=ref('');
const wmsStockNotice=ref('');
const wmsFocusLotId=ref('');
let wmsStockRequestSeq=0;
let wmsMovesRequestSeq=0;
let wmsStockAbort:AbortController|null=null;
let wmsMovesAbort:AbortController|null=null;
function clearWarehouseMovesState(){
  wmsMovesAbort?.abort();
  wmsMovesAbort=null;
  wmsMovesRequestSeq++;
  wmsMovesStatus.value='idle';
  wmsMoves.value=[];
  wmsMovesComplete.value=false;
  wmsMovesNextCursor.value=null;
  wmsMovesOpeningQty.value='';
  wmsMovesOpeningCost.value=null;
  wmsReconciliation.value=null;
  wmsCanReadBasis.value=false;
  wmsMovesError.value='';
  wmsMovesSupportRef.value='';
}
function resetWarehouseStockState(clearUrl=false){
  wmsStockAbort?.abort();
  wmsStockAbort=null;
  wmsStockRequestSeq++;
  clearWarehouseMovesState();
  wmsStockStatus.value='idle';
  wmsAllowedWarehouses.value=[];
  wmsStockItems.value=[];
  wmsSelectedLot.value=null;
  wmsCanReadStock.value=false;
  wmsStockComplete.value=false;
  wmsStockNextCursor.value=null;
  wmsStockError.value='';
  wmsStockSupportRef.value='';
  wmsStockNotice.value='';
  wmsFocusLotId.value='';
  if(clearUrl)writeWarehouseStockRoute({section:'',directionId:'',warehouseId:'',lotId:''},'replace');
}
function selectWarehouseFilter(nextWh:string){
  wmsWarehouseId.value=nextWh;
  clearWarehouseMovesState();
  wmsSelectedLot.value=null;
  writeWarehouseStockRoute({
    section:'stock',
    ...(wmsDirectionId.value?{directionId:wmsDirectionId.value}:{}),
    warehouseId:nextWh,
    lotId:'',
  },'push');
  void loadWarehouseStock({resetSelected:true});
}
async function loadWarehouseStock(opts:{cursor?:string;resetSelected?:boolean;requestedLotId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='warehouse_marketplace')return;
  if(!props.api.listWarehouseStock){
    wmsStockStatus.value='unconfigured';
    wmsStockItems.value=[];
    wmsSelectedLot.value=null;
    clearWarehouseMovesState();
    wmsCanReadStock.value=false;
    wmsStockComplete.value=false;
    wmsStockNextCursor.value=null;
    wmsStockError.value='';
    wmsStockSupportRef.value='';
    return;
  }
  wmsStockAbort?.abort();
  const controller=new AbortController();
  wmsStockAbort=controller;
  const reqSeq=++wmsStockRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const dir=wmsDirectionId.value||'dir_default';
  const wh=wmsWarehouseId.value;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  wmsStockStatus.value=isAppend?'loading_more':'loading';
  wmsStockError.value='';
  wmsStockSupportRef.value='';
  if(!isAppend){
    wmsStockNotice.value='';
    if(opts.resetSelected!==false){
      wmsSelectedLot.value=null;
      clearWarehouseMovesState();
    }
  }
  try{
    const resp=await props.api.listWarehouseStock(
      {
        orgId:org,
        directionId:dir,
        ...(wh?{warehouseId:wh}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==wmsStockRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||dir!==(wmsDirectionId.value||'dir_default')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetWarehouseStockState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetWarehouseStockState(true);
      lockProtectedView(WAREHOUSE_STOCK_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(resp.directionId && resp.directionId!==dir){
      wmsStockItems.value=[];
      wmsSelectedLot.value=null;
      clearWarehouseMovesState();
      wmsStockStatus.value='error';
      wmsStockError.value=WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE;
      return;
    }
    if(resp.items.some(i=>i.directionId && i.directionId!==dir)){
      wmsStockItems.value=[];
      wmsSelectedLot.value=null;
      clearWarehouseMovesState();
      wmsStockStatus.value='error';
      wmsStockError.value=WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE;
      return;
    }
    wmsCanReadStock.value=resp.canReadStock;
    wmsAllowedWarehouses.value=[...resp.allowedWarehouses];
    if(!resp.canReadStock){
      wmsStockItems.value=[];
      wmsSelectedLot.value=null;
      clearWarehouseMovesState();
      wmsStockComplete.value=false;
      wmsStockNextCursor.value=null;
      wmsStockStatus.value='forbidden';
      wmsStockError.value=WAREHOUSE_STOCK_FORBIDDEN_MESSAGE;
      return;
    }
    const merged=isAppend?mergeStockLots(wmsStockItems.value,resp.items):[...resp.items];
    wmsStockItems.value=merged;
    wmsStockComplete.value=resp.complete;
    wmsStockNextCursor.value=resp.nextCursor??null;
    wmsStockStatus.value=merged.length===0?'empty':'ok';
    const wantLot=opts.requestedLotId??'';
    if(wantLot){
      const match=merged.find(i=>i.lotId===wantLot);
      if(match){
        void openStockLotMoves(match.lotId);
      } else if(resp.complete){
        wmsStockNotice.value='Выбранная партия недоступна в текущем складе или направлении.';
        writeWarehouseStockRoute({lotId:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==wmsStockRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const status=isHttp?e.status:0;
    wmsStockItems.value=[];
    wmsSelectedLot.value=null;
    clearWarehouseMovesState();
    wmsStockComplete.value=false;
    wmsStockNextCursor.value=null;
    wmsStockSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(status===401||status===403){
      wmsCanReadStock.value=false;
      wmsStockStatus.value='forbidden';
      wmsStockError.value=WAREHOUSE_STOCK_FORBIDDEN_MESSAGE;
    } else {
      wmsStockStatus.value='error';
      wmsStockError.value='Не удалось загрузить остатки склада. Повторите чтение.';
    }
  }
}
async function openStockLotMoves(lotId:string){
  const lot=wmsStockItems.value.find(i=>i.lotId===lotId);
  if(!lot||!wmsCanReadStock.value||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  wmsSelectedLot.value=lot;
  clearWarehouseMovesState();
  writeWarehouseStockRoute({
    section:'stock',
    directionId:lot.directionId,
    warehouseId:lot.warehouseId,
    lotId:lot.lotId,
  },'push');
  await loadStockLotMovesPage(lot.lotId);
}
async function loadStockLotMovesPage(lotId:string,opts:{cursor?:string}={}){
  const lot=wmsSelectedLot.value;
  if(!lot||lot.lotId!==lotId||!props.api.listStockLotMoves||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  wmsMovesAbort?.abort();
  const controller=new AbortController();
  wmsMovesAbort=controller;
  const reqSeq=++wmsMovesRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const dir=wmsDirectionId.value||lot.directionId;
  const wh=lot.warehouseId;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  wmsMovesStatus.value=isAppend?'loading_more':'loading';
  wmsMovesError.value='';
  wmsMovesSupportRef.value='';
  try{
    const resp=await props.api.listStockLotMoves(
      {
        orgId:org,
        directionId:dir,
        warehouseId:wh,
        lotId,
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==wmsMovesRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||dir!==(wmsDirectionId.value||lot.directionId)||wmsSelectedLot.value?.lotId!==lotId||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.moves.some(m=>org && m.orgId && m.orgId!==org)){
      resetWarehouseStockState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetWarehouseStockState(true);
      lockProtectedView(WAREHOUSE_STOCK_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if((resp.directionId && resp.directionId!==dir) || (resp.warehouseId && resp.warehouseId!==wh) || resp.moves.some(m=>(m.directionId && m.directionId!==dir)||(m.warehouseId && m.warehouseId!==wh))){
      wmsMoves.value=[];
      wmsReconciliation.value=null;
      wmsMovesComplete.value=false;
      wmsMovesNextCursor.value=null;
      wmsMovesStatus.value='error';
      wmsMovesError.value=WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE;
      return;
    }
    if(!resp.canReadStock || !resp.canReadBasis){
      wmsMoves.value=[];
      wmsReconciliation.value=null;
      wmsMovesComplete.value=false;
      wmsMovesNextCursor.value=null;
      wmsCanReadBasis.value=false;
      wmsMovesStatus.value='forbidden';
      wmsMovesError.value=WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE;
      return;
    }
    wmsCanReadBasis.value=true;
    const merged=isAppend?mergeStockMoves(wmsMoves.value,resp.moves):[...resp.moves];
    wmsMoves.value=merged;
    wmsMovesOpeningQty.value=resp.openingQtyMicro;
    wmsMovesOpeningCost.value=resp.openingCost;
    wmsMovesComplete.value=resp.complete;
    wmsMovesNextCursor.value=resp.nextCursor??null;
    wmsReconciliation.value=computeLotReconciliation(
      resp.openingQtyMicro,
      resp.openingCost,
      merged,
      resp.complete,
    );
    wmsMovesStatus.value='ok';
  }catch(e){
    if(controller.signal.aborted||reqSeq!==wmsMovesRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||wmsSelectedLot.value?.lotId!==lotId||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const status=isHttp?e.status:0;
    wmsMoves.value=[];
    wmsReconciliation.value=null;
    wmsMovesComplete.value=false;
    wmsMovesNextCursor.value=null;
    wmsMovesSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(status===401||status===403){
      wmsCanReadBasis.value=false;
      wmsMovesStatus.value='forbidden';
      wmsMovesError.value=WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE;
    } else {
      wmsMovesStatus.value='error';
      wmsMovesError.value='Не удалось загрузить движения партии. Повторите чтение.';
    }
  }
}
function closeStockLotMoves(){
  const prevId=wmsSelectedLot.value?.lotId??'';
  clearWarehouseMovesState();
  wmsSelectedLot.value=null;
  writeWarehouseStockRoute({section:'stock',lotId:''},'replace');
  if(prevId){
    wmsFocusLotId.value='';
    void nextTick(()=>{
      wmsFocusLotId.value=prevId;
    });
  }
}
const wmsSellerStatus=ref<SellerReportStatus>('idle');
const wmsCabinetId=ref('');
const wmsAllowedCabinets=shallowRef<{id:string;label:string}[]>([]);
const wmsSellerItems=shallowRef<SellerReportListItem[]>([]);
const wmsSelectedReport=shallowRef<SellerReportSummary|null>(null);
const wmsSellerDetailStatus=ref<SellerReportStatus>('idle');
const wmsSellerDetailView=ref<'report'|'payout'>('report');
const wmsSellerReconciliation=shallowRef<SellerReportReconciliation|null>(null);
const wmsSellerCanRead=ref(false);
const wmsSellerCanIngestStage=ref(false);
const wmsSellerCanPost=ref(false);
const wmsSellerComplete=ref(false);
const wmsSellerNextCursor=ref<string|null>(null);
const wmsSellerError=ref('');
const wmsSellerSupportRef=ref('');
const wmsSellerDetailError=ref('');
const wmsSellerDetailSupportRef=ref('');
const wmsSellerNotice=ref('');
const wmsSellerFocusReportId=ref('');
let wmsSellerRequestSeq=0;
let wmsSellerDetailSeq=0;
let wmsSellerAbort:AbortController|null=null;
let wmsSellerDetailAbort:AbortController|null=null;
function clearSellerDetailState(){
  wmsSellerDetailAbort?.abort();
  wmsSellerDetailAbort=null;
  wmsSellerDetailSeq++;
  wmsSellerDetailStatus.value='idle';
  wmsSelectedReport.value=null;
  wmsSellerReconciliation.value=null;
  wmsSellerDetailError.value='';
  wmsSellerDetailSupportRef.value='';
}
function resetWarehouseSellersState(clearUrl=false){
  wmsSellerAbort?.abort();
  wmsSellerAbort=null;
  wmsSellerRequestSeq++;
  clearSellerDetailState();
  wmsSellerStatus.value='idle';
  wmsAllowedCabinets.value=[];
  wmsSellerItems.value=[];
  wmsSellerDetailView.value='report';
  wmsSellerCanRead.value=false;
  wmsSellerCanIngestStage.value=false;
  wmsSellerCanPost.value=false;
  wmsSellerComplete.value=false;
  wmsSellerNextCursor.value=null;
  wmsSellerError.value='';
  wmsSellerSupportRef.value='';
  wmsSellerNotice.value='';
  wmsSellerFocusReportId.value='';
  if(clearUrl)writeWarehouseSellersRoute({section:'',cabinetId:'',reportId:'',view:''},'replace');
}
function selectSellerCabinet(nextCab:string){
  wmsCabinetId.value=nextCab;
  clearSellerDetailState();
  writeWarehouseSellersRoute({section:'sellers',cabinetId:nextCab,reportId:'',view:'report'},'push');
  void loadSellerReports({resetSelected:true});
}
function switchSellerDetailView(view:'report'|'payout'){
  wmsSellerDetailView.value=view;
  if(wmsSelectedReport.value){
    writeWarehouseSellersRoute({
      section:'sellers',
      cabinetId:wmsSelectedReport.value.cabinetId,
      reportId:wmsSelectedReport.value.externalReportId,
      view,
    },'push');
  }
}
async function loadSellerReports(opts:{cursor?:string;resetSelected?:boolean;requestedCabinetId?:string;requestedReportId?:string;requestedView?:'report'|'payout'}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='warehouse_marketplace')return;
  if(!props.api.listSellerReports){
    wmsSellerStatus.value='unconfigured';
    wmsSellerItems.value=[];
    clearSellerDetailState();
    wmsSellerCanRead.value=false;
    wmsSellerCanIngestStage.value=false;
    wmsSellerCanPost.value=false;
    wmsSellerComplete.value=false;
    wmsSellerNextCursor.value=null;
    wmsSellerError.value='';
    wmsSellerSupportRef.value='';
    return;
  }
  wmsSellerAbort?.abort();
  const controller=new AbortController();
  wmsSellerAbort=controller;
  const reqSeq=++wmsSellerRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const cab=opts.requestedCabinetId??wmsCabinetId.value;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  wmsSellerStatus.value=isAppend?'loading_more':'loading';
  wmsSellerError.value='';
  wmsSellerSupportRef.value='';
  if(!isAppend){
    wmsSellerNotice.value='';
    if(opts.resetSelected!==false)clearSellerDetailState();
  }
  try{
    const resp=await props.api.listSellerReports(
      {
        orgId:org,
        ...(cab?{cabinetId:cab}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==wmsSellerRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetWarehouseSellersState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetWarehouseSellersState(true);
      lockProtectedView(WAREHOUSE_SELLERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    wmsSellerCanRead.value=resp.canRead;
    wmsSellerCanIngestStage.value=resp.canIngestStage;
    wmsSellerCanPost.value=resp.canPost;
    wmsAllowedCabinets.value=[...resp.allowedCabinets];
    if(!resp.canRead){
      wmsSellerItems.value=[];
      clearSellerDetailState();
      wmsSellerComplete.value=false;
      wmsSellerNextCursor.value=null;
      wmsSellerStatus.value='forbidden';
      wmsSellerError.value=WAREHOUSE_SELLERS_FORBIDDEN_MESSAGE;
      return;
    }
    const merged=isAppend?mergeSellerReports(wmsSellerItems.value,resp.items):[...resp.items];
    wmsSellerItems.value=merged;
    wmsSellerComplete.value=resp.complete;
    wmsSellerNextCursor.value=resp.nextCursor??null;
    wmsSellerStatus.value=merged.length===0?'empty':'ok';
    const wantRep=opts.requestedReportId??'';
    if(wantRep){
      const match=merged.find(i=>i.externalReportId===wantRep && (!cab || i.cabinetId===cab));
      if(match){
        wmsSellerDetailView.value=opts.requestedView??'report';
        void loadSellerReportDetail(match.cabinetId,match.externalReportId);
      } else if(resp.complete){
        wmsSellerNotice.value='Выбранный отчёт недоступен в текущем кабинете.';
        writeWarehouseSellersRoute({reportId:'',view:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==wmsSellerRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const status=isHttp?e.status:0;
    wmsSellerItems.value=[];
    clearSellerDetailState();
    wmsSellerComplete.value=false;
    wmsSellerNextCursor.value=null;
    wmsSellerSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(status===401||status===403){
      wmsSellerCanRead.value=false;
      wmsSellerStatus.value='forbidden';
      wmsSellerError.value=WAREHOUSE_SELLERS_FORBIDDEN_MESSAGE;
    } else {
      wmsSellerStatus.value='error';
      wmsSellerError.value='Не удалось загрузить отчёты продавца. Повторите чтение.';
    }
  }
}
async function openSellerReport(item:SellerReportListItem){
  if(!wmsSellerCanRead.value||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  clearSellerDetailState();
  wmsSellerDetailView.value='report';
  writeWarehouseSellersRoute({
    section:'sellers',
    cabinetId:item.cabinetId,
    reportId:item.externalReportId,
    view:'report',
  },'push');
  await loadSellerReportDetail(item.cabinetId,item.externalReportId);
}
async function loadSellerReportDetail(cabinetId:string,externalReportId:string,opts:{cursor?:string}={}){
  if(!props.api.readSellerReport||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  wmsSellerDetailAbort?.abort();
  const controller=new AbortController();
  wmsSellerDetailAbort=controller;
  const reqSeq=++wmsSellerDetailSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  wmsSellerDetailStatus.value=isAppend?'loading_more':'loading';
  wmsSellerDetailError.value='';
  wmsSellerDetailSupportRef.value='';
  try{
    const resp=await props.api.readSellerReport(
      {
        orgId:org,
        cabinetId,
        externalReportId,
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:50,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==wmsSellerDetailSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(org && resp.orgId && resp.orgId!==org){
      resetWarehouseSellersState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetWarehouseSellersState(true);
      lockProtectedView(WAREHOUSE_SELLERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(resp.cabinetId && resp.cabinetId!==cabinetId){
      wmsSelectedReport.value=null;
      wmsSellerReconciliation.value=null;
      wmsSellerDetailStatus.value='error';
      wmsSellerDetailError.value=WAREHOUSE_SELLERS_DIRECTION_MISMATCH_MESSAGE;
      return;
    }
    if(!resp.canRead){
      wmsSelectedReport.value=null;
      wmsSellerReconciliation.value=null;
      wmsSellerDetailStatus.value='forbidden';
      wmsSellerDetailError.value=WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE;
      return;
    }
    const prev=isAppend && wmsSelectedReport.value?.externalReportId===externalReportId
      ? wmsSelectedReport.value.lines
      : [];
    const merged:SellerReportSummary={
      ...resp,
      lines:isAppend?mergeSellerLines(prev,resp.lines):[...resp.lines],
    };
    wmsSelectedReport.value=merged;
    wmsSellerCanIngestStage.value=merged.canIngestStage;
    wmsSellerCanPost.value=merged.canPost;
    wmsSellerReconciliation.value=computeSellerReconciliation(merged);
    wmsSellerDetailStatus.value='ok';
  }catch(e){
    if(controller.signal.aborted||reqSeq!==wmsSellerDetailSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const status=isHttp?e.status:0;
    wmsSelectedReport.value=null;
    wmsSellerReconciliation.value=null;
    wmsSellerDetailSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(status===401||status===403){
      wmsSellerDetailStatus.value='forbidden';
      wmsSellerDetailError.value=WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE;
    } else {
      wmsSellerDetailStatus.value='error';
      wmsSellerDetailError.value='Не удалось прочитать отчёт площадки. Повторите попытку.';
    }
  }
}
function closeSellerReport(){
  const prevId=wmsSelectedReport.value?.externalReportId??'';
  clearSellerDetailState();
  wmsSellerDetailView.value='report';
  writeWarehouseSellersRoute({section:'sellers',cabinetId:wmsCabinetId.value,reportId:'',view:''},'replace');
  if(prevId){
    wmsSellerFocusReportId.value='';
    void nextTick(()=>{
      wmsSellerFocusReportId.value=prevId;
    });
  }
}
const adminStudioStatus=ref<OrgStudioStatus>('idle');
const adminStudioItems=shallowRef<OrgStudioSandboxItem[]>([]);
const adminStudioOpened=shallowRef<OrgStudioSandboxItem|null>(null);
const adminStudioCanRead=ref(false);
const adminStudioCanEdit=ref(false);
const adminStudioCanPublish=ref(false);
const adminStudioCanChooseSample=ref(false);
const adminStudioComplete=ref(false);
const adminStudioNextCursor=ref<string|null>(null);
const adminStudioError=ref('');
const adminStudioSupportRef=ref('');
const adminStudioNotice=ref('');
const adminStudioFocusProjectId=ref('');
let adminStudioRequestSeq=0;
let adminStudioAbort:AbortController|null=null;
function resetAdminStudioState(clearUrl=false){
  adminStudioAbort?.abort();
  adminStudioAbort=null;
  adminStudioRequestSeq++;
  adminStudioStatus.value='idle';
  adminStudioItems.value=[];
  adminStudioOpened.value=null;
  adminStudioCanRead.value=false;
  adminStudioCanEdit.value=false;
  adminStudioCanPublish.value=false;
  adminStudioCanChooseSample.value=false;
  adminStudioComplete.value=false;
  adminStudioNextCursor.value=null;
  adminStudioError.value='';
  adminStudioSupportRef.value='';
  adminStudioNotice.value='';
  adminStudioFocusProjectId.value='';
  if(clearUrl)writeOrgStudioRoute({sandboxId:''},'replace');
}
async function loadOrgSandboxes(opts:{cursor?:string;resetOpened?:boolean;requestedSandboxId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!props.api.listOrgSandboxes){
    adminStudioStatus.value='unconfigured';
    adminStudioItems.value=[];
    adminStudioOpened.value=null;
    adminStudioCanRead.value=false;
    adminStudioCanEdit.value=false;
    adminStudioCanPublish.value=false;
    adminStudioCanChooseSample.value=false;
    adminStudioComplete.value=false;
    adminStudioNextCursor.value=null;
    adminStudioError.value='';
    adminStudioSupportRef.value='';
    return;
  }
  adminStudioAbort?.abort();
  const controller=new AbortController();
  adminStudioAbort=controller;
  const reqSeq=++adminStudioRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  adminStudioStatus.value=isAppend?'loading_more':'loading';
  adminStudioError.value='';
  adminStudioSupportRef.value='';
  if(!isAppend){
    adminStudioNotice.value='';
    if(opts.resetOpened!==false)adminStudioOpened.value=null;
  }
  try{
    const resp=await props.api.listOrgSandboxes(
      {orgId:org,...(opts.cursor?{cursor:opts.cursor}:{}),limit:20},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==adminStudioRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetAdminStudioState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetAdminStudioState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    adminStudioCanRead.value=resp.canReadStudio;
    adminStudioCanEdit.value=resp.canEditSandbox;
    adminStudioCanPublish.value=resp.canPublishProd;
    adminStudioCanChooseSample.value=resp.canChooseSample;
    if(!resp.canReadStudio){
      adminStudioItems.value=[];
      adminStudioOpened.value=null;
      adminStudioComplete.value=false;
      adminStudioNextCursor.value=null;
      adminStudioStatus.value='forbidden';
      adminStudioError.value=ORG_STUDIO_FORBIDDEN_MESSAGE;
      return;
    }
    const merged=isAppend?mergeOrgSandboxes(adminStudioItems.value,resp.items):[...resp.items];
    adminStudioItems.value=merged;
    adminStudioComplete.value=resp.complete;
    adminStudioNextCursor.value=resp.nextCursor??null;
    adminStudioStatus.value=merged.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedSandboxId??'';
    if(wanted){
      if(wanted===org){
        adminStudioOpened.value=null;
        adminStudioNotice.value=ORG_STUDIO_PROD_REFUSED_MESSAGE;
        writeOrgStudioRoute({sandboxId:''},'replace');
      } else {
        const match=merged.find(i=>i.projectId===wanted);
        if(match && isIsolatedSandboxTarget(match,org)){
          adminStudioOpened.value=match;
        } else if(match && (!match.isSandbox || match.sandboxOrgId===org)){
          adminStudioOpened.value=null;
          adminStudioNotice.value=ORG_STUDIO_PROD_REFUSED_MESSAGE;
          writeOrgStudioRoute({sandboxId:''},'replace');
        } else {
          // Never auto-substitute another project when requested sandbox is gone or revoked.
          adminStudioOpened.value=null;
          adminStudioNotice.value=ORG_STUDIO_REVOKED_MESSAGE;
          writeOrgStudioRoute({sandboxId:''},'replace');
        }
      }
    } else if(adminStudioOpened.value){
      const cur=adminStudioOpened.value;
      const refreshed=merged.find(i=>i.projectId===cur.projectId);
      adminStudioOpened.value=refreshed && isIsolatedSandboxTarget(refreshed,org)?refreshed:null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==adminStudioRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      adminStudioItems.value=[];
      adminStudioOpened.value=null;
      adminStudioCanRead.value=false;
      adminStudioCanEdit.value=false;
      adminStudioCanPublish.value=false;
      adminStudioCanChooseSample.value=false;
      adminStudioComplete.value=false;
      adminStudioNextCursor.value=null;
      adminStudioNotice.value='';
      adminStudioStatus.value='forbidden';
      adminStudioError.value=ORG_STUDIO_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)adminStudioSupportRef.value=safeRef(e.requestId);
      return;
    }
    adminStudioStatus.value='error';
    adminStudioError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить список песочниц.';
    adminStudioSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAppend && adminStudioFocusProjectId.value===''){
      adminStudioFocusProjectId.value=adminStudioItems.value[0]?.projectId??'';
    }
  }finally{
    if(adminStudioAbort===controller)adminStudioAbort=null;
  }
}
async function openOrgSandbox(projectId:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!adminStudioCanRead.value){
    adminStudioStatus.value='forbidden';
    adminStudioError.value=ORG_STUDIO_FORBIDDEN_MESSAGE;
    return;
  }
  const org=activeOrg.value;
  if(projectId===org){
    adminStudioOpened.value=null;
    adminStudioNotice.value=ORG_STUDIO_PROD_REFUSED_MESSAGE;
    writeOrgStudioRoute({sandboxId:''},'replace');
    return;
  }
  const existing=adminStudioItems.value.find(i=>i.projectId===projectId);
  if(existing && (!existing.isSandbox || (org && existing.sandboxOrgId===org))){
    adminStudioOpened.value=null;
    adminStudioNotice.value=ORG_STUDIO_PROD_REFUSED_MESSAGE;
    writeOrgStudioRoute({sandboxId:''},'replace');
    return;
  }
  if(!props.api.openOrgSandbox){
    if(existing && isIsolatedSandboxTarget(existing,org)){
      adminStudioOpened.value=existing;
      adminStudioFocusProjectId.value=projectId;
      writeOrgStudioRoute({sandboxId:projectId},'push');
    } else {
      adminStudioOpened.value=null;
      adminStudioNotice.value=ORG_STUDIO_REVOKED_MESSAGE;
    }
    return;
  }
  const seq=scopeSeq.value;
  const reqSeq=++adminStudioRequestSeq;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const signal=session.value?.signal;
  try{
    const res=await props.api.openOrgSandbox(
      {
        orgId:org,
        projectId,
        ...(existing?{version:existing.version,sandboxOrgId:existing.sandboxOrgId}:{}),
      },
      signal,
    );
    if(signal?.aborted||reqSeq!==adminStudioRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && res.orgId && res.orgId!==org) || (org && res.sandbox.orgId && res.sandbox.orgId!==org)){
      resetAdminStudioState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetAdminStudioState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(!res.sandbox.isSandbox || (org && res.sandbox.sandboxOrgId===org)){
      adminStudioOpened.value=null;
      adminStudioNotice.value=ORG_STUDIO_PROD_REFUSED_MESSAGE;
      writeOrgStudioRoute({sandboxId:''},'replace');
      return;
    }
    if(!isIsolatedSandboxTarget(res.sandbox,org)){
      adminStudioOpened.value=null;
      adminStudioNotice.value=res.sandbox.unavailableReason||ORG_STUDIO_REVOKED_MESSAGE;
      if(typeof res.sampleFallbackAllowed==='boolean')adminStudioCanChooseSample.value=res.sampleFallbackAllowed;
      writeOrgStudioRoute({sandboxId:''},'replace');
      return;
    }
    adminStudioItems.value=adminStudioItems.value.some(i=>i.projectId===res.sandbox.projectId)
      ? adminStudioItems.value.map(i=>i.projectId===res.sandbox.projectId?res.sandbox:i)
      : [...adminStudioItems.value,res.sandbox];
    adminStudioOpened.value=res.sandbox;
    adminStudioNotice.value='';
    adminStudioFocusProjectId.value=res.sandbox.projectId;
    writeOrgStudioRoute({sandboxId:res.sandbox.projectId},'push');
  }catch(e){
    if(signal?.aborted||reqSeq!==adminStudioRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      adminStudioOpened.value=null;
      adminStudioNotice.value=ORG_STUDIO_REVOKED_MESSAGE;
      adminStudioItems.value=adminStudioItems.value.filter(i=>i.projectId!==projectId);
      if(e instanceof PersonaProblem)adminStudioSupportRef.value=safeRef(e.requestId);
      writeOrgStudioRoute({sandboxId:''},'replace');
      return;
    }
    adminStudioNotice.value=e instanceof PersonaProblem?e.message:'Не удалось открыть песочницу.';
    adminStudioSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
  }
}
function closeOrgSandbox(){
  const prev=adminStudioOpened.value?.projectId??'';
  adminStudioOpened.value=null;
  writeOrgStudioRoute({sandboxId:''},'replace');
  if(prev){
    adminStudioFocusProjectId.value='';
    void nextTick(()=>{
      adminStudioFocusProjectId.value=prev;
    });
  }
}
function chooseOrgStudioSample(){
  if(!adminStudioCanChooseSample.value||!adminStudioCanRead.value||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  adminStudioNotice.value='';
  void loadOrgSandboxes({resetOpened:true});
}
function isModuleEpochActive(moduleId:string,expectedVersion?:number):boolean {
  const reg=registry.value as unknown as {isModuleActive?:(id:string,ver?:number)=>boolean};
  return typeof reg.isModuleActive==='function'?reg.isModuleActive(moduleId,expectedVersion):true;
}
function openGlobalPalette(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!page.value)return;
  if(panel.value)closePanel(false);
  helpOpen.value=false;
  paletteOpen.value=true;
  paletteFocusTargetKey.value=paletteSelectedKey.value;
}
function closeGlobalPalette(){
  paletteOpen.value=false;
  paletteFocusTargetKey.value='';
  void nextTick(()=>shellRoot.value?.querySelector<HTMLButtonElement>('[data-af-global-search-toggle]')?.focus());
}
function returnToGlobalPalette(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!page.value)return;
  paletteOpen.value=true;
  paletteReturnActive.value=false;
  paletteFocusTargetKey.value=paletteSelectedKey.value;
}
async function runGlobalSearch(queryOverride?:string,cursorOverride?:string,preserveError=false){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!page.value||!active.value)return;
  const query=queryOverride!==undefined?queryOverride:paletteQuery.value;
  paletteQuery.value=query;
  paletteAbort?.abort();
  const ctrl=new AbortController();
  paletteAbort=ctrl;
  const reqSeq=++paletteRequestSeq;
  const ctxEpoch=paletteContextEpoch;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const allowedRoles=choices.value.map(c=>c.role);
  const allowedSections=active.value.navSections??[];
  const signal=session.value?.signal?AbortSignal.any([session.value.signal,ctrl.signal]):ctrl.signal;
  if(!preserveError){
    paletteStatus.value='loading';
    paletteError.value='';
    paletteSupportRef.value='';
  }
  if(!cursorOverride){
    paletteItems.value=[];
    paletteNextCursor.value=null;
    paletteSelectedKey.value='';
  }
  try{
    const res=props.api.searchV1
      ? await props.api.searchV1({schemaVersion:SEARCH_SCHEMA_V1,query,limit:3,...(cursorOverride?{cursor:cursorOverride}:{})},signal)
      : parseSearchV1Response({items:await props.api.search(query)},role);
    if(signal.aborted||reqSeq!==paletteRequestSeq||ctxEpoch!==paletteContextEpoch||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(res.scope){
      if((res.scope.orgId&&org&&res.scope.orgId!==org)||(res.scope.role&&role&&res.scope.role!==role)||(res.scope.permissionsVersion&&perms&&res.scope.permissionsVersion!==perms)){
        return;
      }
      paletteScope.value=res.scope;
    }
    if(res.status==='forbidden'){
      paletteQuery.value='';
      paletteItems.value=[];
      paletteNextCursor.value=null;
      paletteSelectedKey.value='';
      paletteStatus.value='forbidden';
      paletteError.value='Поиск недоступен для текущей роли или срока назначения.';
      return;
    }
    const allowed=res.items.filter(item=>isSearchTargetAllowed(item,{
      activeOrg:org,
      activeRole:role,
      allowedRoles,
      allowedSections,
      isModuleActive:isModuleEpochActive,
    }));
    paletteItems.value=cursorOverride?mergePaletteItems(paletteItems.value,allowed):mergePaletteItems([],allowed);
    paletteNextCursor.value=res.nextCursor;
    if(preserveError && paletteStatus.value==='error')return;
    if(res.status==='legacy_limited'){
      paletteStatus.value='legacy_limited';
    } else if(res.status==='incomplete'){
      paletteStatus.value='incomplete';
    } else if(paletteItems.value.length===0){
      paletteStatus.value='empty';
    } else {
      paletteStatus.value='ok';
    }
  }catch(e){
    if(signal.aborted||reqSeq!==paletteRequestSeq||ctxEpoch!==paletteContextEpoch||org!==activeOrg.value)return;
    if(e instanceof PersonaProblem && e.status===409 && e.code.includes('cursor_scope_mismatch')){
      paletteItems.value=[];
      paletteNextCursor.value=null;
      paletteSelectedKey.value='';
      paletteStatus.value='cursor_mismatch';
      paletteError.value='Продолжение устарело для текущей области. Начните поиск заново.';
      return;
    }
    if(isAuthFailure(e)){
      resetGlobalPalette(true);
      await handleRoleRevocation(role,role,e,true);
      return;
    }
    paletteStatus.value='error';
    paletteSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    paletteError.value=e instanceof PersonaProblem?e.message:'Не удалось выполнить поиск.';
  }finally{
    if(paletteAbort===ctrl)paletteAbort=null;
  }
}
async function selectGlobalSearchItem(item:GlobalPaletteItem){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!page.value||!active.value)return;
  const org=activeOrg.value;
  const role=active.value.role;
  const allowedRoles=choices.value.map(c=>c.role);
  const allowedSections=active.value.navSections??[];
  if(!isSearchTargetAllowed(item,{
    activeOrg:org,
    activeRole:role,
    allowedRoles,
    allowedSections,
    isModuleActive:isModuleEpochActive,
  })){
    paletteStatus.value='error';
    paletteError.value='Выбранная цель недоступна для текущей роли или модуля.';
    paletteFocusTargetKey.value='';
    return;
  }
  paletteSelectedKey.value=item.key;
  paletteFocusTargetKey.value=item.key;
  if(item.kind==='command'){
    if(item.moduleId){
      if(!isModuleEpochActive(item.moduleId,item.moduleVersion)){
        extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
        paletteStatus.value='error';
        paletteError.value=EXTENSION_DISABLED_MESSAGE;
        paletteFocusTargetKey.value='';
        void runGlobalSearch(paletteQuery.value,undefined,true);
        return;
      }
      const matchedPlugin=plugins.value.find(
        c=>c.moduleId===item.moduleId
          && (item.moduleVersion===undefined || c.generation===item.moduleVersion)
          && registry.value.active(c),
      );
      if(matchedPlugin){
        for(const [chord,prev] of shortcutBindings.entries()){
          if(prev.moduleId===matchedPlugin.moduleId && prev.generation!==matchedPlugin.generation){
            shortcutBindings.delete(chord);
          }
        }
        domain.value=matchedPlugin.extensionUlid;
        bindActiveExtension(matchedPlugin);
        paletteOpen.value=false;
        paletteReturnActive.value=true;
        return;
      }
    }
    if(item.routeKey==='reports' && allowedSections.includes('reports')){
      paletteOpen.value=false;
      paletteReturnActive.value=true;
      navigate('reports');
      return;
    }
    if(allowedSections.includes(item.routeKey)){
      paletteOpen.value=false;
      paletteReturnActive.value=true;
      navigate(item.routeKey);
      return;
    }
    paletteStatus.value='error';
    paletteError.value='Маршрут команды недоступен для текущей роли.';
    return;
  }
  const seq=scopeSeq.value;
  const ctxEpoch=paletteContextEpoch;
  const signal=session.value?.signal;
  try{
    const fresh=await props.api.screen(active.value.screenKey,'='+item.key,signal);
    if(signal?.aborted||seq!==scopeSeq.value||ctxEpoch!==paletteContextEpoch||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(!matchesExpectedOrg(org,fresh,role,activePermissionsVersion.value)){
      rejectOrgMismatch();
      return;
    }
    if(!fresh.drafts?.some(d=>d.id===item.key)){
      paletteStatus.value='error';
      paletteError.value='Выбранный документ больше не найден. Список обновлён.';
      paletteFocusTargetKey.value='';
      void runGlobalSearch(paletteQuery.value,undefined,true);
      return;
    }
    lastDraft.value=item.key;
    bookmarkOrg.value=org;
    writeQueueRoute({docId:item.key},'push');
    page.value=fresh;
    if(role==='chief_accountant')chief.value=fresh;
    paletteOpen.value=false;
    paletteReturnActive.value=true;
  }catch(e){
    if(signal?.aborted||seq!==scopeSeq.value||ctxEpoch!==paletteContextEpoch||org!==activeOrg.value)return;
    if(isAuthFailure(e)){
      resetGlobalPalette(true);
      await handleRoleRevocation(role,role,e,true);
      return;
    }
    paletteStatus.value='error';
    paletteSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    paletteError.value='Не удалось открыть выбранный документ. Доступные цели перечитываются.';
    paletteFocusTargetKey.value='';
    void runGlobalSearch(paletteQuery.value,undefined,true);
  }
}
function lockProtectedView(
  reason:string,
  opts:{isAuth?:boolean;awaitResume?:boolean;clearChoices?:boolean;preserveReceipt?:boolean}={},
){
  clearExpiryTimer();
  selectController?.abort();
  selectController=null;
  session.value?.abort();
  scopeSeq.value++;
  contextGen++;
  pendingNavMeta=null;
  ownerInspectorMode.value='';
  resetOwnerHistory();
  activeValidToSecs.value=null;
  activePermissionsVersion.value='';
  lastNavValidToSecs=null;
  lastNavPermissionsVersion='';
  protectedViewLocked.value=true;
  resumeVerificationPending.value=Boolean(opts.awaitResume);
  if(opts.preserveReceipt===false){
    reset(true);
  } else {
    resetGlobalPalette(true);
    resetAdminPluginsState(true);
    resetAdminStudioState(true);
    resetInstancePluginsState(true);
    resetWarehouseStockState(true);
    resetWarehouseSellersState(true);
    resetMonthCloseState(true);
    reset(false);
    stripReceiptsForLock();
    savedReturnStateByScope.clear();
    pendingRoleSwitch.value=null;
    lastDraft.value='';
    bookmarkOrg.value='';
    attemptedRole.value='';
    queueFilter.value='';
    activeOrgTitle.value='';
    ownerActiveKey.value='cockpit';
    ownerFilter.value='';
    selectedOwnerRowBySection.value={};
    ownerRowMissingNotice.value='';
    resetOwnerHistory();
    pendingNavMeta=null;
    contextGen++;
    ownerSearchQuery.value='';
    clearRoleContextUrlParams(true);
    writeQueueRoute({docId:'',filter:''},'replace');
    writeLogisticsRoute({alertId:'',baseStart:'',baseEnd:'',currentStart:'',currentEnd:'',currency:''},'replace');
  }
  if(opts.clearChoices!==false){
    choices.value=[];
  }
  busy.value=Boolean(opts.awaitResume);
  snapshotOffline.value=false;
  helpOpen.value=false;
  roleRevokedNotice.value='';
  errorSupportRef.value='';
  errorIsAuth.value=Boolean(opts.isAuth);
  error.value=opts.awaitResume?'':reason;
  if(!opts.awaitResume){
    notifyScope('');
    void nextTick(()=>(errorHelpToggle.value??helpToggle.value??shellRoot.value)?.focus());
  }
}
function armExpiryTimer(validToSecs:number|null){
  clearExpiryTimer();
  activeValidToSecs.value=validToSecs;
  if(validToSecs===null)return;
  const nowMs=nowEpochMs()+(serverOffsetMs??0);
  const delayMs=validToSecs*1000-nowMs;
  if(delayMs<=0){
    lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
    return;
  }
  expiryTimer=setTimeout(()=>{
    expiryTimer=null;
    if(effectiveNowSecs()>=validToSecs){
      lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
      return;
    }
    armExpiryTimer(validToSecs);
  },clampTimeoutMs(delayMs));
}
const ownerActiveKey=ref<OwnerRouteKey>('cockpit');
const ownerFilter=ref('');
const selectedOwnerRowBySection=ref<Partial<Record<OwnerRouteKey,string>>>({});
const ownerRowMissingNotice=ref('');
type OwnerHistoryEntry={section:OwnerRouteKey;filter:string;row:string};
const ownerHistory=ref<OwnerHistoryEntry[]>([]);
const ownerHistoryIndex=ref(0);
const ownerBackStack=computed<OwnerHistoryEntry[]>(()=>ownerHistory.value.slice(0,ownerHistoryIndex.value));
const ownerInspectorMode=ref<''|'due'|'deadline'|'explain'>('');
const ownerSearchQuery=ref('');
const ownerNavNotice=ref('');
let contextGen=0;
let pendingNavMeta:{orgId:string;period:string;freshness:string;selectedDay:string}|null=null;
function resetOwnerHistory(){
  ownerHistory.value=[];
  ownerHistoryIndex.value=0;
}
function pruneOwnerHistory(allowed:readonly OwnerRouteKey[]){
  if(!ownerHistory.value.length)return;
  const kept:OwnerHistoryEntry[]=[];
  let newIdx=0;
  for(let i=0;i<ownerHistory.value.length;i++){
    const item=ownerHistory.value[i]!;
    if(allowed.includes(item.section)){
      if(i<=ownerHistoryIndex.value)newIdx=kept.length;
      kept.push(item);
    }
  }
  ownerHistory.value=kept;
  ownerHistoryIndex.value=kept.length?Math.min(newIdx,kept.length-1):0;
}
const cashSnapshot=shallowRef<ForecastSnapshot|null>(null);
const cashExpectedSnapshotId=ref('');
const cashExpectedPermissionsVersion=ref('');
const cashAsOfDay=ref('');
const cashHorizonDays=ref<30|90>(30);
const cashCurrency=ref('');
const cashDayKind=ref<CashDayKind|''>('');
const cashOriginSignalId=ref('');
const cashPanelState=shallowRef<CashDayPanelState>({kind:'idle'});
let cashRequestSeq=0;
const logisticsAlert=shallowRef<LogisticsVarianceAlert|null>(null);
const logisticsPanelState=shallowRef<LogisticsPanelState>({kind:'idle'});
const logisticsQuery=shallowRef<LogisticsVarianceQuery|null>(null);
const logisticsOriginSection=ref<OwnerRouteKey>('cockpit');
let logisticsRequestSeq=0;
const ownerSelectedRow=computed(()=>selectedOwnerRowBySection.value[ownerActiveKey.value]??'');
const workbenchRef=ref<{
  hasUnsaved?:()=>boolean;
  getUnsavedDraft?:()=>DraftSaveInput;
  hasUncertainAttempt?:()=>boolean;
  hasAttempt?:(docId:string)=>boolean;
  reconcileAttempt?:(docId:string)=>Promise<{
    outcome:'posted'|'draft'|'unknown'|'auth_error'|'noop';
    receiptRef:string;
    journalEntryId:string|null;
    note:string;
  }>;
  reopenUnsaved?:()=>void;
  discardUnsaved?:()=>void;
}|null>(null);
const pendingRoleSwitch=shallowRef<{destination:Destination;activate:boolean;triggerEl:HTMLElement|null}|null>(null);
type SavedRoleReturnState={
  period:string;
  day:string;
  ownerSection:OwnerRouteKey;
  ownerFilter:string;
  ownerRow:string;
  cashSnapshotId:string;
  cashAsOfDay:string;
  cashHorizonDays:30|90;
  cashCurrency:string;
  cashDayKind:CashDayKind|'';
  cashPermissionsVersion:string;
  focusSelector:string;
  generation:number;
};
type PendingSaveAttempt={
  idempotencyKey:string;
  status:'pending'|'committed'|'uncertain'|'rejected'|'auth_denied';
  docId:string;
  receiptRef:string;
  rereadVerified:boolean;
  note:string;
  supportRef:string;
};
const savedReturnStateByScope=new Map<string,SavedRoleReturnState>();
const pendingSaveAttemptsByScope=ref<Record<string,PendingSaveAttempt>>({});
const roleRevokedNotice=ref('');
const saveBeforeSwitchBusy=ref(false);
let roleReturnGen=0;
let selectController:AbortController|null=null;
const SAFE_PERIOD_RANGE_RE=/^(\d{4}-\d{2}-\d{2})\s*[—–-]\s*(\d{4}-\d{2}-\d{2})$/;
function isDayCompatibleWithPeriod(day:string,period:string):boolean {
  if(!day || !SAFE_DAY_RE.test(day))return false;
  const trimmed=period.trim();
  if(!trimmed)return true;
  const match=SAFE_PERIOD_RANGE_RE.exec(trimmed);
  if(!match)return true;
  const start=match[1]!;
  const end=match[2]!;
  return day>=start && day<=end;
}
function roleScopeKey(orgId:string,role:string):string {
  return `${orgId||'default'}::${role||'default'}`;
}
function makeSaveIdempotencyKey():string {
  const raw=typeof crypto!=='undefined' && typeof crypto.randomUUID==='function'
    ? crypto.randomUUID().replaceAll('-','')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2,14)}`;
  return `idem_sd_${raw}`.slice(0,128);
}
function clearRoleContextUrlParams(clearPeriod=true){
  writeRoleRoute({role:''},'replace');
  writeOwnerRoute({section:'',filter:'',row:''},'replace');
  writeOrgAdminRoute({section:'',pluginId:''},'replace');
  writeOrgStudioRoute({sandboxId:''},'replace');
  writeInstanceAdminRoute({pkgId:'',instId:''},'replace');
  writeWarehouseStockRoute({directionId:'',warehouseId:'',lotId:''},'replace');
  writeWarehouseSellersRoute({cabinetId:'',reportId:'',view:''},'replace');
  writeDetailRoute({day:'',detail:''},'replace');
  writeCashDayRoute({
    asOfDay:'',
    day:'',
    snapshotId:'',
    horizonDays:null,
    currency:'',
    dayKind:'',
    ...(clearPeriod?{period:''}:{}),
  },'replace');
}
function captureRoleReturnState(orgId:string,role:string){
  if(!role || mismatch.value)return;
  const activeEl=document.activeElement instanceof HTMLElement && shellRoot.value?.contains(document.activeElement)
    ? document.activeElement
    : null;
  let focusSelector=deriveInitiatorSelector(activeEl);
  if(!focusSelector && role==='owner'){
    if(activeDay.value){
      focusSelector=`[data-af-day="${CSS.escape(activeDay.value)}"]`;
    } else if(ownerSelectedRow.value){
      focusSelector=`[data-af-owner-row-select="${CSS.escape(ownerSelectedRow.value)}"]`;
    }
  }
  savedReturnStateByScope.set(roleScopeKey(orgId,role),{
    period:activePeriod.value,
    day:activeDay.value,
    ownerSection:ownerActiveKey.value,
    ownerFilter:ownerFilter.value,
    ownerRow:ownerSelectedRow.value,
    cashSnapshotId:cashExpectedSnapshotId.value,
    cashAsOfDay:cashAsOfDay.value,
    cashHorizonDays:cashHorizonDays.value,
    cashCurrency:cashCurrency.value,
    cashDayKind:cashDayKind.value,
    cashPermissionsVersion:cashExpectedPermissionsVersion.value,
    focusSelector,
    generation:++roleReturnGen,
  });
}
const viewportWidth=ref(typeof window==='undefined'?WIDE_BREAKPOINT_PX:window.innerWidth);
const wide=computed(()=>viewportWidth.value>=WIDE_BREAKPOINT_PX);
const railCollapsed=ref(false),menuOpen=ref(false);
const menuVisible=computed(()=>wide.value?!railCollapsed.value:menuOpen.value);
const errorSupportRef=ref(''),errorIsAuth=ref(false),snapshotOffline=ref(false);
const helpOpen=ref(false),reconcilingLastAction=ref(false);
const lastActionsByScope=ref<Record<string,LastActionState>>({});
function getScopedLastAction(scopeKey:string):LastActionState|null {
  return lastActionsByScope.value[scopeKey]??null;
}
function setScopedLastAction(scopeKey:string,next:LastActionState|null){
  if(next===null){
    if(!(scopeKey in lastActionsByScope.value))return;
    const copy={...lastActionsByScope.value};
    delete copy[scopeKey];
    lastActionsByScope.value=copy;
    return;
  }
  lastActionsByScope.value={...lastActionsByScope.value,[scopeKey]:next};
}
const currentActionScopeKey=computed(()=>`${activeOrg.value||'default'}::${active.value?.role||attemptedRole.value||'default'}`);
const lastAction=computed<LastActionState|null>({
  get:()=>mismatch.value||errorIsAuth.value||protectedViewLocked.value?null:getScopedLastAction(currentActionScopeKey.value),
  set:next=>setScopedLastAction(currentActionScopeKey.value,next),
});
const helpToggle=ref<HTMLButtonElement>(),errorHelpToggle=ref<HTMLButtonElement>();
const lastActionStatusLabel=computed(()=>{
  const s=lastAction.value?.status;
  if(s==='committed')return 'Подтверждено';
  if(s==='rejected')return 'Отклонено';
  return 'Проверяем результат';
});
const lastActionSummary=computed(()=>{
  const act=lastAction.value;
  if(!act)return '';
  const parts=[`Последнее действие · ${act.goal}`,lastActionStatusLabel.value,act.attemptKey];
  if(act.receiptRef)parts.push(act.receiptRef);
  if(act.journalEntryId)parts.push(act.journalEntryId);
  if(act.supportRef)parts.push(`Код обращения: ${act.supportRef}`);
  return parts.join(' · ');
});
const errorModeText=computed(()=>{
  if(mismatch.value)return 'Контекст компании не подтверждён. Данные прежней компании очищены.';
  if(protectedViewLocked.value && !errorIsAuth.value)return 'Не удалось подтвердить допуск. Прежние данные закрыты — доступна безопасная помощь и повторный вход.';
  if(errorIsAuth.value)return 'Доступ не подтверждён. Выполните вход или обратитесь к администратору.';
  if(snapshotOffline.value){
    const date=activeFreshness.value||'дата не указана';
    return `Режим · Сеть. Показан разрешённый снимок (${date}) — данные могут быть устаревшими, перед записью дождитесь связи и сверьте квитанцию.`;
  }
  return 'Режим · Сеть. Локальная база в браузере недоступна; разрешённый снимок отсутствует — повторите после восстановления связи.';
});
const helpModeText=computed(()=>{
  if(snapshotOffline.value && !protectedViewLocked.value){
    const date=activeFreshness.value||'дата не указана';
    return `Режим · Сеть. Показан разрешённый снимок (${date}) — данные могут быть устаревшими.`;
  }
  return LOCAL_HELP_MODE_NETWORK;
});
const canReconcileLastAction=computed(()=>Boolean(
  lastAction.value?.status==='uncertain'
  && !mismatch.value
  && !errorIsAuth.value
  && (props.api.reconcilePost || props.api.lookupJournal),
));
const shellRoot=ref<HTMLElement>();
type PanelInitiator={
  element:HTMLElement|null;
  selector:string;
  label:string;
  orgId:string;
  role:string;
};
const panelInitiator=shallowRef<PanelInitiator|null>(null);
const approvalAttempts=ref<Record<string,ApprovalAttempt>>({});
const approvalDraftAccounts=ref<Record<string,string>>({});
const approvalDoneMap=ref<Record<string,'approved'|'rejected'>>({});
const approvalCheckingKey=ref('');
const currentApprovalPrefix=computed(()=>approvalRolePrefix(activeOrg.value,active.value?.role??''));
const scopedApprovalDone=computed(()=>{
  const prefix=currentApprovalPrefix.value;
  const out=new Set<string>();
  for(const k of Object.keys(approvalDoneMap.value)){
    if(k.startsWith(prefix))out.add(k.slice(prefix.length));
  }
  return out;
});
const scopedApprovalAccounts=computed(()=>{
  const prefix=currentApprovalPrefix.value;
  const out:Record<string,string>={};
  for(const [k,v] of Object.entries(approvalDraftAccounts.value)){
    if(k.startsWith(prefix))out[k.slice(prefix.length)]=v;
  }
  return out;
});
const uncertainApprovalsForScope=computed(()=>{
  if(mismatch.value || errorIsAuth.value)return [];
  const prefix=currentApprovalPrefix.value;
  return Object.values(approvalAttempts.value).filter(a=>a.key.startsWith(prefix) && a.status==='uncertain');
});
const showPersistentStatusBar=computed(()=>Boolean(
  !mismatch.value
  && !errorIsAuth.value
  && !protectedViewLocked.value
  && (
    uncertainApprovalsForScope.value.length>0
    || (!error.value && canReconcileLastAction.value)
  ),
));
function clearApprovalStateForScope(orgId:string,role:string){
  if(!role)return;
  const prefix=approvalRolePrefix(orgId,role);
  const nextAttempts:Record<string,ApprovalAttempt>={};
  for(const [k,v] of Object.entries(approvalAttempts.value)){
    if(!k.startsWith(prefix))nextAttempts[k]=v;
  }
  approvalAttempts.value=nextAttempts;
  const nextAccounts:Record<string,string>={};
  for(const [k,v] of Object.entries(approvalDraftAccounts.value)){
    if(!k.startsWith(prefix))nextAccounts[k]=v;
  }
  approvalDraftAccounts.value=nextAccounts;
  const nextDone:Record<string,'approved'|'rejected'>={};
  for(const [k,v] of Object.entries(approvalDoneMap.value)){
    if(!k.startsWith(prefix))nextDone[k]=v;
  }
  approvalDoneMap.value=nextDone;
}
function clearApprovalState(allOrgs:boolean){
  if(allOrgs){
    approvalAttempts.value={};
    approvalDraftAccounts.value={};
    approvalDoneMap.value={};
    return;
  }
  clearApprovalStateForScope(activeOrg.value,active.value?.role??attemptedRole.value);
}
function onApprovalAttemptUpdate(next:ApprovalAttempt){
  const currentOrg=activeOrg.value;
  const currentRole=active.value?.role??'';
  if(next.orgId && currentOrg && next.orgId!==currentOrg)return;
  if(next.role && currentRole && next.role!==currentRole)return;
  approvalAttempts.value={...approvalAttempts.value,[next.key]:next};
}
function onApprovalDraftAccount(requestState:string,value:string){
  const key=`${currentApprovalPrefix.value}${requestState}`;
  approvalDraftAccounts.value={...approvalDraftAccounts.value,[key]:value};
}
function onApprovalDone(requestState:string,outcome:'approved'|'rejected'){
  const key=`${currentApprovalPrefix.value}${requestState}`;
  approvalDoneMap.value={...approvalDoneMap.value,[key]:outcome};
}
async function checkApprovalStatus(handoff:Handoff|undefined,attempt:ApprovalAttempt,signal?:AbortSignal):Promise<ApprovalStatusCheckResult>{
  if(props.api.checkApprovalStatus){
    return props.api.checkApprovalStatus(attempt,signal);
  }
  if(props.api.lookupJournal){
    const jrn=await props.api.lookupJournal(attempt.targetId,signal);
    if(jrn)return {outcome:'completed',result:'approved',receiptRef:sanitizeApprovalRef(jrn)};
  }
  const targetId=handoff?.proposal.targetId||attempt.targetId;
  const res=await bff.request('/api/v1/docs/primary/'+encodeURIComponent(targetId),{
    method:'GET',
    credentials:'same-origin',
    ...(signal?{signal}:{}),
  });
  if(res.status===401||res.status===403){
    return {
      outcome:'auth_denied',
      reason:`Недостаточно прав для проверки статуса (HTTP ${res.status}).`,
      supportRef:sanitizeApprovalRef(readRequestId(res)),
    };
  }
  if(!res.ok){
    return {
      outcome:'unknown',
      reason:`Не удалось проверить статус (HTTP ${res.status}). Новая отправка остаётся отключённой.`,
    };
  }
  if(!isJsonContentType(res.headers.get('content-type'))){
    return {
      outcome:'unknown',
      reason:'Ответ проверки статуса имеет неверный формат. Новая отправка остаётся отключённой.',
    };
  }
  const data=await res.json() as {status?:unknown;state?:unknown;receiptId?:unknown;journalEntryId?:unknown};
  const st=typeof data.status==='string'?data.status:(typeof data.state==='string'?data.state:'');
  const receiptRef=sanitizeApprovalRef(data.receiptId??data.journalEntryId);
  if(st==='posted'||st==='committed'||st==='approved'||st==='completed'){
    return {outcome:'completed',result:'approved',...(receiptRef?{receiptRef}:{})};
  }
  if(st==='rejected'){
    return {outcome:'completed',result:'rejected',...(receiptRef?{receiptRef}:{})};
  }
  if(st==='draft'){
    return {outcome:'not_applied',reason:'Подтверждено: операция не применена, документ остался в черновиках.'};
  }
  return {outcome:'unknown',reason:'Статус операции ещё уточняется. Повторная отправка отключена.'};
}
async function checkPersistentApproval(attempt:ApprovalAttempt){
  if(approvalCheckingKey.value || attempt.status!=='uncertain' || mismatch.value)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  approvalCheckingKey.value=attempt.key;
  try {
    const handoff=page.value?.approvals?.find(a=>a.requestState===attempt.requestState);
    const outcome=await checkApprovalStatus(handoff,attempt,session.value?.signal);
    if(seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    if(outcome.outcome==='completed'){
      const resKind=outcome.result??'approved';
      onApprovalAttemptUpdate({
        ...attempt,
        status:'committed',
        reason:'',
        receiptRef:sanitizeApprovalRef(outcome.receiptRef)||attempt.receiptRef,
      });
      onApprovalDone(attempt.requestState,resKind);
    } else if(outcome.outcome==='not_applied'){
      onApprovalAttemptUpdate({...attempt,status:'rejected',reason:outcome.reason});
    } else if(outcome.outcome==='auth_denied'){
      onApprovalAttemptUpdate({
        ...attempt,
        status:'auth_denied',
        reason:outcome.reason,
        supportRef:sanitizeApprovalRef(outcome.supportRef)||attempt.supportRef,
      });
    } else {
      onApprovalAttemptUpdate({...attempt,status:'uncertain',reason:outcome.reason});
    }
  } catch(e){
    if(seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    const status=typeof e==='object' && e!==null && 'status' in e && typeof (e as {status:unknown}).status==='number'
      ? (e as {status:number}).status
      : 0;
    const code=typeof e==='object' && e!==null && 'code' in e && typeof (e as {code:unknown}).code==='string'
      ? (e as {code:string}).code
      : '';
    const supportRef=typeof e==='object' && e!==null && 'requestId' in e
      ? (sanitizeApprovalRef((e as {requestId:unknown}).requestId)||attempt.supportRef)
      : attempt.supportRef;
    if(status===401||status===403){
      const mapped=describeApprovalHttpFailure(status,code);
      onApprovalAttemptUpdate({...attempt,status:'auth_denied',reason:mapped.reason,supportRef});
    } else {
      const reason=status>0
        ? `Проверка статуса не удалась (HTTP ${status}). Новая отправка остаётся отключённой.`
        : 'Не удалось связаться с сервером для проверки статуса. Новая отправка остаётся отключённой.';
      onApprovalAttemptUpdate({...attempt,status:'uncertain',reason,supportRef});
    }
  } finally {
    if(approvalCheckingKey.value===attempt.key)approvalCheckingKey.value='';
  }
}
function dismissErrorBanner(){
  if(errorIsAuth.value || mismatch.value)return;
  error.value='';
  errorSupportRef.value='';
}
const menuToggle=ref<HTMLButtonElement>(),contentEl=ref<HTMLElement>(),panelClose=ref<HTMLButtonElement>(),chatClose=ref<HTMLButtonElement>();
let pushedDetailRoute=false;
const scopeSeq=ref(0),bookmarkOrg=ref('');
const initialRoute=readQueueRoute();
const queueFilter=ref(initialRoute.filter);
const unsupportedRoutes=shallowRef(new Set<string>());
const routeNotice=ref('');
const lastAttemptedRoute=ref('');
const form=ref<InstanceType<typeof AfFormRenderer>>();
const session=shallowRef<AbortController>();
const dialog=ref<HTMLDialogElement>(),signing=ref(false),signed=ref(false);
const schema=computed(()=>page.value?.screen.document.schemaJson);
const sections=computed(()=>active.value?.navSections?.slice(0,7)??[]);
const companyLabel=computed(()=>protectedViewLocked.value||errorIsAuth.value||mismatch.value?'':(activeOrgTitle.value||activeOrg.value||'не указана'));
const roleLabel=computed(()=>protectedViewLocked.value||errorIsAuth.value||mismatch.value?'':(active.value?.title||active.value?.role||attemptedRole.value||'не назначена'));
const ownerAllowedKeys=computed<OwnerRouteKey[]>(()=>{
  if(active.value?.role!=='owner')return [];
  const raw=active.value.navSections;
  if(raw===undefined)return ['cockpit'];
  return raw.filter(isOwnerRouteKey);
});
const ownerItem=computed(()=>OWNER_NAV_BY_KEY[ownerActiveKey.value]);
const ownerSearchResults=computed(()=>searchOwnerNav(ownerSearchQuery.value,ownerAllowedKeys.value));
const ownerSignals=computed(()=>{
  if(!ownerAllowedKeys.value.includes(ownerActiveKey.value))return [];
  const bindings=page.value?.screen.bindings??{};
  const doc=page.value?.screen.document.schemaJson;
  const labelOf=(id:string):string=>{
    const walk=(node:{id:string;label?:string;children?:readonly {id:string;label?:string;children?:readonly unknown[]}[]}):string=>{
      if(node.id===id)return node.label??id;
      for(const c of (node.children??[]) as typeof node[]){
        const found=walk(c);
        if(found)return found;
      }
      return '';
    };
    return doc?walk(doc.root as {id:string;label?:string;children?:readonly {id:string;label?:string;children?:readonly unknown[]}[]})||id:id;
  };
  const fmt=(raw:unknown):string=>{
    try{return formatMoneyDto(parseMoneyDto(raw));}
    catch{return '';}
  };
  return ownerItem.value.sourceBindings
    .map(key=>{
      const b=bindings[key];
      if(!b || b.kind!=='AxfSignalData')return null;
      return {
        key,
        label:labelOf(key),
        value:fmt(b.value),
        comparison:fmt(b.comparison),
        scheduledDays:b.scheduledDays??[],
      };
    })
    .filter((item):item is NonNullable<typeof item>=>item!==null);
});
const ownerSliceUnavailable=computed<{slice:string;title:string;message:string;whenEmpty:string}|null>(()=>{
  if(ownerActiveKey.value==='pnl' && ownerFilter.value==='sales'){
    return {
      slice:'sales',
      title:'Продажи',
      message:'Источник среза «Продажи» не подключён. Общий агрегат прибыли скрыт, чтобы не подменять продажи.',
      whenEmpty:OWNER_NAV_BY_KEY.pnl.whenEmpty,
    };
  }
  if(ownerActiveKey.value==='pnl' && ownerFilter.value==='balance'){
    return {
      slice:'balance',
      title:'Баланс',
      message:'Источник среза «Баланс» не подключён. Общий агрегат прибыли скрыт, чтобы не подменять баланс.',
      whenEmpty:OWNER_NAV_BY_KEY.pnl.whenEmpty,
    };
  }
  if(ownerActiveKey.value==='cash' && ownerFilter.value==='calendar' && !cashSnapshot.value){
    return {
      slice:'calendar',
      title:'Календарь',
      message:'Источник платёжного календаря не подключён. Общие остатки скрыты, чтобы не подменять календарь.',
      whenEmpty:OWNER_NAV_BY_KEY.cash.whenEmpty,
    };
  }
  return null;
});
const ownerVisibleSignals=computed(()=>{
  const items=ownerSignals.value;
  if(ownerActiveKey.value==='cash'){
    if(ownerFilter.value==='receivables')return items.filter(s=>s.key==='overdue_receivables');
    if(ownerFilter.value==='forecast_minimum')return items.filter(s=>s.key==='forecast_minimum'||s.key==='free_cash');
    if(ownerFilter.value==='calendar')return [];
  }
  if(ownerActiveKey.value==='pnl' && (ownerFilter.value==='sales'||ownerFilter.value==='balance')){
    return [];
  }
  return items;
});
const ownerPrimaryLabel=computed(()=>{
  const item=ownerItem.value;
  if(item.routeKey==='cash'){
    return activeDay.value
      ? `Показать платежи на ${formatCashDayRu(activeDay.value)}`
      : 'Показать платежи по выбранному дню';
  }
  return item.primary.label;
});
const ownerFilterLabel=computed(()=>OWNER_FILTER_LABELS[ownerFilter.value]??ownerFilter.value);
const CLOSED_APPROVAL_STATES=new Set(['completed','committed','approved','rejected','cancelled','done','closed','archived']);
const PAYMENT_APPROVAL_KINDS=new Set(['payment','payment_order','pay','bank_payment','платёж','платеж','платежное_поручение']);
function isPendingPaymentApproval(item:Handoff):boolean {
  const st=item.requestState.trim().toLowerCase();
  if(!st || CLOSED_APPROVAL_STATES.has(st))return false;
  if(/(^|_)(completed|committed|approved|rejected|cancelled|done|closed|archived)(_|$)/.test(st))return false;
  if(scopedApprovalDone.value.has(item.requestState))return false;
  const itemRec=item as unknown as Record<string,unknown>;
  const argRec=(item.arguments??{}) as unknown as Record<string,unknown>;
  const rawKind=[itemRec.kind,itemRec.docKind,itemRec.category,argRec.kind,argRec.docKind,argRec.category]
    .find(v=>typeof v==='string' && v.trim().length>0);
  if(typeof rawKind==='string'){
    return PAYMENT_APPROVAL_KINDS.has(rawKind.trim().toLowerCase());
  }
  if(item.bucket==='correction')return false;
  return true;
}
const ownerApprovals=computed(()=>page.value?.approvals??[]);
const ownerVisibleApprovals=computed(()=>{
  const items=ownerApprovals.value;
  const f=ownerFilter.value.trim().toLowerCase();
  if(!f)return items;
  if(f==='pending_payments'){
    return items.filter(isPendingPaymentApproval);
  }
  if(f==='urgent'||f==='review'||f==='correction'){
    return items.filter(a=>a.bucket===f);
  }
  return items.filter(a=>
    a.proposal.targetId.toLowerCase().includes(f)
    || a.requestState.toLowerCase().includes(f)
    || a.bucket.toLowerCase().includes(f),
  );
});
function ownerRowKeysForSection(key:OwnerRouteKey):string[]{
  if(key==='approvals'){
    return ownerVisibleApprovals.value.map(a=>a.proposal.targetId).filter(Boolean);
  }
  if(key==='cash'){
    return ownerVisibleSignals.value.map(s=>s.key);
  }
  return ownerSignals.value.map(s=>s.key);
}
function hasDirtyApprovalDraft():boolean {
  const prefix=currentApprovalPrefix.value;
  const done=scopedApprovalDone.value;
  for(const [k,val] of Object.entries(approvalDraftAccounts.value)){
    if(!k.startsWith(prefix))continue;
    const reqState=k.slice(prefix.length);
    if(done.has(reqState))continue;
    const item=page.value?.approvals?.find(a=>a.requestState===reqState);
    if(item && val!==item.arguments.cost_account)return true;
    if(!item && val.trim().length>0)return true;
  }
  return false;
}
function hasUnsavedRoleEdits():boolean {
  if(active.value?.role==='chief_accountant' && workbenchRef.value?.hasUnsaved?.()){
    return true;
  }
  return hasDirtyApprovalDraft();
}
function clearRoleDraftEdits(){
  if(active.value?.role==='chief_accountant'){
    workbenchRef.value?.discardUnsaved?.();
  }
  const prefix=currentApprovalPrefix.value;
  const nextAccounts:Record<string,string>={};
  for(const [k,v] of Object.entries(approvalDraftAccounts.value)){
    if(!k.startsWith(prefix))nextAccounts[k]=v;
  }
  approvalDraftAccounts.value=nextAccounts;
}
const currentSaveScopeKey=computed(()=>roleScopeKey(activeOrg.value,active.value?.role||attemptedRole.value||'default'));
const currentSaveAttempt=computed<PendingSaveAttempt|null>({
  get:()=>mismatch.value||errorIsAuth.value?null:(pendingSaveAttemptsByScope.value[currentSaveScopeKey.value]??null),
  set:next=>{
    const key=currentSaveScopeKey.value;
    if(next===null){
      if(!(key in pendingSaveAttemptsByScope.value))return;
      const copy={...pendingSaveAttemptsByScope.value};
      delete copy[key];
      pendingSaveAttemptsByScope.value=copy;
      return;
    }
    pendingSaveAttemptsByScope.value={...pendingSaveAttemptsByScope.value,[key]:next};
  },
});
const canSaveBeforeSwitch=computed(()=>Boolean(
  props.api.saveDraft
  && active.value?.role==='chief_accountant'
  && workbenchRef.value?.hasUnsaved?.(),
));
const hasUncertainForCurrentRole=computed(()=>Boolean(
  currentSaveAttempt.value?.status==='uncertain'
  || lastAction.value?.status==='uncertain'
  || uncertainApprovalsForScope.value.length>0
  || workbenchRef.value?.hasUncertainAttempt?.(),
));
function clearScopeArtifacts(orgId:string,role:string){
  if(!role)return;
  const key=roleScopeKey(orgId,role);
  savedReturnStateByScope.delete(key);
  clearApprovalStateForScope(orgId,role);
  if(key in pendingSaveAttemptsByScope.value){
    const copy={...pendingSaveAttemptsByScope.value};
    delete copy[key];
    pendingSaveAttemptsByScope.value=copy;
  }
  if(key in lastActionsByScope.value){
    const copy={...lastActionsByScope.value};
    delete copy[key];
    lastActionsByScope.value=copy;
  }
}
async function handleRoleRevocation(
  revokedRole:string,
  previousRole:string,
  err:unknown,
  refreshChoices:boolean,
){
  const org=activeOrg.value;
  const status=err instanceof PersonaProblem?err.status:403;
  clearScopeArtifacts(org,revokedRole);
  if(previousRole && previousRole!==revokedRole && status===401){
    clearScopeArtifacts(org,previousRole);
  }
  const savedLabel=choices.value.find(c=>c.role===revokedRole)?.title||revokedRole;
  pendingRoleSwitch.value=null;
  contextGen++;
  pendingNavMeta=null;
  ownerInspectorMode.value='';
  resetOwnerHistory();
  resetGlobalPalette(true);
  reset(false);
  clearRoleContextUrlParams(true);
  if(status===401 || revokedRole==='chief_accountant'){
    writeQueueRoute({docId:'',filter:''},'replace');
  }
  if(status===401){
    choices.value=[];
    roleRevokedNotice.value='Сессия не подтверждена. Выполните вход заново.';
    if(err)problem(err);
    return;
  }
  roleRevokedNotice.value=`Доступ к роли «${savedLabel}» отозван. Возврат к прежним данным отменён — выберите разрешённое рабочее место.`;
  if(err)problem(err);
  else {
    errorIsAuth.value=true;
    error.value=roleRevokedNotice.value;
  }
  choices.value=choices.value.filter(c=>c.role!==revokedRole);
  if(refreshChoices){
    const seq=scopeSeq.value;
    const signal=session.value?.signal;
    try{
      const nav=await props.api.shell(signal);
      if(signal?.aborted || seq!==scopeSeq.value || activeOrg.value!==org)return;
      if(org && nav.orgId && nav.orgId!==org){
        rejectOrgMismatch();
        return;
      }
      choices.value=nav.destinations.filter(d=>roles.includes(d.role as PersonaId) && d.role!==revokedRole);
    }catch{
      // Keep locally pruned list without re-adding the revoked role.
    }
  }
}
function cancelPendingRoleSwitch(){
  const pending=pendingRoleSwitch.value;
  pendingRoleSwitch.value=null;
  if(pending?.triggerEl){
    void nextTick(()=>scrollAndFocus(pending.triggerEl));
  }
}
async function rereadCurrentRoleScreen(seq:number,org:string,role:string,screenKey:string,signal:AbortSignal):Promise<boolean>{
  try{
    const fresh=await props.api.screen(screenKey,'',signal);
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return false;
    if(!matchesExpectedOrg(org,fresh)){
      rejectOrgMismatch();
      return false;
    }
    page.value=fresh;
    if(role==='chief_accountant')chief.value=fresh;
    return true;
  }catch(e){
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value)return false;
    if(isAuthFailure(e)){
      await handleRoleRevocation(role,role,e,true);
      return false;
    }
    throw e;
  }
}
async function saveAndSwitchRole(){
  const pending=pendingRoleSwitch.value;
  const saveFn=props.api.saveDraft;
  const currentRole=active.value?.role??'';
  const currentScreenKey=active.value?.screenKey??'';
  if(!pending || !saveFn || saveBeforeSwitchBusy.value || currentRole!=='chief_accountant')return;
  const existing=currentSaveAttempt.value;
  if(existing?.status==='uncertain' || existing?.status==='pending')return;
  const draft=workbenchRef.value?.getUnsavedDraft?.();
  if(!draft)return;
  const signal=session.value?.signal;
  if(!signal || signal.aborted)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const idempotencyKey=existing?.idempotencyKey||makeSaveIdempotencyKey();
  saveBeforeSwitchBusy.value=true;
  currentSaveAttempt.value={
    idempotencyKey,
    status:'pending',
    docId:existing?.docId??'',
    receiptRef:'',
    rereadVerified:false,
    note:'Сохраняем черновик…',
    supportRef:'',
  };
  try{
    const ack=await saveFn(draft,idempotencyKey,signal);
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || currentRole!==(active.value?.role??''))return;
    const receiptRef=safeRef(ack.cmdReceiptId);
    const docId=safeRef(ack.aggregateId);
    if(!docId || !receiptRef){
      currentSaveAttempt.value={
        idempotencyKey,
        status:'uncertain',
        docId,
        receiptRef,
        rereadVerified:false,
        note:'Получена неполная квитанция сохранения. Сверьте результат перед повтором.',
        supportRef:'',
      };
      return;
    }
    try{
      const verified=await rereadCurrentRoleScreen(seq,org,currentRole,currentScreenKey,signal);
      if(!verified){
        if(!errorIsAuth.value && !mismatch.value){
          currentSaveAttempt.value={
            idempotencyKey,
            status:'uncertain',
            docId,
            receiptRef,
            rereadVerified:false,
            note:'Сохранение подтверждено квитанцией, но повторное чтение не завершено. Сверьте квитанцию без повтора.',
            supportRef:'',
          };
        }
        return;
      }
    }catch(reErr){
      if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value)return;
      currentSaveAttempt.value={
        idempotencyKey,
        status:'uncertain',
        docId,
        receiptRef,
        rereadVerified:false,
        note:'Не удалось перечитать сохранённый документ. Сверьте квитанцию без повторной записи.',
        supportRef:reErr instanceof PersonaProblem?safeRef(reErr.requestId):'',
      };
      return;
    }
    currentSaveAttempt.value=null;
    clearRoleDraftEdits();
    pendingRoleSwitch.value=null;
    await select(pending.destination,pending.activate,true);
  }catch(e){
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value)return;
    if(isAuthFailure(e)){
      await handleRoleRevocation(currentRole,currentRole,e,true);
      return;
    }
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isDefinitivePostRejection(e)){
      currentSaveAttempt.value={
        idempotencyKey,
        status:'rejected',
        docId:existing?.docId??'',
        receiptRef:'',
        rereadVerified:false,
        note:'Сохранение отклонено сервером. Правки сохранены локально.',
        supportRef,
      };
    } else {
      currentSaveAttempt.value={
        idempotencyKey,
        status:'uncertain',
        docId:existing?.docId??'',
        receiptRef:'',
        rereadVerified:false,
        note:'Ответ на сохранение не получен. Сначала сверьте результат по прежней квитанции — повтор заблокирован.',
        supportRef,
      };
    }
  }finally{
    saveBeforeSwitchBusy.value=false;
  }
}
async function reconcilePendingSwitchSave(){
  const saveAttempt=currentSaveAttempt.value;
  if(!saveAttempt){
    if(canReconcileLastAction.value)await reconcileLastAction();
    return;
  }
  if(saveAttempt.status!=='uncertain' || saveBeforeSwitchBusy.value)return;
  const signal=session.value?.signal;
  if(!signal || signal.aborted)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const currentRole=active.value?.role??'';
  const currentScreenKey=active.value?.screenKey??'';
  saveBeforeSwitchBusy.value=true;
  try{
    let outcome:Awaited<ReturnType<NonNullable<PersonaTransport['reconcileDraft']>>>;
    if(props.api.reconcileDraft){
      outcome=await props.api.reconcileDraft(saveAttempt.docId,saveAttempt.idempotencyKey,signal);
    } else if(props.api.reconcilePost && saveAttempt.docId){
      outcome=await props.api.reconcilePost(saveAttempt.docId,0,saveAttempt.idempotencyKey,signal);
    } else if(currentScreenKey){
      const fresh=await props.api.screen(currentScreenKey,saveAttempt.docId?'='+saveAttempt.docId:'',signal);
      if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value)return;
      if(!matchesExpectedOrg(org,fresh)){
        rejectOrgMismatch();
        return;
      }
      const found=Boolean(saveAttempt.docId && fresh.drafts?.some(d=>d.id===saveAttempt.docId));
      outcome=found
        ? {outcome:'posted',cmdReceiptId:saveAttempt.receiptRef||null}
        : {outcome:'unknown',reason:'Квитанция ещё не подтверждена сервером.'};
    } else {
      outcome={outcome:'unknown',reason:'Квитанция ещё не подтверждена сервером.'};
    }
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || currentRole!==(active.value?.role??''))return;
    if(outcome.outcome==='posted'){
      const receiptRef=(outcome.cmdReceiptId && safeRef(outcome.cmdReceiptId))||saveAttempt.receiptRef;
      const verified=currentScreenKey
        ? await rereadCurrentRoleScreen(seq,org,currentRole,currentScreenKey,signal).catch(()=>false)
        : true;
      if(errorIsAuth.value || mismatch.value)return;
      if(!verified){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          receiptRef,
          note:'Квитанция подтверждена, но повторное чтение не удалось. Повторите проверку.',
        };
        return;
      }
      const pending=pendingRoleSwitch.value;
      currentSaveAttempt.value=null;
      clearRoleDraftEdits();
      pendingRoleSwitch.value=null;
      if(pending)await select(pending.destination,pending.activate,true);
    } else if(outcome.outcome==='draft'){
      currentSaveAttempt.value={
        ...saveAttempt,
        status:'rejected',
        note:'Подтверждено: документ не сохранён на сервере. Можно повторить сохранение с тем же ключом.',
      };
    } else {
      currentSaveAttempt.value={
        ...saveAttempt,
        status:'uncertain',
        note:outcome.reason||'Квитанция ещё не подтверждена. Повтор отправки остаётся заблокированным.',
      };
    }
  }catch(e){
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value)return;
    if(isAuthFailure(e)){
      await handleRoleRevocation(currentRole,currentRole,e,true);
      return;
    }
    currentSaveAttempt.value={
      ...saveAttempt,
      status:'uncertain',
      supportRef:e instanceof PersonaProblem?safeRef(e.requestId):saveAttempt.supportRef,
      note:'Не удалось сверить квитанцию. Повтор отправки остаётся заблокированным.',
    };
  }finally{
    saveBeforeSwitchBusy.value=false;
  }
}
async function confirmPendingRoleSwitch(mode:'keep'|'discard'|'save'){
  if(mode==='save'){
    await saveAndSwitchRole();
    return;
  }
  const pending=pendingRoleSwitch.value;
  pendingRoleSwitch.value=null;
  if(!pending)return;
  if(mode==='discard'){
    clearRoleDraftEdits();
  }
  await select(pending.destination,pending.activate,true);
}
function formatApprovalMoney(raw:unknown):string {
  try{return formatMoneyMinor(raw as {minor:string;currency:string});}
  catch{return '';}
}
const report=computed(()=>['reports','trial_balance'].includes(section.value));
const monthCloseActive=computed(()=>section.value==='close' && Boolean(active.value?.navSections?.includes('close')));
const DEFAULT_MC_BOOKS:readonly McBookOption[]=[
  {code:'RSBU',title:'РСБУ (RSBU)'},
  {code:'MGMT',title:'Управленческая (MGMT)'},
];
const mcStatus=ref<McReadinessStatus>('idle');
const mcBookCode=ref('RSBU');
const mcPeriod=ref('');
const mcSourceFilter=ref<McSourceFilter>('all');
const mcSearchQuery=ref('');
const mcSnapshot=shallowRef<McReadinessSnapshot|null>(null);
const mcError=ref('');
const mcSupportRef=ref('');
const mcNotice=ref('');
const mcDrilldownStatus=ref<McDrilldownStatus>('none');
const mcDrilldown=shallowRef<McDrilldownDetail|null>(null);
const mcDrilldownError=ref('');
const mcSelectedCandidateId=ref('');
const mcFocusFindingKey=ref('');
const mcReturnFindingKey=ref('');
const mcScrollPosition=ref(0);
const mcExportStatus=ref<McExportStatus>('idle');
const mcExportArtifact=shallowRef<McExportArtifact|null>(null);
const mcExportError=ref('');
const mcTab=ref<McTab>('readiness');
const mcConsentDraft=shallowRef<McConsentDraft|null>(null);
const mcPendingAttempt=shallowRef<McPendingAttemptState|null>(null);
const mcRuns=shallowRef<readonly McRunRecord[]>([]);
const mcSelectedRun=shallowRef<McRunRecord|null>(null);
const mcHistoryStatus=ref<'idle'|'loading'|'ready'|'missing'|'forbidden'|'error'>('idle');
const mcHistoryError=ref('');
const mcRoleCaps=computed(()=>resolveRoleCapabilities(active.value?.role??'',mcConsentDraft.value?.clientContractVersion??'1.0'));
const mcHasBlocking=computed(()=>{
  const s=mcSnapshot.value;
  if(!s)return Boolean(mcConsentDraft.value?.hasBlockingFinding);
  return s.unmappedLedgerBlockers.length>0 || s.findings.some(f=>f.severity==='BLOCKING') || s.sourceErrors.some(e=>e.blocksClose);
});
let mcRequestSeq=0;
let mcDrilldownSeq=0;
let mcExportSeq=0;
let mcHistorySeq=0;
let mcAbort:AbortController|null=null;
let mcDrilldownAbort:AbortController|null=null;
let mcExportAbort:AbortController|null=null;
let mcHistoryAbort:AbortController|null=null;
function resetMonthCloseState(clearUrl=false){
  mcAbort?.abort();
  mcAbort=null;
  mcDrilldownAbort?.abort();
  mcDrilldownAbort=null;
  mcExportAbort?.abort();
  mcExportAbort=null;
  mcHistoryAbort?.abort();
  mcHistoryAbort=null;
  mcRequestSeq++;
  mcDrilldownSeq++;
  mcExportSeq++;
  mcHistorySeq++;
  mcStatus.value='idle';
  mcSnapshot.value=null;
  mcError.value='';
  mcSupportRef.value='';
  mcNotice.value='';
  mcDrilldownStatus.value='none';
  mcDrilldown.value=null;
  mcDrilldownError.value='';
  mcSelectedCandidateId.value='';
  mcFocusFindingKey.value='';
  mcReturnFindingKey.value='';
  mcScrollPosition.value=0;
  mcExportStatus.value='idle';
  mcExportArtifact.value=null;
  mcExportError.value='';
  mcConsentDraft.value=null;
  mcRuns.value=[];
  mcSelectedRun.value=null;
  mcHistoryStatus.value='idle';
  mcHistoryError.value='';
  if(clearUrl){
    mcTab.value='readiness';
    mcSourceFilter.value='all';
    mcSearchQuery.value='';
    mcPendingAttempt.value=null;
    writeMonthCloseRoute({section:'',book:'',period:'',tab:'readiness',filter:'all',query:'',findingKey:'',pos:null,runId:''},'replace');
  }
}
function makeMonthCloseIntentKey():string {
  const rand=typeof crypto!=='undefined' && typeof crypto.randomUUID==='function'
    ? crypto.randomUUID().replaceAll('-','')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2,12)}`;
  return `mc-${mcBookCode.value.toLowerCase()}-${(mcPeriod.value||activePeriod.value).replace('-','')}-${rand}`.slice(0,96);
}
async function openMonthCloseConsent(requestedRunId?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  mcTab.value='consent';
  writeMonthCloseRoute({
    section:'close',
    book:mcBookCode.value,
    period:mcPeriod.value||activePeriod.value,
    tab:'consent',
    ...(requestedRunId?{runId:requestedRunId}:{runId:''}),
  },'push');
  if(props.api.loadMonthCloseConsentDraft){
    const seq=scopeSeq.value;
    const org=activeOrg.value;
    try{
      const draft=await props.api.loadMonthCloseConsentDraft({
        orgId:org,
        bookCode:mcBookCode.value,
        postingPeriod:mcPeriod.value||activePeriod.value,
      });
      if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
      mcConsentDraft.value=draft;
    }catch(e){
      if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
      mcError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить состав согласия.';
    }
  }
  await loadMonthCloseHistory(requestedRunId);
}
function addMonthCloseWarningAck(ack:McWarningAck){
  if(!mcConsentDraft.value)return;
  mcConsentDraft.value={
    ...mcConsentDraft.value,
    warningAcks:[...mcConsentDraft.value.warningAcks,ack],
  };
}
async function submitMonthClose(reuseKey?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  const draft=mcConsentDraft.value;
  if(!draft)return;
  if(!props.api.submitMonthCloseRun){
    mcPendingAttempt.value={
      intentKey:reuseKey??makeMonthCloseIntentKey(),
      orgId:activeOrg.value,
      bookCode:draft.bookCode,
      postingPeriod:draft.postingPeriod,
      policyVersion:draft.expectedPolicyVersion,
      reconciliationDigest:draft.expectedReconciliationDigest,
      financialFingerprint:draft.expectedFinancialFingerprint,
      budgetVersion:draft.budget.budgetVersion,
      outcome:'rejected',
      message:'Отправка закрытия месяца не подключена для этой установки.',
    };
    return;
  }
  const intentKey=reuseKey??makeMonthCloseIntentKey();
  const payload=buildMonthCloseRunPayload(intentKey,draft);
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  mcPendingAttempt.value={
    intentKey,
    orgId:org,
    bookCode:draft.bookCode,
    postingPeriod:draft.postingPeriod,
    policyVersion:draft.expectedPolicyVersion,
    reconciliationDigest:draft.expectedReconciliationDigest,
    financialFingerprint:draft.expectedFinancialFingerprint,
    budgetVersion:draft.budget.budgetVersion,
    outcome:'submitting',
    message:'Отправляем подтверждение закрытия месяца…',
  };
  try{
    const res=await props.api.submitMonthCloseRun(payload);
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    mcPendingAttempt.value={
      intentKey:res.intentKey,
      orgId:org,
      bookCode:draft.bookCode,
      postingPeriod:draft.postingPeriod,
      policyVersion:res.policyVersion??draft.expectedPolicyVersion,
      reconciliationDigest:draft.expectedReconciliationDigest,
      financialFingerprint:draft.expectedFinancialFingerprint,
      budgetVersion:draft.budget.budgetVersion,
      outcome:'committed',
      closeRunId:res.closeRunId,
      cmdReceiptId:res.cmdReceiptId,
      idempotencyReplayed:res.idempotencyReplayed,
      ...(res.budgetVariance?{budgetVariance:res.budgetVariance}:{}),
      ...(res.reversalCount!==undefined?{reversalCount:res.reversalCount}:{}),
      emittedEntryIds:res.emittedEntryIds,
      message:res.idempotencyReplayed
        ?'Подтверждён прежний исход по исходному ключу (без новых проводок).'
        :'Закрытие месяца подтверждено.',
    };
    await loadMonthCloseHistory(res.closeRunId);
  }catch(e){
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    const reqId=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(e instanceof PersonaProblem && e.code==='aifina.ledger.close_intake_disabled'){
      mcPendingAttempt.value={
        ...mcPendingAttempt.value!,
        outcome:'write_disabled',
        message:MONTH_CLOSE_WRITE_DISABLED_MESSAGE,
        ...(reqId?{supportRef:reqId}:{}),
      };
      return;
    }
    if(isAuthFailure(e)){
      mcPendingAttempt.value={
        ...mcPendingAttempt.value!,
        outcome:'forbidden',
        message:e instanceof PersonaProblem?e.message:'Недостаточно прав для запуска закрытия месяца.',
        ...(reqId?{supportRef:reqId}:{}),
      };
      return;
    }
    if(isNetworkFailure(e)){
      mcPendingAttempt.value={
        ...mcPendingAttempt.value!,
        outcome:'unknown_outcome',
        message:MONTH_CLOSE_UNKNOWN_OUTCOME_MESSAGE,
        ...(reqId?{supportRef:reqId}:{}),
      };
      return;
    }
    mcPendingAttempt.value={
      ...mcPendingAttempt.value!,
      outcome:'rejected',
      message:e instanceof PersonaProblem?e.message:'Запрос закрытия отклонён ядром.',
      ...(reqId?{supportRef:reqId}:{}),
    };
  }
}
async function checkMonthCloseReceipt(){
  const cur=mcPendingAttempt.value;
  if(!cur||!props.api.lookupMonthCloseActionResult||protectedViewLocked.value)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  try{
    const res=await props.api.lookupMonthCloseActionResult({
      orgId:org,
      intentKey:cur.intentKey,
      role:active.value?.role??'',
    });
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(res.found && res.status==='SUCCEEDED'){
      mcPendingAttempt.value={
        ...cur,
        outcome:'committed',
        ...(res.closeRunId?{closeRunId:res.closeRunId}:{}),
        ...(res.cmdReceiptId?{cmdReceiptId:res.cmdReceiptId}:{}),
        ...(res.idempotencyReplayed!==undefined?{idempotencyReplayed:res.idempotencyReplayed}:{}),
        ...(res.budgetVariance?{budgetVariance:res.budgetVariance}:{}),
        ...(res.reversalCount!==undefined?{reversalCount:res.reversalCount}:{}),
        message:'Исход операции подтверждён через квитанцию по исходному ключу.',
      };
    } else if(res.status==='UNKNOWN'){
      mcPendingAttempt.value={
        ...cur,
        outcome:'unknown_outcome',
        message:res.message??MONTH_CLOSE_UNKNOWN_OUTCOME_MESSAGE,
      };
    }
  }catch(e){
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      mcPendingAttempt.value={
        ...cur,
        outcome:'forbidden',
        message:e instanceof PersonaProblem?e.message:'Доступ к проверке квитанции запрещён.',
      };
    }
  }
}
async function loadMonthCloseHistory(requestedRunId?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  if(!props.api.listMonthCloseRuns)return;
  mcHistoryAbort?.abort();
  const controller=new AbortController();
  mcHistoryAbort=controller;
  const hSeq=++mcHistorySeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  mcHistoryStatus.value='loading';
  mcHistoryError.value='';
  try{
    const list=await props.api.listMonthCloseRuns(
      {
        orgId:org,
        bookCode:mcBookCode.value||'RSBU',
        postingPeriod:mcPeriod.value||activePeriod.value,
        ...(requestedRunId?{closeRunId:requestedRunId}:{}),
      },
      controller.signal,
    );
    if(controller.signal.aborted||hSeq!==mcHistorySeq||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    mcRuns.value=list;
    mcHistoryStatus.value='ready';
    if(requestedRunId){
      const match=list.find(r=>r.id===requestedRunId);
      if(match){
        mcSelectedRun.value=match;
      } else {
        mcSelectedRun.value=null;
        mcHistoryStatus.value='missing';
        mcHistoryError.value=MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE;
      }
    }
  }catch(e){
    if(controller.signal.aborted||hSeq!==mcHistorySeq||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    mcSelectedRun.value=null;
    if(isAuthFailure(e)){
      mcHistoryStatus.value='forbidden';
      mcHistoryError.value=e instanceof PersonaProblem?e.message:'Нет доступа к истории запусков.';
      return;
    }
    if(e instanceof PersonaProblem && e.status===404){
      mcHistoryStatus.value='missing';
      mcHistoryError.value=MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE;
      return;
    }
    mcHistoryStatus.value='error';
    mcHistoryError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить историю запусков.';
  }finally{
    if(mcHistoryAbort===controller)mcHistoryAbort=null;
  }
}
async function loadMonthCloseReadiness(opts:{requestedFindingKey?:string;preserveFilters?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  if(!props.api.loadMonthCloseReadiness){
    mcStatus.value='unconfigured';
    mcSnapshot.value=null;
    mcError.value='';
    mcSupportRef.value='';
    return;
  }
  const period=(mcPeriod.value||activePeriod.value).trim();
  if(!period){
    mcStatus.value='idle';
    mcNotice.value='Выберите период и книгу для проверки готовности.';
    return;
  }
  mcPeriod.value=period;
  mcAbort?.abort();
  const controller=new AbortController();
  mcAbort=controller;
  const reqSeq=++mcRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const perms=activePermissionsVersion.value;
  const book=mcBookCode.value||'RSBU';
  mcStatus.value='loading';
  mcError.value='';
  mcSupportRef.value='';
  mcNotice.value='';
  if(!opts.preserveFilters){
    mcDrilldownStatus.value='none';
    mcDrilldown.value=null;
    mcDrilldownError.value='';
  }
  writeMonthCloseRoute({
    section:'close',
    book,
    period,
    filter:mcSourceFilter.value,
    query:mcSearchQuery.value,
    findingKey:opts.requestedFindingKey??mcReturnFindingKey.value,
    pos:mcScrollPosition.value>0?mcScrollPosition.value:null,
  },'replace');
  try{
    const raw=await props.api.loadMonthCloseReadiness(
      {orgId:org,bookCode:book,postingPeriod:period},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==mcRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const checked=parsePreflightPayload(raw,{orgId:org,bookCode:book,postingPeriod:period});
    if(!checked.ok){
      if(checked.status===403){
        resetMonthCloseState(true);
        mcStatus.value='forbidden';
        mcError.value=checked.message||MONTH_CLOSE_FOREIGN_ORG_MESSAGE;
        return;
      }
      mcStatus.value='error';
      mcError.value=checked.message;
      return;
    }
    const snap=checked.snapshot;
    if(org && snap.orgId && snap.orgId!==org){
      resetMonthCloseState(true);
      mcStatus.value='forbidden';
      mcError.value=MONTH_CLOSE_FOREIGN_ORG_MESSAGE;
      return;
    }
    if(perms && snap.permissionsVersion && snap.permissionsVersion!==perms){
      resetMonthCloseState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    mcSnapshot.value=snap;
    mcStatus.value=snap.findings.length===0 && snap.unmappedLedgerBlockers.length===0 && snap.sourceErrors.length===0?'empty':'ready';
    if(opts.requestedFindingKey){
      const all=[...snap.findings,...snap.unmappedLedgerBlockers];
      const match=all.find(f=>findingRowKey(f)===opts.requestedFindingKey);
      if(match){
        await openMonthCloseFinding(match,{pushRoute:false});
      } else {
        mcDrilldownStatus.value='missing';
        mcDrilldown.value=null;
        mcDrilldownError.value=MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE;
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==mcRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      mcSnapshot.value=null;
      mcDrilldownStatus.value='none';
      mcDrilldown.value=null;
      mcExportArtifact.value=null;
      mcExportStatus.value='idle';
      mcStatus.value='forbidden';
      mcError.value=e instanceof PersonaProblem?e.message:MONTH_CLOSE_FORBIDDEN_MESSAGE;
      mcSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      return;
    }
    mcStatus.value='error';
    mcError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить проверку готовности закрытия месяца.';
    mcSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
  }finally{
    if(mcAbort===controller)mcAbort=null;
  }
}
async function openMonthCloseFinding(item:McFindingItem,opts:{pushRoute?:boolean;candidateId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  const key=findingRowKey(item);
  mcReturnFindingKey.value=key;
  const listEl=document.querySelector<HTMLElement>('[data-af-mc-findings-list]');
  if(listEl)mcScrollPosition.value=listEl.scrollTop;
  mcSelectedCandidateId.value=opts.candidateId??'';
  if(opts.pushRoute!==false){
    writeMonthCloseRoute({
      section:'close',
      book:mcBookCode.value,
      period:mcPeriod.value||activePeriod.value,
      filter:mcSourceFilter.value,
      query:mcSearchQuery.value,
      findingKey:key,
      pos:item.listPosition??(mcScrollPosition.value>0?mcScrollPosition.value:null),
    },'push');
  }
  const refV2=item.findingRef;
  if(!props.api.loadMonthCloseDrilldown){
    mcDrilldown.value={
      findingKey:key,
      originConfirmed:item.originConfirmed,
      sourceCode:item.ruleCode,
      displayCode:item.displayCode,
      objectKind:refV2?.origin.objectKind??'object',
      objectId:item.objectRef,
      actionRoute:refV2?.actionRoute??'readonly.unconfirmed',
      title:`${item.ruleCode} · ${item.objectRef}`,
      subtitle:item.message,
      ...(item.listPosition!==undefined?{listPosition:item.listPosition}:{}),
      ...(item.listLength!==undefined?{listLength:item.listLength}:{}),
      candidates:item.candidates,
      readonlyOnly:true,
      ...(item.value?{value:item.value}:{}),
    };
    mcDrilldownStatus.value='open';
    mcDrilldownError.value='';
    return;
  }
  mcDrilldownAbort?.abort();
  const controller=new AbortController();
  mcDrilldownAbort=controller;
  const dSeq=++mcDrilldownSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  mcDrilldownStatus.value='loading';
  mcDrilldownError.value='';
  try{
    const detail=await props.api.loadMonthCloseDrilldown(
      {
        orgId:org,
        bookCode:mcBookCode.value,
        postingPeriod:mcPeriod.value||activePeriod.value,
        findingKey:key,
        actionRoute:refV2?.actionRoute??'readonly.unconfirmed',
        objectKind:refV2?.origin.objectKind??'object',
        objectId:item.objectRef,
        ...(opts.candidateId?{candidateId:opts.candidateId}:{}),
        ...(item.listPosition!==undefined?{position:item.listPosition}:{}),
      },
      controller.signal,
    );
    if(controller.signal.aborted||dSeq!==mcDrilldownSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    mcDrilldown.value={
      ...detail,
      readonlyOnly:detail.readonlyOnly || !item.originConfirmed,
    };
    mcDrilldownStatus.value='open';
  }catch(e){
    if(controller.signal.aborted||dSeq!==mcDrilldownSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    mcDrilldown.value=null;
    if(isAuthFailure(e)){
      mcDrilldownStatus.value='forbidden';
      mcDrilldownError.value=e instanceof PersonaProblem?e.message:MONTH_CLOSE_FORBIDDEN_MESSAGE;
      return;
    }
    if(e instanceof PersonaProblem && e.status===404){
      mcDrilldownStatus.value='missing';
      mcDrilldownError.value=e.message||MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE;
      return;
    }
    mcDrilldownStatus.value='error';
    mcDrilldownError.value=e instanceof PersonaProblem?e.message:'Не удалось открыть основание.';
  }finally{
    if(mcDrilldownAbort===controller)mcDrilldownAbort=null;
  }
}
function selectMonthCloseCandidate(candidate:McCandidateItem){
  mcSelectedCandidateId.value=candidate.id;
  if(mcDrilldown.value){
    mcDrilldown.value={
      ...mcDrilldown.value,
      selectedCandidateId:candidate.id,
      ...(candidate.docId?{primaryDocId:candidate.docId,primaryDocLabel:`Открыть документ ${candidate.label}`}:{}),
      ...(candidate.position!==undefined?{listPosition:candidate.position}:{}),
    };
  }
}
function openMonthClosePrimaryDoc(docId:string){
  if(!docId)return;
  mcNotice.value=`Открыт первичный документ ${docId}. После возврата сохранены фильтр и позиция.`;
  emit('action','open_primary_doc',docId);
}
function closeMonthCloseDrilldown(){
  mcDrilldownAbort?.abort();
  mcDrilldownAbort=null;
  mcDrilldownSeq++;
  const prevKey=mcReturnFindingKey.value;
  mcDrilldownStatus.value='none';
  mcDrilldown.value=null;
  mcDrilldownError.value='';
  mcSelectedCandidateId.value='';
  writeMonthCloseRoute({
    section:'close',
    book:mcBookCode.value,
    period:mcPeriod.value||activePeriod.value,
    filter:mcSourceFilter.value,
    query:mcSearchQuery.value,
    findingKey:'',
    pos:mcScrollPosition.value>0?mcScrollPosition.value:null,
  },'replace');
  if(prevKey){
    mcFocusFindingKey.value='';
    void nextTick(()=>{mcFocusFindingKey.value=prevKey;});
  }
}
function updateMonthCloseFilter(filter:McSourceFilter){
  mcSourceFilter.value=filter;
  writeMonthCloseRoute({filter},'replace');
}
function updateMonthCloseQuery(q:string){
  mcSearchQuery.value=q;
  writeMonthCloseRoute({query:q},'replace');
}
function resetMonthCloseFilters(){
  mcSourceFilter.value='all';
  mcSearchQuery.value='';
  writeMonthCloseRoute({filter:'all',query:''},'replace');
}
async function exportMonthClose(format:'pdf'|'xlsx'){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  if(!mcSnapshot.value)return;
  if(!props.api.exportMonthClose){
    mcExportStatus.value='error';
    mcExportArtifact.value=null;
    mcExportError.value='Выгрузка PDF/XLSX не подключена для этой установки.';
    return;
  }
  mcExportAbort?.abort();
  const controller=new AbortController();
  mcExportAbort=controller;
  const eSeq=++mcExportSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const snap=mcSnapshot.value;
  mcExportStatus.value='exporting';
  mcExportArtifact.value=null;
  mcExportError.value='';
  try{
    const artifact=await props.api.exportMonthClose(
      {
        orgId:org,
        bookCode:snap.bookCode,
        postingPeriod:snap.postingPeriod,
        checkVersion:snap.checkVersion,
        format,
      },
      controller.signal,
    );
    if(controller.signal.aborted||eSeq!==mcExportSeq||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value){
      mcExportArtifact.value=null;
      return;
    }
    mcExportArtifact.value=artifact;
    mcExportStatus.value='complete';
  }catch(e){
    if(controller.signal.aborted||eSeq!==mcExportSeq||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value){
      mcExportArtifact.value=null;
      return;
    }
    // Always discard any partial export artifact on error/revocation.
    mcExportArtifact.value=null;
    if(isAuthFailure(e)){
      mcExportStatus.value='revoked';
      mcExportError.value=MONTH_CLOSE_EXPORT_REVOKED_MESSAGE;
      return;
    }
    mcExportStatus.value='error';
    mcExportError.value=e instanceof PersonaProblem?e.message:'Ошибка выгрузки файла.';
  }finally{
    if(mcExportAbort===controller)mcExportAbort=null;
  }
}
const localRegistry=shallowRef(new ContributionRegistry());
const registry=computed(()=>props.registry??localRegistry.value);
const conditions=computed(()=>new Set(page.value?.catalogue?.conditions));
const plugins=computed(()=>registry.value.resolve('nav.extensions.hub',conditions.value));
const toolbar=computed(()=>registry.value.toolbar(page.value?.toolbarSlot??'',conditions.value));
const extra=computed(()=>registry.value.resolve('doc.common.extra_attributes',conditions.value));
const selected=shallowRef<Contribution>();
const tool=computed(()=>selected.value && registry.value.active(selected.value)?selected.value:undefined);
watch(page,async current=>{
  if(!current)return;
  if(current.catalogue && !props.registry) {
    const results=await localRegistry.value.load(current.catalogue,import.meta.env.VITE_CONTRIBUTION_PUBLIC_KEY)
      .catch(()=>null);
    if(page.value!==current)return;
    if(!results || results.some(r=>r.status==='rejected'))error.value='Некоторые расширения недоступны';
  }
  await nextTick();
  for(const d of current.directives??[]) {
    if(current!==page.value)return;
    if(!current.cancelledDirectiveIds?.includes(d.id)) {
      try {await form.value?.deliver(d);}
      catch {if(current===page.value)error.value='Не удалось подтвердить переход';}
    }
  }
});
const extension=computed(()=>plugins.value.find(c=>c.extensionUlid===domain.value));
const activeExtensionBinding=shallowRef<{moduleId:string;generation:number;extensionUlid:string}|null>(null);
const shortcutBindings=new Map<string,{moduleId:string;generation:number;extensionUlid:string}>();
const extensionNotice=ref('');
function bindActiveExtension(c:Contribution){
  activeExtensionBinding.value={moduleId:c.moduleId,generation:c.generation,extensionUlid:c.extensionUlid};
  extensionNotice.value='';
}
function clearExtensionPanelIfStale(){
  const activeBinding=activeExtensionBinding.value;
  if(activeBinding){
    const stillMatches=plugins.value.some(
      c=>c.moduleId===activeBinding.moduleId
        && c.generation===activeBinding.generation
        && c.extensionUlid===activeBinding.extensionUlid
        && registry.value.active(c),
    );
    if(!stillMatches){
      domain.value='';
      activeExtensionBinding.value=null;
      extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
      if(actionResult.value?.receiver==='extension')actionResult.value=null;
    }
  } else if(domain.value && !plugins.value.some(c=>c.extensionUlid===domain.value && registry.value.active(c))){
    domain.value='';
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    if(actionResult.value?.receiver==='extension')actionResult.value=null;
  }
  if(selected.value && !registry.value.active(selected.value)){
    selected.value=undefined;
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    if(actionResult.value?.receiver==='extension')actionResult.value=null;
  }
  if(paletteItems.value.some(i=>i.moduleId && !isModuleEpochActive(i.moduleId,i.moduleVersion))){
    paletteAbort?.abort();
    paletteRequestSeq++;
    paletteContextEpoch++;
    paletteItems.value=paletteItems.value.filter(i=>!i.moduleId || isModuleEpochActive(i.moduleId,i.moduleVersion));
    paletteNextCursor.value=null;
    if(paletteStatus.value==='ok' && paletteItems.value.length===0)paletteStatus.value='empty';
  }
}
watch([plugins,toolbar,extra],()=>{clearExtensionPanelIfStale();});
watch(domain,next=>{
  if(!next){
    activeExtensionBinding.value=null;
    return;
  }
  const found=plugins.value.find(c=>c.extensionUlid===next && registry.value.active(c));
  if(found){
    for(const [chord,prev] of shortcutBindings.entries()){
      if(prev.moduleId===found.moduleId && prev.generation!==found.generation){
        shortcutBindings.delete(chord);
      }
    }
    bindActiveExtension(found);
  }
});
const intent=computed(()=>page.value?.signingIntent);
const chat=ref<InstanceType<typeof ChatDrawer>>();
const targets=new UiDirectiveRegistry('workspace');
provide(registryKey,targets);
const vTarget=targets.bind;
const epoch=ref(0),lastDraft=ref('');
const budgetReviewActive=computed(()=>Boolean(
  active.value
  && active.value.role!=='owner'
  && (section.value==='approvals' || section.value==='treasury')
  && active.value.navSections?.includes(section.value),
));
const budgetReviewScope=computed<ReviewScope>(()=>{
  const role=active.value?.role??'';
  const canRead=Boolean(
    active.value
    && !protectedViewLocked.value
    && !errorIsAuth.value
    && !mismatch.value
    && (role==='cfo' || role==='bank_treasury_operator' || role==='chief_accountant' || role==='external_auditor'),
  );
  const canApprove=Boolean(canRead && (role==='cfo' || role==='bank_treasury_operator'));
  return {
    orgId:activeOrg.value||'',
    actorId:role||'anonymous',
    roleId:role,
    canRead,
    canApprove,
    policyEpoch:epoch.value,
  };
});
const budgetReviewController=createBudgetRequestReviewController(
  props.budgetReviewTransport??createBudgetRequestReviewHttpTransport(),
  budgetReviewScope.value,
  props.clock,
);
watch(budgetReviewScope,next=>{
  budgetReviewController.setScope(next);
});
watch([budgetReviewActive,activeOrg],([isActive])=>{
  if(!isActive)return;
  const route=readReviewRoute();
  void (async()=>{
    await budgetReviewController.load();
    if(route.attemptKey){
      await budgetReviewController.restoreFromRoute(route);
    }
  })();
});
const bankStatementsActive=computed(()=>Boolean(
  active.value
  && active.value.role!=='owner'
  && (section.value==='statements' || section.value==='bank_statements')
  && active.value.navSections?.includes(section.value),
));
const bankHistoryScope=computed<ScopeSignature>(()=>({
  orgId:activeOrg.value||'',
  roleId:active.value?.role??'',
  policyEpoch:epoch.value,
}));
const bankCanCreateDraftRole=computed(()=>{
  const role=active.value?.role??'';
  return !protectedViewLocked.value && !errorIsAuth.value && !mismatch.value
    && (role==='chief_accountant' || role==='primary_accountant' || role==='bank_treasury_operator' || role==='cfo');
});
const bankCanSettleRole=computed(()=>{
  const role=active.value?.role??'';
  return !protectedViewLocked.value && !errorIsAuth.value && !mismatch.value
    && (role==='bank_treasury_operator' || role==='cfo');
});
const bankHistoryShell=useBankHistoryShell({
  scope:bankHistoryScope,
  active:bankStatementsActive,
  canCreateDraftRole:bankCanCreateDraftRole,
  canSettleRole:bankCanSettleRole,
  allowEditing:computed(()=>props.bankAllowEditing??true),
  allowDraftCreation:computed(()=>props.bankAllowDraftCreation??true),
  allowSettlementMatching:computed(()=>props.bankAllowSettlementMatching??true),
  historyLoader:props.bankHistoryLoader,
  draftClient:props.bankDraftClient,
  settlementClient:props.bankSettlementClient,
  initialSettlementBasis:props.bankSettlementBasis,
  nowMs:props.clock,
  onNavigateDocument:props.onNavigateBankDocument,
});
watch(()=>props.bankSettlementBasis,next=>{
  if(!next)return;
  bankHistoryShell.settlementMovement.value=next.movement;
  bankHistoryShell.settlementRequest.value=next.request;
});
watch(bankHistoryScope,(next,prev)=>{
  if(prev && (next.orgId!==prev.orgId || next.roleId!==prev.roleId)){
    bankHistoryShell.applyScopeChange(next);
  }
});
watch([bankStatementsActive,activeOrg,protectedViewLocked,errorIsAuth,mismatch],([isActive,_org,locked,authErr,orgMismatch])=>{
  if(!isActive)return;
  if(locked||authErr||orgMismatch){
    bankHistoryShell.applyScopeChange(bankHistoryScope.value);
    return;
  }
  if(bankHistoryShell.scopeChanged.value || bankHistoryShell.accessDenied.value){
    void bankHistoryShell.restoreAfterRegrant(bankHistoryScope.value);
  } else {
    void bankHistoryShell.loadHistory({}, {pushRoute:false});
  }
});
watch([section,domain],()=>{epoch.value++;},{flush:'sync'});
async function deliver(kind:string,target:string,id:string){
  if(kind==='ui.open_report'&&target==='studio.journal'){
    domain.value='';
    section.value='reports';
  }else if(kind==='ui.navigate'&&target===active.value?.screenKey){
    domain.value=section.value='';
  }else if(kind!=='ui.highlight_control'||target!=='doc.primary.post')return false;
  return targets.deliver({id,target,kind:'focus',formSession:targets.session});
}
let bridge:Promise<SigningBridgePort>|undefined;
function isAbort(e:unknown):boolean {
  return (e instanceof DOMException && e.name==='AbortError')
    || (e instanceof Error && e.name==='AbortError');
}
function isSchemaError(e:unknown):e is Error {
  return e instanceof Error && (
    e.message==='UNSUPPORTED_UI_SCHEMA_VERSION'
    || e.message==='UNALLOWED_PARENT'
    || e.message.startsWith('UNALLOWED_CHILD:')
    || e.message.startsWith('DUPLICATE_NODE_ID:')
    || e.message.startsWith('AXF_MAX_CONTAINER_DEPTH_EXCEEDED:')
  );
}
function matchesExpectedOrg(expected:string,result:Page,expectedRole='',expectedPerms=''):boolean {
  if(expected){
    if(result.orgId && result.orgId!==expected)return false;
    if(result.drafts && result.drafts.some(d=>d.orgId && d.orgId!==expected))return false;
  }
  if(expectedRole && result.role && result.role!==expectedRole)return false;
  if(expectedPerms){
    const actualPerms=readPermissionsVersion(result);
    if(actualPerms && actualPerms!==expectedPerms)return false;
  }
  return true;
}
function problem(e:unknown) {
  if (isAbort(e)) return;
  errorSupportRef.value = '';
  errorIsAuth.value = isAuthFailure(e);
  if (errorIsAuth.value) {
    lastAction.value = null;
    helpOpen.value = false;
    clearApprovalState(false);
  }
  if (isSchemaError(e)) {
    error.value = `Неподдерживаемая версия схемы экрана (${e.message}). Обновите клиент и повторите.`;
    return;
  }
  if (e instanceof PersonaProblem) {
    errorSupportRef.value = safeRef(e.requestId);
    if (e.status === 426) {
      error.value = `Требуется обновление клиента (${e.code || 'HTTP 426'}). Обновите страницу и повторите.`;
      return;
    }
    if (e.code === 'aifina.transport.unexpected_content_type') {
      error.value = `Ошибка подключения к службе (получен некорректный ответ вместо JSON). ${e.code}`;
      return;
    }
    if (isNetworkFailure(e) && !e.code) {
      error.value = 'Нет связи с сервером. Проверьте подключение и повторите.';
      return;
    }
    error.value = e.message;
    return;
  }
  if (e instanceof TypeError) {
    error.value = 'Ошибка подключения к службе. Проверьте доступность сервера и повторите.';
    return;
  }
  error.value = 'Unable to open workspace';
}
function toggleHelp(){
  const next=!helpOpen.value;
  if(next && panel.value){
    closePanel(false);
  }
  helpOpen.value=next;
}
function closeHelp(restoreFocus=false){
  helpOpen.value=false;
  if(restoreFocus)void nextTick(()=>(errorHelpToggle.value??helpToggle.value)?.focus());
}
function applyResolvedReconcileToScope(
  scopeKey:string,
  act:LastActionState,
  resolved:ReturnType<typeof resolveReconcileOutcome>,
  isVisible:boolean,
){
  if(resolved.kind==='posted'){
    setScopedLastAction(scopeKey,{
      ...act,
      status:'committed',
      receiptRef:resolved.cmdReceiptId,
      journalEntryId:resolved.journalEntryId,
      note:resolved.note,
    });
    if(isVisible){
      if(resolved.journalEntryId && active.value?.role==='chief_accountant'){
        entry.value=resolved.journalEntryId;
        reversed.value=false;
      }
      snapshotOffline.value=false;
      if(!errorIsAuth.value){
        error.value='';
        errorSupportRef.value='';
      }
    }
    return;
  }
  if(resolved.kind==='draft'){
    setScopedLastAction(scopeKey,{
      ...act,
      status:'rejected',
      note:resolved.note,
    });
    if(isVisible){
      if(entry.value===act.journalEntryId)entry.value='';
      snapshotOffline.value=false;
      if(!errorIsAuth.value){
        error.value='';
        errorSupportRef.value='';
      }
    }
    return;
  }
  if(resolved.kind==='org_mismatch'){
    if(isVisible)rejectOrgMismatch();
    return;
  }
  setScopedLastAction(scopeKey,{
    ...act,
    status:'uncertain',
    note:resolved.reason,
  });
}
async function reconcileLastAction(){
  const act=lastAction.value;
  if(!act || act.status!=='uncertain' || reconcilingLastAction.value || mismatch.value || protectedViewLocked.value)return;
  const org=activeOrg.value;
  const role=active.value?.role||attemptedRole.value||'';
  const scopeKey=currentActionScopeKey.value;
  const capturedGen=contextGen;
  const isSameScope=()=>capturedGen===contextGen && org===activeOrg.value && !mismatch.value && !protectedViewLocked.value;
  const isVisible=()=>isSameScope() && !errorIsAuth.value && role===(active.value?.role||attemptedRole.value||'');
  reconcilingLastAction.value=true;
  try {
    const wb=workbenchRef.value;
    if(wb?.reconcileAttempt && wb.hasAttempt?.(act.docId) && active.value?.role==='chief_accountant'){
      const wbRes=await wb.reconcileAttempt(act.docId);
      if(!isSameScope() || wbRes.outcome==='noop' || wbRes.outcome==='auth_error')return;
      if(wbRes.outcome==='posted'){
        applyResolvedReconcileToScope(
          scopeKey,
          act,
          {
            kind:'posted',
            cmdReceiptId:wbRes.receiptRef,
            journalEntryId:wbRes.journalEntryId,
            note:wbRes.note,
          },
          isVisible(),
        );
      } else if(wbRes.outcome==='draft'){
        applyResolvedReconcileToScope(
          scopeKey,
          act,
          {kind:'draft',note:wbRes.note},
          isVisible(),
        );
      } else {
        applyResolvedReconcileToScope(
          scopeKey,
          act,
          {kind:'unknown',reason:wbRes.note},
          isVisible(),
        );
      }
      return;
    }
    let outcome:Awaited<ReturnType<NonNullable<PersonaTransport['reconcilePost']>>>;
    if(props.api.reconcilePost){
      outcome=await props.api.reconcilePost(act.docId,act.revision,act.idempotencyKey);
    } else if(props.api.lookupJournal){
      const jrn=await props.api.lookupJournal(act.docId);
      outcome=jrn?{outcome:'posted',journalEntryId:jrn}:{outcome:'unknown',reason:'Квитанция ещё не подтверждена.'};
    } else {
      return;
    }
    if(!isSameScope())return;
    const currentAct=getScopedLastAction(scopeKey);
    if(!currentAct || currentAct.attemptKey!==act.attemptKey)return;
    const resolved=resolveReconcileOutcome(
      {
        docId:act.docId,
        orgId:org,
        revision:act.revision,
        idempotencyKey:act.idempotencyKey,
        cmdReceiptId:act.receiptRef,
        journalEntryId:act.journalEntryId,
      },
      outcome,
      org,
    );
    applyStoredReconcileOutcome(org,act.docId,resolved);
    applyResolvedReconcileToScope(scopeKey,currentAct,resolved,isVisible());
  } catch(e){
    if(!isSameScope())return;
    if(isAuthFailure(e)){
      reset(false);
      problem(e);
      return;
    }
    if(isVisible())errorSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):errorSupportRef.value;
    setScopedLastAction(scopeKey,{...act,status:'uncertain',note:'Не удалось сверить квитанцию. Повтор отправки остановлен.'});
    if(isVisible())problem(e);
  } finally {
    reconcilingLastAction.value=false;
  }
}
function notifyScope(role=active.value?.role??attemptedRole.value) {
  emit('scopeChange',{orgId:activeOrg.value,orgTitle:activeOrgTitle.value,role});
}
function retry(){
  if(lastAttemptedRoute.value && unsupportedRoutes.value.has(lastAttemptedRoute.value)){
    const next=new Set(unsupportedRoutes.value);
    next.delete(lastAttemptedRoute.value);
    unsupportedRoutes.value=next;
    const dest=choices.value.find(d=>d.screenKey===lastAttemptedRoute.value);
    if(dest){void select(dest,true);return;}
  }
  reload.value++;
}
function backToQueue(){
  const fallback=choices.value.find(d=>d.role==='chief_accountant' && !unsupportedRoutes.value.has(d.screenKey));
  if(fallback){void select(fallback,true);return;}
  backToCompanies();
}
function backToCompanies(){
  reset(true);
  choices.value=[];
  emit('returnToCompanies');
}
function applyContextMeta(source:object|undefined){
  const orgTitle=readMetaString(source,['orgTitle','orgName','companyName']);
  if(orgTitle)activeOrgTitle.value=orgTitle;
  const period=readMetaString(source,['period','periodLabel']);
  if(period)activePeriod.value=period;
  const freshness=readMetaString(source,['freshness','asOf','updatedAt','dataMode']);
  if(freshness)activeFreshness.value=freshness;
  const day=readMetaString(source,['selectedDay','asOfDay']);
  if(day)activeDay.value=day;
}
function toggleMenu(){
  if(wide.value)railCollapsed.value=!railCollapsed.value;
  else menuOpen.value=!menuOpen.value;
}
function closeMenu(restoreFocus=false){
  menuOpen.value=false;
  if(restoreFocus)void nextTick(()=>menuToggle.value?.focus());
}
function scrollAndFocus(el:HTMLElement|null|undefined):boolean {
  if(!el || !el.isConnected)return false;
  if(typeof el.scrollIntoView==='function'){
    try{el.scrollIntoView({block:'nearest'});}catch{/* ignore unsupported option in headless DOM */}
  }
  el.focus();
  return document.activeElement===el;
}
function deriveInitiatorSelector(el:HTMLElement|null):string {
  if(el){
    const rowId=el.getAttribute('data-af-queue-row');
    if(rowId)return `[data-af-queue-row="${CSS.escape(rowId)}"]`;
    const day=el.getAttribute('data-af-day');
    if(day)return `[data-af-day="${CSS.escape(day)}"]`;
    const approvalId=el.getAttribute('data-af-approval');
    if(approvalId)return `[data-af-approval="${CSS.escape(approvalId)}"]`;
    const primaryId=el.getAttribute('data-af-owner-primary');
    if(primaryId)return `[data-af-owner-primary="${CSS.escape(primaryId)}"]`;
    const panelTrigger=el.getAttribute('data-af-open-panel');
    if(panelTrigger)return `[data-af-open-panel="${CSS.escape(panelTrigger)}"]`;
  }
  if(lastDraft.value)return `[data-af-queue-row="${CSS.escape(lastDraft.value)}"]`;
  if(activeDay.value)return `[data-af-day="${CSS.escape(activeDay.value)}"]`;
  return '';
}
function capturePanelInitiator(explicitSelector='',explicitLabel=''):PanelInitiator {
  const root=shellRoot.value;
  const activeEl=document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const insideShell=Boolean(activeEl && root?.contains(activeEl));
  const explicitEl=explicitSelector && root ? root.querySelector<HTMLElement>(explicitSelector) : null;
  const el=explicitEl ?? (insideShell ? activeEl : null);
  const selector=explicitSelector || deriveInitiatorSelector(el);
  const label=explicitLabel
    || el?.getAttribute('data-af-queue-row')
    || el?.getAttribute('data-af-day')
    || el?.getAttribute('data-af-approval')
    || el?.textContent?.trim().slice(0,80)
    || lastDraft.value
    || activeDay.value
    || '';
  return {
    element:el,
    selector,
    label,
    orgId:activeOrg.value,
    role:active.value?.role??'',
  };
}
function focusSelectedDay(initiator:PanelInitiator|null=null){
  void nextTick(()=>{
    const root=shellRoot.value??document;
    if(
      initiator
      && initiator.orgId===activeOrg.value
      && initiator.role===(active.value?.role??'')
    ){
      if(scrollAndFocus(initiator.element))return;
      if(initiator.selector){
        const matched=root.querySelector<HTMLElement>(initiator.selector);
        if(scrollAndFocus(matched))return;
      }
    }
    if(lastDraft.value){
      const rowEl=root.querySelector<HTMLElement>('[data-af-queue-row="'+CSS.escape(lastDraft.value)+'"]');
      if(scrollAndFocus(rowEl))return;
    }
    const dayEl=activeDay.value
      ? root.querySelector<HTMLElement>('[data-af-day="'+CSS.escape(activeDay.value)+'"]')
      : null;
    if(scrollAndFocus(dayEl))return;
    if(active.value?.role==='org_admin'){
    const adminRoute=readOrgAdminRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='plugins'){
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
    }
  }
  if(active.value?.role==='instance_admin'){
    const instRoute=readInstanceAdminRoute();
    const allowed=active.value.navSections??[];
    if(instRoute.section && allowed.includes(instRoute.section)){
      section.value=instRoute.section;
      if(instRoute.section==='plugins'){
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:instRoute.instId||activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
      }
    }
  }
  if(active.value?.role==='warehouse_marketplace'){
    const wRoute=readWarehouseStockRoute();
    const sRoute=readWarehouseSellersRoute();
    const allowed=active.value.navSections??[];
    if(wRoute.section && allowed.includes(wRoute.section)){
      section.value=wRoute.section;
      if(wRoute.section==='stock'){
        resetWarehouseSellersState(false);
        if(wRoute.directionId)wmsDirectionId.value=wRoute.directionId;
        if(wRoute.warehouseId)wmsWarehouseId.value=wRoute.warehouseId;
        void loadWarehouseStock({requestedLotId:wRoute.lotId});
      } else if(wRoute.section==='sellers'){
        resetWarehouseStockState(false);
        wmsCabinetId.value=sRoute.cabinetId;
        wmsSellerDetailView.value=sRoute.view;
        void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
      } else {
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
      }
    }
  }
  if(active.value?.role==='owner'){
      const heading=root.querySelector<HTMLElement>('[data-af-owner-heading]');
      if(scrollAndFocus(heading))return;
    }
    if(section.value){
      const secEl=root.querySelector<HTMLElement>('[data-ui-element-id="'+CSS.escape(section.value)+'"]');
      if(scrollAndFocus(secEl))return;
    }
    scrollAndFocus(contentEl.value);
  });
}
function focusActivePanelClose(){
  void nextTick(()=>(panel.value==='chat'?chatClose.value:panelClose.value)?.focus());
}
function open(panelName:Panel,preserveOwnerInspector=false){
  if(panel.value===panelName){closePanel(true);return;}
  if(!panel.value && panelName){
    panelInitiator.value=capturePanelInitiator();
  }
  if(!preserveOwnerInspector)ownerInspectorMode.value='';
  helpOpen.value=false;
  menuOpen.value=false;
  panel.value=panelName;
  if(panelName){
    if(!wide.value){
      writeDetailRoute({...(activeDay.value?{day:activeDay.value}:{}),detail:panelName},'push');
      pushedDetailRoute=true;
    }
    focusActivePanelClose();
  }
}
function openDayDetail(day:string,preserveOwnerInspector=false){
  if(!panel.value){
    panelInitiator.value=capturePanelInitiator(`[data-af-day="${CSS.escape(day)}"]`,`День · ${day}`);
  }
  if(!preserveOwnerInspector)ownerInspectorMode.value='';
  activeDay.value=day;
  helpOpen.value=false;
  menuOpen.value=false;
  panel.value='inspector';
  if(!wide.value){
    writeDetailRoute({day,detail:'inspector'},'push');
    pushedDetailRoute=true;
  } else {
    writeDetailRoute({day},'replace');
  }
  focusActivePanelClose();
}
function closePanel(restoreFocus=false){
  const wasOpen=panel.value!=='';
  const initiator=panelInitiator.value;
  panel.value='';
  ownerInspectorMode.value='';
  if(wasOpen){
    panelInitiator.value=null;
    pushedDetailRoute=false;
    writeDetailRoute({detail:''},'replace');
    if(restoreFocus)focusSelectedDay(initiator);
  }
}
function clearCashDayState(clearUrl=false){
  cashRequestSeq++;
  cashSnapshot.value=null;
  cashExpectedSnapshotId.value='';
  cashExpectedPermissionsVersion.value='';
  cashAsOfDay.value='';
  cashHorizonDays.value=30;
  cashCurrency.value='';
  cashDayKind.value='';
  cashOriginSignalId.value='';
  cashPanelState.value={kind:'idle'};
  if(clearUrl){
    writeCashDayRoute({asOfDay:'',day:'',snapshotId:'',horizonDays:null,currency:'',dayKind:'',period:''},'replace');
  }
}
function clearLogisticsState(clearUrl=false){
  logisticsRequestSeq++;
  logisticsAlert.value=null;
  logisticsPanelState.value={kind:'idle'};
  logisticsQuery.value=null;
  if(clearUrl){
    writeLogisticsRoute({alertId:'',baseStart:'',baseEnd:'',currentStart:'',currentEnd:'',currency:''},'replace');
  }
}
function presentLogisticsAlert(alert:LogisticsVarianceAlert){
  const comparison=evaluateLogisticsComparison(alert,activeOrg.value||undefined);
  logisticsAlert.value=alert;
  logisticsPanelState.value={kind:'ready',alert,comparison};
}
function syncEmbeddedLogistics(result:Workspace|undefined){
  const raw=result?.logisticsAlert ?? result?.screen.logisticsAlert;
  if(raw===undefined || raw===null)return;
  if(!ownerAllowedKeys.value.includes('pnl')){
    clearLogisticsState(false);
    return;
  }
  try{
    const parsed=parseLogisticsAlert(raw);
    if(activeOrg.value && parsed.orgId && parsed.orgId!==activeOrg.value){
      logisticsAlert.value=null;
      logisticsPanelState.value={kind:'error',message:'Сведения о логистике относятся к другой организации. Сравнение остановлено.',retryable:false};
      return;
    }
    presentLogisticsAlert(parsed);
    logisticsQuery.value={
      alertId:parsed.id,
      baseStart:parsed.basePeriod.startDay,
      baseEnd:parsed.basePeriod.endDay,
      currentStart:parsed.currentPeriod.startDay,
      currentEnd:parsed.currentPeriod.endDay,
      currency:parsed.currency,
    };
  }catch(e){
    logisticsAlert.value=null;
    const msg=e instanceof Error && e.message.includes('currency_mismatch')
      ?'Несовместимые валюты в данных по логистике. Сравнение остановлено.'
      :'Не удалось прочитать сведения о расходах на логистику.';
    logisticsPanelState.value={kind:'error',message:msg,retryable:false};
  }
}
async function loadOwnerLogistics(opts:{
  query:LogisticsVarianceQuery;
  syncUrl?:boolean;
  urlMode?:'push'|'replace';
}){
  if(!ownerAllowedKeys.value.includes('pnl')){
    logisticsAlert.value=null;
    logisticsPanelState.value={kind:'error',message:'Раздел «Прибыль» недоступен для текущей роли.',retryable:false};
    return;
  }
  const seq=++logisticsRequestSeq;
  const scope=scopeSeq.value;
  const org=activeOrg.value;
  logisticsQuery.value=opts.query;
  if(opts.syncUrl){
    writeLogisticsRoute({
      alertId:opts.query.alertId??'',
      baseStart:opts.query.baseStart,
      baseEnd:opts.query.baseEnd,
      currentStart:opts.query.currentStart,
      currentEnd:opts.query.currentEnd,
      currency:opts.query.currency,
    },opts.urlMode??'replace');
  }
  if(!props.api.loadLogisticsBreakdown){
    if(logisticsAlert.value){
      const base=logisticsAlert.value;
      const next:LogisticsVarianceAlert={
        ...base,
        basePeriod:{...base.basePeriod,startDay:opts.query.baseStart,endDay:opts.query.baseEnd},
        currentPeriod:{...base.currentPeriod,startDay:opts.query.currentStart,endDay:opts.query.currentEnd},
      };
      presentLogisticsAlert(next);
    }
    return;
  }
  logisticsPanelState.value={kind:'loading'};
  try{
    const loaded=await props.api.loadLogisticsBreakdown(opts.query,session.value?.signal);
    if(seq!==logisticsRequestSeq || scope!==scopeSeq.value || org!==activeOrg.value)return;
    if(org && loaded.orgId && loaded.orgId!==org){
      logisticsAlert.value=null;
      logisticsPanelState.value={kind:'error',message:'Сведения о логистике относятся к другой организации. Сравнение остановлено.',retryable:false};
      return;
    }
    presentLogisticsAlert(loaded);
  }catch(e){
    if(seq!==logisticsRequestSeq || scope!==scopeSeq.value || org!==activeOrg.value)return;
    if(isAbort(e))return;
    const status=e instanceof PersonaProblem?e.status:0;
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAuthFailure(e)){
      logisticsAlert.value=null;
      logisticsPanelState.value={
        kind:'error',
        message:'Нет доступа к данным по логистике. Обратитесь к администратору.',
        ...(supportRef?{supportRef}:{}),
        retryable:false,
      };
      return;
    }
    const msg=status>=500 || isNetworkFailure(e)
      ?'Не удалось загрузить сравнение по логистике. Повторите запрос.'
      :'Не удалось проверить данные по логистике.';
    logisticsPanelState.value={
      kind:'error',
      message:msg,
      ...(supportRef?{supportRef}:{}),
      retryable:isNetworkFailure(e) || status>=500 || status===408 || status===429,
    };
  }
}
function openLogisticsFromAlert(){
  if(!ownerAllowedKeys.value.includes('pnl')){
    ownerNavNotice.value='Раздел «Прибыль» недоступен для текущей роли.';
    return;
  }
  logisticsOriginSection.value=ownerActiveKey.value;
  const alert=logisticsAlert.value;
  const q:LogisticsVarianceQuery=logisticsQuery.value??(alert?{
    alertId:alert.id,
    baseStart:alert.basePeriod.startDay,
    baseEnd:alert.basePeriod.endDay,
    currentStart:alert.currentPeriod.startDay,
    currentEnd:alert.currentPeriod.endDay,
    currency:alert.currency,
  }:{
    baseStart:'',
    baseEnd:'',
    currentStart:'',
    currentEnd:'',
    currency:DEFAULT_LOGISTICS_CURRENCY,
  });
  goToOwnerSection('pnl','logistics',true);
  if(props.api.loadLogisticsBreakdown){
    void loadOwnerLogistics({query:q,syncUrl:true,urlMode:'replace'});
  } else if(alert){
    writeLogisticsRoute({
      alertId:q.alertId??'',
      baseStart:q.baseStart,
      baseEnd:q.baseEnd,
      currentStart:q.currentStart,
      currentEnd:q.currentEnd,
      currency:q.currency,
    },'replace');
    presentLogisticsAlert(alert);
  }
}
function applyLogisticsPeriods(selection:LogisticsPeriodSelection){
  const cur=logisticsQuery.value;
  const alert=logisticsAlert.value;
  const alertId=cur?.alertId??alert?.id;
  const query:LogisticsVarianceQuery={
    ...(alertId?{alertId}:{}),
    baseStart:selection.baseStart,
    baseEnd:selection.baseEnd,
    currentStart:selection.currentStart,
    currentEnd:selection.currentEnd,
    currency:cur?.currency??alert?.currency??DEFAULT_LOGISTICS_CURRENCY,
  };
  void loadOwnerLogistics({query,syncUrl:true,urlMode:'replace'});
}
function retryLogistics(){
  if(!logisticsQuery.value)return;
  void loadOwnerLogistics({query:logisticsQuery.value,syncUrl:false});
}
function backFromLogistics(){
  const origin=logisticsOriginSection.value;
  if(ownerBackStack.value.length){
    ownerGoBack();
  } else {
    goToOwnerSection(origin,'',false);
  }
  void nextTick(()=>{
    const trigger=shellRoot.value?.querySelector<HTMLElement>('[data-af-logistics-alert-trigger]');
    scrollAndFocus(trigger??shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-heading]')??contentEl.value);
  });
}
function syncEmbeddedForecast(screen:Workspace['screen']|undefined){
  if(!screen || screen.forecast===undefined || screen.forecast===null)return;
  try{
    const parsed=parseForecastSnapshot(screen.forecast);
    if(activeOrg.value && parsed.orgId && parsed.orgId!==activeOrg.value){
      cashSnapshot.value=null;
      cashPanelState.value={kind:'error',message:'Снимок относится к другой организации. Раскрытие остановлено.',retryable:false};
      return;
    }
    cashSnapshot.value=parsed;
    if(!cashAsOfDay.value)cashAsOfDay.value=parsed.asOfDay;
    if(!cashCurrency.value)cashCurrency.value=parsed.currency;
    cashHorizonDays.value=parsed.horizonDays;
    if(!cashExpectedSnapshotId.value && parsed.id)cashExpectedSnapshotId.value=parsed.id;
    if(!cashExpectedPermissionsVersion.value && parsed.permissionsVersion){
      cashExpectedPermissionsVersion.value=parsed.permissionsVersion;
    }
    if(!activeDay.value){
      activeDay.value=resolveMinimumDay(parsed)??resolveFirstGapDay(parsed)??'';
    }
  }catch(e){
    cashSnapshot.value=null;
    const msg=e instanceof Error && e.message.includes('currency_mismatch')
      ?'Несовместимые валюты в снимке прогноза. Раскрытие остановлено.'
      :'Не удалось прочитать снимок прогноза.';
    cashPanelState.value={kind:'error',message:msg,retryable:false};
  }
}
async function loadOwnerCashDay(opts:{
  day:string;
  dayKind?:CashDayKind|'';
  snapshotId?:string;
  asOfDay?:string;
  horizonDays?:30|90;
  currency?:string;
  permissionsVersion?:string;
  replaceSnapshot?:boolean;
  syncUrl?:boolean;
  urlMode?:'push'|'replace';
}){
  if(active.value?.role!=='owner' || !ownerAllowedKeys.value.includes('cash')){
    cashSnapshot.value=null;
    cashPanelState.value={kind:'error',message:'Раздел «Деньги» недоступен для текущей роли.',retryable:false};
    return;
  }
  const asOfDay=opts.asOfDay||cashAsOfDay.value||cashSnapshot.value?.asOfDay||'';
  const currency=(opts.currency||cashCurrency.value||cashSnapshot.value?.currency||'').toUpperCase();
  const horizonDays:30|90=opts.horizonDays??cashHorizonDays.value??cashSnapshot.value?.horizonDays??30;
  const day=opts.day;
  const expectedSnapshotId=opts.replaceSnapshot?'':(opts.snapshotId??cashExpectedSnapshotId.value);
  const expectedPermissionsVersion=opts.replaceSnapshot?'':(opts.permissionsVersion??cashExpectedPermissionsVersion.value);
  if(opts.dayKind!==undefined)cashDayKind.value=opts.dayKind;
  if(day)activeDay.value=day;
  if(asOfDay)cashAsOfDay.value=asOfDay;
  if(currency)cashCurrency.value=currency;
  cashHorizonDays.value=horizonDays;
  if(opts.syncUrl!==false){
    writeCashDayRoute({
      asOfDay,
      day,
      snapshotId:opts.replaceSnapshot?'':expectedSnapshotId,
      horizonDays,
      currency,
      dayKind:cashDayKind.value,
      period:activePeriod.value,
    },opts.urlMode??'replace');
  }
  const reqId=++cashRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const signal=session.value?.signal;
  if(props.api.loadForecastSnapshot && asOfDay && currency){
    cashPanelState.value={kind:'loading',day,snapshotId:expectedSnapshotId};
    try{
      const loaded=await props.api.loadForecastSnapshot(
        {asOfDay,horizonDays,currency:currency as CurrencyCode},
        signal,
      );
      if(signal?.aborted || reqId!==cashRequestSeq || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??'')){
        return;
      }
      const verification=verifyCashDaySnapshot(loaded,{
        ...(expectedSnapshotId?{snapshotId:expectedSnapshotId}:{}),
        ...(org?{orgId:org}:{}),
        currency,
        asOfDay,
        horizonDays,
        ...(expectedPermissionsVersion?{permissionsVersion:expectedPermissionsVersion}:{}),
        ...(day?{day}:{}),
      });
      if(verification.status==='ok'){
        cashSnapshot.value=verification.snapshot;
        if(opts.replaceSnapshot || !cashExpectedSnapshotId.value){
          cashExpectedSnapshotId.value=verification.snapshot.id;
        }
        if(opts.replaceSnapshot || !cashExpectedPermissionsVersion.value){
          cashExpectedPermissionsVersion.value=verification.snapshot.permissionsVersion??'';
        }
        if(verification.day)activeDay.value=verification.day;
        if(opts.syncUrl!==false){
          writeCashDayRoute({
            asOfDay:verification.snapshot.asOfDay,
            day:verification.day||day,
            snapshotId:verification.snapshot.id,
            horizonDays:verification.snapshot.horizonDays,
            currency:verification.snapshot.currency,
            dayKind:cashDayKind.value,
            period:activePeriod.value,
          },'replace');
        }
      }
      cashPanelState.value={kind:'verified',verification};
    }catch(e){
      if(signal?.aborted || reqId!==cashRequestSeq || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??'')){
        return;
      }
      const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
      if(e instanceof PersonaProblem && e.status===404 && expectedSnapshotId){
        cashSnapshot.value=null;
        cashPanelState.value={
          kind:'unavailable',
          expectedId:expectedSnapshotId,
          message:e.message||'Запрошенный снимок не найден.',
          ...(supportRef?{supportRef}:{}),
        };
        return;
      }
      if(isAuthFailure(e)){
        cashSnapshot.value=null;
        const msg=e instanceof PersonaProblem
          ?e.message
          :'Доступ к составу дня запрещён.';
        cashPanelState.value={
          kind:'error',
          message:msg,
          ...(supportRef?{supportRef}:{}),
          retryable:false,
        };
        return;
      }
      if(e instanceof Error && e.message.includes('currency_mismatch')){
        cashSnapshot.value=null;
        cashPanelState.value={
          kind:'error',
          message:'Несовместимые валюты в ответе прогноза. Раскрытие остановлено.',
          retryable:false,
        };
        return;
      }
      const retryable=isNetworkFailure(e);
      cashPanelState.value={
        kind:'error',
        message:e instanceof PersonaProblem?e.message:'Не удалось загрузить состав дня.',
        ...(supportRef?{supportRef}:{}),
        retryable,
      };
    }
    return;
  }
  const embedded=cashSnapshot.value;
  if(!embedded){
    cashPanelState.value={kind:'idle'};
    return;
  }
  const verification=verifyCashDaySnapshot(embedded,{
    ...(expectedSnapshotId?{snapshotId:expectedSnapshotId}:{}),
    ...(org?{orgId:org}:{}),
    ...(currency?{currency}:{}),
    ...(asOfDay?{asOfDay}:{}),
    horizonDays,
    ...(expectedPermissionsVersion?{permissionsVersion:expectedPermissionsVersion}:{}),
    ...(day?{day}:{}),
  });
  cashPanelState.value={kind:'verified',verification};
}
function openOwnerDayDrilldown(target:CashDayDrilldownTarget,recordBack=true){
  if(!ownerAllowedKeys.value.includes('cash')){
    ownerNavNotice.value='Раздел «Деньги» недоступен для текущей роли.';
    return;
  }
  cashOriginSignalId.value=target.signalId||'forecast_minimum';
  cashExpectedSnapshotId.value=target.snapshotId;
  cashExpectedPermissionsVersion.value=target.permissionsVersion??'';
  cashAsOfDay.value=target.asOfDay;
  cashHorizonDays.value=target.horizonDays;
  cashCurrency.value=target.currency;
  cashDayKind.value=target.dayKind;
  activeDay.value=target.day;
  goToOwnerSection('cash','forecast_minimum',recordBack,'forecast_minimum');
  void loadOwnerCashDay({
    day:target.day,
    dayKind:target.dayKind,
    snapshotId:target.snapshotId,
    asOfDay:target.asOfDay,
    horizonDays:target.horizonDays,
    currency:target.currency,
    permissionsVersion:target.permissionsVersion??'',
    syncUrl:true,
    urlMode:'replace',
  });
}
function switchOwnerCashDay(day:string,dayKind:CashDayKind){
  cashDayKind.value=dayKind;
  activeDay.value=day;
  void loadOwnerCashDay({
    day,
    dayKind,
    snapshotId:cashExpectedSnapshotId.value,
    asOfDay:cashAsOfDay.value,
    horizonDays:cashHorizonDays.value,
    currency:cashCurrency.value,
    syncUrl:true,
    urlMode:'push',
  });
}
function refreshOwnerCashDay(){
  void loadOwnerCashDay({
    day:activeDay.value,
    dayKind:cashDayKind.value,
    snapshotId:cashExpectedSnapshotId.value,
    asOfDay:cashAsOfDay.value,
    horizonDays:cashHorizonDays.value,
    currency:cashCurrency.value,
    syncUrl:false,
  });
}
function refreshAllOwnerCashDay(){
  // Explicit full refresh: accepts the latest snapshot version cleanly and re-reads header + series + rows.
  void loadOwnerCashDay({
    day:activeDay.value,
    dayKind:cashDayKind.value,
    asOfDay:cashAsOfDay.value,
    horizonDays:cashHorizonDays.value,
    currency:cashCurrency.value,
    replaceSnapshot:true,
    syncUrl:true,
    urlMode:'replace',
  });
}
function focusOriginSignal(){
  const signalId=cashOriginSignalId.value||'forecast_minimum';
  void nextTick(()=>{
    const root=shellRoot.value;
    if(!root)return;
    const trigger=root.querySelector<HTMLElement>(`[data-af-signal-trigger="${CSS.escape(signalId)}"]`)
      ?? root.querySelector<HTMLElement>(`[data-af-cockpit-signal="${CSS.escape(signalId)}"]`)
      ?? root.querySelector<HTMLElement>('[data-af-owner-heading]');
    scrollAndFocus(trigger??contentEl.value);
  });
}
function backToOriginSignal(){
  if(panel.value)closePanel(false);
  if(ownerBackStack.value.length){
    ownerGoBack();
    focusOriginSignal();
    return;
  }
  if(ownerAllowedKeys.value.includes('cockpit')){
    goToOwnerSection('cockpit','',false);
    focusOriginSignal();
  }
}
function reset(clearOrgState=false) {
  chat.value?.seal();
  epoch.value++;
  clearCashDayState(clearOrgState);
  clearLogisticsState(clearOrgState);
  error.value=errorSupportRef.value=panel.value=section.value=domain.value=entry.value=routeNotice.value=ownerNavNotice.value='';
  ownerInspectorMode.value='';
  actionResult.value=null;
  pendingActionConfirm.value=null;
  errorIsAuth.value=snapshotOffline.value=false;
  signed.value=reversed.value=mismatch.value=false;
  menuOpen.value=false;
  pushedDetailRoute=false;
  selected.value=undefined;
  activeExtensionBinding.value=null;
  shortcutBindings.clear();
  extensionNotice.value='';
  localRegistry.value=new ContributionRegistry();
  dialog.value?.close();
  if(errorIsAuth.value){
    clearApprovalState(false);
  }
  page.value=active.value=chief.value=undefined;
  panelInitiator.value=null;
  activePeriod.value=activeFreshness.value=activeDay.value='';
  if(clearOrgState){
    resetGlobalPalette(true);
    resetAdminPluginsState(true);
    resetAdminStudioState(true);
    resetInstancePluginsState(true);
    resetWarehouseStockState(true);
    resetWarehouseSellersState(true);
    resetMonthCloseState(true);
    clearApprovalState(true);
    savedReturnStateByScope.clear();
    pendingSaveAttemptsByScope.value={};
    roleRevokedNotice.value='';
    lastActionsByScope.value={};
    pendingRoleSwitch.value=null;
    helpOpen.value=false;
    lastDraft.value='';
    bookmarkOrg.value='';
    attemptedRole.value='';
    queueFilter.value='';
    ownerActiveKey.value='cockpit';
    ownerFilter.value='';
    selectedOwnerRowBySection.value={};
    ownerRowMissingNotice.value='';
    resetOwnerHistory();
    pendingNavMeta=null;
    contextGen++;
    ownerSearchQuery.value='';
    clearRoleContextUrlParams(true);
  }
}
function rejectOrgMismatch(){
  reset(true);
  mismatch.value=true;
  error.value='Контекст компании не совпадает с выбранной областью. Документ не открыт.';
}
function bookmarkDoc(id:string){
  lastDraft.value=id;
  bookmarkOrg.value=activeOrg.value;
  if(routeNotice.value)return;
  writeQueueRoute({docId:id});
}
function updateFilter(filter:string){
  queueFilter.value=filter;
  writeQueueRoute({filter});
}
function focusRestoredReturnTarget(saved:SavedRoleReturnState){
  void nextTick(()=>{
    const root=shellRoot.value;
    if(!root)return;
    if(activeDay.value){
      const pickBtn=root.querySelector<HTMLElement>(`[data-af-cash-pick-date="${CSS.escape(activeDay.value)}"]`);
      if(scrollAndFocus(pickBtn))return;
      const dayBtn=root.querySelector<HTMLElement>(`[data-af-day="${CSS.escape(activeDay.value)}"]`);
      if(scrollAndFocus(dayBtn))return;
    }
    if(saved.focusSelector){
      const matched=root.querySelector<HTMLElement>(saved.focusSelector);
      if(scrollAndFocus(matched))return;
    }
    if(ownerSelectedRow.value){
      const rowBtn=root.querySelector<HTMLElement>(`[data-af-owner-row-select="${CSS.escape(ownerSelectedRow.value)}"]`);
      if(scrollAndFocus(rowBtn))return;
    }
    const heading=root.querySelector<HTMLElement>('[data-af-owner-heading]');
    if(scrollAndFocus(heading))return;
    scrollAndFocus(contentEl.value);
  });
}
async function select(d:Destination,activate=true,bypassUnsavedGuard=false) {
  const sessionSignal=session.value?.signal;
  if(!sessionSignal || sessionSignal.aborted || !roles.includes(d.role as PersonaId))return;
  if(unsupportedRoutes.value.has(d.screenKey))return;
  const destValidTo=pickEarliestValidToSecs([readValidToSecs(d),lastNavValidToSecs]);
  if(isExpiredAt(destValidTo,effectiveNowSecs())){
    lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
    return;
  }
  if(activate && busy.value && attemptedRole.value===d.role && !pendingRoleSwitch.value)return;
  if(
    activate
    && !bypassUnsavedGuard
    && active.value
    && active.value.role!==d.role
    && !mismatch.value
    && hasUnsavedRoleEdits()
  ){
    const triggerEl=document.activeElement instanceof HTMLElement && shellRoot.value?.contains(document.activeElement)
      ? document.activeElement
      : null;
    pendingRoleSwitch.value={destination:d,activate,triggerEl};
    void nextTick(()=>{
      shellRoot.value?.querySelector<HTMLButtonElement>('[data-af-switch-stay]')?.focus();
    });
    return;
  }
  const prevRole=active.value?.role??'';
  if(activate && prevRole && prevRole!==d.role){
    resetGlobalPalette(true);
  }
  if(activate && prevRole && prevRole!==d.role && !mismatch.value && !errorIsAuth.value){
    captureRoleReturnState(activeOrg.value,prevRole);
  }
  selectController?.abort();
  const currentSelectCtrl=new AbortController();
  selectController=currentSelectCtrl;
  const signal=AbortSignal.any([sessionSignal,currentSelectCtrl.signal]);
  const seq=++scopeSeq.value;
  const expectedOrg=activeOrg.value;
  const prevPage=page.value;
  const prevActive=active.value;
  const hadSnapshot=!protectedViewLocked.value && !resumeVerificationPending.value && !isCurrentAssignmentExpired()
    && Boolean(prevPage && prevActive && !mismatch.value && (!expectedOrg || prevPage.orgId===undefined || prevPage.orgId===expectedOrg));
  lastAttemptedRoute.value=d.screenKey;
  const navMeta=pendingNavMeta && (!expectedOrg || pendingNavMeta.orgId===expectedOrg)?pendingNavMeta:null;
  pendingNavMeta=null;
  if(hadSnapshot){
    error.value=errorSupportRef.value='';
    errorIsAuth.value=false;
  } else {
    const keepNavPeriod=navMeta?navMeta.period:(!activate?activePeriod.value:'');
    const keepNavFreshness=navMeta?navMeta.freshness:(!activate?activeFreshness.value:'');
    const keepNavDay=navMeta?navMeta.selectedDay:(!activate?activeDay.value:'');
    reset(false);
    if(keepNavPeriod)activePeriod.value=keepNavPeriod;
    if(keepNavFreshness)activeFreshness.value=keepNavFreshness;
    if(keepNavDay)activeDay.value=keepNavDay;
  }
  roleRevokedNotice.value='';
  attemptedRole.value=d.role;
  let activatedOnServer=false;
  busy.value=true;
  try {
    if(activate){
      await props.api.activate(d.role,signal);
      if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
      activatedOnServer=true;
    }
    if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
    const reuseBookmark=d.role==='chief_accountant' && lastDraft.value && (!expectedOrg || bookmarkOrg.value===expectedOrg);
    const requestedDoc=reuseBookmark?lastDraft.value:'';
    const after=requestedDoc?'='+requestedDoc:'';
    let result=await props.api.screen(d.screenKey,after,signal);
    if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
    updateServerClock(result);
    updateServerClock(result.screen);
    if(!matchesExpectedOrg(expectedOrg,result,d.role,lastNavPermissionsVersion)){
      const permsMismatch=Boolean(lastNavPermissionsVersion && readPermissionsVersion(result) && readPermissionsVersion(result)!==lastNavPermissionsVersion);
      if(permsMismatch){
        lockProtectedView('Версия прав изменилась. Выполните повторную проверку допуска.',{isAuth:true,clearChoices:true,preserveReceipt:true});
      } else {
        rejectOrgMismatch();
      }
      return;
    }
    const resultValidTo=pickEarliestValidToSecs([destValidTo,readValidToSecs(result),readValidToSecs(result.screen)]);
    if(isExpiredAt(resultValidTo,effectiveNowSecs())){
      lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(requestedDoc && (!result.drafts || !result.drafts.some(item=>item.id===requestedDoc))){
      routeNotice.value=`Документ ${requestedDoc} не найден в доступной очереди.`;
      // Positional `after='=docId'` slices `d.id >= docId` and cannot confirm global queue emptiness.
      const baseResult=await props.api.screen(d.screenKey,'',signal);
      if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
      updateServerClock(baseResult);
      updateServerClock(baseResult.screen);
      if(!matchesExpectedOrg(expectedOrg,baseResult,d.role,lastNavPermissionsVersion)){
        rejectOrgMismatch();
        return;
      }
      result=baseResult;
    }
    if(hadSnapshot){
      chat.value?.seal();
      epoch.value++;
      panel.value=section.value=domain.value=entry.value=ownerNavNotice.value=ownerRowMissingNotice.value='';
      selectedOwnerRowBySection.value={};
      panelInitiator.value=null;
      helpOpen.value=false;
      if(!requestedDoc || (result.drafts && result.drafts.some(item=>item.id===requestedDoc))){
        routeNotice.value='';
      }
      signed.value=reversed.value=mismatch.value=false;
      menuOpen.value=false;
      pushedDetailRoute=false;
      selected.value=undefined;
      localRegistry.value=new ContributionRegistry();
      dialog.value?.close();
    }
    snapshotOffline.value=false;
    active.value=d;
    attemptedRole.value=d.role;
    activePermissionsVersion.value=readPermissionsVersion(result)||lastNavPermissionsVersion;
    protectedViewLocked.value=false;
    resumeVerificationPending.value=false;
    armExpiryTimer(resultValidTo);
    const savedReturn=activate?savedReturnStateByScope.get(roleScopeKey(expectedOrg,d.role)):undefined;
    if(navMeta && (!prevRole || prevRole===d.role)){
      activePeriod.value=navMeta.period;
      activeFreshness.value=navMeta.freshness;
      activeDay.value=navMeta.selectedDay;
    } else if(prevRole!==d.role){
      activePeriod.value='';
      activeDay.value='';
      activeFreshness.value='';
    }
    applyContextMeta(result);
    applyContextMeta(result.screen);
    if(savedReturn?.period && !activePeriod.value){
      activePeriod.value=savedReturn.period;
    }
    const detailRoute=readDetailRoute();
    if((detailRoute.day || detailRoute.detail) && !isHistoryDetailStateCurrent()){
      writeDetailRoute({day:'',detail:''},'replace');
    } else if(!activeDay.value && detailRoute.day && isDayCompatibleWithPeriod(detailRoute.day,activePeriod.value)){
      activeDay.value=detailRoute.day;
    }
    page.value=result;
    if(d.role==='owner'){
      pruneOwnerHistory(ownerAllowedKeys.value);
    }
    if(activate && choices.value.length>1){
      writeRoleRoute({role:d.role},prevRole && prevRole!==d.role?'push':'replace');
    }
    if(d.role==='org_admin'){
      const adminRoute=readOrgAdminRoute();
      const studioRoute=readOrgStudioRoute();
      const allowed=d.navSections??[];
      const targetSection=adminRoute.section && allowed.includes(adminRoute.section)
        ? adminRoute.section
        : (allowed.includes('roles')?'roles':(allowed[0]??''));
      section.value=targetSection;
      if(targetSection==='plugins'){
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(targetSection==='studio'){
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      }
    }
    if(d.role==='instance_admin'){
      const instRoute=readInstanceAdminRoute();
      const allowed=d.navSections??[];
      const targetSection=instRoute.section && allowed.includes(instRoute.section)
        ? instRoute.section
        : (allowed.includes('system')?'system':(allowed[0]??''));
      section.value=targetSection;
      const resolvedInst=props.installationId??(readInstallationId(d)||readInstallationId(result)||instRoute.instId||activeInstallationId.value);
      if(resolvedInst!==activeInstallationId.value){
        resetInstancePluginsState(false);
        activeInstallationId.value=resolvedInst;
      }
      if(targetSection==='plugins'){
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
      }
    }
    if(d.role==='warehouse_marketplace'){
      const wRoute=readWarehouseStockRoute();
      const sRoute=readWarehouseSellersRoute();
      const allowed=d.navSections??[];
      const targetSection=wRoute.section && allowed.includes(wRoute.section)
        ? wRoute.section
        : (allowed.includes('stock')?'stock':(allowed[0]??''));
      section.value=targetSection;
      const routeDir=wRoute.directionId || readMetaString(d,['directionId','direction_id']) || readMetaString(result,['directionId','direction_id']) || 'dir_default';
      if(routeDir!==wmsDirectionId.value){
        resetWarehouseStockState(false);
        wmsDirectionId.value=routeDir;
      }
      wmsWarehouseId.value=wRoute.warehouseId;
      wmsCabinetId.value=sRoute.cabinetId;
      wmsSellerDetailView.value=sRoute.view;
      if(targetSection==='stock'){
        resetWarehouseSellersState(false);
        void loadWarehouseStock({requestedLotId:wRoute.lotId});
      } else if(targetSection==='sellers'){
        resetWarehouseStockState(false);
        void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
      } else {
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
      }
    }
    if(d.navSections?.includes('close')){
      const mcRoute=readMonthCloseRoute();
      if(mcRoute.section==='close'){
        section.value='close';
        if(mcRoute.book)mcBookCode.value=mcRoute.book;
        if(mcRoute.period)mcPeriod.value=mcRoute.period;
        else if(!mcPeriod.value && activePeriod.value)mcPeriod.value=activePeriod.value;
        mcSourceFilter.value=mcRoute.filter;
        mcSearchQuery.value=mcRoute.query;
        if(mcRoute.pos!==null)mcScrollPosition.value=mcRoute.pos;
        if(mcRoute.tab==='consent'){
          void openMonthCloseConsent(mcRoute.runId||undefined);
        } else {
          mcTab.value='readiness';
          void loadMonthCloseReadiness({
            ...(mcRoute.findingKey?{requestedFindingKey:mcRoute.findingKey}:{}),
            preserveFilters:true,
          });
        }
      }
    }
    if(d.role==='owner'){
      const cashRoute=readCashDayRoute();
      if(cashRoute.period && !activePeriod.value)activePeriod.value=cashRoute.period;
      if(cashRoute.asOfDay)cashAsOfDay.value=cashRoute.asOfDay;
      if(cashRoute.horizonDays)cashHorizonDays.value=cashRoute.horizonDays;
      if(cashRoute.currency)cashCurrency.value=cashRoute.currency;
      if(cashRoute.snapshotId)cashExpectedSnapshotId.value=cashRoute.snapshotId;
      if(cashRoute.dayKind)cashDayKind.value=cashRoute.dayKind;
      if(cashRoute.day && isDayCompatibleWithPeriod(cashRoute.day,activePeriod.value)){
        activeDay.value=cashRoute.day;
      }
      if(savedReturn){
        if(!activePeriod.value && savedReturn.period)activePeriod.value=savedReturn.period;
        if(ownerAllowedKeys.value.includes(savedReturn.ownerSection)){
          ownerActiveKey.value=savedReturn.ownerSection;
          section.value=savedReturn.ownerSection;
          ownerFilter.value=savedReturn.ownerFilter;
          if(savedReturn.ownerSection==='cash'){
            if(savedReturn.cashAsOfDay)cashAsOfDay.value=savedReturn.cashAsOfDay;
            if(savedReturn.cashHorizonDays)cashHorizonDays.value=savedReturn.cashHorizonDays;
            if(savedReturn.cashCurrency)cashCurrency.value=savedReturn.cashCurrency;
            if(savedReturn.cashSnapshotId)cashExpectedSnapshotId.value=savedReturn.cashSnapshotId;
            if(savedReturn.cashDayKind)cashDayKind.value=savedReturn.cashDayKind;
            if(savedReturn.cashPermissionsVersion)cashExpectedPermissionsVersion.value=savedReturn.cashPermissionsVersion;
          }
          if(savedReturn.ownerRow)reconcileOwnerSelectedRow(savedReturn.ownerSection,savedReturn.ownerRow,false);
        } else {
          const fallback=ownerAllowedKeys.value[0]??'cockpit';
          ownerActiveKey.value=fallback;
          section.value=fallback;
          ownerFilter.value='';
          ownerNavNotice.value=`Раздел «${sectionLabel(savedReturn.ownerSection)}» больше недоступен для текущей роли. Показан разрешённый раздел.`;
        }
      }
      syncEmbeddedForecast(result.screen);
      syncEmbeddedLogistics(result);
      if(!savedReturn){
        syncOwnerRouteFromUrl('replace');
      } else {
        writeOwnerRoute({section:ownerActiveKey.value,filter:ownerFilter.value,row:ownerSelectedRow.value},'replace');
      }
      if(savedReturn?.day){
        const effectivePeriod=activePeriod.value;
        if(cashSnapshot.value){
          const hasDay=cashSnapshot.value.dailySeries.some(p=>p.day===savedReturn.day);
          if(hasDay){
            activeDay.value=savedReturn.day;
          } else {
            // Incompatible day in newly loaded snapshot: never auto-substitute another date.
            activeDay.value='';
          }
        } else if(isDayCompatibleWithPeriod(savedReturn.day,effectivePeriod)){
          activeDay.value=savedReturn.day;
        } else {
          activeDay.value='';
          ownerNavNotice.value=`Сохранённый день ${savedReturn.day} не входит в текущий период ${effectivePeriod}. Выберите дату заново.`;
        }
      }
      const logRoute=readLogisticsRoute();
      if(ownerActiveKey.value==='pnl' && (ownerFilter.value==='logistics' || logRoute.alertId || logRoute.baseStart)){
        const q:LogisticsVarianceQuery|null=(logRoute.baseStart && logRoute.baseEnd && logRoute.currentStart && logRoute.currentEnd)
          ? {
              ...(logRoute.alertId?{alertId:logRoute.alertId}:{}),
              baseStart:logRoute.baseStart,
              baseEnd:logRoute.baseEnd,
              currentStart:logRoute.currentStart,
              currentEnd:logRoute.currentEnd,
              currency:logRoute.currency||logisticsAlert.value?.currency||DEFAULT_LOGISTICS_CURRENCY,
            }
          : logisticsQuery.value;
        if(q && props.api.loadLogisticsBreakdown){
          void loadOwnerLogistics({query:q,syncUrl:true,urlMode:'replace'});
        } else if(q){
          writeLogisticsRoute({
            alertId:q.alertId??'',
            baseStart:q.baseStart,
            baseEnd:q.baseEnd,
            currentStart:q.currentStart,
            currentEnd:q.currentEnd,
            currency:q.currency,
          },'replace');
        }
      }
      if(ownerActiveKey.value==='cash' && (savedReturn?.day || cashRoute.day || cashRoute.snapshotId || cashRoute.asOfDay || cashSnapshot.value)){
        const targetDay=savedReturn?.day||cashRoute.day||activeDay.value;
        void loadOwnerCashDay({
          day:targetDay,
          dayKind:savedReturn?.cashDayKind||cashRoute.dayKind||cashDayKind.value,
          ...(cashExpectedSnapshotId.value?{snapshotId:cashExpectedSnapshotId.value}:(cashRoute.snapshotId?{snapshotId:cashRoute.snapshotId}:{})),
          ...(cashAsOfDay.value?{asOfDay:cashAsOfDay.value}:(cashRoute.asOfDay?{asOfDay:cashRoute.asOfDay}:{})),
          ...(cashHorizonDays.value?{horizonDays:cashHorizonDays.value}:(cashRoute.horizonDays?{horizonDays:cashRoute.horizonDays}:{})),
          ...(cashCurrency.value?{currency:cashCurrency.value}:(cashRoute.currency?{currency:cashRoute.currency}:{})),
          syncUrl:true,
          urlMode:'replace',
        });
      }
      if(savedReturn){
        focusRestoredReturnTarget(savedReturn);
      }
    } else if(activate && prevRole==='owner'){
      writeOwnerRoute({section:'',filter:'',row:''},'replace');
      writeCashDayRoute({asOfDay:'',day:'',snapshotId:'',horizonDays:null,currency:'',dayKind:'',period:''},'replace');
    }
    if(d.role==='chief_accountant'){
      chief.value=result;
      if(savedReturn && activeOrg.value===expectedOrg){
        focusRestoredReturnTarget(savedReturn);
      }
    }
    notifyScope(d.role);
  } catch(e){
    if(!signal.aborted && seq===scopeSeq.value){
      if(isAuthFailure(e)){
        notifyScope(d.role);
        await handleRoleRevocation(d.role,prevActive?.role??'',e,true);
      } else if(isSchemaError(e)){
        const next=new Set(unsupportedRoutes.value);
        next.add(d.screenKey);
        unsupportedRoutes.value=next;
        reset(false);
        problem(e);
      } else if(activatedOnServer){
        // Server session has already switched to d.role: never retain prevActive's snapshot or actions.
        reset(false);
        attemptedRole.value=d.role;
        snapshotOffline.value=false;
        notifyScope(d.role);
        problem(e);
      } else if(hadSnapshot && !protectedViewLocked.value && !resumeVerificationPending.value && isNetworkFailure(e)){
        snapshotOffline.value=true;
        attemptedRole.value=prevActive?.role??'';
        notifyScope(prevActive?.role??'');
        problem(e);
      } else {
        if(protectedViewLocked.value || resumeVerificationPending.value){
          lockProtectedView('Не удалось подтвердить допуск. Прежние данные закрыты.',{isAuth:false,awaitResume:false,clearChoices:true,preserveReceipt:true});
          errorSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
        } else {
          reset(false);
          problem(e);
        }
      }
    }
  }
  finally {
    if(selectController===currentSelectCtrl)selectController=null;
    if(!signal.aborted && seq===scopeSeq.value)busy.value=false;
  }
}
watch([()=>props.api,()=>props.orgId,()=>props.installationId,reload],async ([api,orgId,installationId])=>{
  const controller=new AbortController();
  session.value=controller;
  onWatcherCleanup(()=>controller.abort());
  const seq=++scopeSeq.value;
  const nextOrg=orgId??'';
  const nextInst=(installationId??'').trim();
  const orgChanged=nextOrg!==activeOrg.value;
  const instChanged=Boolean(installationId!==undefined && nextInst!==activeInstallationId.value);
  const wasLockedOrResuming=protectedViewLocked.value||resumeVerificationPending.value||isCurrentAssignmentExpired();
  const hadSnapshot=!orgChanged && !instChanged && !wasLockedOrResuming && Boolean(page.value && active.value && !mismatch.value);
  const keepHelp=!orgChanged && !instChanged && !wasLockedOrResuming && helpOpen.value;
  activeOrg.value=nextOrg;
  if(instChanged){
    resetInstancePluginsState(true);
    activeInstallationId.value=nextInst;
  } else if(installationId!==undefined && nextInst){
    activeInstallationId.value=nextInst;
  }
  activeOrgTitle.value=props.orgTitle??(orgChanged||wasLockedOrResuming?'':activeOrgTitle.value);
  if(hadSnapshot){
    error.value=errorSupportRef.value='';
    errorIsAuth.value=false;
  } else {
    reset(orgChanged);
    if(wasLockedOrResuming){
      clearExpiryTimer();
      activeValidToSecs.value=null;
      activePermissionsVersion.value='';
      lastNavValidToSecs=null;
      lastNavPermissionsVersion='';
      protectedViewLocked.value=true;
      stripReceiptsForLock();
    }
    if(keepHelp)helpOpen.value=true;
  }
  if(orgChanged){
    clearExpiryTimer();
    activeValidToSecs.value=null;
    activePermissionsVersion.value='';
    lastNavValidToSecs=null;
    lastNavPermissionsVersion='';
    protectedViewLocked.value=false;
    resumeVerificationPending.value=false;
    unsupportedRoutes.value=new Set();
    writeQueueRoute({docId:'',filter:''});
  } else if(!wasLockedOrResuming && !lastDraft.value){
    const routeState=readQueueRoute();
    if(routeState.docId){
      lastDraft.value=routeState.docId;
      bookmarkOrg.value=nextOrg;
    }
    if(routeState.filter && !queueFilter.value){
      queueFilter.value=routeState.filter;
    }
  }
  if(!hadSnapshot){
    choices.value=[];
    notifyScope('');
  }
  busy.value=true;
  try {
    const nav=await api.shell(controller.signal);
    if(controller.signal.aborted || seq!==scopeSeq.value)return;
    updateServerClock(nav);
    const navPerms=readPermissionsVersion(nav);
    const navValidTo=readValidToSecs(nav);
    lastNavPermissionsVersion=navPerms;
    lastNavValidToSecs=navValidTo;
    if(nextOrg && nav.orgId && nav.orgId!==nextOrg){
      rejectOrgMismatch();
      return;
    }
    if(isExpiredAt(navValidTo,effectiveNowSecs())){
      lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
      return;
    }
    const rawChoices=nav.destinations.filter(d=>roles.includes(d.role as PersonaId));
    const liveChoices=rawChoices.filter(d=>!isExpiredAt(pickEarliestValidToSecs([readValidToSecs(d),navValidTo]),effectiveNowSecs()));
    if(rawChoices.length>0 && liveChoices.length===0){
      lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
      return;
    }
    snapshotOffline.value=false;
    if(nav.orgId && !activeOrg.value)activeOrg.value=nav.orgId;
    const navInst=readInstallationId(nav);
    if(navInst && !props.installationId){
      if(activeInstallationId.value && navInst!==activeInstallationId.value){
        resetInstancePluginsState(false);
      }
      activeInstallationId.value=navInst;
    }
    applyContextMeta(nav);
    pendingNavMeta={
      orgId:activeOrg.value,
      period:readMetaString(nav,['period','periodLabel']),
      freshness:readMetaString(nav,['freshness','asOf','updatedAt','dataMode']),
      selectedDay:readMetaString(nav,['selectedDay','asOfDay']),
    };
    if(!bookmarkOrg.value && lastDraft.value && activeOrg.value)bookmarkOrg.value=activeOrg.value;
    choices.value=liveChoices;
    const requestedRole=readRoleRoute();
    if(requestedRole){
      const matched=choices.value.find(d=>d.role===requestedRole);
      if(!matched){
        reset(false);
        clearRoleContextUrlParams(true);
        protectedViewLocked.value=false;
        resumeVerificationPending.value=false;
        roleRevokedNotice.value=`Доступ к роли «${requestedRole}» отсутствует или отозван. Выберите разрешённое рабочее место.`;
        notifyScope('');
      } else {
        notifyScope(matched.role);
        await select(matched,nav.active?.role!==matched.role);
      }
    } else if(nav.active){
      const activeAllowed=choices.value.some(d=>d.role===nav.active!.role);
      if(!activeAllowed){
        reset(false);
        protectedViewLocked.value=false;
        resumeVerificationPending.value=false;
        roleRevokedNotice.value=`Доступ к роли «${nav.active.title||nav.active.role}» отозван. Выберите разрешённое рабочее место.`;
        notifyScope('');
      } else {
        notifyScope(nav.active.role);
        await select(nav.active,false);
      }
    } else {
      protectedViewLocked.value=false;
      resumeVerificationPending.value=false;
      notifyScope('');
      if(hadSnapshot)reset(false);
    }
  } catch(e){
    if(!controller.signal.aborted && seq===scopeSeq.value){
      if(wasLockedOrResuming){
        const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
        lockProtectedView(
          isAuthFailure(e)
            ? 'Доступ не подтверждён. Выполните вход или обратитесь к администратору.'
            : 'Не удалось подтвердить допуск после возврата. Прежние данные закрыты.',
          {isAuth:isAuthFailure(e),awaitResume:false,clearChoices:true,preserveReceipt:true},
        );
        errorSupportRef.value=supportRef;
      } else if(hadSnapshot && !isAuthFailure(e) && !isSchemaError(e) && isNetworkFailure(e)){
        snapshotOffline.value=true;
        problem(e);
      } else {
        const wasHelp=!orgChanged && helpOpen.value && !isAuthFailure(e);
        if(isAuthFailure(e)){
          contextGen++;
          pendingNavMeta=null;
          resetOwnerHistory();
          reset(false);
          clearRoleContextUrlParams(true);
        } else {
          reset(false);
        }
        if(wasHelp)helpOpen.value=true;
        problem(e);
      }
    }
  }
  finally {if(!controller.signal.aborted && seq===scopeSeq.value)busy.value=false;}
},{immediate:true});
watch(()=>props.orgTitle,title=>{
  if(title!==undefined)activeOrgTitle.value=title;
  notifyScope();
});
function onScopeChanged(event:Event){
  const detail=(event as CustomEvent<{orgId?:string}>).detail;
  if(detail?.orgId && activeOrg.value && detail.orgId===activeOrg.value)return;
  selectController?.abort();
  selectController=null;
  session.value?.abort();
  scopeSeq.value++;
  reset(true);
  choices.value=[];
  mismatch.value=true;
  busy.value=false;
  error.value='Компания изменена в другой вкладке. Вернитесь к списку компаний и повторите выбор.';
}
function ready(){if(!page.value && !mismatch.value)reload.value++;}
const workbenchApi=computed<PersonaTransport>(()=>{
  const api=props.api;
  const capture=()=>{
    const seq=scopeSeq.value;
    const gen=contextGen;
    const org=activeOrg.value;
    const role=active.value?.role||attemptedRole.value||'';
    const scopeKey=`${org||'default'}::${role||'default'}`;
    const signal=session.value?.signal;
    return {seq,gen,org,role,scopeKey,signal};
  };
  const stillCurrent=(c:{seq:number;org:string;signal:AbortSignal|undefined})=>
    !c.signal?.aborted && c.seq===scopeSeq.value && c.org===activeOrg.value;
  // Survives failed role switches that bump scopeSeq while staying in the same org/contextGen.
  const sameAttemptScope=(c:{gen:number;org:string;signal:AbortSignal|undefined})=>
    !c.signal?.aborted && c.gen===contextGen && c.org===activeOrg.value && !mismatch.value && !protectedViewLocked.value;
  const isVisibleAttemptScope=(c:{gen:number;org:string;role:string;signal:AbortSignal|undefined})=>
    sameAttemptScope(c) && !errorIsAuth.value && c.role===(active.value?.role||attemptedRole.value||'');
  return {
    ...api,
    ...(api.matchSuppliers ? {
      matchSuppliers: async (input, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.matchSuppliers!(input, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        return result;
      },
    } : {}),
    ...(api.createSupplier ? {
      createSupplier: async (input, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.createSupplier!(input, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        return result;
      },
    } : {}),
    search:async q=>{
      const c=capture();
      const items=await api.search(q);
      if(!stillCurrent(c))throw new DOMException('Scope changed','AbortError');
      return items;
    },
    screen:async(key,after,signal)=>{
      const c=capture();
      const merged=signal && c.signal ? AbortSignal.any([signal,c.signal]) : (signal ?? c.signal);
      const result=await api.screen(key,after,merged);
      if(!stillCurrent(c))throw new DOMException('Scope changed','AbortError');
      if(!matchesExpectedOrg(c.org,result)){
        rejectOrgMismatch();
        throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
      }
      return result;
    },
    post:async (draft,seatGrant)=>{
      const current=page.value;
      const c=capture();
      const attemptKey=safeRef(draft.idempotencyKey)||safeRef(draft.cmdId)||safeRef(draft.id);
      if(sameAttemptScope(c)){
        setScopedLastAction(c.scopeKey,{
          goal:'Проведение документа',
          status:'pending',
          attemptKey,
          docId:draft.id,
          revision:draft.revision,
          idempotencyKey:draft.idempotencyKey,
          receiptRef:'',
          journalEntryId:null,
          supportRef:'',
          note:'',
        });
      }
      try {
        const ack=seatGrant?await api.post(draft,seatGrant):await api.post(draft);
        if(sameAttemptScope(c)){
          if(isValidPostReceipt(draft,ack)){
            setScopedLastAction(c.scopeKey,{
              goal:'Проведение документа',
              status:'committed',
              attemptKey,
              docId:draft.id,
              revision:draft.revision,
              idempotencyKey:draft.idempotencyKey,
              receiptRef:ack.cmdReceiptId,
              journalEntryId:ack.journalEntryId??null,
              supportRef:'',
              note:'Квитанция получена.',
            });
            if(isVisibleAttemptScope(c) && page.value===current && ack.journalEntryId && active.value?.role==='chief_accountant'){
              entry.value=ack.journalEntryId;
              reversed.value=false;
            }
          } else {
            setScopedLastAction(c.scopeKey,{
              goal:'Проведение документа',
              status:'uncertain',
              attemptKey,
              docId:draft.id,
              revision:draft.revision,
              idempotencyKey:draft.idempotencyKey,
              receiptRef:'',
              journalEntryId:null,
              supportRef:'',
              note:'Получена неполная квитанция. Сверьте результат перед повтором.',
            });
          }
        }
        return ack;
      } catch(e){
        if(sameAttemptScope(c)){
          const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
          if(isDefinitivePostRejection(e)){
            setScopedLastAction(c.scopeKey,{
              goal:'Проведение документа',
              status:'rejected',
              attemptKey,
              docId:draft.id,
              revision:draft.revision,
              idempotencyKey:draft.idempotencyKey,
              receiptRef:'',
              journalEntryId:null,
              supportRef,
              note:'Операция отклонена сервером.',
            });
          } else {
            setScopedLastAction(c.scopeKey,{
              goal:'Проведение документа',
              status:'uncertain',
              attemptKey,
              docId:draft.id,
              revision:draft.revision,
              idempotencyKey:draft.idempotencyKey,
              receiptRef:'',
              journalEntryId:null,
              supportRef,
              note:'Ответ на команду не получен. Сверьте квитанцию без повтора.',
            });
            if(isVisibleAttemptScope(c) && isNetworkFailure(e) && page.value && !mismatch.value)snapshotOffline.value=true;
          }
        }
        throw e;
      }
    },
    ...(api.reconcilePost?{
      reconcilePost:async(docId,expectedRevision,idempotencyKey,signal)=>{
        const c=capture();
        const result=signal!==undefined
          ? await api.reconcilePost!(docId,expectedRevision,idempotencyKey,signal)
          : await api.reconcilePost!(docId,expectedRevision,idempotencyKey);
        const prev=getScopedLastAction(c.scopeKey);
        if(sameAttemptScope(c) && prev && prev.docId===docId && prev.idempotencyKey===idempotencyKey){
          const resolved=resolveReconcileOutcome(
            {
              docId,
              orgId:c.org,
              revision:expectedRevision,
              idempotencyKey,
              cmdReceiptId:prev.receiptRef,
              journalEntryId:prev.journalEntryId,
            },
            result,
            c.org,
          );
          applyResolvedReconcileToScope(c.scopeKey,prev,resolved,isVisibleAttemptScope(c));
        }
        return result;
      },
    }:{}),
    ...(api.lookupJournal?{
      lookupJournal:async(docId,signal)=>{
        const c=capture();
        const journalEntryId=await api.lookupJournal!(docId,signal);
        const prev=getScopedLastAction(c.scopeKey);
        if(sameAttemptScope(c) && journalEntryId && prev && prev.docId===docId && prev.status==='committed'){
          setScopedLastAction(c.scopeKey,{...prev,journalEntryId});
        }
        return journalEntryId;
      },
    }:{}),
  };
});
function onResize(){
  if(typeof window==='undefined')return;
  viewportWidth.value=window.innerWidth;
  if(wide.value)menuOpen.value=false;
}
function setOwnerRowSelection(key:OwnerRouteKey,row:string){
  const next={...selectedOwnerRowBySection.value};
  if(row)next[key]=row;
  else delete next[key];
  selectedOwnerRowBySection.value=next;
}
function reconcileOwnerSelectedRow(key:OwnerRouteKey,requestedRow:string,focusRow=false){
  if(!requestedRow){
    ownerRowMissingNotice.value='';
    return;
  }
  const available=ownerRowKeysForSection(key);
  if(available.includes(requestedRow)){
    setOwnerRowSelection(key,requestedRow);
    ownerRowMissingNotice.value='';
    if(focusRow){
      void nextTick(()=>{
        const el=shellRoot.value?.querySelector<HTMLElement>(`[data-af-owner-row-select="${CSS.escape(requestedRow)}"]`);
        scrollAndFocus(el);
      });
    }
    return;
  }
  // Never auto-substitute another row when the target row disappeared or was filtered out.
  setOwnerRowSelection(key,'');
  ownerRowMissingNotice.value=`Запись «${requestedRow}» больше не найдена в текущем списке${ownerFilter.value?` по фильтру «${ownerFilterLabel.value}»`:''}.`;
}
function stampInitialOwnerHistory(){
  if(ownerHistory.value.length)return;
  ownerHistory.value=[{section:ownerActiveKey.value,filter:ownerFilter.value,row:ownerSelectedRow.value}];
  ownerHistoryIndex.value=0;
  writeOwnerRoute(
    {section:ownerActiveKey.value,filter:ownerFilter.value,row:ownerSelectedRow.value},
    'replace',
    {afOwnerIdx:0,afOwnerGen:contextGen,afContextGen:contextGen},
  );
}
function selectOwnerRow(rowKey:string){
  const key=ownerActiveKey.value;
  setOwnerRowSelection(key,rowKey);
  ownerRowMissingNotice.value='';
  if(ownerHistory.value.length){
    const nextHist=ownerHistory.value.slice(0,ownerHistoryIndex.value+1);
    nextHist.push({section:key,filter:ownerFilter.value,row:rowKey});
    ownerHistory.value=nextHist;
    ownerHistoryIndex.value=nextHist.length-1;
  }
  writeOwnerRoute(
    {section:key,filter:ownerFilter.value,row:rowKey},
    'push',
    {afOwnerIdx:ownerHistoryIndex.value,afOwnerGen:contextGen,afContextGen:contextGen},
  );
}
function syncOwnerRouteFromUrl(mode:'push'|'replace'='replace'){
  const route=readOwnerRoute();
  const allowed=ownerAllowedKeys.value;
  if(!allowed.length){
    ownerFilter.value='';
    ownerRowMissingNotice.value='';
    ownerNavNotice.value='Для текущей роли не назначено ни одного доступного раздела. Обратитесь к администратору.';
    return;
  }
  if(route.section){
    const resolved=resolveOwnerRoute(route.section);
    if(resolved.ok && allowed.includes(resolved.routeKey)){
      ownerActiveKey.value=resolved.routeKey;
      section.value=resolved.routeKey;
      ownerFilter.value=route.filter||resolved.filter;
      ownerNavNotice.value='';
      reconcileOwnerSelectedRow(resolved.routeKey,route.row,false);
      if(route.section!==resolved.routeKey){
        writeOwnerRoute({section:resolved.routeKey,filter:ownerFilter.value,row:ownerSelectedRow.value},mode);
      }
      return;
    }
    const fallback=allowed.includes(ownerActiveKey.value)?ownerActiveKey.value:allowed[0]!;
    ownerActiveKey.value=fallback;
    section.value=fallback;
    setOwnerRowSelection(fallback,'');
    ownerRowMissingNotice.value='';
    ownerNavNotice.value=`Раздел «${route.section}» недоступен для текущей роли. Показан последний разрешённый раздел.`;
    return;
  }
  const landing=allowed.includes(ownerActiveKey.value)?ownerActiveKey.value:allowed[0]!;
  ownerActiveKey.value=landing;
  ownerFilter.value=route.filter;
  reconcileOwnerSelectedRow(landing,route.row,false);
}
function goToOwnerSection(nextKey:OwnerRouteKey,nextFilter='',recordBack=true,nextRow=''){
  if(!ownerAllowedKeys.value.includes(nextKey)){
    ownerNavNotice.value=`Раздел «${sectionLabel(nextKey)}» недоступен для текущей роли.`;
    return;
  }
  domain.value='';
  if(panel.value)closePanel(false);
  ownerInspectorMode.value='';
  const rowForSection=nextRow || (selectedOwnerRowBySection.value[nextKey]??'');
  const changed=ownerActiveKey.value!==nextKey || ownerFilter.value!==nextFilter || ownerSelectedRow.value!==rowForSection;
  if(recordBack && changed){
    stampInitialOwnerHistory();
    const nextHist=ownerHistory.value.slice(0,ownerHistoryIndex.value+1);
    nextHist.push({section:nextKey,filter:nextFilter,row:rowForSection});
    ownerHistory.value=nextHist;
    ownerHistoryIndex.value=nextHist.length-1;
  }
  ownerActiveKey.value=nextKey;
  ownerFilter.value=nextFilter;
  section.value=nextKey;
  ownerNavNotice.value='';
  ownerRowMissingNotice.value='';
  if(nextRow)setOwnerRowSelection(nextKey,nextRow);
  if(!wide.value)menuOpen.value=false;
  writeOwnerRoute(
    {section:nextKey,filter:nextFilter,row:rowForSection},
    recordBack && changed ? 'push' : 'replace',
    {afOwnerIdx:ownerHistoryIndex.value,afOwnerGen:contextGen,afContextGen:contextGen},
  );
  if(rowForSection){
    reconcileOwnerSelectedRow(nextKey,rowForSection,true);
  } else {
    void nextTick(()=>{
      const heading=shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-heading]');
      scrollAndFocus(heading??contentEl.value);
    });
  }
}
function ownerGoBack(){
  const allowed=ownerAllowedKeys.value;
  if(ownerHistoryIndex.value<=0 || !ownerHistory.value.length)return;
  domain.value='';
  if(panel.value)closePanel(false);
  ownerInspectorMode.value='';
  let targetIdx=ownerHistoryIndex.value-1;
  while(targetIdx>=0 && !allowed.includes(ownerHistory.value[targetIdx]!.section)){
    targetIdx--;
  }
  if(targetIdx<0){
    const blocked=ownerHistory.value[ownerHistoryIndex.value-1]!;
    pruneOwnerHistory(allowed);
    ownerNavNotice.value=`Раздел «${sectionLabel(blocked.section)}» недоступен для текущей роли.`;
    return;
  }
  const st=(typeof window!=='undefined' && typeof window.history.state==='object' && window.history.state!==null)
    ? (window.history.state as Record<string,unknown>)
    : null;
  if(st && typeof st.afOwnerIdx==='number' && st.afOwnerGen===contextGen && targetIdx===ownerHistoryIndex.value-1 && typeof window.history.back==='function'){
    window.history.back();
    return;
  }
  const prev=ownerHistory.value[targetIdx]!;
  ownerHistoryIndex.value=targetIdx;
  ownerActiveKey.value=prev.section;
  ownerFilter.value=prev.filter;
  section.value=prev.section;
  ownerNavNotice.value='';
  writeOwnerRoute(
    {section:prev.section,filter:prev.filter,row:prev.row},
    'replace',
    {afOwnerIdx:targetIdx,afOwnerGen:contextGen,afContextGen:contextGen},
  );
  if(prev.row){
    reconcileOwnerSelectedRow(prev.section,prev.row,true);
  } else {
    ownerRowMissingNotice.value='';
    void nextTick(()=>{
      const heading=shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-heading]');
      scrollAndFocus(heading??contentEl.value);
    });
  }
}
function submitOwnerSearch(){
  const q=ownerSearchQuery.value.trim();
  if(!q)return;
  const first=ownerSearchResults.value[0];
  if(first){
    selectOwnerSearch(first);
    return;
  }
  ownerNavNotice.value=`Раздел «${q}» не найден или недоступен для текущей роли.`;
}
function selectOwnerSearch(entry:OwnerSearchEntry){
  ownerSearchQuery.value='';
  goToOwnerSection(entry.routeKey,entry.filter,true);
}
function clearOwnerFilter(){
  ownerFilter.value='';
  ownerRowMissingNotice.value='';
  writeOwnerRoute({section:ownerActiveKey.value,filter:'',row:ownerSelectedRow.value},'replace');
}
function executeOwnerPrimary(){
  const item=ownerItem.value;
  if(item.routeKey==='cockpit'){
    const snap=cashSnapshot.value;
    if(snap){
      const day=resolveFirstGapDay(snap)??resolveMinimumDay(snap)??activeDay.value;
      const kind:CashDayKind=resolveFirstGapDay(snap)===day?'first_gap':'minimum';
      openOwnerDayDrilldown({
        signalId:'forecast_minimum',
        day,
        dayKind:kind,
        snapshotId:snap.id,
        asOfDay:snap.asOfDay,
        horizonDays:snap.horizonDays,
        currency:snap.currency,
        ...(snap.permissionsVersion?{permissionsVersion:snap.permissionsVersion}:{}),
      },true);
      return;
    }
    goToOwnerSection('cash','forecast_minimum',true);
  } else if(item.routeKey==='cash'){
    ownerInspectorMode.value='due';
    if(activeDay.value && (cashSnapshot.value || props.api.loadForecastSnapshot)){
      openDayDetail(activeDay.value,true);
      void loadOwnerCashDay({
        day:activeDay.value,
        dayKind:cashDayKind.value,
        snapshotId:cashExpectedSnapshotId.value,
        asOfDay:cashAsOfDay.value,
        horizonDays:cashHorizonDays.value,
        currency:cashCurrency.value,
        syncUrl:true,
        urlMode:'replace',
      });
    } else {
      open('inspector',true);
    }
  } else if(item.routeKey==='taxes'){
    ownerInspectorMode.value='deadline';
    open('inspector',true);
  } else if(item.routeKey==='pnl'){
    ownerInspectorMode.value='explain';
    open('inspector',true);
  } else if(item.routeKey==='approvals'){
    ownerInspectorMode.value='';
    open('review');
  }
}
function onPopState(){
  if(mismatch.value)return;
  if(protectedViewLocked.value||resumeVerificationPending.value||isCurrentAssignmentExpired()){
    resumeVerificationPending.value=true;
    protectedViewLocked.value=true;
    reload.value++;
    return;
  }
  const routeRole=readRoleRoute();
  if(routeRole && routeRole!==(active.value?.role??'')){
    const signal=session.value?.signal;
    const seq=++scopeSeq.value;
    const org=activeOrg.value;
    void (async()=>{
      try{
        const nav=await props.api.shell(signal);
        if(signal?.aborted || seq!==scopeSeq.value || activeOrg.value!==org)return;
        if(org && nav.orgId && nav.orgId!==org){
          rejectOrgMismatch();
          return;
        }
        const permitted=nav.destinations.filter(d=>roles.includes(d.role as PersonaId));
        choices.value=permitted;
        const target=permitted.find(d=>d.role===routeRole);
        if(!target){
          await handleRoleRevocation(routeRole,active.value?.role??'',undefined,false);
          return;
        }
        await select(target,true);
      }catch(e){
        if(signal?.aborted || seq!==scopeSeq.value || activeOrg.value!==org)return;
        if(isAuthFailure(e)){
          await handleRoleRevocation(routeRole,active.value?.role??'',e,true);
        } else {
          problem(e);
        }
      }
    })();
    return;
  }
  if(!page.value)return;
  if(paletteReturnActive.value && !paletteOpen.value && !readQueueRoute().docId){
    returnToGlobalPalette();
    return;
  }
  if(active.value?.role==='org_admin'){
    const adminRoute=readOrgAdminRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='plugins'){
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
    }
  }
  if(active.value?.role==='instance_admin'){
    const instRoute=readInstanceAdminRoute();
    const allowed=active.value.navSections??[];
    if(instRoute.section && allowed.includes(instRoute.section)){
      section.value=instRoute.section;
      if(instRoute.section==='plugins'){
        if(instRoute.instId && !props.installationId && instRoute.instId!==activeInstallationId.value){
          resetInstancePluginsState(false);
          activeInstallationId.value=instRoute.instId;
        }
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
      }
    } else if(allowed.includes('system')){
      section.value='system';
      resetInstancePluginsState(false);
    }
  }
  if(active.value?.role==='warehouse_marketplace'){
    const wRoute=readWarehouseStockRoute();
    const sRoute=readWarehouseSellersRoute();
    const allowed=active.value.navSections??[];
    const targetSection=wRoute.section && allowed.includes(wRoute.section)
      ? wRoute.section
      : (allowed.includes('stock')?'stock':(allowed[0]??''));
    section.value=targetSection;
    if(targetSection==='stock'){
      resetWarehouseSellersState(false);
      const nextDir=wRoute.directionId || wmsDirectionId.value || 'dir_default';
      if(nextDir!==wmsDirectionId.value){
        resetWarehouseStockState(false);
        wmsDirectionId.value=nextDir;
      }
      wmsWarehouseId.value=wRoute.warehouseId;
      void loadWarehouseStock({requestedLotId:wRoute.lotId});
    } else if(targetSection==='sellers'){
      resetWarehouseStockState(false);
      wmsCabinetId.value=sRoute.cabinetId;
      wmsSellerDetailView.value=sRoute.view;
      void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
    } else {
      resetWarehouseStockState(false);
      resetWarehouseSellersState(false);
    }
  }
  if(active.value?.navSections?.includes('close')){
    const mcRoute=readMonthCloseRoute();
    if(mcRoute.section==='close'){
      section.value='close';
      if(mcRoute.book)mcBookCode.value=mcRoute.book;
      if(mcRoute.period)mcPeriod.value=mcRoute.period;
      else if(!mcPeriod.value && activePeriod.value)mcPeriod.value=activePeriod.value;
      mcSourceFilter.value=mcRoute.filter;
      mcSearchQuery.value=mcRoute.query;
      if(mcRoute.findingKey){
        if(mcSnapshot.value){
          const all=[...mcSnapshot.value.findings,...mcSnapshot.value.unmappedLedgerBlockers];
          const found=all.find(f=>findingRowKey(f)===mcRoute.findingKey);
          if(found)void openMonthCloseFinding(found,{pushRoute:false});
          else{
            mcDrilldownStatus.value='missing';
            mcDrilldown.value=null;
            mcDrilldownError.value=MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE;
          }
        } else {
          void loadMonthCloseReadiness({requestedFindingKey:mcRoute.findingKey,preserveFilters:true});
        }
      } else {
        closeMonthCloseDrilldown();
        if(!mcSnapshot.value)void loadMonthCloseReadiness({preserveFilters:true});
      }
    } else if(section.value==='close'){
      resetMonthCloseState(false);
    }
  }
  if(bankStatementsActive.value){
    void bankHistoryShell.syncFromRoute();
  }
  if(active.value?.role==='owner'){
    const allowed=ownerAllowedKeys.value;
    const st=(typeof window!=='undefined' && typeof window.history.state==='object' && window.history.state!==null)
      ? (window.history.state as Record<string,unknown>)
      : null;
    if(st && typeof st.afOwnerIdx==='number' && st.afOwnerGen===contextGen && ownerHistory.value.length){
      ownerHistoryIndex.value=Math.max(0,Math.min(st.afOwnerIdx,ownerHistory.value.length-1));
    }
    if(!allowed.length){
      if(panel.value)closePanel(false);
      ownerFilter.value='';
      ownerRowMissingNotice.value='';
      ownerNavNotice.value='Для текущей роли не назначено ни одного доступного раздела. Обратитесь к администратору.';
    } else {
      const prev=readOwnerRoute();
      const resolved=prev.section?resolveOwnerRoute(prev.section):null;
      if(resolved?.ok && allowed.includes(resolved.routeKey)){
        ownerActiveKey.value=resolved.routeKey;
        ownerFilter.value=prev.filter||resolved.filter;
        section.value=resolved.routeKey;
        ownerNavNotice.value='';
        reconcileOwnerSelectedRow(resolved.routeKey,prev.row,true);
      } else if(prev.section){
        // Revoked or unknown history target: close previous selection and refuse cleanly.
        const fallback=allowed.includes(ownerActiveKey.value)
          ? ownerActiveKey.value
          : allowed[0]!;
        if(panel.value)closePanel(false);
        setOwnerRowSelection(fallback,'');
        ownerActiveKey.value=fallback;
        section.value=fallback;
        ownerFilter.value='';
        ownerRowMissingNotice.value='';
        ownerNavNotice.value=`Раздел «${prev.section}» недоступен для текущей роли. Показан последний разрешённый раздел.`;
      } else {
        ownerActiveKey.value=allowed[0]!;
        ownerFilter.value=prev.filter;
        section.value=ownerActiveKey.value;
        ownerNavNotice.value='';
        reconcileOwnerSelectedRow(ownerActiveKey.value,prev.row,true);
      }
    }
  }
  const route=readDetailRoute();
  const cashRoute=readCashDayRoute();
  const detailStateOk=isHistoryDetailStateCurrent();
  if(!detailStateOk && (route.day || route.detail)){
    if(panel.value){
      panelInitiator.value=null;
      pushedDetailRoute=false;
      panel.value='';
      ownerInspectorMode.value='';
    }
    writeDetailRoute({day:'',detail:''},'replace');
    return;
  }
  if(route.day)activeDay.value=route.day;
  if(active.value?.role==='owner' && ownerActiveKey.value==='cash' && (cashRoute.day || cashRoute.snapshotId || cashRoute.asOfDay)){
    void loadOwnerCashDay({
      day:cashRoute.day||activeDay.value,
      dayKind:cashRoute.dayKind,
      ...(cashRoute.snapshotId?{snapshotId:cashRoute.snapshotId}:{}),
      ...(cashRoute.asOfDay?{asOfDay:cashRoute.asOfDay}:{}),
      ...(cashRoute.horizonDays?{horizonDays:cashRoute.horizonDays}:{}),
      ...(cashRoute.currency?{currency:cashRoute.currency}:{}),
      syncUrl:false,
    });
  } else if(active.value?.role==='owner' && ownerActiveKey.value==='cockpit' && cashOriginSignalId.value){
    focusOriginSignal();
  } else if(active.value?.role==='owner' && ownerActiveKey.value==='pnl' && ownerFilter.value==='logistics'){
    const logRoute=readLogisticsRoute();
    const q:LogisticsVarianceQuery|null=(logRoute.baseStart && logRoute.baseEnd && logRoute.currentStart && logRoute.currentEnd)
      ? {
          ...(logRoute.alertId?{alertId:logRoute.alertId}:{}),
          baseStart:logRoute.baseStart,
          baseEnd:logRoute.baseEnd,
          currentStart:logRoute.currentStart,
          currentEnd:logRoute.currentEnd,
          currency:logRoute.currency||logisticsAlert.value?.currency||DEFAULT_LOGISTICS_CURRENCY,
        }
      : logisticsQuery.value;
    if(q && props.api.loadLogisticsBreakdown){
      void loadOwnerLogistics({query:q,syncUrl:false});
    }
  }
  if(!route.detail && panel.value){
    const initiator=panelInitiator.value;
    panelInitiator.value=null;
    pushedDetailRoute=false;
    panel.value='';
    ownerInspectorMode.value='';
    focusSelectedDay(initiator);
  } else if(route.detail && route.detail!==panel.value){
    if(!panel.value){
      panelInitiator.value=capturePanelInitiator();
    }
    helpOpen.value=false;
    menuOpen.value=false;
    panel.value=route.detail;
    focusActivePanelClose();
  }
}
function navigate(name:string) {
  domain.value='';
  if(panel.value)closePanel(false);
  if(active.value?.role==='org_admin'){
    const adminRoute=readOrgAdminRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='plugins'){
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
    }
  }
  if(active.value?.role==='owner'){
    const resolved=resolveOwnerRoute(name);
    if(resolved.ok && ownerAllowedKeys.value.includes(resolved.routeKey)){
      goToOwnerSection(resolved.routeKey,resolved.filter,true);
      return;
    }
    if(sections.value.includes(name)){
      section.value=name;
      if(!wide.value)menuOpen.value=false;
      ownerNavNotice.value=`Назначение раздела «${sectionLabel(name)}» не зарегистрировано в реестре владельца. Показан последний разрешённый раздел.`;
      return;
    }
    ownerNavNotice.value=`Раздел «${name}» недоступен для текущей роли.`;
    return;
  }
  section.value=name;
  if(!wide.value)menuOpen.value=false;
  if(active.value?.role==='org_admin'){
    writeOrgAdminRoute({section:name,pluginId:''},'push');
    if(name==='plugins'){
      resetAdminStudioState(true);
      void loadOrgPlugins({resetSelected:true});
      return;
    }
    if(name==='studio'){
      resetAdminPluginsState(false);
      void loadOrgSandboxes({resetOpened:true});
      return;
    }
    resetAdminPluginsState(false);
    resetAdminStudioState(true);
  }
  if(active.value?.role==='instance_admin'){
    writeInstanceAdminRoute({
      section:name,
      pkgId:'',
      ...(activeInstallationId.value?{instId:activeInstallationId.value}:{}),
    },'push');
    if(name==='plugins'){
      void loadInstancePlugins({resetSelected:true,requestedInstId:activeInstallationId.value});
      return;
    }
    resetInstancePluginsState(false);
  }
  if(active.value?.role==='warehouse_marketplace'){
    writeWarehouseStockRoute({
      section:name,
      ...(name==='stock' && wmsDirectionId.value?{directionId:wmsDirectionId.value}:{}),
      ...(name==='stock' && wmsWarehouseId.value?{warehouseId:wmsWarehouseId.value}:{warehouseId:''}),
      lotId:'',
    },'push');
    if(name==='stock'){
      resetWarehouseSellersState(false);
      writeWarehouseSellersRoute({cabinetId:'',reportId:'',view:''},'replace');
      void loadWarehouseStock({resetSelected:true});
      return;
    }
    if(name==='sellers'){
      resetWarehouseStockState(false);
      writeWarehouseSellersRoute({section:'sellers',cabinetId:wmsCabinetId.value,reportId:'',view:'report'},'replace');
      void loadSellerReports({resetSelected:true});
      return;
    }
    resetWarehouseStockState(false);
    resetWarehouseSellersState(false);
  }
  if(name==='close' && active.value?.navSections?.includes('close')){
    if(!mcPeriod.value && activePeriod.value)mcPeriod.value=activePeriod.value;
    writeMonthCloseRoute({
      section:'close',
      book:mcBookCode.value,
      period:mcPeriod.value||activePeriod.value,
      filter:mcSourceFilter.value,
      query:mcSearchQuery.value,
      findingKey:'',
    },'push');
    void loadMonthCloseReadiness({preserveFilters:true});
    return;
  }
  if(name!=='close' && mcStatus.value!=='idle'){
    resetMonthCloseState(false);
    writeMonthCloseRoute({section:'',findingKey:'',pos:null},'replace');
  }
  if(name==='approvals')open('review');
  else void nextTick(()=>{
    const target=document.querySelector<HTMLElement>('[data-ui-element-id="'+CSS.escape(name)+'"]') ?? contentEl.value;
    target?.focus();
  });
}
function keys(e:KeyboardEvent) {
  if(e.isComposing || e.repeat || dialog.value?.open)return;
  if(e.code==='Escape'){
    if(pendingRoleSwitch.value)cancelPendingRoleSwitch();
    else if(!wide.value && menuOpen.value)closeMenu(true);
    else if(helpOpen.value)closeHelp(true);
    else if(panel.value)closePanel(true);
    else return;
    e.preventDefault();
    return;
  }
  if(isEditableElement(e.target) || isEditableElement(document.activeElement))return;
  if(protectedViewLocked.value || resumeVerificationPending.value || errorIsAuth.value || mismatch.value)return;
  if(e.altKey && !e.ctrlKey && !e.metaKey && e.code==='KeyP' && choices.value.length>1) {
    if(pendingRoleSwitch.value)return;
    const currentRole=active.value?.role||attemptedRole.value;
    const current=choices.value.findIndex(d=>d.role===currentRole);
    void select(choices.value[(current+1)%choices.value.length]!);
  }
  else if(e.altKey && !e.ctrlKey && !e.metaKey && e.code==='KeyI' && !mismatch.value)open('inspector');
  else if(e.altKey && !e.ctrlKey && !e.metaKey && e.code==='KeyA' && !mismatch.value)open('chat');
  else if(e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && e.code==='KeyR' && page.value && !mismatch.value && active.value?.role==='chief_accountant' && entry.value)open('reverse');
  else if(e.altKey && !e.ctrlKey && !e.metaKey && /^Digit[1-8]$/.test(e.code) && !mismatch.value && plugins.value.length){
    const target=plugins.value[Number(e.code.slice(-1))-1];
    if(!target || !registry.value.active(target))return;
    const prev=shortcutBindings.get(e.code);
    if(prev && prev.moduleId===target.moduleId && prev.generation!==target.generation){
      extensionNotice.value='Версия модуля изменилась. Выберите новую команду вручную из меню или поиска.';
      return;
    }
    shortcutBindings.set(e.code,{moduleId:target.moduleId,generation:target.generation,extensionUlid:target.extensionUlid});
    bindActiveExtension(target);
    domain.value=target.extensionUlid;
  }
  else return;
  e.preventDefault();
}
function onVisibilityChange(){
  if(typeof document==='undefined')return;
  if(document.visibilityState==='hidden'){
    if(page.value || active.value || choices.value.length || !protectedViewLocked.value){
      lockProtectedView('Проверка допуска…',{isAuth:false,awaitResume:true,clearChoices:true,preserveReceipt:true});
    }
    return;
  }
  if(document.visibilityState==='visible' && (resumeVerificationPending.value || isCurrentAssignmentExpired())){
    protectedViewLocked.value=true;
    resumeVerificationPending.value=true;
    busy.value=true;
    reload.value++;
  }
}
function onPageHide(){
  lockProtectedView('Проверка допуска…',{isAuth:false,awaitResume:true,clearChoices:true,preserveReceipt:true});
}
function onPageShow(event:PageTransitionEvent){
  if(event.persisted || resumeVerificationPending.value || isCurrentAssignmentExpired()){
    protectedViewLocked.value=true;
    resumeVerificationPending.value=true;
    busy.value=true;
    reload.value++;
  }
}
function onSessionClosed(){
  lockProtectedView('Сессия завершена. Выполните вход заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
}
window.addEventListener('resize',onResize);
window.addEventListener('popstate',onPopState);
window.addEventListener('keydown',keys);
window.addEventListener('aifina:session-ready',ready);
window.addEventListener('aifina:scope-changed',onScopeChanged);
window.addEventListener('aifina:logout',onSessionClosed);
window.addEventListener('aifina:session-expired',onSessionClosed);
window.addEventListener('pagehide',onPageHide);
window.addEventListener('pageshow',onPageShow);
if(typeof document!=='undefined'){
  document.addEventListener('visibilitychange',onVisibilityChange);
}
onBeforeUnmount(()=>{
  clearExpiryTimer();
  selectController?.abort();
  selectController=null;
  targets.dispose();
  window.removeEventListener('resize',onResize);
  window.removeEventListener('popstate',onPopState);
  window.removeEventListener('keydown',keys);
  window.removeEventListener('aifina:session-ready',ready);
  window.removeEventListener('aifina:scope-changed',onScopeChanged);
  window.removeEventListener('aifina:logout',onSessionClosed);
  window.removeEventListener('aifina:session-expired',onSessionClosed);
  window.removeEventListener('pagehide',onPageHide);
  window.removeEventListener('pageshow',onPageShow);
  if(typeof document!=='undefined'){
    document.removeEventListener('visibilitychange',onVisibilityChange);
  }
});
async function sign(){
  const envelope=intent.value;
  if(!envelope || signing.value || !dialog.value?.open)return;
  signing.value=true;
  try {
    const signer=props.signer ?? await (bridge??=mock_wave1(import.meta.env.VITE_SIGNING_PUBLIC_KEY));
    const [cert]=await signer.listCertificates();
    if(!cert || !dialog.value?.open || envelope!==intent.value)return;
    const signature=await signer.signIntent(envelope,cert.thumbprint);
    if(dialog.value?.open && envelope===intent.value){
      signed.value=true;
      emit('signed',signature);
      dialog.value.close();
    }
  } catch {error.value='Подпись отклонена. Проверьте код и срок запроса.';dialog.value?.close();}
  finally {signing.value=false;}
}
function restoreActionFocus(el:HTMLElement|null) {
  if(el && el.isConnected) void nextTick(()=>el.focus());
}
async function rereadCurrentScreenAfterAction(seq:number,org:string,role:string,screenKey:string):Promise<boolean> {
  try {
    const signal=session.value?.signal;
    if(!signal || signal.aborted)return false;
    const fresh=await props.api.screen(screenKey,'',signal);
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return false;
    if(!matchesExpectedOrg(org,fresh))return false;
    page.value=fresh;
    return true;
  } catch {
    return false;
  }
}
async function executeFormAction(req:FormActionRequest,triggerEl:HTMLElement|null) {
  if(actionBusy.value)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  if(!props.formAction) {
    actionResult.value={
      status:'missing_handler',
      receiver:'form',
      message:MISSING_FORM_HANDLER_MESSAGE,
    };
    emit('action',req.command,req.actionId);
    restoreActionFocus(triggerEl);
    return;
  }
  actionBusy.value=true;
  try {
    const outcome=await props.formAction(req,session.value?.signal);
    if(seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    if(outcome.status==='needs_confirmation') {
      pendingActionConfirm.value={
        request:req,
        prompt:outcome.confirmPrompt ?? `Подтвердить выполнение «${req.command}»?`,
        triggerEl,
      };
      actionResult.value={...outcome,receiver:'form'};
      void nextTick(()=>shellRoot.value?.querySelector<HTMLButtonElement>('[data-af-action-confirm-cancel]')?.focus());
      return;
    }
    let rereadVerified=outcome.rereadVerified;
    if(outcome.status==='ok' && req.confirmed) {
      rereadVerified=await rereadCurrentScreenAfterAction(seq,org,role,req.screenKey);
    }
    actionResult.value={
      ...outcome,
      receiver:'form',
      ...(rereadVerified!==undefined?{rereadVerified}:{}),
    };
    if(outcome.status==='missing_target') {
      if(canReconcileLastAction.value) void reconcileLastAction();
      restoreActionFocus(triggerEl);
    } else if(outcome.status==='denied' || outcome.status==='error' || outcome.status==='cancelled') {
      restoreActionFocus(triggerEl);
    }
  } catch(e) {
    if(seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    const classified=classifyActionError(e,'form');
    actionResult.value=classified;
    if(classified.status==='missing_target' && canReconcileLastAction.value) {
      void reconcileLastAction();
    }
    restoreActionFocus(triggerEl);
  } finally {
    actionBusy.value=false;
  }
}
function handleFormAction(cmd:string,id:string) {
  const triggerEl=document.activeElement instanceof HTMLElement && shellRoot.value?.contains(document.activeElement)
    ? document.activeElement
    : null;
  actionInitiatorEl=triggerEl;
  const req:FormActionRequest={
    command:cmd,
    actionId:id,
    receiver:'form',
    role:active.value?.role??'',
    orgId:activeOrg.value,
    screenKey:active.value?.screenKey??'',
    formSession:page.value?.formSession??schema.value?.revisionId??schema.value?.schemaId??'',
  };
  void executeFormAction(req,triggerEl);
}
function cancelPendingActionConfirm() {
  const pending=pendingActionConfirm.value;
  pendingActionConfirm.value=null;
  actionResult.value={
    status:'cancelled',
    receiver:'form',
    message:ACTION_CANCELLED_MESSAGE,
  };
  restoreActionFocus(pending?.triggerEl ?? actionInitiatorEl);
}
function approvePendingActionConfirm() {
  const pending=pendingActionConfirm.value;
  pendingActionConfirm.value=null;
  if(!pending)return;
  void executeFormAction({...pending.request,confirmed:true},pending.triggerEl);
}
async function pluginAction(c:Contribution,cmd:string,id:string){
  if(protectedViewLocked.value || errorIsAuth.value || mismatch.value || !registry.value.active(c)){
    clearExtensionPanelIfStale();
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    actionResult.value={
      status:'error',
      receiver:'extension',
      message:EXTENSION_DISABLED_MESSAGE,
    };
    return;
  }
  const boundMod=c.moduleId;
  const boundGen=c.generation;
  try {
    await registry.value.invoke(c,async()=>{
      if(protectedViewLocked.value || errorIsAuth.value || mismatch.value || !registry.value.active(c) || (boundMod && !isModuleEpochActive(boundMod,boundGen))){
        throw new Error(EXTENSION_DISABLED_MESSAGE);
      }
      actionResult.value={
        status:'ok',
        receiver:'extension',
        message:`Расширение «${c.extensionSlug}» выполнило команду «${cmd}».`,
      };
      emit('action',cmd,id);
    });
  }
  catch {
    clearExtensionPanelIfStale();
    error.value=EXTENSION_DISABLED_MESSAGE;
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    actionResult.value={
      status:'error',
      receiver:'extension',
      message:EXTENSION_DISABLED_MESSAGE,
    };
  }
}
defineExpose({form,applyModuleEpoch:(id:string,epoch:Epoch)=>{
  registry.value.applyModuleEpoch(id,epoch);
  if(activeExtensionBinding.value?.moduleId===id && (epoch.state!=='ACTIVE' || activeExtensionBinding.value.generation!==epoch.generation)){
    domain.value='';
    activeExtensionBinding.value=null;
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    if(actionResult.value?.receiver==='extension')actionResult.value=null;
  }
  if(selected.value?.moduleId===id && !registry.value.active(selected.value)){
    selected.value=undefined;
    extensionNotice.value=EXTENSION_DISABLED_MESSAGE;
    if(actionResult.value?.receiver==='extension')actionResult.value=null;
  }
  if(domain.value && !plugins.value.some(c=>c.extensionUlid===domain.value)){
    domain.value='';
  }
  clearExtensionPanelIfStale();
  if(paletteItems.value.some(i=>i.moduleId===id)){
    resetGlobalPalette(false);
  } else {
    paletteAbort?.abort();
    paletteRequestSeq++;
    paletteContextEpoch++;
  }
  if(epoch.state!=='ACTIVE' && adminPluginsItems.value.some(i=>i.moduleId===id)){
    const updated=adminPluginsItems.value.map(item=>item.moduleId===id
      ? {...item,mode:'DISABLED' as const,unavailableReason:item.unavailableReason||ORG_PLUGINS_DISABLED_MESSAGE}
      : item);
    adminPluginsItems.value=updated;
    if(adminPluginSelected.value?.moduleId===id){
      adminPluginSelected.value=updated.find(i=>i.moduleId===id)??null;
    }
    adminPluginsNotice.value=ORG_PLUGINS_DISABLED_MESSAGE;
  }
},revokeOrgSandbox:(projectId:string)=>{
  const had=adminStudioOpened.value?.projectId===projectId||adminStudioItems.value.some(i=>i.projectId===projectId);
  adminStudioItems.value=adminStudioItems.value.filter(i=>i.projectId!==projectId);
  if(adminStudioOpened.value?.projectId===projectId){
    adminStudioOpened.value=null;
    writeOrgStudioRoute({sandboxId:''},'replace');
  }
  if(had)adminStudioNotice.value=ORG_STUDIO_REVOKED_MESSAGE;
}});
</script>

<template>
  <section ref="shellRoot" class="af-shell-root">
    <nav class="workspace-nav" aria-label="Workspace">
      <button v-for="d in choices" v-target="d.screenKey" :key="d.role"
        :disabled="unsupportedRoutes.has(d.screenKey)"
        :data-af-role-loading="busy && attemptedRole===d.role ? 'true' : undefined"
        :data-af-unsupported-route="unsupportedRoutes.has(d.screenKey) ? 'true' : undefined"
        :aria-pressed="active?.role===d.role"
        @click="select(d)">{{d.title}}</button>
      <select v-if="plugins.length" v-model="domain" aria-label="Домены" data-af-domains-select>
        <option value="">Основной</option>
        <option v-for="c in plugins" :key="c.extensionUlid + ':' + c.generation" :value="c.extensionUlid"
          :data-af-ext-module="c.moduleId" :data-af-ext-version="c.generation">{{c.extensionSlug}}</option>
      </select>
    </nav>
    <div v-if="pendingRoleSwitch" class="af-role-switch-guard" role="alertdialog" aria-label="Несохранённые изменения" data-af-role-switch-guard>
      <p>Есть несохранённые изменения. Выберите действие перед переходом к роли «{{pendingRoleSwitch.destination.title}}».</p>
      <p v-if="currentSaveAttempt" role="status" data-af-switch-save-status>
        {{currentSaveAttempt.note}}
        <template v-if="currentSaveAttempt.idempotencyKey"> · Ключ: {{currentSaveAttempt.idempotencyKey}}</template>
        <template v-if="currentSaveAttempt.receiptRef"> · Квитанция: {{currentSaveAttempt.receiptRef}}</template>
        <template v-if="currentSaveAttempt.supportRef"> · Код обращения: {{currentSaveAttempt.supportRef}}</template>
      </p>
      <p v-else-if="hasUncertainForCurrentRole" role="status" data-af-switch-uncertain-notice>
        Есть незавершённая операция с неподтверждённым исходом. Сначала сверьте квитанцию без повторной отправки.
      </p>
      <div class="af-error-actions">
        <button type="button" data-af-switch-stay :disabled="saveBeforeSwitchBusy" @click="cancelPendingRoleSwitch">Остаться</button>
        <button v-if="canSaveBeforeSwitch" type="button" data-af-switch-save-and-go
          :disabled="saveBeforeSwitchBusy || currentSaveAttempt?.status==='uncertain' || currentSaveAttempt?.status==='pending'"
          @click="confirmPendingRoleSwitch('save')">Сохранить и перейти</button>
        <button v-if="currentSaveAttempt?.status==='uncertain' || canReconcileLastAction" type="button"
          data-af-switch-reconcile :disabled="saveBeforeSwitchBusy || reconcilingLastAction"
          @click="reconcilePendingSwitchSave">Сверить квитанцию</button>
        <button type="button" data-af-switch-keep-draft :disabled="saveBeforeSwitchBusy" @click="confirmPendingRoleSwitch('keep')">Сохранить черновик и перейти</button>
        <button type="button" data-af-switch-discard :disabled="saveBeforeSwitchBusy" @click="confirmPendingRoleSwitch('discard')">Отбросить правки и перейти</button>
      </div>
    </div>
    <section v-if="(!page && !mismatch && choices.length && (roleRevokedNotice || !errorIsAuth))" class="af-status-bar" data-af-allowed-workspaces role="region" aria-label="Разрешённые рабочие места">
      <p v-if="roleRevokedNotice" role="status" data-af-role-revoked-notice>{{roleRevokedNotice}}</p>
      <p v-else>Выберите разрешённое рабочее место:</p>
      <div class="af-error-actions">
        <button v-for="d in choices" :key="'allowed-' + d.role" type="button" :data-af-allowed-role="d.role"
          :disabled="unsupportedRoutes.has(d.screenKey)" @click="select(d,true)">{{d.title}}</button>
      </div>
    </section>
    <div v-if="error" class="af-error-banner" data-af-error-banner>
      <p role="alert">{{error}}<template v-if="errorSupportRef"> · <span data-af-support-ref>Код обращения: {{errorSupportRef}}</span></template></p>
      <p data-af-error-mode>{{errorModeText}}</p>
      <p v-if="lastAction && !mismatch && !errorIsAuth" data-af-last-action>{{lastActionSummary}}</p>
      <p>Не передавайте в обращение содержимое документов, текст переписки и реквизиты.</p>
      <div class="af-error-actions">
        <button v-if="unsupportedRoutes.has(lastAttemptedRoute)" type="button" @click="backToQueue">Вернуться</button>
        <button v-if="mismatch" type="button" @click="backToCompanies">Вернуться к списку компаний</button>
        <button type="button" :disabled="busy" @click="retry">Повторить</button>
        <button v-if="canReconcileLastAction" type="button" :disabled="reconcilingLastAction" data-af-reconcile-receipt @click="reconcileLastAction">Сверить квитанцию</button>
        <button ref="errorHelpToggle" type="button" data-af-error-help-btn :aria-expanded="helpOpen" @click="toggleHelp">Локальная помощь</button>
        <button v-if="!errorIsAuth && !mismatch" type="button" data-af-error-dismiss @click="dismissErrorBanner">Скрыть уведомление</button>
      </div>
    </div>
    <div v-else-if="!page" class="af-premenu-help">
      <p v-if="resumeVerificationPending" role="status" data-af-resume-checking>Проверяем допуск…</p>
      <button ref="helpToggle" type="button" data-af-help-toggle :aria-expanded="helpOpen" @click="toggleHelp">Локальная помощь</button>
    </div>
    <section v-if="showPersistentStatusBar" class="af-status-bar" data-af-pending-status-bar role="region" aria-label="Проверка состояния операций">
      <article v-for="att in uncertainApprovalsForScope" :key="att.key" :data-af-pending-approval="att.requestState">
        <span>{{approvalStatusLabel(att.status)}} · {{att.targetId}} · {{att.reason}}<template v-if="att.supportRef"> · Код обращения: {{att.supportRef}}</template></span>
        <button type="button" data-af-persistent-check-status :disabled="approvalCheckingKey===att.key" @click="checkPersistentApproval(att)">Проверить статус</button>
      </article>
      <article v-if="!error && canReconcileLastAction" data-af-pending-last-action>
        <span>{{lastActionSummary}}</span>
        <button type="button" data-af-persistent-reconcile :disabled="reconcilingLastAction" @click="reconcileLastAction">Сверить квитанцию</button>
      </article>
    </section>
    <section v-if="helpOpen" class="af-local-help" data-af-local-help role="region" aria-label="Локальная помощь">
      <div class="af-local-help-head">
        <h2>{{LOCAL_HELP_TITLE}}</h2>
        <button type="button" data-af-help-close @click="closeHelp(true)">Закрыть помощь</button>
      </div>
      <p data-af-help-mode>{{helpModeText}}</p>
      <p v-if="errorSupportRef" data-af-help-support-ref>Код обращения: {{errorSupportRef}}</p>
      <p v-if="lastAction && !mismatch && !errorIsAuth" data-af-help-last-action>{{lastActionSummary}}</p>
      <button v-if="canReconcileLastAction" type="button" :disabled="reconcilingLastAction" data-af-help-reconcile @click="reconcileLastAction">Сверить квитанцию</button>
      <ul data-af-help-list>
        <li v-for="(line, idx) in LOCAL_HELP_LINES" :key="idx">{{line}}</li>
      </ul>
    </section>
    <p v-if="routeNotice" role="status">{{routeNotice}}</p>
    <p v-if="extensionNotice" role="status" data-af-extension-notice class="af-status-bar">{{extensionNotice}}</p>
    <div v-if="pendingActionConfirm" role="alertdialog" aria-label="Подтверждение команды"
      data-af-action-confirm class="af-role-switch-guard">
      <p>{{pendingActionConfirm.prompt}}</p>
      <div class="af-error-actions">
        <button type="button" data-af-action-confirm-approve :disabled="actionBusy" @click="approvePendingActionConfirm">Подтвердить</button>
        <button type="button" data-af-action-confirm-cancel @click="cancelPendingActionConfirm">Отмена</button>
      </div>
    </div>
    <div v-if="actionResult" :role="actionResult.status==='ok'||actionResult.status==='cancelled'?'status':'alert'"
      data-af-form-action-result :data-af-action-receiver="actionResult.receiver" :data-af-action-status="actionResult.status"
      class="af-status-bar">
      <span>
        {{actionResult.receiver==='extension'?'Расширение':'Основная форма'}} · {{actionResult.message}}
        <template v-if="actionResult.receiptRef"> · {{actionResult.receiptRef}}</template>
        <template v-if="actionResult.rereadVerified"> · Повторное чтение подтверждено</template>
      </span>
      <button v-if="actionResult.status==='missing_target'" type="button" data-af-action-return-list @click="backToQueue">
        Вернуться в список
      </button>
    </div>
    <div v-if="page && !mismatch && !protectedViewLocked" class="context-bar" role="region" aria-label="Контекст рабочего пространства" data-af-context-bar>
      <span data-af-context-company>Компания · {{companyLabel}}</span>
      <span data-af-context-role>Роль · {{roleLabel}}</span>
      <span data-af-context-period>Период · {{activePeriod || 'не указан'}}</span>
      <span data-af-context-freshness>Свежесть · {{activeFreshness || 'не указана'}}</span>
      <button v-if="activeDay" type="button" :data-af-day="activeDay" @click="openDayDetail(activeDay)">День · {{activeDay}}</button>
      <span v-if="section" data-af-context-section>Раздел · {{sectionLabel(section)}}</span>
      <button type="button" data-af-global-search-toggle :aria-expanded="paletteOpen" @click="openGlobalPalette">Найти раздел, документ или команду</button>
      <button v-if="paletteReturnActive && !paletteOpen" type="button" data-af-global-search-back @click="returnToGlobalPalette">Назад к поиску</button>
      <button ref="helpToggle" type="button" data-af-help-toggle :aria-expanded="helpOpen" @click="toggleHelp">Локальная помощь</button>
      <button v-if="sections.length" ref="menuToggle" type="button" data-af-menu-toggle
        :aria-expanded="menuVisible" aria-controls="af-shell-rail" @click="toggleMenu">
        {{wide && !railCollapsed ? 'Свернуть меню' : 'Меню'}}
      </button>
    </div>
    <GlobalPalettePanel
      v-if="page && !mismatch && !protectedViewLocked && paletteOpen"
      :query="paletteQuery"
      :items="paletteItems"
      :status="paletteStatus"
      :next-cursor="paletteNextCursor"
      :error="paletteError"
      :support-ref="paletteSupportRef"
      :selected-key="paletteSelectedKey"
      :focus-target-key="paletteFocusTargetKey"
      :on-query-change="q=>{paletteQuery=q;paletteAbort?.abort();paletteRequestSeq++;}"
      :on-search="q=>void runGlobalSearch(q)"
      :on-load-more="()=>void runGlobalSearch(paletteQuery,paletteNextCursor??undefined)"
      :on-select="item=>void selectGlobalSearchItem(item)"
      :on-restart="()=>void runGlobalSearch(paletteQuery)"
      :on-close="closeGlobalPalette"
      :on-open-help="()=>{paletteOpen=false;helpOpen=true;}"
    />
    <div v-if="page && !mismatch && !protectedViewLocked" class="layout" :class="{'layout-narrow':!wide}">
      <nav id="af-shell-rail" v-show="menuVisible" class="rail" aria-label="Разделы">
        <button v-if="!wide && menuOpen" type="button" data-af-menu-close @click="closeMenu(true)">Закрыть меню</button>
        <button v-for="name in sections" :key="name" type="button" :data-af-section="name"
          :title="navSectionLabel(name)" :aria-pressed="section===name"
          @click="navigate(name)">{{navSectionLabel(name)}}</button>
      </nav>
      <div ref="contentEl" tabindex="-1" class="canvas">
        <button data-af-open-panel="inspector" @click="open('inspector')">Инспектор</button>
        <button data-af-open-panel="chat" @click="open('chat')">AI Chat</button>
        <button data-af-open-panel="review" @click="open('review')">Согласования</button>
        <button v-if="entry && active?.role==='chief_accountant'" data-af-open-panel="reverse" @click="open('reverse')">Исправить документ</button>
        <span v-if="reversed" role="status">Сторно подтверждено</span>
        <button v-if="intent && !signed" @click="dialog?.showModal()">Сверить код</button>
        <dialog v-if="intent" ref="dialog">
          <h2>Тестовая подпись</h2>
          <p>{{intent.intent.documentId}} · {{formatMoneyMinor(intent.intent.amount)}}</p>
          <p>Код сверки <strong>{{intent.intent.sas}}</strong></p>
          <button :disabled="signing" @click="sign">Код совпадает</button>
          <button @click="dialog?.close()">Отмена</button>
        </dialog>
        <span v-if="signed" role="status">Тестовая подпись создана</span>
        <button v-for="item in toolbar.inline" :key="item.extensionUlid + ':' + item.generation"
          :data-af-ext-module="item.moduleId" :data-af-ext-version="item.generation"
          @click="selected=item">{{item.schema.title}}</button>
        <details v-if="toolbar.overflow.length"><summary>Ещё ⋯</summary>
          <button v-for="item in toolbar.overflow" :key="item.extensionUlid + ':' + item.generation + ':' + item.schema.schemaId"
            :data-af-ext-module="item.moduleId" :data-af-ext-version="item.generation"
            @click="selected=item">{{item.schema.title}}</button>
        </details>
        <section v-if="tool" :data-af-ext-module="tool.moduleId" :data-af-ext-version="tool.generation">
          <button @click="selected=undefined">Закрыть расширение</button>
          <AfFormRenderer :key="tool.extensionUlid + ':' + tool.generation + ':' + tool.schema.schemaId" :schema="tool.schema" :form-session="tool.extensionUlid"
            @action="(cmd,id)=>tool && pluginAction(tool,cmd,id)"/>
        </section>
        <AfFormRenderer v-if="extension" :key="extension.extensionUlid + ':' + extension.generation" :schema="extension.schema"
          :data-af-ext-module="extension.moduleId" :data-af-ext-version="extension.generation"
          :form-session="extension.extensionUlid" @action="(cmd,id)=>extension && pluginAction(extension,cmd,id)"/>
        <div v-else-if="report" v-target="'studio.journal'"><TrialBalance/></div>
        <AfBudgetRequestReviewPanel
          v-else-if="page && budgetReviewActive"
          :controller="budgetReviewController"
          :scope="budgetReviewScope"
          :show-approval-actions="props.showBudgetReviewApprovalActions ?? true"
        />
        <section v-else-if="page && bankStatementsActive" class="af-bank-workspace" data-af-bank-statements-workspace>
          <nav class="workspace-nav" aria-label="Разделы выписок">
            <button type="button" data-af-bank-tab="history" :aria-pressed="bankHistoryShell.subView.value==='history'" @click="bankHistoryShell.backToSource()">История</button>
            <button type="button" data-af-bank-tab="exceptions" :aria-pressed="bankHistoryShell.subView.value==='exceptions'" @click="void bankHistoryShell.openExceptions()">Исключения ({{bankHistoryShell.unprocessed.value.length}})</button>
            <button type="button" data-af-bank-tab="settlement" :aria-pressed="bankHistoryShell.subView.value==='settlement'" @click="bankHistoryShell.openSettlement()">Сопоставить с заявкой</button>
            <span v-if="bankHistoryShell.lastRecoverySeconds.value!==null" data-af-bank-recovery-seconds>
              Восстановление: {{bankHistoryShell.lastRecoverySeconds.value.toFixed(3)}} с
            </span>
          </nav>
          <div v-if="bankHistoryShell.subView.value==='exceptions'" role="region" aria-label="Отчёт об исключениях" data-af-bank-exceptions-view>
            <h2>Необработанные позиции и исключения</h2>
            <ul v-if="bankHistoryShell.unprocessed.value.length">
              <li v-for="(item, idx) in bankHistoryShell.unprocessed.value" :key="`${item.position}-${idx}`" :data-af-bank-exception-item="item.position">
                Позиция {{item.position}} · причина: {{item.reason}} · действие: {{item.actionHint}}
              </li>
            </ul>
            <p v-else role="status" data-af-bank-exceptions-empty>Необработанных позиций нет.</p>
            <button type="button" data-af-bank-exceptions-back @click="bankHistoryShell.backToSource()">Вернуться к исходнику</button>
          </div>
          <div v-else-if="bankHistoryShell.subView.value==='calendar' && bankHistoryShell.calendarTarget.value" role="region" data-af-bank-calendar-target>
            <h2>Платёжный календарь · {{bankHistoryShell.calendarTarget.value.plannedDay}}</h2>
            <p>Заявка: {{bankHistoryShell.calendarTarget.value.requestId}}</p>
            <p v-if="bankHistoryShell.settlementAttempt.value?.calendarProjection" data-af-bank-calendar-outstanding>
              Остаток: {{bankHistoryShell.settlementAttempt.value.calendarProjection.outstandingMinor}} {{bankHistoryShell.settlementAttempt.value.calendarProjection.currency}} (отток {{bankHistoryShell.settlementAttempt.value.calendarProjection.cashOutflowMinor}})
            </p>
            <button type="button" data-af-bank-calendar-back @click="bankHistoryShell.openSettlement()">Назад к зачёту</button>
          </div>
          <div v-else-if="bankHistoryShell.subView.value==='service_basis' && bankHistoryShell.serviceBasisRef.value" role="region" data-af-bank-service-basis-view>
            <h2>Основание услуги</h2>
            <p data-af-bank-service-basis-ref>{{bankHistoryShell.serviceBasisRef.value}}</p>
            <button type="button" data-af-bank-service-basis-back @click="bankHistoryShell.openSettlement()">Назад к зачёту</button>
          </div>
          <AfBankSettlementPanel
            v-else-if="bankHistoryShell.subView.value==='settlement'"
            :movement="bankHistoryShell.settlementMovement.value"
            :request="bankHistoryShell.settlementRequest.value"
            :attempt="bankHistoryShell.settlementAttempt.value"
            :can-settle="bankCanSettleRole"
            :allow-settlement-matching="props.bankAllowSettlementMatching ?? true"
            :access-denied="bankHistoryShell.accessDenied.value"
            :scope-changed="bankHistoryShell.scopeChanged.value"
            :on-match-with-request="(mv,req)=>void bankHistoryShell.matchWithRequest(mv,req)"
            :on-recover-by-intent="(txId,key)=>void bankHistoryShell.recoverSettlementByIntent(txId,key)"
            :on-open-calendar="(reqId,day)=>bankHistoryShell.openCalendar(reqId,day)"
            :on-open-service-basis="refId=>bankHistoryShell.openServiceBasis(refId)"
          />
          <AfBankHistoryPanel
            v-else
            :page="bankHistoryShell.page.value"
            :selected-row="bankHistoryShell.selectedRow.value"
            :conflict="bankHistoryShell.conflict.value"
            :draft-link="bankHistoryShell.draftLink.value"
            :draft-attempt="bankHistoryShell.draftAttempt.value"
            :allow-draft-creation="props.bankAllowDraftCreation ?? true"
            :can-create-draft="bankCanCreateDraftRole"
            :access-denied="bankHistoryShell.accessDenied.value"
            :scope-changed="bankHistoryShell.scopeChanged.value"
            :allow-editing="props.bankAllowEditing ?? true"
            :search-intent-key="bankHistoryShell.searchIntentKey.value"
            :on-search-intent="key=>void bankHistoryShell.searchByIntent(key)"
            :on-select-row="row=>bankHistoryShell.selectRow(row)"
            :on-load-next-page="cursor=>void bankHistoryShell.loadNextPage(cursor)"
            :on-save-category-proposal="(txId,cat)=>void bankHistoryShell.saveCategoryProposal(txId,cat)"
            :on-create-draft="row=>void bankHistoryShell.createDraft(row)"
            :on-recover-draft-link="row=>void bankHistoryShell.recoverDraftLink(row)"
            :on-open-draft-document="(row,link,href)=>bankHistoryShell.openDraftDocument(row,link,href)"
            :on-back-to-source="()=>bankHistoryShell.backToSource()"
            :on-open-exceptions="()=>void bankHistoryShell.openExceptions()"
          />
        </section>
        <OrgAdminPluginsPanel
          v-else-if="page && active?.role==='org_admin' && section==='plugins'"
          :status="adminPluginsStatus"
          :items="adminPluginsItems"
          :selected="adminPluginSelected"
          :can-read-catalog="adminPluginsCanRead"
          :can-enable-org="adminPluginsCanEnable"
          :complete="adminPluginsComplete"
          :next-cursor="adminPluginsNextCursor"
          :error="adminPluginsError"
          :support-ref="adminPluginsSupportRef"
          :notice="adminPluginsNotice"
          :focus-module-id="adminPluginsFocusModuleId"
          :on-review="id=>void reviewOrgPlugin(id)"
          :on-run-action="id=>runOrgPluginAction(id)"
          :on-load-more="()=>adminPluginsNextCursor && void loadOrgPlugins({cursor:adminPluginsNextCursor,resetSelected:false})"
          :on-open-catalog="openOrgPluginsCatalog"
          :on-reload="()=>void loadOrgPlugins({resetSelected:false})"
          :on-close-detail="closeOrgPluginDetail"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <OrgAdminStudioPanel
          v-else-if="page && active?.role==='org_admin' && section==='studio'"
          :status="adminStudioStatus"
          :items="adminStudioItems"
          :opened="adminStudioOpened"
          :working-org-id="activeOrg"
          :can-read-studio="adminStudioCanRead"
          :can-edit-sandbox="adminStudioCanEdit"
          :can-publish-prod="adminStudioCanPublish"
          :can-choose-sample="adminStudioCanChooseSample"
          :complete="adminStudioComplete"
          :next-cursor="adminStudioNextCursor"
          :error="adminStudioError"
          :support-ref="adminStudioSupportRef"
          :notice="adminStudioNotice"
          :focus-project-id="adminStudioFocusProjectId"
          :on-open="id=>void openOrgSandbox(id)"
          :on-choose-sample="chooseOrgStudioSample"
          :on-load-more="()=>adminStudioNextCursor && void loadOrgSandboxes({cursor:adminStudioNextCursor,resetOpened:false})"
          :on-reload="()=>void loadOrgSandboxes({resetOpened:false})"
          :on-close-opened="closeOrgSandbox"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <InstanceAdminPluginsPanel
          v-else-if="page && active?.role==='instance_admin' && section==='plugins'"
          :status="instancePluginsStatus"
          :installation-id="activeInstallationId"
          :items="instancePluginsItems"
          :selected="instancePluginSelected"
          :can-read-catalog="instancePluginsCanReadCatalog"
          :can-read-versions="instancePluginsCanReadVersions"
          :complete="instancePluginsComplete"
          :next-cursor="instancePluginsNextCursor"
          :error="instancePluginsError"
          :support-ref="instancePluginsSupportRef"
          :notice="instancePluginsNotice"
          :focus-target="instancePluginsFocusTarget"
          :on-check-compatibility="id=>void checkInstancePluginCompatibility(id)"
          :on-load-more="()=>instancePluginsNextCursor && void loadInstancePlugins({cursor:instancePluginsNextCursor,resetSelected:false,requestedInstId:activeInstallationId})"
          :on-choose-package="chooseInstancePackage"
          :on-reload="()=>void loadInstancePlugins({resetSelected:false,requestedInstId:activeInstallationId})"
          :on-close-detail="closeInstancePluginDetail"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <WarehouseStockPanel
          v-else-if="page && active?.role==='warehouse_marketplace' && section==='stock'"
          :status="wmsStockStatus"
          :direction-id="wmsDirectionId"
          :warehouse-id="wmsWarehouseId"
          :allowed-warehouses="wmsAllowedWarehouses"
          :items="wmsStockItems"
          :selected-lot="wmsSelectedLot"
          :moves-status="wmsMovesStatus"
          :moves="wmsMoves"
          :moves-complete="wmsMovesComplete"
          :moves-next-cursor="wmsMovesNextCursor"
          :reconciliation="wmsReconciliation"
          :can-read-stock="wmsCanReadStock"
          :can-read-basis="wmsCanReadBasis"
          :complete="wmsStockComplete"
          :next-cursor="wmsStockNextCursor"
          :error="wmsStockError"
          :support-ref="wmsStockSupportRef"
          :moves-error="wmsMovesError"
          :moves-support-ref="wmsMovesSupportRef"
          :notice="wmsStockNotice"
          :focus-lot-id="wmsFocusLotId"
          :on-select-warehouse="selectWarehouseFilter"
          :on-show-moves="id=>void openStockLotMoves(id)"
          :on-load-more-lots="()=>wmsStockNextCursor && void loadWarehouseStock({cursor:wmsStockNextCursor,resetSelected:false})"
          :on-load-more-moves="()=>wmsMovesNextCursor && wmsSelectedLot && void loadStockLotMovesPage(wmsSelectedLot.lotId,{cursor:wmsMovesNextCursor})"
          :on-check-warehouse="()=>void loadWarehouseStock({resetSelected:false})"
          :on-reload="()=>void loadWarehouseStock({resetSelected:false})"
          :on-close-moves="closeStockLotMoves"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <WarehouseSellersPanel
          v-else-if="page && active?.role==='warehouse_marketplace' && section==='sellers'"
          :status="wmsSellerStatus"
          :cabinet-id="wmsCabinetId"
          :allowed-cabinets="wmsAllowedCabinets"
          :items="wmsSellerItems"
          :selected-report="wmsSelectedReport"
          :detail-status="wmsSellerDetailStatus"
          :detail-view="wmsSellerDetailView"
          :reconciliation="wmsSellerReconciliation"
          :can-read="wmsSellerCanRead"
          :can-ingest-stage="wmsSellerCanIngestStage"
          :can-post="wmsSellerCanPost"
          :complete="wmsSellerComplete"
          :next-cursor="wmsSellerNextCursor"
          :error="wmsSellerError"
          :support-ref="wmsSellerSupportRef"
          :detail-error="wmsSellerDetailError"
          :detail-support-ref="wmsSellerDetailSupportRef"
          :notice="wmsSellerNotice"
          :focus-report-id="wmsSellerFocusReportId"
          :on-select-cabinet="selectSellerCabinet"
          :on-compare-sales="item=>void openSellerReport(item)"
          :on-load-more-reports="()=>wmsSellerNextCursor && void loadSellerReports({cursor:wmsSellerNextCursor,resetSelected:false})"
          :on-load-more-lines="()=>wmsSelectedReport?.nextCursor && void loadSellerReportDetail(wmsSelectedReport.cabinetId,wmsSelectedReport.externalReportId,{cursor:wmsSelectedReport.nextCursor})"
          :on-switch-detail-view="switchSellerDetailView"
          :on-choose-cabinet="()=>void loadSellerReports({resetSelected:false})"
          :on-reload="()=>void loadSellerReports({resetSelected:false})"
          :on-close-report="closeSellerReport"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <MonthCloseReadinessPanel
          v-else-if="page && monthCloseActive && mcTab==='readiness'"
          :status="mcStatus"
          :book-code="mcBookCode"
          :books="DEFAULT_MC_BOOKS"
          :period="mcPeriod || activePeriod"
          :source-filter="mcSourceFilter"
          :search-query="mcSearchQuery"
          :snapshot="mcSnapshot"
          :error="mcError"
          :support-ref="mcSupportRef"
          :notice="mcNotice"
          :drilldown-status="mcDrilldownStatus"
          :drilldown="mcDrilldown"
          :drilldown-error="mcDrilldownError"
          :selected-candidate-id="mcSelectedCandidateId"
          :focus-finding-key="mcFocusFindingKey"
          :scroll-position="mcScrollPosition"
          :export-status="mcExportStatus"
          :export-artifact="mcExportArtifact"
          :export-error="mcExportError"
          :on-select-book="code=>{mcBookCode=code;writeMonthCloseRoute({book:code},'replace');}"
          :on-select-period="p=>{mcPeriod=p;writeMonthCloseRoute({period:p},'replace');}"
          :on-check-readiness="()=>void loadMonthCloseReadiness({preserveFilters:true})"
          :on-filter-change="updateMonthCloseFilter"
          :on-query-change="updateMonthCloseQuery"
          :on-reset-filter="resetMonthCloseFilters"
          :on-open-finding="item=>void openMonthCloseFinding(item)"
          :on-select-candidate="selectMonthCloseCandidate"
          :on-open-primary-doc="openMonthClosePrimaryDoc"
          :on-close-drilldown="closeMonthCloseDrilldown"
          :on-export="fmt=>void exportMonthClose(fmt)"
          :on-open-consent="()=>void openMonthCloseConsent()"
        />
        <MonthCloseConsentPanel
          v-else-if="page && monthCloseActive && mcTab==='consent'"
          :draft="mcConsentDraft"
          :caps="mcRoleCaps"
          :attempt="mcPendingAttempt"
          :runs="mcRuns"
          :selected-run="mcSelectedRun"
          :history-status="mcHistoryStatus"
          :history-error="mcHistoryError"
          :has-blocking-finding="mcHasBlocking"
          :on-ack-warning="addMonthCloseWarningAck"
          :on-confirm-close="()=>void submitMonthClose()"
          :on-replay-same-key="()=>mcPendingAttempt && void submitMonthClose(mcPendingAttempt.intentKey)"
          :on-check-receipt="()=>void checkMonthCloseReceipt()"
          :on-load-history="()=>void loadMonthCloseHistory()"
          :on-select-run="id=>void loadMonthCloseHistory(id)"
          :on-back-to-readiness="()=>{mcTab='readiness';writeMonthCloseRoute({tab:'readiness',runId:''},'replace');}"
        />
        <section v-else-if="page && active?.role==='owner' && !ownerAllowedKeys.length" class="owner-section" data-af-owner-no-sections role="alert">
          <p>{{ownerNavNotice || 'Для текущей роли не назначено ни одного доступного раздела. Обратитесь к администратору.'}}</p>
        </section>
        <section v-else-if="page && active?.role==='owner'" class="owner-section" :data-af-owner-section="ownerItem.routeKey" :data-af-screen-id="ownerItem.screenId">
          <form class="owner-search" role="search" aria-label="Поиск разделов владельца" @submit.prevent="submitOwnerSearch">
            <input v-model="ownerSearchQuery" type="search" data-af-owner-search aria-label="Поиск разделов владельца"
              placeholder="Найти раздел: Продажи, Долги, Баланс, Календарь"/>
            <button type="submit">Перейти</button>
          </form>
          <ul v-if="ownerSearchQuery.trim() && ownerSearchResults.length" class="owner-search-results" data-af-owner-search-results>
            <li v-for="item in ownerSearchResults" :key="item.id">
              <button type="button" :data-af-search-pick="item.id" @click="selectOwnerSearch(item)">
                {{item.label}} · {{OWNER_NAV_BY_KEY[item.routeKey].label}}
              </button>
            </li>
          </ul>
          <p v-else-if="ownerSearchQuery.trim()" role="status" data-af-owner-search-empty>
            Нет доступного раздела по запросу «{{ownerSearchQuery}}».
          </p>
          <div v-if="ownerNavNotice" role="alert" data-af-owner-route-error>
            <span>{{ownerNavNotice}}</span>
            <button type="button" data-af-owner-recover @click="ownerNavNotice='';goToOwnerSection(ownerActiveKey,ownerFilter,false)">
              Вернуться к «{{ownerItem.label}}»
            </button>
          </div>
          <div v-if="ownerRowMissingNotice" role="status" data-af-owner-row-missing>
            <span>{{ownerRowMissingNotice}}</span>
            <button v-if="ownerFilter" type="button" data-af-owner-row-reset-filter @click="clearOwnerFilter">Сбросить фильтр</button>
          </div>
          <div class="owner-section-head">
            <button v-if="ownerBackStack.length" type="button" data-af-owner-back @click="ownerGoBack">Назад</button>
            <h2 tabindex="-1" data-af-owner-heading>{{ownerItem.label}}</h2>
            <p class="owner-source" data-af-owner-source>Источник: {{ownerItem.sourceLabel}}</p>
            <p v-if="ownerFilter" class="owner-filter" data-af-owner-filter>
              Фильтр: {{ownerFilterLabel}}
              <button type="button" data-af-owner-filter-clear @click="clearOwnerFilter">Сбросить фильтр</button>
            </p>
            <p>{{ownerItem.content}}</p>
            <button type="button" :data-af-owner-primary="ownerItem.primary.actionId" @click="executeOwnerPrimary">
              {{ownerPrimaryLabel}}
            </button>
          </div>
          <template v-if="ownerActiveKey==='cockpit'">
            <div v-if="logisticsAlert && ownerAllowedKeys.includes('pnl')" class="af-status-bar" data-af-logistics-alert-banner role="status">
              <span>{{logisticsAlert.title}}</span>
              <button type="button" data-af-logistics-alert-trigger @click="openLogisticsFromAlert">
                Проверить логистику (без ИИ)
              </button>
            </div>
            <AfOwnerCockpitView :screen="page.screen" :snapshot="cashSnapshot" :active-signal-id="cashOriginSignalId"
              :on-open-day="openOwnerDayDrilldown"/>
            <p v-if="!ownerSignals.length" role="status">{{ownerItem.whenEmpty}}</p>
          </template>
          <div v-else-if="ownerActiveKey==='cash'" class="owner-cards" data-af-owner-view="cash">
            <template v-if="ownerFilter==='calendar'">
              <div v-if="ownerSliceUnavailable" role="alert" :data-af-owner-slice-unavailable="ownerSliceUnavailable.slice">
                <p>{{ownerSliceUnavailable.message}}</p>
                <p>{{ownerSliceUnavailable.whenEmpty}}</p>
                <button v-if="ownerBackStack.length" type="button" data-af-owner-slice-back @click="ownerGoBack">Вернуться назад</button>
                <button v-else type="button" data-af-owner-slice-reset @click="clearOwnerFilter">Сбросить фильтр</button>
              </div>
              <template v-else-if="cashSnapshot">
                <p role="status" data-af-owner-calendar-note>
                  Календарь платежей по подтверждённому снимку {{cashSnapshot.id}}.
                </p>
                <ul data-af-owner-calendar-days>
                  <li v-for="pt in cashSnapshot.dailySeries" :key="pt.day">
                    <button type="button" :data-af-cash-pick-date="pt.day" @click="switchOwnerCashDay(pt.day, resolveFirstGapDay(cashSnapshot)===pt.day?'first_gap':(resolveMinimumDay(cashSnapshot)===pt.day?'minimum':'day'))">
                      {{pt.day}} · {{formatMoneyDto(pt.p50)}}
                    </button>
                  </li>
                </ul>
              </template>
            </template>
            <AfCashDayPanel :state="cashPanelState" :period="activePeriod" :freshness="activeFreshness"
              :origin-label="OWNER_NAV_BY_KEY.cockpit.label" surface="main"
              :on-switch-day="switchOwnerCashDay" :on-refresh="refreshOwnerCashDay"
              :on-refresh-all="refreshAllOwnerCashDay" :on-back-to-signal="backToOriginSignal"/>
            <article v-for="sig in ownerVisibleSignals" :key="sig.key" :data-af-signal="sig.key">
              <button type="button" :data-af-owner-row-select="sig.key" :aria-pressed="ownerSelectedRow===sig.key" @click="selectOwnerRow(sig.key)">
                {{sig.label}}
              </button>
              <strong>{{sig.value || '—'}}</strong>
              <p v-if="sig.comparison">База сравнения: {{sig.comparison}}</p>
            </article>
            <p v-if="!ownerSliceUnavailable && !ownerVisibleSignals.length && !(ownerFilter==='calendar' && cashSnapshot)" role="status">{{ownerItem.whenEmpty}}</p>
          </div>
          <div v-else-if="ownerActiveKey==='taxes'" class="owner-cards" data-af-owner-view="taxes">
            <article v-for="sig in ownerSignals" :key="sig.key" :data-af-signal="sig.key">
              <h3>{{sig.label}}</h3>
              <strong>{{sig.value || '—'}}</strong>
              <p v-if="sig.comparison">База сравнения: {{sig.comparison}}</p>
              <p v-if="sig.scheduledDays.length" data-af-tax-days>
                Справочные дни: {{sig.scheduledDays.join(' / ')}} (подтверждённый календарь компании не подключён).
              </p>
            </article>
            <p v-if="!ownerSignals.length" role="status">{{ownerItem.whenEmpty}}</p>
          </div>
          <div v-else-if="ownerActiveKey==='pnl'" class="owner-cards" data-af-owner-view="pnl">
            <div v-if="ownerSliceUnavailable" role="alert" :data-af-owner-slice-unavailable="ownerSliceUnavailable.slice">
              <p>{{ownerSliceUnavailable.message}}</p>
              <p>{{ownerSliceUnavailable.whenEmpty}}</p>
              <button v-if="ownerBackStack.length" type="button" data-af-owner-slice-back @click="ownerGoBack">Вернуться назад</button>
              <button v-else type="button" data-af-owner-slice-reset @click="clearOwnerFilter">Сбросить фильтр</button>
            </div>
            <template v-else>
              <AfLogisticsVariancePanel
                v-if="ownerFilter==='logistics' || logisticsPanelState.kind!=='idle'"
                :state="logisticsPanelState"
                :period="activePeriod"
                :on-retry="retryLogistics"
                :on-apply-periods="applyLogisticsPeriods"
                :on-back="backFromLogistics"
              />
              <article v-for="sig in ownerVisibleSignals" :key="sig.key" :data-af-signal="sig.key">
                <h3>{{sig.label}}</h3>
                <strong>{{sig.value || '—'}}</strong>
                <p v-if="sig.comparison">База сравнения: {{sig.comparison}}</p>
              </article>
              <p v-if="!ownerVisibleSignals.length" role="status">{{ownerItem.whenEmpty}}</p>
            </template>
          </div>
          <div v-else-if="ownerActiveKey==='approvals'" class="owner-cards" data-af-owner-view="approvals">
            <p v-if="ownerFilter==='pending_payments'" role="status" data-af-owner-approvals-filter-note>
              Показаны только неподтверждённые платежи к согласованию (завершённые и неплатёжные заявки скрыты).
            </p>
            <article v-for="(item, idx) in ownerVisibleApprovals" :key="item.proposal.targetId || idx" :data-af-approval="item.proposal.targetId">
              <button type="button" :data-af-owner-row-select="item.proposal.targetId" :aria-pressed="ownerSelectedRow===item.proposal.targetId" @click="selectOwnerRow(item.proposal.targetId)">
                {{item.proposal.targetId}}
              </button>
              <p>Состояние: {{item.requestState}} · {{item.bucket}}</p>
              <p v-if="item.proposal.preview">
                Было: {{formatApprovalMoney(item.proposal.preview.before)}} · Станет: {{formatApprovalMoney(item.proposal.preview.after)}}
              </p>
            </article>
            <p v-if="!ownerVisibleApprovals.length" role="status">{{ownerItem.whenEmpty}}</p>
          </div>
        </section>
        <AfFormRenderer v-else-if="page && schema && active?.role!=='chief_accountant'" ref="form"
          :key="page.formSession??schema.schemaId" :schema="schema" :bindings="page.screen.bindings"
          :row-height-px="active?.rowHeightPx" :form-session="page.formSession??schema.revisionId??schema.schemaId"
          @action="handleFormAction" @change="(field,v)=>emit('change',field,v)"/>
        <DetailSplitDocWorkbench v-if="chief" ref="workbenchRef" :page="chief" :api="workbenchApi" :org-id="activeOrg"
          :org-title="activeOrgTitle" :period="activePeriod"
          :initial-filter="queueFilter" :on-filter-change="updateFilter"
          :active="active?.role==='chief_accountant' && !report && !monthCloseActive && !bankStatementsActive && !extension"
          :bookmark="bookmarkDoc"/>
      </div>
      <div v-if="page && active" v-show="panel==='chat'" role="complementary" aria-label="chat" class="chat">
        <button ref="chatClose" type="button" @click="closePanel(true)">Закрыть</button>
        <ChatDrawer ref="chat" :visible="panel==='chat'" :screen="active.screenKey" :epoch="epoch"
          :draft-id="active.role==='chief_accountant'?lastDraft:''" :org="activeOrg||page.drafts?.[0]?.orgId||''" :deliver="deliver"/>
        <slot name="chat"/>
      </div>
      <aside v-if="panel && panel!=='chat' && page" :aria-label="panel">
        <button ref="panelClose" type="button" @click="closePanel(true)">{{activeDay && panel==='inspector' ? 'Назад к дню' : 'Закрыть'}}</button>
        <template v-if="panel==='inspector'">
          <template v-if="active?.role==='owner' && ownerInspectorMode==='due'">
            <h2 data-af-owner-inspector-heading>{{activeDay ? `Платежи на ${formatCashDayRu(activeDay)}` : 'Платежи по дням'}}</h2>
            <p v-if="activeDay" data-af-inspector-day>День · {{activeDay}}</p>
            <AfCashDayPanel v-if="cashPanelState.kind!=='idle'" :state="cashPanelState"
              :period="activePeriod" :freshness="activeFreshness" :origin-label="OWNER_NAV_BY_KEY.cockpit.label"
              surface="inspector" :on-refresh="refreshOwnerCashDay" :on-refresh-all="refreshAllOwnerCashDay"
              :on-back-to-signal="backToOriginSignal"/>
            <div v-else role="alert" data-af-owner-action-unavailable="open_due">
              <p v-if="!activeDay">Дата не выбрана. Выберите день, чтобы раскрыть платежи по снимку.</p>
              <p v-else>Источник детализации платежей на выбранную дату не подключён.</p>
              <p>{{OWNER_NAV_BY_KEY.cash.whenEmpty}}</p>
              <button type="button" data-af-owner-inspector-return @click="closePanel(true)">Вернуться к «{{OWNER_NAV_BY_KEY.cash.label}}»</button>
            </div>
          </template>
          <template v-else-if="active?.role==='owner' && ownerInspectorMode==='deadline'">
            <h2 data-af-owner-inspector-heading>Ближайший срок по налогам</h2>
            <article v-for="sig in ownerSignals" :key="sig.key">
              <p>{{sig.label}}: <strong>{{sig.value || '—'}}</strong></p>
              <p v-if="sig.scheduledDays.length" data-af-inspector-tax-days>
                Справочные дни (не подтверждённый календарь компании): {{sig.scheduledDays.join(' / ')}}.
              </p>
            </article>
            <div role="alert" data-af-owner-action-unavailable="open_deadline">
              <p>Подтверждённый календарь налоговых обязательств компании не подключён. Обязательство, основание и покрытие требуют проверки.</p>
              <p>{{OWNER_NAV_BY_KEY.taxes.whenEmpty}}</p>
              <button type="button" data-af-owner-inspector-return @click="closePanel(true)">Вернуться к «{{OWNER_NAV_BY_KEY.taxes.label}}»</button>
            </div>
          </template>
          <template v-else-if="active?.role==='owner' && ownerInspectorMode==='explain'">
            <h2 data-af-owner-inspector-heading>Состав изменения прибыли</h2>
            <AfLogisticsVariancePanel v-if="logisticsPanelState.kind==='ready'"
              :state="logisticsPanelState" :period="activePeriod"
              :on-retry="retryLogistics" :on-apply-periods="applyLogisticsPeriods" :on-back="()=>closePanel(true)"/>
            <template v-else>
              <article v-for="sig in ownerSignals" :key="sig.key">
                <p>{{sig.label}}: <strong>{{sig.value || '—'}}</strong></p>
                <p v-if="sig.comparison">База сравнения: {{sig.comparison}}</p>
              </article>
              <div role="alert" data-af-owner-action-unavailable="explain_change">
                <p>Источник детализации отклонения по статьям и направлениям не подключён.</p>
                <p>{{OWNER_NAV_BY_KEY.pnl.whenEmpty}}</p>
                <button type="button" data-af-owner-inspector-return @click="closePanel(true)">Вернуться к «{{OWNER_NAV_BY_KEY.pnl.label}}»</button>
              </div>
            </template>
          </template>
          <template v-else>
            <h2>Инспектор</h2>{{schema?.title}}<p v-if="activeDay" data-af-inspector-day>День · {{activeDay}}</p>
            <AfCashDayPanel v-if="active?.role==='owner' && cashPanelState.kind!=='idle'" :state="cashPanelState"
              :period="activePeriod" :freshness="activeFreshness" :origin-label="OWNER_NAV_BY_KEY.cockpit.label"
              surface="inspector" :on-refresh="refreshOwnerCashDay" :on-refresh-all="refreshAllOwnerCashDay"
              :on-back-to-signal="backToOriginSignal"/>
          </template>
          <slot name="inspector"/>
          <AfFormRenderer v-for="item in extra" :key="item.extensionUlid + ':' + item.generation + ':' + item.schema.schemaId"
            :schema="item.schema" :form-session="item.extensionUlid" @action="(cmd,id)=>pluginAction(item,cmd,id)"/></template>
        <AfHitlApprovalDrawer v-else-if="panel==='review'"
          :queue="page.approvals??[]"
          :org-id="activeOrg"
          :role="active?.role??''"
          :initiator-label="panelInitiator?.label??''"
          :attempts="approvalAttempts"
          :draft-accounts="scopedApprovalAccounts"
          :done-states="scopedApprovalDone"
          :check-status="checkApprovalStatus"
          :save-attempt="onApprovalAttemptUpdate"
          :save-draft-account="onApprovalDraftAccount"
          :record-done="onApprovalDone"
          @cancel="closePanel(true)"/>
        <WormReversalWizard v-else-if="entry" :entry-id="entry" @close="closePanel(true)"
          @reversed="lastAction={goal:'Исправление записи',status:'committed',attemptKey:entry,docId:entry,revision:0,idempotencyKey:'',receiptRef:'',journalEntryId:entry,supportRef:'',note:'Сторно подтверждено'};entry='';reversed=true;closePanel(true)"/>
      </aside>
    </div>
  </section>
</template>
<style scoped>
.af-shell-root {min-width:0; max-width:100%}
.workspace-nav {display:flex; flex-wrap:wrap; align-items:center; gap:6px; max-width:100%}
.workspace-nav button {max-width:100%; white-space:normal; overflow-wrap:anywhere}
.af-error-banner,.af-local-help,.af-status-bar,.af-role-switch-guard {padding:10px 12px; margin-bottom:8px; border:1px solid currentColor; border-radius:.4rem; max-width:100%; overflow-wrap:anywhere; box-sizing:border-box}
.af-status-bar article {display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:6px 12px}
.af-error-actions,.af-local-help-head,.af-premenu-help {display:flex; flex-wrap:wrap; align-items:center; gap:6px 12px; margin:6px 0}
.af-local-help ul {margin:6px 0 0; padding-left:1.25rem}
.context-bar {display:flex; flex-wrap:wrap; align-items:center; gap:6px 12px; padding:8px 12px; margin-bottom:8px; border:1px solid currentColor; border-radius:.4rem; max-width:100%; overflow-wrap:anywhere; box-sizing:border-box}
.context-bar button {max-width:100%; white-space:normal; overflow-wrap:anywhere}
.owner-section {display:flex; flex-direction:column; gap:8px; min-width:0}
.owner-search {display:flex; flex-wrap:wrap; align-items:center; gap:6px; max-width:100%}
.owner-search input {flex:1; min-width:160px; max-width:100%; box-sizing:border-box}
.owner-search-results {list-style:none; padding:0; margin:0; display:flex; flex-wrap:wrap; gap:6px}
.owner-cards {display:grid; gap:8px; min-width:0}
.owner-cards article {padding:10px; border:1px solid currentColor; border-radius:.4rem; min-width:0; overflow-wrap:anywhere}
.owner-source {font-size:.9rem; opacity:.85}
.owner-filter {display:flex; flex-wrap:wrap; align-items:center; gap:6px}
.layout {display:flex; gap:16px; min-width:0}
.layout-narrow {flex-direction:column}
.canvas {flex:1; min-width:0; max-width:100%; overflow-wrap:anywhere; scroll-margin-top:5rem}
.rail {width:200px; flex-shrink:0; min-width:0}
.rail button {display:block; text-align:left; width:100%; max-width:100%; white-space:normal; overflow-wrap:anywhere; scroll-margin-top:5rem}
.layout-narrow .rail {width:100%}
aside,.chat {width:min(380px,34%); padding:12px; background:var(--af-brand-surface); max-width:100%; overflow-wrap:anywhere; scroll-margin-top:5rem}
.layout-narrow aside,.layout-narrow .chat {width:100%; box-sizing:border-box}
button,a,input,select,textarea,[tabindex] {scroll-margin-top:5rem}
dialog {margin:auto; padding:24px; color:inherit; background:var(--af-brand-surface)}
@media(max-width:1365px){
  .layout {flex-direction:column}
  .rail {width:100%}
  aside,.chat {width:100%; box-sizing:border-box}
}
</style>
