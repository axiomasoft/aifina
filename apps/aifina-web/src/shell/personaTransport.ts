import {parseWireJson} from '../money/wireMoney';
import {canonicalBody} from '../transport/canonicalBody';
import {bff} from '../transport/bffClient';
import {HttpProblem, isJsonContentType, readRequestId} from '../transport/http';
import {parseMoneyDto, validateUiSchemaCatalog, type UiSchemaV2, type UiNodeBase} from '../transport/apiClient';
import {CMD_RECEIPT_RE} from '../workbench/postAttempts';
import {parseDecimalMoneyInput} from '../workbench/lineDimensions';
import {createSeatLeaseApi, seatGrantHeader, type SeatLeaseApi, type SeatLeaseGrant} from '../transport/seatLease';
import type {ApprovalAttempt, ApprovalStatusCheckResult} from './approvalAttempts';
import type {
  TaxDeadlineBasisPage,
  TaxDeadlineBasisQuery,
  TaxDeadlineObligation,
  TaxDeadlineQuery,
} from '../cockpit/taxDeadline';
import {
  buildDayCompositionQueryString,
  buildForecastQueryString,
  parseDayCompositionPage,
  parseForecastSnapshot,
  type DayCompositionPage,
  type DayCompositionQuery,
  type ForecastSnapshot,
  type ForecastSnapshotQuery,
} from '../cockpit/cashDaySnapshot';
import {
  parseLogisticsAlert,
  type LogisticsVarianceAlert,
  type LogisticsVarianceQuery,
} from '../analytics/logisticsVariance';
import type {AssignmentMeta} from './accessGuard';
import type {
  McDateDecisionReceipt,
  McDecisionSubmitRequest,
  McLatePartDetail,
  McLatePartRequest,
  McLatePostingReceipt,
  McPostByDecisionRequest,
  McRecloseRequest,
  McReopenReceipt,
  McReopenRequest,
  McRunComparison,
  McStepReceiptLookupRequest,
  McStepReceiptLookupResult,
} from './monthCloseDecision';
import {
  SEARCH_SCHEMA_V1,
  parseSearchV1Response,
  type GlobalPalettePage,
  type GlobalPaletteRequest,
} from './globalPaletteSearch';
import {
  parseOrgRolesResponse,
  type OrgRolesListRequest,
  type OrgRolesListResponse,
} from './orgAdminRoles';
import {
  parseOrgPluginRecord,
  type OrgPluginItem,
  type OrgPluginListRequest,
  type OrgPluginListResponse,
  type OrgPluginReviewResult,
} from './orgAdminPlugins';
import {
  parseOrgStudioSandbox,
  type OrgStudioListRequest,
  type OrgStudioListResponse,
  type OrgStudioOpenResult,
  type OrgStudioSandboxItem,
} from './orgAdminStudio';
import {
  parseSystemSnapshotFromProbes,
  type InstanceSystemRequest,
  type InstanceSystemSnapshot,
} from './instanceAdminSystem';
import {
  parseLicensingSnapshotFromApis,
  type InstanceLicensingRequest,
  type InstanceLicensingSnapshot,
} from './instanceAdminLicensing';
import {
  parseInstancePluginRecord,
  type InstancePluginCompatibilityRequest,
  type InstancePluginCompatibilityResult,
  type InstancePluginItem,
  type InstancePluginListRequest,
  type InstancePluginListResponse,
} from './instanceAdminPlugins';
import {
  buildStockLotMovesPath,
  buildWarehouseStockBalancesPath,
  parseStockLotMovesResponse,
  parseWarehouseStockResponse,
  type StockLotMovesRequest,
  type StockLotMovesResponse,
  type WarehouseStockListRequest,
  type WarehouseStockListResponse,
} from './warehouseStock';
import {
  buildSellerReportListPath,
  buildSellerReportViewPath,
  parseSellerReportListResponse,
  parseSellerReportViewResponse,
  type SellerReportListRequest,
  type SellerReportListResponse,
  type SellerReportReadRequest,
  type SellerReportSummary,
} from './warehouseSellers';
import type {
  HrOrdersListRequest,
  HrOrdersListResponse,
  HrPrepareOrderRequest,
  HrPrepareOrderResult,
  HrRereadOrderRequest,
} from './hrOrders';
import type {
  HrTimesheetClarifyRequest,
  HrTimesheetClarifyResult,
  HrTimesheetRereadRequest,
  HrTimesheetsListRequest,
  HrTimesheetsListResponse,
} from './hrTimesheets';
import type {
  HrPayrollPreviewRequest,
  HrPayrollPreviewRereadRequest,
  HrPayrollPreviewResult,
  HrPayrollRunsListRequest,
  HrPayrollRunsListResponse,
} from './hrPayrollRuns';
import type {
  CfoMgmtPnlArticleRow,
  CfoMgmtPnlExportRequest,
  CfoMgmtPnlListRequest,
  CfoMgmtPnlOpenArticleRequest,
  CfoMgmtPnlResponse,
} from './cfoMgmtPnl';
import {
  MONTH_CLOSE_CLIENT_VERSION,
  parseMonthCloseConsentDraft,
  parseMonthCloseRunsPayload,
  parseRunSubmitResponse,
  toCloseConfirmationV2Wire,
  type McConsentDraft,
  type McRunRecord,
  type McRunRequestPayload,
  type McRunSubmitResponse,
  type MonthCloseActionLookupRequest,
  type MonthCloseActionLookupResult,
  type MonthCloseRunsRequest,
} from './monthCloseConsent';
import {
  MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
  type McDrilldownDetail,
  type McExportArtifact,
  type McReadinessSnapshot,
  type MonthCloseDrilldownRequest,
  type MonthCloseExportRequest,
  type MonthCloseReadinessRequest,
} from './monthCloseReadiness';
import {
  buildMonthCloseOsvExportQuery,
  isPrimaryDocTarget,
  mergeMonthCloseSources,
  parseOsvDrilldownDetail,
  parsePrimaryDocDrilldownDetail,
  readOsvPageMeta,
  type A1SourceOutcome,
} from './monthCloseTransport';
import type {
  FinBridgeActionLookupRequest,
  FinBridgeActionLookupResult,
  FinBridgeAssignCaseRequest,
  FinBridgeAssignCaseResult,
  FinBridgeEffectsRequest,
  FinBridgeEffectsSnapshot,
} from './finbridgeReconciliation';

export type ServerCapabilities = {readonly supplierMatch?:boolean};
export type Destination = {role:string; title:string; screenKey:string; navSections?:string[]; rowHeightPx?:number} & AssignmentMeta;
export type Navigation = {active:Destination|null; destinations:Destination[]; orgId?:string; orgTitle?:string; actorId?:string; installationId?:string; period?:string; freshness?:string; selectedDay?:string; capabilities?:ServerCapabilities} & AssignmentMeta;
export type Resource = {scopeKind:string; warehouseId:string; itemVariantId:string};
export type DraftLine = {id:string; amount:unknown; description?:string; lineNo?:number; issueReason?:string};
export type Draft = {id:string; orgId:string; cmdId:string; revision:number; idempotencyKey:string;
  date:string; number:string; docKind?:string; needsAttention?:boolean; attentionReason?:string;
  attentionLineIndex?:number; attentionLineId?:string; ocrBoxes:{field:string; label:string; lineId?:string}[];
  lines:DraftLine[]; rsbu_preview?:Record<string,unknown>[]; mgmt_preview?:Record<string,unknown>[]; resources:Record<string,Resource>};
export type Screen = {document:{schemaJson:UiSchemaV2}; bindings:Record<string,{
  kind:string; value?:unknown; comparison?:unknown; intent?:string; text?:string; scheduledDays?:number[];
  sectionChords?:Record<string,string>; basisDocId?:string;
  snapshotId?:string; asOfDay?:string; currency?:string; horizonDays?:number;
  permissionsVersion?:string; state?:string; period?:Record<string,unknown>;
  comparisonState?:Record<string,unknown>;
  firstGap?:{day:string; balance:unknown};
  minimum?:{day:string; balance:unknown};
  actionTargets?:{firstGap?:Record<string,unknown>; minimum?:Record<string,unknown>};
}>; forecast?:unknown; logisticsAlert?:unknown} & AssignmentMeta;
export type NavigationContract = {
  screenId:string;
  routeKey:string;
  content?:string;
  primary:{actionId:string; label:string; scope:string};
  whenEmpty:string;
};
export type Page = {screen:Screen; orgId?:string; orgTitle?:string; actorId?:string; period?:string; freshness?:string; selectedDay?:string;
  role?:string; permissionsVersion?:string; nextCursor?:string|null; navigation?:NavigationContract;
  capabilities?:ServerCapabilities;
  logisticsAlert?:unknown;
  drafts?:Draft[]; queueCount?:number; attentionCount?:number; queueEmptyConfirmed?:boolean;
  queueComplete?:boolean; asOf?:string; turnoverZero?:boolean; canCreateDraft?:boolean;
  dimensions?:{warehouse:string;variant:string}[]} & AssignmentMeta;
export type JournalEntryRef = {
  readonly journalEntryId: string;
  readonly bookCode?: string;
  readonly postingGroupId?: string;
  readonly cmdReceiptId?: string;
  readonly orgId?: string;
  readonly forbidden?: boolean;
};
export type JournalReadStatus = 'found' | 'not_found' | 'forbidden' | 'unavailable';
export type JournalReadResult = {
  readonly status: JournalReadStatus;
  readonly entries: readonly JournalEntryRef[];
  readonly journalEntryId: string | null;
  readonly postingGroupId?: string;
  readonly cmdReceiptId?: string;
  readonly requestId?: string;
  readonly errorCode?: string;
  readonly reason?: string;
  readonly legacyResponse?: boolean;
  readonly scopeMismatch?: boolean;
};
export type JournalReadOptions = {
  readonly bookCode?: string;
  readonly expectedOrgId?: string;
  readonly expectedReceiptId?: string;
  readonly allowedBooks?: readonly string[];
  readonly canReadJournal?: boolean;
  readonly signal?: AbortSignal;
};
export type Ack = {
  aggregateId:string;
  cmdReceiptId:string;
  journalEntryId?:string|null;
  orgId?:string;
  revision?:number;
  journalReadStatus?:JournalReadStatus;
  journalEntries?:readonly JournalEntryRef[];
  journalPostingGroupId?:string;
  journalRequestId?:string;
  journalErrorCode?:string;
  journalReason?:string;
  foreignReceipt?:boolean;
};
export type ReconcileResult =
  | {
    readonly outcome:'posted';
    readonly journalEntryId?:string|null;
    readonly cmdReceiptId?:string|null;
    readonly docId?:string;
    readonly orgId?:string;
    readonly subjectId?:string;
    readonly idempotencyKey?:string;
    readonly revision?:number;
    readonly draft?:Draft;
  }
  | {
    readonly outcome:'draft';
    readonly revision?:number;
    readonly docId?:string;
    readonly orgId?:string;
    readonly subjectId?:string;
    readonly idempotencyKey?:string;
    readonly draft?:Draft;
  }
  | { readonly outcome:'unknown'; readonly reason:string };
export type Item = {id:string; label:string};
export type SupplierMatchCandidate = {
  readonly partyId:string;
  readonly name:string;
  readonly kind?:string;
  readonly dedupFingerprint?:string|null;
  readonly matchReason?:string;
};
export type SupplierMatchInput = {
  readonly name:string;
  readonly dedupFingerprint?:string;
  readonly searchQuery?:string;
  readonly kind?:'org';
};
export type SupplierMatchResult = {
  readonly matches:SupplierMatchCandidate[];
  readonly duplicateFound:boolean;
  readonly legacyResponse?:boolean;
  readonly searchBlocked?:boolean;
  readonly unexpectedWrite?:SupplierMatchCandidate;
  readonly unexpectedWriteOutcome?:'unknown';
  readonly attemptKey?:string;
  readonly cmdReceiptId?:string|null;
  readonly idempotencyReplayed?:boolean;
  readonly reason?:string;
};
export type SupplierCreateInput = {
  readonly name:string;
  readonly dedupFingerprint?:string;
  readonly confirmCreate?:boolean;
  readonly checkDuplicates?:boolean;
  readonly kind?:'org';
  readonly idempotencyKey:string;
};
export type SupplierCreateResult = {
  readonly partyId:string;
  readonly name:string;
  readonly kind:string;
  readonly idempotencyReplayed?:boolean;
  readonly cmdReceiptId?:string|null;
};
export type DraftSaveInput = {
  readonly number: string;
  readonly date: string;
  readonly counterparty: string;
  readonly counterpartyId?: string;
  readonly sumText: string;
  readonly note: string;
  readonly docId?: string;
  readonly orgId?: string;
  readonly directionId?: string;
  readonly revision?: number;
  readonly lines?: readonly { readonly id: string; readonly description?: string; readonly amountText?: string }[];
  readonly resources?: Readonly<Record<string, Resource>>;
};
export type DraftHandoffStatus = 'submitted' | 'returned' | 'none';
export type DraftHandoffSubmitInput = {
  readonly caseKey: string;
  readonly revision: number;
  readonly recipientRole: string;
  readonly total: { readonly minor: string; readonly currency: string };
  readonly lineWarehouses: Readonly<Record<string, string>>;
  readonly submittedAt: string;
  readonly deliveryKey: string;
  readonly receiptKind: 'HANDOFF_ACK';
};
export type DraftHandoffState = {
  readonly caseKey: string;
  readonly docId: string;
  readonly orgId?: string;
  readonly currentRevision: number;
  readonly status: DraftHandoffStatus;
  readonly recipientRole: string;
  readonly receiptKind: string;
  readonly documentStatus: string;
  readonly total: { readonly minor: string; readonly currency: string };
  readonly lineWarehouses: Readonly<Record<string, string>>;
  readonly submittedAt: string;
  readonly returnedReason?: string;
};
export interface PersonaTransport {
  shell(signal?:AbortSignal):Promise<Navigation>;
  activate(role:string,signal?:AbortSignal):Promise<void>;
  screen(key:string,after?:string,signal?:AbortSignal):Promise<Page>;
  search(query:string):Promise<Item[]>;
  searchV1?(req:GlobalPaletteRequest,signal?:AbortSignal):Promise<GlobalPalettePage>;
  post(draft:Draft,seatGrant?:SeatLeaseGrant):Promise<Ack>;
  seats?:SeatLeaseApi;
  saveDraft?(draft:DraftSaveInput,idempotencyKey:string,signal?:AbortSignal):Promise<Ack>;
  reconcileDraft?(docId:string,idempotencyKey:string,signal?:AbortSignal):Promise<ReconcileResult>;
  submitDraftHandoff?(docId:string,input:DraftHandoffSubmitInput,idempotencyKey:string,signal?:AbortSignal):Promise<DraftHandoffState>;
  getDraftHandoff?(docId:string,revision?:number,signal?:AbortSignal):Promise<DraftHandoffState|null>;
  reconcilePost?(docId:string,expectedRevision:number,idempotencyKey:string,signal?:AbortSignal):Promise<ReconcileResult>;
  checkApprovalStatus?(attempt:ApprovalAttempt,signal?:AbortSignal):Promise<ApprovalStatusCheckResult>;
  lookupJournal?(docId:string,signal?:AbortSignal):Promise<string|null>;
  readJournalGroup?(docId:string,options?:JournalReadOptions):Promise<JournalReadResult>;
  loadForecastSnapshot?(query:ForecastSnapshotQuery,signal?:AbortSignal):Promise<ForecastSnapshot>;
  loadDayComposition?(query:DayCompositionQuery,signal?:AbortSignal):Promise<DayCompositionPage>;
  loadLogisticsBreakdown?(query:LogisticsVarianceQuery,signal?:AbortSignal):Promise<LogisticsVarianceAlert>;
  loadTaxDeadline?(query:TaxDeadlineQuery,signal?:AbortSignal):Promise<TaxDeadlineObligation|null>;
  loadTaxDeadlineBasis?(query:TaxDeadlineBasisQuery,signal?:AbortSignal):Promise<TaxDeadlineBasisPage>;
  matchSuppliers?(input:SupplierMatchInput,signal?:AbortSignal):Promise<SupplierMatchResult>;
  createSupplier?(input:SupplierCreateInput,signal?:AbortSignal):Promise<SupplierCreateResult>;
  listOrgRoles?(req:OrgRolesListRequest,signal?:AbortSignal):Promise<OrgRolesListResponse>;
  listOrgPlugins?(req:OrgPluginListRequest,signal?:AbortSignal):Promise<OrgPluginListResponse>;
  reviewOrgPlugin?(req:{orgId:string;moduleId:string;version?:string},signal?:AbortSignal):Promise<OrgPluginReviewResult>;
  listOrgSandboxes?(req:OrgStudioListRequest,signal?:AbortSignal):Promise<OrgStudioListResponse>;
  openOrgSandbox?(req:{orgId:string;projectId:string;version?:string;sandboxOrgId?:string},signal?:AbortSignal):Promise<OrgStudioOpenResult>;
  getInstanceSystemStatus?(req:InstanceSystemRequest,signal?:AbortSignal):Promise<InstanceSystemSnapshot>;
  getInstanceLicensing?(req:InstanceLicensingRequest,signal?:AbortSignal):Promise<InstanceLicensingSnapshot>;
  listInstancePlugins?(req:InstancePluginListRequest,signal?:AbortSignal):Promise<InstancePluginListResponse>;
  checkInstancePluginCompatibility?(req:InstancePluginCompatibilityRequest,signal?:AbortSignal):Promise<InstancePluginCompatibilityResult>;
  listWarehouseStock?(req:WarehouseStockListRequest,signal?:AbortSignal):Promise<WarehouseStockListResponse>;
  listStockLotMoves?(req:StockLotMovesRequest,signal?:AbortSignal):Promise<StockLotMovesResponse>;
  listSellerReports?(req:SellerReportListRequest,signal?:AbortSignal):Promise<SellerReportListResponse>;
  readSellerReport?(req:SellerReportReadRequest,signal?:AbortSignal):Promise<SellerReportSummary>;
  loadMonthCloseReadiness?(req:MonthCloseReadinessRequest,signal?:AbortSignal):Promise<McReadinessSnapshot>;
  loadMonthCloseDrilldown?(req:MonthCloseDrilldownRequest,signal?:AbortSignal):Promise<McDrilldownDetail>;
  exportMonthClose?(req:MonthCloseExportRequest,signal?:AbortSignal):Promise<McExportArtifact>;
  loadMonthCloseConsentDraft?(req:{orgId:string;bookCode:string;postingPeriod:string},signal?:AbortSignal):Promise<McConsentDraft>;
  submitMonthCloseRun?(req:McRunRequestPayload,signal?:AbortSignal):Promise<McRunSubmitResponse>;
  lookupMonthCloseActionResult?(req:MonthCloseActionLookupRequest,signal?:AbortSignal):Promise<MonthCloseActionLookupResult>;
  listMonthCloseRuns?(req:MonthCloseRunsRequest,signal?:AbortSignal):Promise<readonly McRunRecord[]>;
  loadMonthCloseLatePart?(req:McLatePartRequest,signal?:AbortSignal):Promise<McLatePartDetail>;
  recordLateDateDecision?(req:McDecisionSubmitRequest,signal?:AbortSignal):Promise<McDateDecisionReceipt>;
  postLatePartByDecision?(req:McPostByDecisionRequest,signal?:AbortSignal):Promise<McLatePostingReceipt>;
  triggerMonthCloseReclose?(req:McRecloseRequest,signal?:AbortSignal):Promise<McRunComparison>;
  requestPeriodReopen?(req:McReopenRequest,signal?:AbortSignal):Promise<McReopenReceipt>;
  lookupMonthCloseStepReceipt?(req:McStepReceiptLookupRequest,signal?:AbortSignal):Promise<McStepReceiptLookupResult>;
  listHrOrders?(req:HrOrdersListRequest,signal?:AbortSignal):Promise<HrOrdersListResponse>;
  prepareHrOrder?(req:HrPrepareOrderRequest,signal?:AbortSignal):Promise<HrPrepareOrderResult>;
  rereadHrOrder?(req:HrRereadOrderRequest,signal?:AbortSignal):Promise<HrPrepareOrderResult|null>;
  listHrTimesheets?(req:HrTimesheetsListRequest,signal?:AbortSignal):Promise<HrTimesheetsListResponse>;
  requestTimesheetClarification?(req:HrTimesheetClarifyRequest,signal?:AbortSignal):Promise<HrTimesheetClarifyResult>;
  rereadTimesheetClarification?(req:HrTimesheetRereadRequest,signal?:AbortSignal):Promise<HrTimesheetClarifyResult|null>;
  listHrPayrollRuns?(req:HrPayrollRunsListRequest,signal?:AbortSignal):Promise<HrPayrollRunsListResponse>;
  previewHrPayrollRun?(req:HrPayrollPreviewRequest,signal?:AbortSignal):Promise<HrPayrollPreviewResult>;
  rereadHrPayrollPreview?(req:HrPayrollPreviewRereadRequest,signal?:AbortSignal):Promise<HrPayrollPreviewResult|null>;
  listCfoMgmtPnl?(req:CfoMgmtPnlListRequest,signal?:AbortSignal):Promise<CfoMgmtPnlResponse>;
  openCfoMgmtPnlArticle?(req:CfoMgmtPnlOpenArticleRequest,signal?:AbortSignal):Promise<CfoMgmtPnlArticleRow>;
  requestCfoMgmtPnlExport?(req:CfoMgmtPnlExportRequest,signal?:AbortSignal):Promise<void>;
  loadFinBridgeEffects?(req:FinBridgeEffectsRequest,signal?:AbortSignal):Promise<FinBridgeEffectsSnapshot>;
  assignFinBridgeCase?(req:FinBridgeAssignCaseRequest,signal?:AbortSignal):Promise<FinBridgeAssignCaseResult>;
  lookupFinBridgeActionResult?(req:FinBridgeActionLookupRequest,signal?:AbortSignal):Promise<FinBridgeActionLookupResult>;
}
export {HttpProblem as PersonaProblem} from '../transport/http';

async function requestWithResponse<T>(
  path:string,
  body?:object,
  key?:string,
  signal?:AbortSignal,
  seatGrant?:SeatLeaseGrant,
  extraHeaders?:Record<string,string>,
):Promise<{data:T; response:Response}>{
  const headers:Record<string,string>={'AiFina-Version':'2026-10-01',...(extraHeaders??{})};
  if(key) headers['Idempotency-Key']=key;
  if(seatGrant) headers['X-Seat-Grant']=seatGrantHeader(seatGrant);
  const init:RequestInit={headers,credentials:'same-origin'};
  if(signal)init.signal=signal;
  if(body){headers['Content-Type']='application/json';init.method='POST';init.body=canonicalBody(body);}
  const response=await bff.request('/api/v1/'+path,init);
  if(!isJsonContentType(response.headers.get('content-type'))){
    throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
  }
  return {data:parseWireJson(await response.text()) as T, response};
}

export async function request<T>(
  path:string,
  body?:object,
  key?:string,
  signal?:AbortSignal,
  seatGrant?:SeatLeaseGrant,
  extraHeaders?:Record<string,string>,
):Promise<T>{
  return (await requestWithResponse<T>(path,body,key,signal,seatGrant,extraHeaders)).data;
}

function makePartyRequestKey(prefix:string):string {
  const raw = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().replaceAll('-', '')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 14)}`;
  return `${prefix}${raw}`.slice(0, 128);
}

// Fail-closed capability tracking for safe POST /api/v1/org/parties (`matchOnly: true`).
// Legacy backends ignore `matchOnly` and execute `org.party.upsert`.
let supplierMatchCapabilityConfirmed = false;
let supplierCapabilityListenersInstalled = false;

function clearSupplierMatchCapability(): void {
  supplierMatchCapabilityConfirmed = false;
}

function updateSupplierMatchCapability(payload: {orgId?:string; capabilities?:ServerCapabilities}): void {
  if (payload.capabilities?.supplierMatch === true) {
    supplierMatchCapabilityConfirmed = true;
  } else {
    clearSupplierMatchCapability();
  }
}

function ensureSupplierCapabilityListeners(): void {
  if (supplierCapabilityListenersInstalled || typeof window === 'undefined') return;
  supplierCapabilityListenersInstalled = true;
  window.addEventListener('aifina:session-expired', clearSupplierMatchCapability);
  window.addEventListener('aifina:logout', clearSupplierMatchCapability);
  window.addEventListener('aifina:scope-changed', clearSupplierMatchCapability);
}

ensureSupplierCapabilityListeners();

export function resetSupplierMatchCapability(): void {
  clearSupplierMatchCapability();
}

function parsePartyMatchEnvelope(
  raw:unknown,
  status:number,
  response?:Response,
  attemptKey?:string,
):SupplierMatchResult {
  const env = raw && typeof raw === 'object' ? raw as Record<string,unknown> : null;
  const data = env && env['data'] && typeof env['data'] === 'object' ? env['data'] as Record<string,unknown> : env;
  const meta = env && env['meta'] && typeof env['meta'] === 'object' ? env['meta'] as Record<string,unknown> : {};
  const cmdReceiptId = typeof meta['cmdReceiptId'] === 'string' && meta['cmdReceiptId'] ? meta['cmdReceiptId'] : null;
  const replayed = response?.headers.get('x-idempotency-replayed') === 'true' || meta['idempotencyReplayed'] === true;

  // Unexpected write response (e.g. legacy backend ignoring `matchOnly` and returning 201 or partyId).
  const hasMatchesArray = Boolean(data && Array.isArray(data['matches']));
  const rawPartyId = data && typeof data['partyId'] === 'string' ? data['partyId'].trim() : '';
  const isUnexpectedWrite = status === 201 || data?.['created'] === true || (!hasMatchesArray && Boolean(rawPartyId));
  if (isUnexpectedWrite) {
    const base:SupplierMatchResult = {
      matches:[],
      duplicateFound:false,
      legacyResponse:true,
      ...(attemptKey ? {attemptKey} : {}),
      ...(cmdReceiptId ? {cmdReceiptId} : {}),
      ...(replayed ? {idempotencyReplayed:true} : {}),
      reason:'Поиск вернул неожиданный ответ записи. Повторное создание заблокировано до сверки.',
    };
    if (rawPartyId) {
      const name = data && typeof data['name'] === 'string' && data['name'].trim() ? data['name'].trim() : rawPartyId;
      const kind = data && typeof data['kind'] === 'string' && data['kind'].trim() ? data['kind'].trim() : undefined;
      return {
        ...base,
        unexpectedWrite:{
          partyId:rawPartyId,
          name,
          ...(kind ? {kind} : {}),
          matchReason:'unexpected_write',
        },
      };
    }
    return {
      ...base,
      unexpectedWriteOutcome:'unknown',
    };
  }

  if(!data || !hasMatchesArray){
    return {
      matches:[],
      duplicateFound:false,
      legacyResponse:true,
      reason:'Сервер вернул прежний формат ответа без списка совпадений.',
    };
  }
  const matches:SupplierMatchCandidate[]=[];
  for(const item of data['matches'] as unknown[]){
    if(!item || typeof item !== 'object') continue;
    const row = item as Record<string,unknown>;
    const partyId = typeof row['partyId'] === 'string' ? row['partyId'] : '';
    if(!partyId) continue;
    const name = typeof row['name'] === 'string' && row['name'] ? row['name'] : partyId;
    const candidate:SupplierMatchCandidate = {
      partyId,
      name,
      ...(typeof row['kind'] === 'string' ? {kind:row['kind']} : {}),
      ...(typeof row['dedupFingerprint'] === 'string' || row['dedupFingerprint'] === null
        ? {dedupFingerprint:row['dedupFingerprint'] as string|null}
        : {}),
      ...(typeof row['matchReason'] === 'string' ? {matchReason:row['matchReason']} : {}),
    };
    matches.push(candidate);
  }
  return {
    matches,
    duplicateFound:data['duplicateFound'] === true || matches.length > 0,
  };
}
export function parseJournalLookupResponse(
  raw: unknown,
  options?: JournalReadOptions,
): JournalReadResult {
  if (options?.canReadJournal === false) {
    return {
      status: 'forbidden',
      entries: [],
      journalEntryId: null,
      errorCode: 'aifina.authz.forbidden',
      reason: 'Нет полномочий для чтения журнала.',
    };
  }
  if (!raw || typeof raw !== 'object') {
    return {
      status: 'not_found',
      entries: [],
      journalEntryId: null,
      reason: 'Запись журнала не найдена.',
    };
  }
  const root = raw as Record<string, unknown>;
  const data = root['data'] && typeof root['data'] === 'object'
    ? root['data'] as Record<string, unknown>
    : root;
  const topBook = typeof data['bookCode'] === 'string' && data['bookCode']
    ? data['bookCode']
    : undefined;
  const topGroup = typeof data['postingGroupId'] === 'string' && data['postingGroupId']
    ? data['postingGroupId']
    : undefined;
  const topReceipt = typeof data['cmdReceiptId'] === 'string' && data['cmdReceiptId']
    ? data['cmdReceiptId']
    : undefined;
  const topOrg = typeof data['orgId'] === 'string' && data['orgId']
    ? data['orgId']
    : undefined;

  const isLegacy = !Array.isArray(data['entries']);
  const candidates: JournalEntryRef[] = [];
  if (Array.isArray(data['entries'])) {
    for (const item of data['entries']) {
      if (!item || typeof item !== 'object') continue;
      const row = item as Record<string, unknown>;
      const id = typeof row['journalEntryId'] === 'string' && row['journalEntryId']
        ? row['journalEntryId']
        : (typeof row['entryId'] === 'string' && row['entryId']
          ? row['entryId']
          : (typeof row['id'] === 'string' ? row['id'] : ''));
      if (!id) continue;
      const bookCode = typeof row['bookCode'] === 'string' && row['bookCode']
        ? row['bookCode']
        : topBook;
      const postingGroupId = typeof row['postingGroupId'] === 'string' && row['postingGroupId']
        ? row['postingGroupId']
        : topGroup;
      const cmdReceiptId = typeof row['cmdReceiptId'] === 'string' && row['cmdReceiptId']
        ? row['cmdReceiptId']
        : topReceipt;
      const orgId = typeof row['orgId'] === 'string' && row['orgId']
        ? row['orgId']
        : topOrg;
      candidates.push({
        journalEntryId: id,
        ...(bookCode ? { bookCode } : {}),
        ...(postingGroupId ? { postingGroupId } : {}),
        ...(cmdReceiptId ? { cmdReceiptId } : {}),
        ...(orgId ? { orgId } : {}),
        ...(row['forbidden'] === true ? { forbidden: true } : {}),
      });
    }
  } else if (typeof data['journalEntryId'] === 'string' && data['journalEntryId']) {
    candidates.push({
      journalEntryId: data['journalEntryId'],
      ...(topBook ? { bookCode: topBook } : {}),
      ...(topGroup ? { postingGroupId: topGroup } : {}),
      ...(topReceipt ? { cmdReceiptId: topReceipt } : {}),
      ...(topOrg ? { orgId: topOrg } : {}),
    });
  }

  if (candidates.length === 0) {
    return {
      status: 'not_found',
      entries: [],
      journalEntryId: null,
      ...(topGroup ? { postingGroupId: topGroup } : {}),
      ...(topReceipt ? { cmdReceiptId: topReceipt } : {}),
      ...(isLegacy ? { legacyResponse: true } : {}),
      reason: 'Запись журнала пока не найдена.',
    };
  }

  let scopeMismatch = false;
  let blockedByBookAuth = false;
  const visible: JournalEntryRef[] = [];
  const allowed = options?.allowedBooks ? new Set(options.allowedBooks) : null;
  for (const item of candidates) {
    if (options?.expectedOrgId && item.orgId && item.orgId !== options.expectedOrgId) {
      scopeMismatch = true;
      continue;
    }
    if (options?.expectedReceiptId && item.cmdReceiptId && item.cmdReceiptId !== options.expectedReceiptId) {
      scopeMismatch = true;
      continue;
    }
    if (item.forbidden === true) {
      blockedByBookAuth = true;
      continue;
    }
    if (allowed && item.bookCode && !allowed.has(item.bookCode)) {
      blockedByBookAuth = true;
      scopeMismatch = true;
      continue;
    }
    if (options?.bookCode && item.bookCode && item.bookCode !== options.bookCode) {
      scopeMismatch = true;
      continue;
    }
    // Legacy single-entry responses without bookCode are kept compatible with older servers;
    // structured multi-book entries without bookCode cannot be attributed to a selected book.
    if (options?.bookCode && !item.bookCode && !isLegacy) {
      scopeMismatch = true;
      continue;
    }
    visible.push(item);
  }

  if (visible.length === 0) {
    if (blockedByBookAuth) {
      return {
        status: 'forbidden',
        entries: [],
        journalEntryId: null,
        errorCode: 'aifina.authz.book_forbidden',
        reason: 'Нет полномочий для просмотра записей выбранной книги.',
        ...(topGroup ? { postingGroupId: topGroup } : {}),
        ...(topReceipt ? { cmdReceiptId: topReceipt } : {}),
        ...(isLegacy ? { legacyResponse: true } : {}),
        ...(scopeMismatch ? { scopeMismatch: true } : {}),
      };
    }
    return {
      status: 'not_found',
      entries: [],
      journalEntryId: null,
      reason: scopeMismatch
        ? 'Записи для выбранной книги или квитанции не найдены.'
        : 'Запись журнала не найдена.',
      ...(topGroup ? { postingGroupId: topGroup } : {}),
      ...(topReceipt ? { cmdReceiptId: topReceipt } : {}),
      ...(isLegacy ? { legacyResponse: true } : {}),
      ...(scopeMismatch ? { scopeMismatch: true } : {}),
    };
  }

  const first = visible[0]!;
  const resolvedGroup = topGroup ?? first.postingGroupId;
  const resolvedReceipt = topReceipt ?? first.cmdReceiptId;
  return {
    status: 'found',
    entries: visible,
    journalEntryId: first.journalEntryId,
    ...(resolvedGroup ? { postingGroupId: resolvedGroup } : {}),
    ...(resolvedReceipt ? { cmdReceiptId: resolvedReceipt } : {}),
    ...(isLegacy ? { legacyResponse: true } : {}),
    ...(scopeMismatch ? { scopeMismatch: true } : {}),
  };
}

export function classifyJournalReadError(error: unknown): JournalReadResult {
  if (error instanceof HttpProblem) {
    if (error.status === 401 || error.status === 403) {
      return {
        status: 'forbidden',
        entries: [],
        journalEntryId: null,
        ...(error.requestId ? { requestId: error.requestId } : {}),
        errorCode: error.code || `HTTP ${error.status}`,
        reason: 'Нет полномочий для чтения журнала.',
      };
    }
    if (error.status === 404) {
      return {
        status: 'not_found',
        entries: [],
        journalEntryId: null,
        ...(error.requestId ? { requestId: error.requestId } : {}),
        errorCode: error.code || 'HTTP 404',
        reason: 'Запись журнала не найдена.',
      };
    }
    return {
      status: 'unavailable',
      entries: [],
      journalEntryId: null,
      ...(error.requestId ? { requestId: error.requestId } : {}),
      errorCode: error.code || `HTTP ${error.status}`,
      reason: 'Не удалось прочитать журнал. Повторите только чтение записей.',
    };
  }
  return {
    status: 'unavailable',
    entries: [],
    journalEntryId: null,
    errorCode: 'aifina.transport.network_unavailable',
    reason: 'Ответ журнала потерян. Квитанция сохранена — повторите только чтение записей.',
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function parseResourceMap(raw: unknown): Record<string, Resource> {
  if (!isRecord(raw)) return {};
  const out: Record<string, Resource> = {};
  for (const [lineId, entry] of Object.entries(raw)) {
    if (!isRecord(entry)) continue;
    const scopeKind = typeof entry['scopeKind'] === 'string' ? entry['scopeKind'] : '';
    const warehouseId = typeof entry['warehouseId'] === 'string' ? entry['warehouseId'] : '';
    const itemVariantId = typeof entry['itemVariantId'] === 'string' ? entry['itemVariantId'] : '';
    if (scopeKind && warehouseId && itemVariantId) {
      out[lineId] = {scopeKind, warehouseId, itemVariantId};
    }
  }
  return out;
}

function parsePostedDraftSnapshot(raw: unknown, expectedDocId: string): Draft | undefined {
  if (!isRecord(raw)) return undefined;
  const unwrapped = isRecord(raw['data']) ? raw['data'] : raw;
  const header = isRecord(unwrapped['header']) ? unwrapped['header'] : null;
  const docId = typeof unwrapped['id'] === 'string'
    ? unwrapped['id']
    : (header && typeof header['id'] === 'string' ? header['id'] : '');
  if (!docId || docId !== expectedDocId) return undefined;
  if (!Array.isArray(unwrapped['lines'])) return undefined;
  const lines: DraftLine[] = [];
  for (const item of unwrapped['lines']) {
    if (!isRecord(item)) continue;
    const id = typeof item['id'] === 'string' ? item['id'] : '';
    if (!id) continue;
    const rawAmount = 'amount' in item
      ? item['amount']
      : (isRecord(item['totals']) ? item['totals']['gross'] : undefined);
    if (!rawAmount) return undefined;
    let amount: unknown;
    try {
      amount = parseMoneyDto(rawAmount);
    } catch {
      return undefined;
    }
    const line: DraftLine = {
      id,
      amount,
      ...(typeof item['description'] === 'string' ? {description: item['description']} : {}),
      ...(typeof item['lineNo'] === 'number' && Number.isSafeInteger(item['lineNo']) ? {lineNo: item['lineNo']} : {}),
      ...(typeof item['issueReason'] === 'string' ? {issueReason: item['issueReason']} : {}),
    };
    lines.push(line);
  }
  if (lines.length === 0) return undefined;
  const ext = isRecord(unwrapped['ext']) ? unwrapped['ext'] : null;
  const rawResources = 'resources' in unwrapped
    ? unwrapped['resources']
    : (ext ? ext['resources'] : undefined);
  const sellerTitle = ext && isRecord(ext['sellerTitle']) ? ext['sellerTitle'] : null;
  const orgId = typeof unwrapped['orgId'] === 'string'
    ? unwrapped['orgId']
    : (header && typeof header['orgId'] === 'string'
      ? header['orgId']
      : (typeof raw['orgId'] === 'string' ? raw['orgId'] : ''));
  const date = typeof unwrapped['date'] === 'string'
    ? unwrapped['date']
    : (header && typeof header['economic_date'] === 'string' ? header['economic_date'] : '');
  const number = typeof unwrapped['number'] === 'string'
    ? unwrapped['number']
    : (sellerTitle && typeof sellerTitle['number'] === 'string' ? sellerTitle['number'] : '');
  const revision = typeof unwrapped['revision'] === 'number' && Number.isSafeInteger(unwrapped['revision'])
    ? unwrapped['revision']
    : (typeof unwrapped['draftRevision'] === 'number' && Number.isSafeInteger(unwrapped['draftRevision'])
      ? unwrapped['draftRevision']
      : 0);
  const cmdId = typeof unwrapped['cmdId'] === 'string' ? unwrapped['cmdId'] : '';
  const idempotencyKey = typeof unwrapped['idempotencyKey'] === 'string' ? unwrapped['idempotencyKey'] : '';
  const ocrBoxes = Array.isArray(unwrapped['ocrBoxes'])
    ? unwrapped['ocrBoxes'].filter((b): b is {field:string; label:string; lineId?:string} =>
      isRecord(b) && typeof b['field'] === 'string' && typeof b['label'] === 'string')
    : [];
  return {
    id: docId,
    orgId,
    cmdId,
    revision,
    idempotencyKey,
    date,
    number,
    ocrBoxes,
    lines,
    resources: parseResourceMap(rawResources),
  };
}

interface ParsedActionResult {
  readonly isEnvelope: boolean;
  readonly result: string;
  readonly receiptId?: string | undefined;
  readonly objectId?: string | undefined;
  readonly orgId?: string | undefined;
  readonly subjectId?: string | undefined;
  readonly attemptKey?: string | undefined;
  readonly effects?: number | undefined;
  readonly revision?: number | undefined;
}

function parseActionResultEnvelope(raw: unknown): ParsedActionResult | null {
  if (!isRecord(raw)) return null;
  const payload = isRecord(raw['data']) ? raw['data'] : raw;
  const isEnvelope = payload['envelopeKind'] === 'action_result' || typeof payload['result'] === 'string';
  if (!isEnvelope) return null;
  const receiptId = typeof payload['receiptId'] === 'string' && CMD_RECEIPT_RE.test(payload['receiptId'])
    ? payload['receiptId']
    : undefined;
  const objectId = typeof payload['objectId'] === 'string' && payload['objectId']
    ? payload['objectId']
    : undefined;
  const orgId = typeof payload['orgId'] === 'string' && payload['orgId']
    ? payload['orgId']
    : undefined;
  const subjectId = typeof payload['subjectId'] === 'string' && payload['subjectId']
    ? payload['subjectId']
    : undefined;
  const attemptKey = typeof payload['attemptKey'] === 'string' && payload['attemptKey']
    ? payload['attemptKey']
    : undefined;
  const effects = typeof payload['effects'] === 'number' && Number.isSafeInteger(payload['effects'])
    ? payload['effects']
    : undefined;
  const revision = typeof payload['revision'] === 'number' && Number.isSafeInteger(payload['revision'])
    ? payload['revision']
    : undefined;
  return {
    isEnvelope: true,
    result: typeof payload['result'] === 'string' ? payload['result'] : '',
    ...(receiptId !== undefined ? {receiptId} : {}),
    ...(objectId !== undefined ? {objectId} : {}),
    ...(orgId !== undefined ? {orgId} : {}),
    ...(subjectId !== undefined ? {subjectId} : {}),
    ...(attemptKey !== undefined ? {attemptKey} : {}),
    ...(effects !== undefined ? {effects} : {}),
    ...(revision !== undefined ? {revision} : {}),
  };
}

const CROCKFORD_B32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const PREFIXED_ULID_WIRE_RE = /^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;

export function makePrefixedUlid(prefix: 'doc' | 'lin' | 'trc'): string {
  let time = BigInt(Date.now());
  const chars: string[] = new Array(26);
  for (let i = 9; i >= 0; i--) {
    chars[i] = CROCKFORD_B32[Number(time & 31n)]!;
    time >>= 5n;
  }
  const rand = new Uint8Array(16);
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(rand);
  } else {
    for (let i = 0; i < rand.length; i++) rand[i] = Math.floor(Math.random() * 256);
  }
  for (let i = 0; i < 16; i++) {
    chars[10 + i] = CROCKFORD_B32[rand[i]! & 31]!;
  }
  return `${prefix}_${chars.join('')}`;
}

async function makeValidationProblem(title: string, detail: string, code = 'aifina.validation.invalid_payload'): Promise<HttpProblem> {
  return HttpProblem.from(
    new Response(
      JSON.stringify({type: 'about:blank', title, status: 422, detail, code, category: 'validation', retryable: false}),
      {status: 422, headers: {'Content-Type': 'application/problem+json'}},
    ),
  );
}

async function buildPrimaryDocCreatePayload(draft: DraftSaveInput): Promise<{ docId: string; body: Record<string, unknown> }> {
  const directionId = (draft.directionId ?? '').trim();
  if (!directionId || !PREFIXED_ULID_WIRE_RE.test(directionId)) {
    throw await makeValidationProblem(
      'Не указано направление',
      'Не указан корректный идентификатор направления (directionId) для создания черновика первичного документа.',
    );
  }
  const docId = draft.docId && PREFIXED_ULID_WIRE_RE.test(draft.docId)
    ? draft.docId
    : makePrefixedUlid('doc');
  const rawDate = draft.date.trim();
  const economicDate = /^\d{4}-\d{2}-\d{2}$/.test(rawDate)
    ? rawDate
    : new Date().toISOString().slice(0, 10);
  const rawLines = (draft.lines ?? []).filter(l => l.amountText?.trim() || l.description?.trim());
  const lineInputs = rawLines.length > 0
    ? rawLines
    : [{ id: makePrefixedUlid('lin'), description: draft.note.trim() || draft.number.trim() || 'Поступление', amountText: draft.sumText }];
  const docLines: Array<Record<string, unknown>> = [];
  let totalMinor = 0n;
  for (const line of lineInputs) {
    const parsed = parseDecimalMoneyInput((line.amountText ?? draft.sumText).trim() || '0');
    if (!parsed) {
      throw await makeValidationProblem(
        'Некорректная сумма',
        'Укажите сумму в формате десятичного числа (не более 2 знаков после запятой).',
      );
    }
    const lineId = PREFIXED_ULID_WIRE_RE.test(line.id) ? line.id : makePrefixedUlid('lin');
    const minorStr = parsed.minor;
    totalMinor += BigInt(minorStr);
    const amountDto = { currency: parsed.currency, minor: minorStr };
    const zeroVat = { currency: parsed.currency, minor: '0' };
    docLines.push({
      id: lineId,
      qty_scaled_11: '100000000000',
      price_scaled_11: (BigInt(minorStr) * 1_000_000_000n).toString(),
      accepted_qty_scaled_11: null,
      vat_rate: { num: 0, den: 100 },
      rounding: 'HALF_UP',
      totals: { net: amountDto, vat: zeroVat, gross: amountDto },
      traces: [],
    });
  }
  const totalDto = { currency: 'RUB', minor: totalMinor.toString() };
  const zeroDto = { currency: 'RUB', minor: '0' };
  const body: Record<string, unknown> = {
    directionId,
    document: {
      header: {
        id: docId,
        kind: 'UPD_503',
        economic_date: economicDate,
        doc_signed_on: economicDate,
        edo_received_on: null,
        accepted_on: null,
        buyer_accept_code: null,
        minor_exponent: 2,
        totals: { net: totalDto, vat: zeroDto, gross: totalDto },
      },
      lines: docLines,
      advance_invoices: [],
    },
    ...(draft.number.trim() || draft.counterparty.trim()
      ? {
          renderData: {
            sellerTitle: {
              number: draft.number.trim() || docId,
              seller: { name: draft.counterparty.trim() || 'Поставщик' },
            },
          },
        }
      : {}),
  };
  return { docId, body };
}

export const personaTransport:PersonaTransport={
  shell:async signal=>{
    const {data,response}=await requestWithResponse<Navigation>('ui/shell',undefined,undefined,signal);
    const headerOrgId=(response.headers.get('x-aifina-org-id')??'').trim();
    const resolved=!data.orgId && headerOrgId ? {...data,orgId:headerOrgId} : data;
    updateSupplierMatchCapability(resolved);
    return resolved;
  },
  activate:async(role,signal)=>{await request('personas/activate',{targetPersona:role},crypto.randomUUID(),signal);},
  screen:async(key,after='',signal)=>{
    const page=await request<Page>('ui/screens/'+encodeURIComponent(key)+'?after='+encodeURIComponent(after),undefined,undefined,signal);
    validateUiSchemaCatalog(page.screen.document.schemaJson);
    if(page.capabilities!==undefined){
      updateSupplierMatchCapability(page);
    }
    return page;
  },
  search:async query=>(await request<{items:Item[]}>('ui/command-palette/search',{query})).items,
  searchV1:async (req,signal)=>{
    const raw=await request<unknown>(
      'ui/command-palette/search',
      {
        schemaVersion:SEARCH_SCHEMA_V1,
        query:req.query,
        ...(req.limit!==undefined?{limit:req.limit}:{}),
        ...(req.cursor!==undefined?{cursor:req.cursor}:{}),
        ...(req.kinds!==undefined?{kinds:[...req.kinds]}:{}),
      },
      undefined,
      signal,
    );
    return parseSearchV1Response(raw);
  },
  listWarehouseStock:async (req,signal)=>{
    const path=buildWarehouseStockBalancesPath(req).replace(/^\/api\/v1\//,'');
    const {data,response}=await requestWithResponse<unknown>(path,undefined,undefined,signal);
    const parsed=parseWarehouseStockResponse(data,{
      ...(req.orgId?{orgId:req.orgId}:{}),
      ...(req.directionId?{directionId:req.directionId}:{}),
    });
    if(!parsed){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    if(req.orgId && parsed.orgId!==req.orgId){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Остатки склада относятся к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed;
  },
  listStockLotMoves:async (req,signal)=>{
    const path=buildStockLotMovesPath(req).replace(/^\/api\/v1\//,'');
    const {data,response}=await requestWithResponse<unknown>(path,undefined,undefined,signal);
    const parsed=parseStockLotMovesResponse(data,{
      ...(req.orgId?{orgId:req.orgId}:{}),
      ...(req.directionId?{directionId:req.directionId}:{}),
      ...(req.warehouseId?{warehouseId:req.warehouseId}:{}),
      lotId:req.lotId,
    });
    if(!parsed){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    if(req.orgId && parsed.orgId!==req.orgId){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Движения партии относятся к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed;
  },
  listSellerReports:async (req,signal)=>{
    const path=buildSellerReportListPath(req).replace(/^\/api\/v1\//,'');
    const {data,response}=await requestWithResponse<unknown>(path,undefined,undefined,signal);
    const parsed=parseSellerReportListResponse(data,req.orgId??'');
    if(!parsed){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    if(req.orgId && parsed.orgId!==req.orgId){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Отчёты продавца относятся к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed;
  },
  readSellerReport:async (req,signal)=>{
    const path=buildSellerReportViewPath(req.cabinetId,req.externalReportId).replace(/^\/api\/v1\//,'');
    const {data,response}=await requestWithResponse<unknown>(path,undefined,undefined,signal);
    const parsed=parseSellerReportViewResponse(data,{
      orgId:req.orgId,
      cabinetId:req.cabinetId,
      externalReportId:req.externalReportId,
      canRead:true,
      canIngestStage:false,
      canPost:false,
    });
    if(!parsed){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    if(req.orgId && parsed.orgId!==req.orgId){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Отчёт продавца относится к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed;
  },
  listOrgRoles:async (req,signal)=>{
    const params=new URLSearchParams({scope:'org'});
    if(req.cursor)params.set('cursor',req.cursor);
    if(req.limit!==undefined)params.set('limit',String(req.limit));
    const {data,response}=await requestWithResponse<unknown>('roles?'+params.toString(),undefined,undefined,signal);
    const parsed=parseOrgRolesResponse(data,req.orgId);
    if(!parsed.ok){
      if(parsed.reason==='invalid'){
        throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
      }
      const detail=parsed.reason==='financial'
        ?'Финансовые данные недоступны в разделе администратора организации'
        :'Назначения относятся к другой компании или области установки';
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed.data;
  },
  listOrgPlugins:async (req,signal)=>{
    const params=new URLSearchParams({scope:'org'});
    if(req.cursor)params.set('cursor',req.cursor);
    if(req.limit!==undefined)params.set('limit',String(req.limit));
    const {data,response}=await requestWithResponse<unknown>('plugins?'+params.toString(),undefined,undefined,signal);
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const orgId=typeof data['orgId']==='string'?data['orgId'].trim():'';
    if(!orgId || (req.orgId && orgId!==req.orgId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Каталог модулей относится к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const rawItems=Array.isArray(data['items'])?data['items']:[];
    const items:OrgPluginItem[]=[];
    for(const row of rawItems){
      const parsed=parseOrgPluginRecord(row,orgId);
      if(parsed)items.push(parsed);
    }
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      orgId,
      ...(permissionsVersion?{permissionsVersion}:{}),
      canReadCatalog:data['canReadCatalog']===true,
      canEnableOrg:data['canEnableOrg']===true,
      complete:data['complete']!==false,
      nextCursor:typeof data['nextCursor']==='string'?data['nextCursor']:null,
      items,
    };
  },
  reviewOrgPlugin:async (req,signal)=>{
    const params=new URLSearchParams();
    if(req.version)params.set('version',req.version);
    const qs=params.toString();
    const {data,response}=await requestWithResponse<unknown>(
      'plugins/'+encodeURIComponent(req.moduleId)+(qs?'?'+qs:''),
      undefined,
      undefined,
      signal,
    );
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const orgId=typeof data['orgId']==='string'?data['orgId'].trim():'';
    if(!orgId || (req.orgId && orgId!==req.orgId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Модуль относится к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const module=parseOrgPluginRecord(data['module'],orgId);
    if(!module){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      orgId,
      ...(permissionsVersion?{permissionsVersion}:{}),
      module,
    };
  },
  listOrgSandboxes:async (req,signal)=>{
    const params=new URLSearchParams();
    if(req.cursor)params.set('cursor',req.cursor);
    if(req.limit!==undefined)params.set('limit',String(req.limit));
    const qs=params.toString();
    const {data,response}=await requestWithResponse<unknown>(
      'studio/sandboxes'+(qs?'?'+qs:''),
      undefined,
      undefined,
      signal,
    );
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const orgId=typeof data['orgId']==='string'?data['orgId'].trim():'';
    if(!orgId || (req.orgId && orgId!==req.orgId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Список песочниц относится к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const rawItems=Array.isArray(data['items'])?data['items']:[];
    const items:OrgStudioSandboxItem[]=[];
    for(const row of rawItems){
      const parsed=parseOrgStudioSandbox(row,orgId);
      if(parsed)items.push(parsed);
    }
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      orgId,
      ...(permissionsVersion?{permissionsVersion}:{}),
      canReadStudio:data['canReadStudio']===true,
      canEditSandbox:data['canEditSandbox']===true,
      canPublishProd:data['canPublishProd']===true,
      canChooseSample:data['canChooseSample']===true,
      complete:data['complete']!==false,
      nextCursor:typeof data['nextCursor']==='string'?data['nextCursor']:null,
      items,
    };
  },
  openOrgSandbox:async (req,signal)=>{
    const params=new URLSearchParams();
    if(req.version)params.set('version',req.version);
    const qs=params.toString();
    const {data,response}=await requestWithResponse<unknown>(
      'studio/sandboxes/'+encodeURIComponent(req.projectId)+(qs?'?'+qs:''),
      undefined,
      undefined,
      signal,
    );
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const orgId=typeof data['orgId']==='string'?data['orgId'].trim():'';
    if(!orgId || (req.orgId && orgId!==req.orgId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Песочница относится к другой организации'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const sandbox=parseOrgStudioSandbox(data['sandbox'],orgId);
    if(!sandbox){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      orgId,
      ...(permissionsVersion?{permissionsVersion}:{}),
      sandbox,
      ...(typeof data['sampleFallbackAllowed']==='boolean'?{sampleFallbackAllowed:data['sampleFallbackAllowed']}:{}),
    };
  },
  getInstanceSystemStatus:async (req,signal)=>{
    const fetchProbe=async (path:string):Promise<{data:unknown;response:Response}>=>{
      const response=await fetch(path,{method:'GET',headers:{Accept:'application/json'},credentials:'include',signal:signal??null});
      if(!response.ok){
        if(isJsonContentType(response.headers.get('Content-Type'))){
          throw await HttpProblem.from(response);
        }
        throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
      }
      if(!isJsonContentType(response.headers.get('Content-Type'))){
        throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
      }
      const text=await response.text();
      return {data:parseWireJson(text),response};
    };
    const [healthRes,readyRes]=await Promise.all([fetchProbe('/healthz'),fetchProbe('/readyz')]);
    const parsed=parseSystemSnapshotFromProbes(
      healthRes.data,
      readyRes.data,
      req.installationId,
      new Date().toISOString().replace('.000Z','Z'),
    );
    if(!parsed.ok){
      if(parsed.reason==='invalid'){
        throw HttpProblem.unexpectedContentType(readyRes.response.status,readRequestId(readyRes.response));
      }
      const detail=parsed.reason==='financial'
        ?'Финансовые данные недоступны в разделе состояния системы'
        :parsed.reason==='backup'
          ?'Содержимое резервной копии запрещено в ответе состояния узла'
          :'Ответ относится к другой установке';
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed.data;
  },
  getInstanceLicensing:async (req,signal)=>{
    const [entRes,seatsRes]=await Promise.all([
      requestWithResponse<unknown>('org/entitlements',undefined,undefined,signal),
      requestWithResponse<unknown>('licensing/seats',undefined,undefined,signal),
    ]);
    const parsed=parseLicensingSnapshotFromApis(entRes.data,seatsRes.data,req.installationId);
    if(!parsed.ok){
      if(parsed.reason==='invalid'){
        throw HttpProblem.unexpectedContentType(seatsRes.response.status,readRequestId(seatsRes.response));
      }
      const detail=parsed.reason==='financial'
        ?'Финансовые данные недоступны в разделе лицензий'
        :'Ответ относится к другой установке';
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    return parsed.data;
  },
  listInstancePlugins:async (req,signal)=>{
    const params=new URLSearchParams({scope:'instance'});
    if(req.installationId)params.set('installationId',req.installationId);
    if(req.cursor)params.set('cursor',req.cursor);
    if(req.limit!==undefined)params.set('limit',String(req.limit));
    const {data,response}=await requestWithResponse<unknown>('plugins?'+params.toString(),undefined,undefined,signal);
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const installationId=typeof data['installationId']==='string'?data['installationId'].trim():'';
    if(!installationId || (req.installationId && installationId!==req.installationId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Список пакетов относится к другой установке'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const rawItems=Array.isArray(data['items'])?data['items']:[];
    const items:InstancePluginItem[]=[];
    for(const row of rawItems){
      const parsed=parseInstancePluginRecord(row,installationId);
      if(parsed)items.push(parsed);
    }
    const orgId=typeof data['orgId']==='string'&&data['orgId'].trim()?data['orgId'].trim():undefined;
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      installationId,
      ...(orgId?{orgId}:{}),
      ...(permissionsVersion?{permissionsVersion}:{}),
      canReadCatalog:data['canReadCatalog']===true,
      canReadVersions:data['canReadVersions']===true,
      complete:data['complete']!==false,
      nextCursor:typeof data['nextCursor']==='string'?data['nextCursor']:null,
      items,
    };
  },
  checkInstancePluginCompatibility:async (req,signal)=>{
    const params=new URLSearchParams();
    if(req.installationId)params.set('installationId',req.installationId);
    if(req.version)params.set('version',req.version);
    const qs=params.toString();
    const {data,response}=await requestWithResponse<unknown>(
      'plugins/'+encodeURIComponent(req.moduleId)+'/compatibility'+(qs?'?'+qs:''),
      undefined,
      undefined,
      signal,
    );
    if(!isRecord(data)){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const installationId=typeof data['installationId']==='string'?data['installationId'].trim():'';
    if(!installationId || (req.installationId && installationId!==req.installationId)){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:'Результат проверки относится к другой установке'}),
        {status:403,headers:{'Content-Type':'application/problem+json'}},
      ));
    }
    const plugin=parseInstancePluginRecord(data['plugin'],installationId);
    if(!plugin){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const orgId=typeof data['orgId']==='string'&&data['orgId'].trim()?data['orgId'].trim():undefined;
    const permissionsVersion=typeof data['permissionsVersion']==='string'?data['permissionsVersion']:undefined;
    return {
      installationId,
      ...(orgId?{orgId}:{}),
      ...(permissionsVersion?{permissionsVersion}:{}),
      plugin,
    };
  },
  post:async (d,seatGrant)=>{
    const receipt=await request<{data:{aggregateId:string;orgId?:string;revision?:number};meta:{cmdReceiptId:string}}>(
      'docs/primary/'+encodeURIComponent(d.id)+'/post',
      {expectedDraftRevision:d.revision,resources:d.resources},
      d.idempotencyKey,
      undefined,
      seatGrant,
    );
    const ack:Ack={
      aggregateId:receipt.data.aggregateId,
      cmdReceiptId:receipt.meta.cmdReceiptId,
      ...(receipt.data.orgId!==undefined?{orgId:receipt.data.orgId}:{}),
      ...(receipt.data.revision!==undefined?{revision:receipt.data.revision}:{}),
    };
    const matchesTarget = ack.aggregateId===d.id
      && Boolean(ack.cmdReceiptId)
      && (ack.orgId===undefined || ack.orgId===d.orgId)
      && (ack.revision===undefined || ack.revision===d.revision);
    if(!matchesTarget){
      ack.foreignReceipt=true;
      return ack;
    }
    const read=await personaTransport.readJournalGroup!(d.id,{
      expectedOrgId:d.orgId,
      expectedReceiptId:ack.cmdReceiptId,
    });
    ack.journalReadStatus=read.status;
    ack.journalEntries=read.entries;
    if(read.postingGroupId)ack.journalPostingGroupId=read.postingGroupId;
    if(read.requestId)ack.journalRequestId=read.requestId;
    if(read.errorCode)ack.journalErrorCode=read.errorCode;
    if(read.reason && read.status!=='found')ack.journalReason=read.reason;
    if(read.status==='found' || (read.status==='not_found' && read.legacyResponse && !read.scopeMismatch)){
      ack.journalEntryId=read.journalEntryId;
    }
    return ack;
  },
  readJournalGroup:async (docId,options)=>{
    if(options?.canReadJournal===false){
      return parseJournalLookupResponse(null,options);
    }
    try{
      const raw=await request<unknown>(
        'ui/screens/studio.journal?after='+encodeURIComponent(docId),
        undefined,
        undefined,
        options?.signal,
      );
      return parseJournalLookupResponse(raw,options);
    }catch(e){
      return classifyJournalReadError(e);
    }
  },
  lookupJournal:async (docId,signal)=>{
    const raw=await request<unknown>(
      'ui/screens/studio.journal?after='+encodeURIComponent(docId),
      undefined,
      undefined,
      signal,
    );
    const parsed=parseJournalLookupResponse(raw);
    return parsed.status==='found'?parsed.journalEntryId:null;
  },
  loadForecastSnapshot:async (query,signal)=>{
    const qs=buildForecastQueryString(query);
    const raw=await request<unknown>('treasury/forecast?'+qs,undefined,undefined,signal);
    return parseForecastSnapshot(raw);
  },
  loadDayComposition:async (query,signal)=>{
    const qs=buildDayCompositionQueryString(query);
    const raw=await request<unknown>('treasury/forecast/day-composition?'+qs,undefined,undefined,signal);
    return parseDayCompositionPage(raw);
  },
  loadLogisticsBreakdown:async (query,signal)=>{
    const raw=await request<unknown>(
      'analytics/logistics-variance',
      {
        ...(query.alertId?{id:query.alertId}:{}),
        ...(query.orgId?{orgId:query.orgId}:{}),
        ...(query.basisRef?{basisRef:query.basisRef}:{}),
        currency:query.currency,
        ...(query.basePeriod?{basePeriod:query.basePeriod}:{}),
        ...(query.currentPeriod?{currentPeriod:query.currentPeriod}:{}),
        expectedPeriod:{
          baseStart:query.baseStart,
          baseEnd:query.baseEnd,
          currentStart:query.currentStart,
          currentEnd:query.currentEnd,
        },
      },
      undefined,
      signal,
    );
    return parseLogisticsAlert(raw);
  },
  loadMonthCloseReadiness:async (req,signal)=>{
    const qs=new URLSearchParams({bookCode:req.bookCode}).toString();
    const a1Filters=JSON.stringify({bookCode:req.bookCode,postingPeriod:req.postingPeriod});
    const l1Promise=requestWithResponse<unknown>(
      'ledger/periods/'+encodeURIComponent(req.postingPeriod)+'/preflight?'+qs,
      undefined,
      undefined,
      signal,
    );
    const a1Promise:Promise<A1SourceOutcome>=requestWithResponse<unknown>(
      'metadata/views/analytics.month_close_findings?filters='+encodeURIComponent(a1Filters),
      undefined,
      undefined,
      signal,
    ).then(
      ({data,response})=>({
        kind:'ok' as const,
        raw:data,
        orgHeader:response.headers.get('x-aifina-org-id')??'',
      }),
      (err:unknown)=>{
        if(err instanceof HttpProblem){
          return {
            kind:'error' as const,
            status:err.status,
            code:err.code||'aifina.copilot.unavailable',
            message:err.message||'Помощник закрытия (A1) недоступен.',
            ...(err.requestId?{requestId:err.requestId}:{}),
          };
        }
        if(err instanceof DOMException && err.name==='AbortError') throw err;
        return {
          kind:'error' as const,
          status:503,
          code:'aifina.copilot.unavailable',
          message:'Помощник закрытия (A1) временно недоступен. Блокировка книги сохранена.',
        };
      },
    );
    const [l1Result,a1Outcome]=await Promise.all([l1Promise,a1Promise]);
    const merged=mergeMonthCloseSources(
      l1Result.data,
      a1Outcome,
      {orgId:req.orgId,bookCode:req.bookCode,postingPeriod:req.postingPeriod},
      l1Result.response.headers.get('x-aifina-org-id')??'',
    );
    if(!merged.ok){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:merged.code,detail:merged.message}),
        {status:merged.status,headers:{'Content-Type':'application/json'}},
      ));
    }
    return merged.snapshot;
  },
  loadMonthCloseDrilldown:async (req,signal)=>{
    const docId=isPrimaryDocTarget(req);
    if(docId){
      const {data,response}=await requestWithResponse<unknown>(
        'docs/primary/'+encodeURIComponent(docId),
        undefined,
        undefined,
        signal,
      );
      const parsed=parsePrimaryDocDrilldownDetail(
        data,
        req,
        docId,
        response.headers.get('x-aifina-org-id')??'',
      );
      if(!parsed.ok){
        throw await HttpProblem.from(new Response(
          JSON.stringify({code:parsed.code,detail:parsed.message}),
          {status:parsed.status,headers:{'Content-Type':'application/json'}},
        ));
      }
      return parsed.detail;
    }
    const queryBody=buildMonthCloseOsvExportQuery(req,undefined,200);
    const {data,response}=await requestWithResponse<unknown>(
      'reports/query',
      queryBody,
      undefined,
      signal,
    );
    const parsed=parseOsvDrilldownDetail(
      data,
      req,
      response.headers.get('x-aifina-org-id')??'',
    );
    if(!parsed.ok){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:parsed.code,detail:parsed.message}),
        {status:parsed.status,headers:{'Content-Type':'application/json'}},
      ));
    }
    return parsed.detail;
  },
  exportMonthClose:async (req,signal)=>{
    let watermark=req.pinnedWatermark??'';
    let totalRows=0;
    if(!watermark){
      const pageQuery=buildMonthCloseOsvExportQuery(req,undefined,200);
      const {data,response}=await requestWithResponse<unknown>(
        'reports/query',
        pageQuery,
        undefined,
        signal,
      );
      const meta=readOsvPageMeta(
        data,
        req.orgId,
        response.headers.get('x-aifina-org-id')??'',
      );
      if(!meta.ok){
        throw await HttpProblem.from(new Response(
          JSON.stringify({code:meta.code,detail:meta.message}),
          {status:meta.status,headers:{'Content-Type':'application/json'}},
        ));
      }
      watermark=meta.pinnedWatermark;
      totalRows=meta.rowCount;
    }
    const exportBody=buildMonthCloseOsvExportQuery(req,watermark,200);
    const init:RequestInit={
      method:'POST',
      body:canonicalBody(exportBody),
      credentials:'same-origin',
      headers:{
        'Content-Type':'application/json',
        'AiFina-Version':'2026-10-01',
        'Idempotency-Key':makePartyRequestKey('mce_'),
      },
    };
    if(signal)init.signal=signal;
    const response=await bff.request('/api/v1/reports/export/'+req.format,init);
    if(!response.ok){
      throw await HttpProblem.from(response);
    }
    const respOrg=(response.headers.get('x-aifina-org-id')??'').trim();
    if(req.orgId && respOrg && respOrg!==req.orgId){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.auth.permission_denied',detail:MONTH_CLOSE_FOREIGN_ORG_MESSAGE}),
        {status:403,headers:{'Content-Type':'application/json'}},
      ));
    }
    if(isJsonContentType(response.headers.get('content-type'))){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const blob=await response.blob();
    if(blob.size===0){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:'aifina.reports.empty_export',detail:'Получен пустой файл выгрузки.'}),
        {status:502,headers:{'Content-Type':'application/json'}},
      ));
    }
    const fileName=`month-close-${req.bookCode}-${req.postingPeriod}.${req.format}`;
    if(typeof document!=='undefined' && typeof URL.createObjectURL==='function'){
      const link=document.createElement('a');
      link.href=URL.createObjectURL(blob);
      link.download=fileName;
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),1000);
    }
    return {
      format:req.format,
      sliceVersion:watermark,
      rowCount:totalRows,
      includesLastRow:true,
      fileName,
    };
  },
  loadMonthCloseConsentDraft:async (req,signal)=>{
    const preflightQs=new URLSearchParams({bookCode:req.bookCode}).toString();
    const runsQs=new URLSearchParams({bookCode:req.bookCode,postingPeriod:req.postingPeriod}).toString();
    const headers={'X-Aifina-Client-Version':MONTH_CLOSE_CLIENT_VERSION};
    const [preflightRaw,runsRaw]=await Promise.all([
      request<unknown>(
        'ledger/periods/'+encodeURIComponent(req.postingPeriod)+'/preflight?'+preflightQs,
        undefined,
        undefined,
        signal,
        undefined,
        headers,
      ),
      request<unknown>(
        'ledger/month-close/runs?'+runsQs,
        undefined,
        undefined,
        signal,
        undefined,
        headers,
      ),
    ]);
    const parsed=parseMonthCloseConsentDraft(preflightRaw,runsRaw,{
      orgId:req.orgId,
      bookCode:req.bookCode,
      postingPeriod:req.postingPeriod,
    });
    if(!parsed.ok){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code:parsed.code, detail:parsed.message}),
        {status:parsed.status, headers:{'Content-Type':'application/json'}},
      ));
    }
    return parsed.draft;
  },
  submitMonthCloseRun:async (req,signal)=>{
    const wirePayload=toCloseConfirmationV2Wire(req);
    const clientVersion=req.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION;
    const {data,response}=await requestWithResponse<unknown>(
      'ledger/month-close/run',
      wirePayload,
      req.intentKey,
      signal,
      undefined,
      {'X-Aifina-Client-Version':clientVersion},
    );
    const headerReplayed=response.headers.get('x-idempotency-replayed')==='true';
    const parsed=parseRunSubmitResponse(data,req.intentKey,headerReplayed);
    if(!parsed){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    return parsed;
  },
  lookupMonthCloseActionResult:async (req,signal)=>{
    const params=new URLSearchParams();
    if(req.intentDigest)params.set('intentDigest',req.intentDigest);
    const qs=params.toString();
    const clientVersion=req.clientVersion??MONTH_CLOSE_CLIENT_VERSION;
    const raw=await request<unknown>(
      'actions/'+encodeURIComponent(req.intentKey)+'/result'+(qs?'?'+qs:''),
      undefined,
      undefined,
      signal,
      undefined,
      {'X-Aifina-Client-Version':clientVersion},
    );
    const rec=(raw && typeof raw==='object')?raw as Record<string,unknown>:{};
    const data=(rec['data'] && typeof rec['data']==='object')?rec['data'] as Record<string,unknown>:rec;
    const resStr=typeof data['result']==='string'?data['result']:'';
    const receiptId=typeof data['receiptId']==='string'?data['receiptId']:undefined;
    const objectId=typeof data['objectId']==='string'?data['objectId']:undefined;
    const replayed=data['idempotencyReplayed']===true;
    const status=resStr==='accepted'?'SUCCEEDED':resStr==='unknown_outcome'?'UNKNOWN':'REJECTED';
    return {
      found:Boolean(receiptId || resStr==='accepted'),
      status,
      intentKey:typeof data['attemptKey']==='string'?data['attemptKey']:req.intentKey,
      idempotencyReplayed:replayed,
      ...(objectId?{closeRunId:objectId}:{}),
      ...(receiptId?{cmdReceiptId:receiptId}:{}),
      ...(resStr?{message:`Статус операции: ${resStr}`}:{}),
    };
  },
  listMonthCloseRuns:async (req,signal)=>{
    const params=new URLSearchParams({bookCode:req.bookCode,postingPeriod:req.postingPeriod});
    if(req.closeRunId)params.set('closeRunId',req.closeRunId);
    const raw=await request<unknown>('ledger/month-close/runs?'+params.toString(),undefined,undefined,signal);
    const parsed=parseMonthCloseRunsPayload(raw,{
      orgId:req.orgId,
      bookCode:req.bookCode,
      postingPeriod:req.postingPeriod,
    });
    if(!parsed.ok){
      throw await HttpProblem.from(new Response(
        JSON.stringify({code: parsed.status===403?'aifina.auth.permission_denied':'aifina.ledger.runs_invalid', detail: parsed.message}),
        {status: parsed.status, headers: {'Content-Type': 'application/json'}},
      ));
    }
    return parsed.runs;
  },
  loadMonthCloseLatePart:async ()=>{
    throw await HttpProblem.from(new Response(
      JSON.stringify({
        code:'aifina.ledger.route_not_mounted',
        detail:'HTTP route for late-part D1 inspection is not mounted in aifina-api yet',
      }),
      {status:501, headers:{'Content-Type':'application/json'}},
    ));
  },
  recordLateDateDecision:async ()=>{
    throw await HttpProblem.from(new Response(
      JSON.stringify({
        code:'aifina.ledger.route_not_mounted',
        detail:'HTTP route for ledger.period.decide_late_date is not mounted in aifina-api yet',
      }),
      {status:501, headers:{'Content-Type':'application/json'}},
    ));
  },
  postLatePartByDecision:async ()=>{
    throw await HttpProblem.from(new Response(
      JSON.stringify({
        code:'aifina.ledger.route_not_mounted',
        detail:'HTTP route for ledger.period.post_late_document_v2 is not mounted in aifina-api yet',
      }),
      {status:501, headers:{'Content-Type':'application/json'}},
    ));
  },
  requestPeriodReopen:async ()=>{
    throw await HttpProblem.from(new Response(
      JSON.stringify({
        code:'aifina.ledger.route_not_mounted',
        detail:'HTTP route for ledger.period.reopen is not mounted in aifina-api yet',
      }),
      {status:501, headers:{'Content-Type':'application/json'}},
    ));
  },
  triggerMonthCloseReclose:async (req,signal)=>{
    const {data,response}=await requestWithResponse<unknown>(
      'ledger/month-close/run',
      req.body as Record<string,unknown>,
      req.intentKey,
      signal,
      undefined,
      {'X-Aifina-Client-Version':req.clientVersion},
    );
    const root=(data && typeof data==='object')?data as Record<string,unknown>:{};
    const meta=(root['meta'] && typeof root['meta']==='object')?root['meta'] as Record<string,unknown>:{};
    const body=(root['data'] && typeof root['data']==='object')?root['data'] as Record<string,unknown>:root;
    const m2RunId=typeof body['closeRunId']==='string'?body['closeRunId']:'';
    if(!m2RunId){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const rev1=body['m1Revenue'] as {minor:string;currency:string}|undefined;
    const rev2=body['m2Revenue'] as {minor:string;currency:string}|undefined;
    if(!rev1||!rev2){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const optMoney=(k:string)=>{
      const v=body[k];
      if(!v||typeof v!=='object')return undefined;
      const r=v as Record<string,unknown>;
      return typeof r['minor']==='string'&&typeof r['currency']==='string'
        ? {minor:r['minor'],currency:r['currency']}
        : undefined;
    };
    const budgetPlan=optMoney('budgetPlan');
    const m1Actual=optMoney('m1Actual');
    const m2Actual=optMoney('m2Actual');
    const m1BudgetVariance=optMoney('m1BudgetVariance');
    const m2BudgetVariance=optMoney('m2BudgetVariance');
    return {
      ...(typeof body['orgId']==='string'?{orgId:body['orgId']}:{}),
      m1RunId:req.predecessorRunId,
      m2RunId,
      m1Status:'SUPERSEDED',
      m2Status:typeof body['status']==='string'?body['status']:'SUCCEEDED',
      m1Revenue:rev1,
      m2Revenue:rev2,
      ...(typeof body['budgetVersion']==='string'?{budgetVersion:body['budgetVersion']}:{}),
      ...(budgetPlan?{budgetPlan}:{}),
      ...(m1Actual?{m1Actual}:{}),
      ...(m2Actual?{m2Actual}:{}),
      ...(m1BudgetVariance?{m1BudgetVariance}:{}),
      ...(m2BudgetVariance?{m2BudgetVariance}:{}),
      ...(typeof body['bankLineSecondSale']==='boolean'?{bankLineSecondSale:body['bankLineSecondSale']}:{}),
      linkedPartKey:typeof body['linkedPartKey']==='string'?body['linkedPartKey']:'',
      linkedDecisionId:typeof body['linkedDecisionId']==='string'?body['linkedDecisionId']:'',
      diffAuthor:typeof body['diffAuthor']==='string'?body['diffAuthor']:'',
      effectiveDate:typeof body['effectiveDate']==='string'?body['effectiveDate']:'',
      activeRunId:typeof body['activeRunId']==='string'?body['activeRunId']:m2RunId,
      m1ReversalCount:typeof body['reversalCount']==='number'?body['reversalCount']:0,
      sourceSaleReversed:body['sourceSaleReversed']===true,
      replayed:response.headers.get('x-idempotency-replayed')==='true'||meta['idempotencyReplayed']===true,
    };
  },
  lookupMonthCloseStepReceipt:async (req,signal)=>{
    const qs=req.commandKey?'?commandKey='+encodeURIComponent(req.commandKey):'';
    const raw=await request<unknown>(
      'actions/'+encodeURIComponent(req.intentKey)+'/result'+qs,
      undefined,
      undefined,
      signal,
      undefined,
      {'X-Aifina-Client-Version':req.clientVersion},
    );
    const rec=(raw && typeof raw==='object')?raw as Record<string,unknown>:{};
    const data=(rec['data'] && typeof rec['data']==='object')?rec['data'] as Record<string,unknown>:rec;
    const resStr=typeof data['result']==='string'?data['result']:'';
    const replayed=data['idempotencyReplayed']===true;
    return {
      status:resStr==='accepted'?'committed':resStr==='unknown_outcome'?'unknown_outcome':'rejected',
      receiptId:typeof data['receiptId']==='string'?data['receiptId']:'',
      effects:resStr==='accepted' && !replayed?1:0,
      replayed,
      errorCode:typeof data['errorCode']==='string'?data['errorCode']:'',
      note:resStr?`Статус операции: ${resStr}`:'Статус не подтверждён.',
    };
  },
  matchSuppliers:async (input,signal)=>{
    if (!supplierMatchCapabilityConfirmed) {
      return {
        matches:[],
        duplicateFound:false,
        legacyResponse:true,
        searchBlocked:true,
        reason:'Сервер не подтвердил поддержку безопасного поиска поставщиков (matchOnly). Поисковый POST не отправлялся.',
      };
    }
    const body:Record<string,unknown>={
      kind:input.kind??'org',
      name:input.name.trim(),
      matchOnly:true,
    };
    const fp=input.dedupFingerprint?.trim();
    if(fp)body['dedupFingerprint']=fp;
    const sq=input.searchQuery?.trim();
    if(sq)body['searchQuery']=sq;
    const attemptKey=makePartyRequestKey('idem_pm_');
    const {data,response}=await requestWithResponse<unknown>('org/parties',body,attemptKey,signal);
    return parsePartyMatchEnvelope(data,response.status,response,attemptKey);
  },
  createSupplier:async (input,signal)=>{
    const body:Record<string,unknown>={
      kind:input.kind??'org',
      name:input.name.trim(),
      checkDuplicates:input.checkDuplicates??true,
    };
    const fp=input.dedupFingerprint?.trim();
    if(fp)body['dedupFingerprint']=fp;
    if(input.confirmCreate===true)body['confirmCreate']=true;
    const {data,response}=await requestWithResponse<unknown>('org/parties',body,input.idempotencyKey,signal);
    if(!data || typeof data !== 'object'){
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const env=data as Record<string,unknown>;
    const payload=env['data'] && typeof env['data'] === 'object' ? env['data'] as Record<string,unknown> : env;
    const meta=env['meta'] && typeof env['meta'] === 'object' ? env['meta'] as Record<string,unknown> : {};
    const partyId=typeof payload['partyId'] === 'string' ? payload['partyId'] : '';
    if(!partyId){
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const replayed=response.headers.get('x-idempotency-replayed')==='true' || meta['idempotencyReplayed']===true;
    const cmdReceiptId=typeof meta['cmdReceiptId'] === 'string' ? meta['cmdReceiptId'] : null;
    return {
      partyId,
      name:typeof payload['name'] === 'string' && payload['name'] ? payload['name'] : input.name.trim(),
      kind:typeof payload['kind'] === 'string' && payload['kind'] ? payload['kind'] : (input.kind??'org'),
      idempotencyReplayed:replayed,
      cmdReceiptId,
    };
  },
  reconcilePost:async (docId,expectedRevision,idempotencyKey,signal)=>{
    try{
      const key = idempotencyKey.trim();
      const raw=await request<unknown>('ui/screens/studio.journal?after='+encodeURIComponent(docId),undefined,undefined,signal).catch(e=>{
        if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
        return null;
      });
      const parsed = raw ? parseJournalLookupResponse(raw) : null;
      const journalDraft = raw && isRecord(raw)
        ? parsePostedDraftSnapshot(
          isRecord(raw['data']) && 'draft' in raw['data'] ? raw['data']['draft'] : raw['draft'],
          docId,
        )
        : undefined;

      if(!key){
        if(parsed && parsed.status==='found' && parsed.journalEntryId){
          let draft=journalDraft;
          let cmdReceiptId=parsed.cmdReceiptId;
          if(!draft || !cmdReceiptId){
            const docRaw=await request<unknown>(
              'docs/primary/'+encodeURIComponent(docId),
              undefined,
              undefined,
              signal,
            ).catch(e=>{
              if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
              return null;
            });
            if(!draft)draft=parsePostedDraftSnapshot(docRaw, docId);
            if(!cmdReceiptId && isRecord(docRaw) && isRecord(docRaw['meta'])){
              const metaReceipt=docRaw['meta']['cmdReceiptId'];
              if(typeof metaReceipt==='string' && CMD_RECEIPT_RE.test(metaReceipt)){
                cmdReceiptId=metaReceipt;
              }
            }
          }
          return {
            outcome:'posted',
            journalEntryId:parsed.journalEntryId,
            ...(cmdReceiptId?{cmdReceiptId}:{}),
            ...(draft?{draft}:{}),
          };
        }
        return {
          outcome:'unknown',
          reason:'Исход операции пока не подтверждён квитанцией сервера. Повтор заблокирован.',
        };
      }

      // Specific attempt reconciliation: NEVER infer `posted` from journal presence alone
      // and NEVER infer `draft` (no effect) from queue presence alone.
      let actionConflict=false;
      let actionRaw:unknown=null;
      try{
        actionRaw=await request<unknown>(
          'actions/'+encodeURIComponent(key)+'/result?commandKey=docs.post_primary',
          undefined,
          undefined,
          signal,
        );
      }catch(e){
        if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
        if(e instanceof HttpProblem && e.status===409){
          actionConflict=true;
        }
      }
      if(actionConflict){
        return {
          outcome:'unknown',
          reason:'Ключ попытки привязан к другой операции или параметрам. Повтор заблокирован.',
        };
      }
      const action=parseActionResultEnvelope(actionRaw);

      // Independently read the primary document snapshot to verify org/doc/revision.
      const docRaw=await request<unknown>(
        'docs/primary/'+encodeURIComponent(docId),
        undefined,
        undefined,
        signal,
      ).catch(e=>{
        if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
        return null;
      });
      const docDraft=parsePostedDraftSnapshot(docRaw, docId);
      const finalDraft=docDraft
        ?(
          Object.keys(docDraft.resources).length===0
          && journalDraft
          && Object.keys(journalDraft.resources).length>0
          && (!journalDraft.orgId || !docDraft.orgId || journalDraft.orgId===docDraft.orgId)
            ?{
              ...docDraft,
              resources:journalDraft.resources,
              ...(!docDraft.number && journalDraft.number?{number:journalDraft.number}:{}),
              ...(!docDraft.orgId && journalDraft.orgId?{orgId:journalDraft.orgId}:{}),
            }
            :docDraft
        )
        :journalDraft;

      if(action){
        if(action.attemptKey && action.attemptKey!==key){
          return {outcome:'unknown',reason:'Ключ квитанции не совпадает с исходной попыткой. Повтор заблокирован.'};
        }
        if(action.objectId && action.objectId!==docId){
          return {outcome:'unknown',reason:'Квитанция относится к другому документу. Повтор заблокирован.'};
        }
        if(action.orgId && finalDraft?.orgId && action.orgId!==finalDraft.orgId){
          return {outcome:'unknown',reason:'Организация квитанции не совпадает с документом. Повтор заблокирован.'};
        }
        if(journalDraft?.orgId && docDraft?.orgId && journalDraft.orgId!==docDraft.orgId){
          return {outcome:'unknown',reason:'Организация документа не совпадает с журналом. Повтор заблокирован.'};
        }
        if(expectedRevision>0 && action.revision!==undefined && action.revision>0 && action.revision!==expectedRevision){
          return {outcome:'unknown',reason:`Редакция квитанции не совпадает с исходной попыткой (ожидалась r${expectedRevision}, получена r${action.revision}). Повтор заблокирован.`};
        }
        if(expectedRevision>0 && docDraft && docDraft.revision>0 && docDraft.revision!==expectedRevision){
          return {outcome:'unknown',reason:`Редакция документа не совпадает с исходной попыткой (ожидалась r${expectedRevision}, получена r${docDraft.revision}). Повтор заблокирован.`};
        }

        if(
          action.result==='accepted'
          && action.receiptId
          && (action.effects===undefined || action.effects===1)
        ){
          const scopedParsed = raw ? parseJournalLookupResponse(raw, {
            ...(finalDraft?.orgId ? {expectedOrgId: finalDraft.orgId} : {}),
            expectedReceiptId: action.receiptId,
          }) : null;
          if(parsed?.cmdReceiptId && parsed.cmdReceiptId!==action.receiptId){
            return {outcome:'unknown',reason:'Квитанция журнала не совпадает с квитанцией исходной попытки. Повтор заблокирован.'};
          }
          if(scopedParsed?.scopeMismatch && scopedParsed.status!=='found'){
            return {outcome:'unknown',reason:'Запись журнала не соответствует организации или квитанции исходной попытки. Повтор заблокирован.'};
          }
          const journalEntryId=scopedParsed?.status==='found'?scopedParsed.journalEntryId:null;
          const resolvedOrgId=action.orgId ?? finalDraft?.orgId;
          const resolvedDocId=action.objectId ?? docId;
          const resolvedKey=action.attemptKey ?? key;
          return {
            outcome:'posted',
            journalEntryId,
            cmdReceiptId:action.receiptId,
            docId:resolvedDocId,
            ...(resolvedOrgId?{orgId:resolvedOrgId}:{}),
            ...(action.subjectId?{subjectId:action.subjectId}:{}),
            ...(resolvedKey?{idempotencyKey:resolvedKey}:{}),
            ...(action.revision!==undefined?{revision:action.revision}:{}),
            ...(finalDraft?{draft:finalDraft}:{}),
          };
        }

        if(action.result==='rejected_no_effect' && action.effects===0){
          const page=await request<Page>('ui/screens/studio.chief_workbench?after='+encodeURIComponent('='+docId),undefined,undefined,signal);
          validateUiSchemaCatalog(page.screen.document.schemaJson);
          const draft=(page.drafts??[]).find(d=>d.id===docId);
          if(draft){
            if(expectedRevision>0 && draft.revision!==expectedRevision){
              return {
                outcome:'unknown',
                reason:`Редакция черновика изменилась (ожидалась r${expectedRevision}, получена r${draft.revision}). Проверьте документ перед повтором.`,
              };
            }
            const resolvedOrgId=action.orgId ?? draft.orgId;
            return {
              outcome:'draft',
              revision:draft.revision,
              docId:action.objectId ?? docId,
              ...(resolvedOrgId?{orgId:resolvedOrgId}:{}),
              ...(action.subjectId?{subjectId:action.subjectId}:{}),
              ...(action.attemptKey ?? key ? {idempotencyKey:action.attemptKey ?? key} : {}),
              draft,
            };
          }
          return {
            outcome:'unknown',
            reason:'Операция отклонена без эффекта, но актуальный черновик не найден.',
          };
        }

        return {
          outcome:'unknown',
          reason:action.result==='queued'
            ?'Команда ещё выполняется на сервере. Повтор заблокирован до подтверждения.'
            :'Исход попытки не подтверждён квитанцией сервера. Повтор заблокирован.',
        };
      }

      if(parsed && parsed.status==='found' && parsed.journalEntryId){
        return {
          outcome:'unknown',
          reason:'В журнале найдена проводка, но квитанция исходной попытки не подтверждена. Повтор заблокирован.',
        };
      }

      const page=await request<Page>('ui/screens/studio.chief_workbench?after='+encodeURIComponent('='+docId),undefined,undefined,signal);
      validateUiSchemaCatalog(page.screen.document.schemaJson);
      const draft=(page.drafts??[]).find(d=>d.id===docId);
      if(draft){
        if(expectedRevision>0 && draft.revision!==expectedRevision){
          return {
            outcome:'unknown',
            reason:`Редакция черновика изменилась (ожидалась r${expectedRevision}, получена r${draft.revision}). Исход прежней попытки не доказан — повтор заблокирован.`,
          };
        }
        return {
          outcome:'unknown',
          reason:'Документ виден в черновиках, но окончательный отказ исходной попытки ещё не подтверждён. Повтор заблокирован.',
        };
      }
      return {
        outcome:'unknown',
        reason:docRaw
          ?'Документ отсутствует в очереди черновиков, но квитанция попытки ещё не подтверждена. Повторите проверку.'
          :'Исход операции пока не подтверждён сервером. Повторите проверку.',
      };
    }catch(e){
      if(e instanceof HttpProblem && (e.status===401 || e.status===403)){
        throw e;
      }
      return {outcome:'unknown',reason:'Не удалось связаться с сервером для проверки исхода.'};
    }
  },
  saveDraft:async (draft,idempotencyKey,signal)=>{
    const key=idempotencyKey.trim();
    if(!key){
      throw await makeValidationProblem(
        'Отсутствует ключ операции',
        'Для создания черновика требуется непустой Idempotency-Key.',
        'aifina.idempotency.key_missing',
      );
    }
    const {docId,body}=await buildPrimaryDocCreatePayload(draft);
    const {data,response}=await requestWithResponse<unknown>('docs/primary',body,key,signal);
    const env=isRecord(data)?data:null;
    const payload=env && isRecord(env['data'])?env['data']:null;
    const meta=env && isRecord(env['meta'])?env['meta']:null;
    const aggregateId=typeof payload?.['aggregateId']==='string' && payload['aggregateId'].trim()
      ? payload['aggregateId'].trim()
      : '';
    const cmdReceiptId=typeof meta?.['cmdReceiptId']==='string' && meta['cmdReceiptId'].trim()
      ? meta['cmdReceiptId'].trim()
      : '';
    if(!aggregateId || !cmdReceiptId || aggregateId!==docId){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const headerOrgId=(response.headers.get('x-aifina-org-id')??'').trim();
    const orgId=typeof payload?.['orgId']==='string' && payload['orgId'].trim()
      ? payload['orgId'].trim()
      : (headerOrgId || draft.orgId || undefined);
    return {
      aggregateId,
      cmdReceiptId,
      ...(orgId?{orgId}:{}),
      revision:0,
    };
  },
  reconcileDraft:async (docId,idempotencyKey,signal)=>{
    try{
      const key=idempotencyKey.trim();
      if(!key){
        return {outcome:'unknown',reason:'Ключ попытки отсутствует — сверка квитанции невозможна.'};
      }
      let actionConflict=false;
      let actionRaw:unknown=null;
      try{
        actionRaw=await request<unknown>(
          'actions/'+encodeURIComponent(key)+'/result?commandKey=docs.create_primary',
          undefined,
          undefined,
          signal,
        );
      }catch(e){
        if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
        if(e instanceof HttpProblem && e.status===409)actionConflict=true;
      }
      if(actionConflict){
        return {
          outcome:'unknown',
          reason:'Ключ попытки привязан к другой операции или параметрам. Повтор заблокирован.',
        };
      }
      const action=parseActionResultEnvelope(actionRaw);
      if(!action){
        return {
          outcome:'unknown',
          reason:'Исход создания черновика пока не подтверждён квитанцией сервера. Повтор заблокирован.',
        };
      }
      if(action.attemptKey && action.attemptKey!==key){
        return {outcome:'unknown',reason:'Ключ квитанции не совпадает с исходной попыткой. Повтор заблокирован.'};
      }
      if(docId && action.objectId && action.objectId!==docId){
        return {outcome:'unknown',reason:'Квитанция относится к другому документу. Повтор заблокирован.'};
      }
      if(
        action.result==='accepted'
        && action.receiptId
        && (action.effects===undefined || action.effects===1)
      ){
        const targetDocId=docId || action.objectId || '';
        if(!targetDocId){
          return {outcome:'unknown',reason:'Квитанция не содержит идентификатор документа. Повтор заблокирован.'};
        }
        const docRaw=await request<unknown>(
          'docs/primary/'+encodeURIComponent(targetDocId),
          undefined,
          undefined,
          signal,
        ).catch(e=>{
          if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
          return null;
        });
        const docDraft=parsePostedDraftSnapshot(docRaw,targetDocId);
        if(!docDraft){
          return {
            outcome:'unknown',
            reason:'Квитанция получена, но документ не подтверждён повторным чтением. Повтор заблокирован.',
          };
        }
        if(action.orgId && docDraft.orgId && action.orgId!==docDraft.orgId){
          return {outcome:'unknown',reason:'Организация квитанции не совпадает с документом. Повтор заблокирован.'};
        }
        return {
          outcome:'posted',
          cmdReceiptId:action.receiptId,
          docId:targetDocId,
          ...(action.orgId?{orgId:action.orgId}:(docDraft.orgId?{orgId:docDraft.orgId}:{})),
          ...(action.revision!==undefined?{revision:action.revision}:(docDraft.revision!==undefined?{revision:docDraft.revision}:{})),
          draft:docDraft,
        };
      }
      if(action.result==='rejected_no_effect' && action.effects===0){
        return {outcome:'draft',...(action.revision!==undefined?{revision:action.revision}:{})};
      }
      return {
        outcome:'unknown',
        reason:action.result==='queued'
          ?'Команда ещё выполняется на сервере. Повтор заблокирован до подтверждения.'
          :'Исход попытки не подтверждён квитанцией сервера. Повтор заблокирован.',
      };
    }catch(e){
      if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
      return {outcome:'unknown',reason:'Не удалось связаться с сервером для проверки квитанции сохранения.'};
    }
  },
  submitDraftHandoff:async (docId,input,idempotencyKey,signal)=>{
    const cleanDoc=docId.trim();
    const key=idempotencyKey.trim();
    if(!cleanDoc || !key){
      throw await makeValidationProblem(
        'Недостаточно данных передачи',
        'Для передачи черновика на проверку требуются docId и Idempotency-Key.',
        'aifina.docs.handoff_invalid_input',
      );
    }
    if(input.receiptKind!=='HANDOFF_ACK'){
      throw await makeValidationProblem(
        'Неверный тип квитанции',
        'Квитанция проведения не может подтверждать передачу на проверку.',
        'aifina.docs.handoff_wrong_receipt_kind',
      );
    }
    const {data,response}=await requestWithResponse<unknown>(
      'docs/primary/'+encodeURIComponent(cleanDoc)+'/handoff',
      input,
      key,
      signal,
    );
    const env=isRecord(data)?data:null;
    const payload=env && isRecord(env['data'])?env['data']:env;
    if(!payload){
      throw HttpProblem.unexpectedContentType(response.status,readRequestId(response));
    }
    const receiptKind=typeof payload['receiptKind']==='string'?payload['receiptKind']:typeof payload['lastReceiptKind']==='string'?payload['lastReceiptKind']:'';
    if(receiptKind!=='HANDOFF_ACK'){
      throw await makeValidationProblem(
        'Неверный тип квитанции',
        `Ожидалась квитанция HANDOFF_ACK, получено: ${receiptKind || 'empty'}.`,
        'aifina.docs.handoff_wrong_receipt_kind',
      );
    }
    const statusRaw=typeof payload['handoffStatus']==='string'?payload['handoffStatus']:typeof payload['status']==='string'?payload['status']:'submitted';
    const status:DraftHandoffStatus=statusRaw.toLowerCase()==='returned'?'returned':'submitted';
    const totalRaw=isRecord(payload['total'])?payload['total']:input.total;
    const totalMinor=typeof totalRaw['minor']==='string'?totalRaw['minor']:input.total.minor;
    const totalCurrency=typeof totalRaw['currency']==='string'?totalRaw['currency']:input.total.currency;
    const whRaw=isRecord(payload['lineWarehouses'])?payload['lineWarehouses']:input.lineWarehouses;
    const lineWarehouses:Record<string,string>={};
    for(const [k,v] of Object.entries(whRaw)){
      if(typeof v==='string')lineWarehouses[k]=v;
    }
    const headerOrgId=(response.headers.get('x-aifina-org-id')??'').trim();
    const orgId=typeof payload['orgId']==='string' && payload['orgId'].trim()
      ? payload['orgId'].trim()
      : (headerOrgId || undefined);
    const returnedEvents=Array.isArray(payload['returnedEvents'])?payload['returnedEvents']:[];
    const lastReturn=returnedEvents.length>0 && isRecord(returnedEvents[returnedEvents.length-1])
      ? returnedEvents[returnedEvents.length-1]
      : null;
    const returnedReason=lastReturn && typeof lastReturn['reason']==='string'?lastReturn['reason']:undefined;
    return {
      caseKey:typeof payload['caseKey']==='string'?payload['caseKey']:input.caseKey,
      docId:typeof payload['docId']==='string'?payload['docId']:cleanDoc,
      ...(orgId?{orgId}:{}),
      currentRevision:typeof payload['currentRevision']==='number'?payload['currentRevision']:input.revision,
      status,
      recipientRole:typeof payload['recipientRole']==='string'?payload['recipientRole']:input.recipientRole,
      receiptKind,
      documentStatus:typeof payload['documentStatus']==='string'?payload['documentStatus']:'DRAFT',
      total:{minor:totalMinor,currency:totalCurrency},
      lineWarehouses,
      submittedAt:typeof payload['submittedAt']==='string'?payload['submittedAt']:input.submittedAt,
      ...(returnedReason?{returnedReason}:{}),
    };
  },
  getDraftHandoff:async (docId,revision,signal)=>{
    const cleanDoc=docId.trim();
    if(!cleanDoc)return null;
    const query=revision!==undefined?`?revision=${encodeURIComponent(String(revision))}`:'';
    const {data,response}=await requestWithResponse<unknown>(
      'docs/primary/'+encodeURIComponent(cleanDoc)+'/handoff'+query,
      undefined,
      undefined,
      signal,
    );
    const env=isRecord(data)?data:null;
    const payload=env && isRecord(env['data'])?env['data']:env;
    if(!payload)return null;
    const receiptKind=typeof payload['receiptKind']==='string'?payload['receiptKind']:typeof payload['lastReceiptKind']==='string'?payload['lastReceiptKind']:'';
    if(receiptKind && receiptKind!=='HANDOFF_ACK'){
      throw await makeValidationProblem(
        'Неверный тип квитанции',
        `Ожидалась квитанция HANDOFF_ACK, получено: ${receiptKind}.`,
        'aifina.docs.handoff_wrong_receipt_kind',
      );
    }
    const statusRaw=typeof payload['handoffStatus']==='string'?payload['handoffStatus']:typeof payload['status']==='string'?payload['status']:'none';
    const lowered=statusRaw.toLowerCase();
    const status:DraftHandoffStatus=lowered==='returned'?'returned':lowered==='submitted'?'submitted':'none';
    if(status==='none')return null;
    const totalRaw=isRecord(payload['total'])?payload['total']:{minor:'0',currency:'RUB'};
    const whRaw=isRecord(payload['lineWarehouses'])?payload['lineWarehouses']:{};
    const lineWarehouses:Record<string,string>={};
    for(const [k,v] of Object.entries(whRaw)){
      if(typeof v==='string')lineWarehouses[k]=v;
    }
    const headerOrgId=(response.headers.get('x-aifina-org-id')??'').trim();
    const orgId=typeof payload['orgId']==='string' && payload['orgId'].trim()
      ? payload['orgId'].trim()
      : (headerOrgId || undefined);
    const returnedEvents=Array.isArray(payload['returnedEvents'])?payload['returnedEvents']:[];
    const lastReturn=returnedEvents.length>0 && isRecord(returnedEvents[returnedEvents.length-1])
      ? returnedEvents[returnedEvents.length-1]
      : null;
    const returnedReason=lastReturn && typeof lastReturn['reason']==='string'?lastReturn['reason']:undefined;
    return {
      caseKey:typeof payload['caseKey']==='string'?payload['caseKey']:'',
      docId:typeof payload['docId']==='string'?payload['docId']:cleanDoc,
      ...(orgId?{orgId}:{}),
      currentRevision:typeof payload['currentRevision']==='number'?payload['currentRevision']:1,
      status,
      recipientRole:typeof payload['recipientRole']==='string'?payload['recipientRole']:'chief_accountant',
      receiptKind:receiptKind || 'HANDOFF_ACK',
      documentStatus:typeof payload['documentStatus']==='string'?payload['documentStatus']:'DRAFT',
      total:{
        minor:typeof totalRaw['minor']==='string'?totalRaw['minor']:'0',
        currency:typeof totalRaw['currency']==='string'?totalRaw['currency']:'RUB',
      },
      lineWarehouses,
      submittedAt:typeof payload['submittedAt']==='string'?payload['submittedAt']:'',
      ...(returnedReason?{returnedReason}:{}),
    };
  },
  seats:createSeatLeaseApi(),
};
export function nodes(node:UiNodeBase):UiNodeBase[]{
  return [node,...(node.children??[]).flatMap(nodes)];
}

const SAFE_DOC_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;
const SAFE_ROLE_RE = /^[a-z0-9_]{1,48}$/;

export function readRoleRoute(search = typeof window !== 'undefined' ? window.location.search : ''): string {
  const params = new URLSearchParams(search);
  const raw = (params.get('role') ?? '').trim();
  return SAFE_ROLE_RE.test(raw) ? raw : '';
}

export function writeRoleRoute(next: { role?: string }, mode: 'replace' | 'push' = 'replace'): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  if (!('role' in next)) return;
  const val = next.role && SAFE_ROLE_RE.test(next.role) ? next.role : '';
  const prev = url.searchParams.get('role') ?? '';
  if (val === prev) return;
  if (val) url.searchParams.set('role', val);
  else url.searchParams.delete('role');
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState({afRole: val}, '', target);
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

function safeDecodePathSegment(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return '';
  }
}

export function readQueueRoute(search = window.location.search, pathname = window.location.pathname): { docId: string; filter: string } {
  const params = new URLSearchParams(search);
  const queryDoc = params.get('doc')?.trim() ?? '';
  const pathMatch = /^\/docs\/primary\/([^/]+)/.exec(pathname);
  const rawDoc = queryDoc || (pathMatch?.[1] ? safeDecodePathSegment(pathMatch[1]) : '');
  const docId = SAFE_DOC_ID_RE.test(rawDoc) ? rawDoc : '';
  const rawFilter = (params.get('filter') ?? '').trim();
  const filter = rawFilter.length <= 160 ? rawFilter : rawFilter.slice(0, 160);
  return { docId, filter };
}

export function writeQueueRoute(next: { docId?: string; filter?: string }, mode: 'replace' | 'push' = 'replace'): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  if ('docId' in next) {
    const val = next.docId && SAFE_DOC_ID_RE.test(next.docId) ? next.docId : '';
    const prev = url.searchParams.get('doc') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('doc', val);
      else url.searchParams.delete('doc');
      changed = true;
    }
  }
  if ('filter' in next) {
    const val = (next.filter ?? '').trim().slice(0, 160);
    const prev = url.searchParams.get('filter') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('filter', val);
      else url.searchParams.delete('filter');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState({afQueueDoc: next.docId ?? '', afQueueFilter: next.filter ?? ''}, '', target);
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}
