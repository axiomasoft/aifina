<script setup lang="ts">
import {provide,computed,nextTick,onBeforeUnmount,onWatcherCleanup,ref,shallowRef,watch} from 'vue';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {AfCashDayPanel,type CashDayCompositionStatus,type CashDayPanelState} from '../cockpit/AfCashDayPanel';
import {AfTaxDeadlinePanel} from '../cockpit/AfTaxDeadlinePanel';
import {
  evaluateTaxReserveCoverage,
  extractTaxDeadlineFromBinding,
  isChiefTaxCalculationKey,
  readTaxDeadlineRoute,
  writeTaxDeadlineRoute,
  type TaxDeadlineBasisItem,
  type TaxDeadlineBasisState,
  type TaxDeadlinePanelState,
} from '../cockpit/taxDeadline';
import {
  selectMonotonicReconciliationBasis,
  type CashBasisAccessState,
  type CashReconciliationBasis,
} from '../cockpit/bankExplanation';
import {
  extractOwnerSignalDetails,
  formatCashDayRu,
  parseForecastSnapshot,
  readCashDayRoute,
  resolveFirstGapDay,
  resolveMinimumDay,
  verifyCashDaySnapshot,
  writeCashDayRoute,
  type CashDayDrilldownTarget,
  type CashDayKind,
  type DayCompositionPage,
  type ForecastSnapshot,
  type ForecastTraceEntry,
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
import {PersonaProblem,readQueueRoute,readRoleRoute,writeQueueRoute,writeRoleRoute,type Destination,type Draft,type DraftSaveInput,type JournalEntryRef,type JournalReadStatus,type Page,type PersonaTransport} from './personaTransport';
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
import WormReversalWizard,{type ReversalSourceCheck} from '../workbench/WormReversalWizard.vue';
import TrialBalance,{type OsvSide} from '../workbench/TrialBalance.vue';
import {type SigningBridgePort,type SigningIntentEnvelope} from '../crypto/SigningBridgePort';
import {formatMoneyMinor} from '../money/wireMoney';
import ChatDrawer from '../ai-chat/ChatDrawer.vue';
import {UiDirectiveRegistry,registryKey,type Directive} from '../ui-schema/UiDirectiveRegistry';
import {ContributionRegistry,type Contribution,type Catalogue,type Epoch} from '../extensions/ContributionRegistry';
import {CMD_RECEIPT_RE,isDefinitivePostRejection,isValidPostReceipt} from '../workbench/postAttempts';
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
  OFFLINE_HELP_VERSION,
  resolveOfflineHelp,
  type OfflineHelpResolution,
  type OfflineHelpState,
} from './offlineHelpCatalog';
import {
  SUPPORT_CONTACT_FALLBACK,
  SupportCodeRecoveryController,
  buildSanitizedSupportReport,
  formatSupportClipboardText,
  type AttemptOutcomeLookupFn,
} from './supportCodeRecovery';
import {
  SAVED_TARGET_DENIED_MSG,
  SavedTargetController,
  resolveDraftTargetViaScreen,
  type SavedTargetKind,
  type SavedTargetRef,
  type SavedTargetScope,
} from './savedTargetResolver';
import SavedTargetsBar from './SavedTargetsBar.vue';
import {
  GlobalPalettePanel,
  SEARCH_SCHEMA_V1,
  canonicalDirectionScope,
  checkSearchScope,
  isSearchTargetAllowed,
  mergePaletteItems,
  parseSearchV1Response,
  type GlobalPaletteItem,
  type GlobalPaletteScope,
  type GlobalPaletteStatus,
} from './globalPaletteSearch';
import {
  ORG_ROLES_FINANCIAL_REFUSED_MESSAGE,
  ORG_ROLES_FORBIDDEN_MESSAGE,
  ORG_ROLES_INVITE_SEPARATE_MESSAGE,
  ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE,
  ORG_ROLES_SCOPE_MISMATCH_MESSAGE,
  OrgAdminRolesPanel,
  mergeOrgRoleAssignments,
  mergeOrgRoleRevocations,
  readOrgRolesRoute,
  writeOrgRolesRoute,
  type OrgRoleAssignmentItem,
  type OrgRoleDefinition,
  type OrgRoleRevocationEntry,
  type OrgRolesStatus,
} from './orgAdminRoles';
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
  INSTANCE_SYSTEM_CONNECT_CHECK_NOTE,
  INSTANCE_SYSTEM_FORBIDDEN_MESSAGE,
  INSTANCE_SYSTEM_MISMATCH_MESSAGE,
  INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE,
  INSTANCE_SYSTEM_UNKNOWN_MESSAGE,
  InstanceAdminSystemPanel,
  mergeNodeServices,
  readSystemServiceParam,
  validateSystemSnapshot,
  writeSystemServiceParam,
  type InstanceSystemStatus,
  type NodeServiceStatusItem,
} from './instanceAdminSystem';
import {
  INSTANCE_LICENSING_ENVELOPE_CHECK_NOTE,
  INSTANCE_LICENSING_FORBIDDEN_MESSAGE,
  INSTANCE_LICENSING_MISMATCH_MESSAGE,
  INSTANCE_LICENSING_MISSING_LEASE_MESSAGE,
  INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE,
  InstanceAdminLicensingPanel,
  mergeSeatLeases,
  readLicensingLeaseParam,
  validateLicensingSnapshot,
  writeLicensingLeaseParam,
  type InstanceLicensingStatus,
  type SeatLeaseSummary,
} from './instanceAdminLicensing';
import {
  INSTANCE_PLUGINS_FORBIDDEN_MESSAGE,
  INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE,
  INSTANCE_PLUGINS_MISSING_LINK_MESSAGE,
  INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE,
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
  WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE,
  WarehouseMovementsPanel,
} from './warehouseMovements';
import {
  WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
  WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE,
  WarehouseStocktakesPanel,
  createStocktakeHttpClient,
  readWarehouseStocktakesRoute,
  writeWarehouseStocktakesRoute,
  type StocktakeFocusTarget,
  type StocktakePanelStatus,
  type StocktakePendingAction,
  type StocktakeRecord,
} from './warehouseStocktakes';
import {
  HR_PII_CARDS_FORBIDDEN_MESSAGE,
  HR_PII_CARDS_REVEAL_DENIED_MESSAGE,
  HR_PII_CARDS_REVOKED_MESSAGE,
  HR_PII_CARDS_ROUTE_REVOKED_MESSAGE,
  HrPiiCardsPanel,
  createHrPiiHttpClient,
  mergeHrEmployeeItems,
  readHrPiiCardsRoute,
  stripRevealedFields,
  writeHrPiiCardsRoute,
  type HrEmployeeCardDetail,
  type HrEmployeeMaskedItem,
  type HrPiiCardsStatus,
  type HrPiiFocusTarget,
} from './hrPiiCards';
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
  HR_ORDERS_BASIS_DENIED_MESSAGE,
  HR_ORDERS_DATE_DENIED_MESSAGE,
  HR_ORDERS_FORBIDDEN_MESSAGE,
  HR_ORDERS_MISSING_TARGET_MESSAGE,
  HR_ORDERS_REVOKED_MESSAGE,
  HR_ORDERS_ROUTE_REVOKED_MESSAGE,
  HR_ORDERS_UNKNOWN_OUTCOME_MESSAGE,
  HrOrdersPanel,
  createEmptyHrOrderDraft,
  isValidDurationDaysMilli,
  isValidEffectiveDate,
  isValidPeriod,
  makeHrOrderAttemptKey,
  mergeHrOrders,
  orderSummaryFromPrepareResult,
  readHrOrdersRoute,
  writeHrOrdersRoute,
  type HrContractRef,
  type HrOrderDraftState,
  type HrOrderPanelMode,
  type HrOrdersStatus,
  type HrOrderSummary,
} from './hrOrders';
import {
  HR_TIMESHEETS_FORBIDDEN_MESSAGE,
  HR_TIMESHEETS_MISSING_TARGET_MESSAGE,
  HR_TIMESHEETS_REVOKED_MESSAGE,
  HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE,
  HR_TIMESHEETS_UNKNOWN_OUTCOME_MESSAGE,
  HrTimesheetsPanel,
  createEmptyClarifyState,
  isValidTimesheetPeriod,
  makeTimesheetAttemptKey,
  mergeTimesheetRows,
  readHrTimesheetsRoute,
  writeHrTimesheetsRoute,
  type HrDepartmentRef,
  type HrTimesheetClarifyState,
  type HrTimesheetDeviationRow,
  type HrTimesheetPanelMode,
  type HrTimesheetsStatus,
} from './hrTimesheets';
import {
  HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE,
  HR_PAYROLL_RUNS_MISSING_TARGET_MESSAGE,
  HR_PAYROLL_RUNS_REVOKED_MESSAGE,
  HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE,
  HR_PAYROLL_RUNS_UNKNOWN_OUTCOME_MESSAGE,
  HrPayrollRunsPanel,
  createEmptyPayrollPreviewState,
  isValidPayrollPeriod,
  makePayrollPreviewAttemptKey,
  mergePayrollRunRows,
  readHrPayrollRunsRoute,
  writeHrPayrollRunsRoute,
  type HrPayrollPanelMode,
  type HrPayrollPreviewState,
  type HrPayrollRunRow,
  type HrPayrollRunsStatus,
} from './hrPayrollRuns';
import {
  CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE,
  CFO_MGMT_PNL_FORBIDDEN_MESSAGE,
  CFO_MGMT_PNL_MISSING_TARGET_MESSAGE,
  CFO_MGMT_PNL_REVOKED_MESSAGE,
  CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE,
  CfoMgmtPnlPanel,
  isValidPnlPeriod,
  mergePnlArticles,
  readCfoMgmtPnlRoute,
  writeCfoMgmtPnlRoute,
  type CfoMgmtPnlArticleRow,
  type CfoMgmtPnlPanelMode,
  type CfoMgmtPnlStatus,
} from './cfoMgmtPnl';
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
  MONTH_CLOSE_CLIENT_VERSION,
  MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
  MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE,
  MONTH_CLOSE_UNKNOWN_OUTCOME_MESSAGE,
  MONTH_CLOSE_WRITE_DISABLED_MESSAGE,
  buildMonthCloseRunPayload,
  resolveRoleCapabilities,
  validateConsentBeforeSubmit,
  type McConsentDraft,
  type McPendingAttemptState,
  type McRunRecord,
  type McWarningAck,
} from './monthCloseConsent';
import {MonthCloseConsentPanel} from './MonthCloseConsentPanel';
import {
  MC_DECISION_FORBIDDEN_MESSAGE,
  MC_DECISION_REQUIRED_MESSAGE,
  MC_NO_SILENT_REDIRECT_MESSAGE,
  MC_PREDECESSOR_DRIFT_MESSAGE,
  MC_READONLY_CLIENT_MESSAGE,
  MC_SEPARATE_POST_KEY_MESSAGE,
  MC_SOURCE_REVOKED_MESSAGE,
  MC_STEP_UNKNOWN_OUTCOME_MESSAGE,
  buildD1CommandBody,
  buildPostByDecisionBody,
  buildRecloseC2Body,
  commandKeyForStep,
  resolveDecisionPermissions,
  validateD1Submission,
  validateReopenGuard,
  type McDateDecisionReceipt,
  type McDecisionStepKind,
  type McLateDateOption,
  type McLatePartDetail,
  type McLatePostingReceipt,
  type McPeriodLockState,
  type McRunComparison,
  type McStepAttempt,
} from './monthCloseDecision';
import {MonthCloseDecisionPanel} from './MonthCloseDecisionPanel';
import {AfBankStatementImportPanel} from '../bank/AfBankStatementImportPanel';
import {
  httpBankStatementImportClient,
  readBankImportRoute,
  writeBankImportRoute,
  type BankStatementImportClient,
} from '../bank/bankStatementImport';
import {useBankStatementImportShell} from '../bank/useBankStatementImportShell';
import {AfPaymentOrderHandoffPanel} from '../bank/AfPaymentOrderHandoffPanel';
import {
  httpPaymentOrderHandoffClient,
  readPaymentOrderHandoffRoute,
  writePaymentOrderHandoffRoute,
  type PaymentOrderHandoffClient,
} from '../bank/paymentOrderHandoff';
import {usePaymentOrderHandoffShell} from '../bank/usePaymentOrderHandoffShell';
import {AfHoldingConsolidationPanel} from '../holding/AfHoldingConsolidationPanel';
import {
  createHoldingConsolidationController,
  httpHoldingTransport,
  readHoldingRoute,
  writeBrowserHoldingRoute,
  type HoldingContextScope,
  type HoldingTransportPort,
} from '../holding/holdingConsolidation';
import {AfCalendarDeferralPanel} from '../cockpit/AfCalendarDeferralPanel';
import {
  computeDeferralSeriesSummary,
  createCalendarDeferralController,
  readDeferralRoute,
  writeDeferralRoute,
  type DeferralPermissions,
  type DeferralScope,
  type DeferralTransportPort,
} from '../cockpit/calendarDeferral';
import {httpDeferralTransport} from '../cockpit/calendarDeferralHttp';
import {AfBudgetPlanFactPanel} from '../bank/AfBudgetPlanFactPanel';
import {
  createBudgetPlanFactController,
  readPlanFactRoute,
  writePlanFactRoute,
  type BudgetPlanFactTransportPort,
  type PlanFactScope,
  type PublishPlanInput,
} from '../bank/budgetPlanFact';
import {httpBudgetPlanFactTransport} from '../bank/budgetPlanFactHttp';
import {AfBudgetWhatIfPanel} from '../bank/AfBudgetWhatIfPanel';
import {
  createBudgetWhatIfController,
  createHttpBudgetWhatIfTransport,
  type BudgetWhatIfTransportPort,
  type WhatIfScope,
} from '../bank/budgetWhatIf';
import {AfOcrMatchPanel} from '../docs/AfOcrMatchPanel';
import AuditorPrimaryDocsPanel from './AuditorPrimaryDocsPanel.vue';
import AuditorTaxRegistersPanel from './AuditorTaxRegistersPanel.vue';
import AuditorAuditTrailPanel, {type AuditTrailLoader} from './AuditorAuditTrailPanel.vue';
import OrgAdminSettingsPanel, {type OrgProfileLoader} from './OrgAdminSettingsPanel.vue';
import OrgArchivePanel from './OrgArchivePanel.vue';
import type {OrgArchiveTransport} from './orgArchiveTypes';
import PartnerHandoverPanel from './PartnerHandoverPanel.vue';
import type {PartnerHandoverTransport} from './partnerHandoverTypes';
import InstanceAdminRolesPanel from './InstanceAdminRolesPanel.vue';
import {
  createOcrMatchReviewController,
  readOcrMatchRoute,
  writeOcrMatchRoute,
  type OcrMatchTransportPort,
  type OcrReviewScope,
} from '../docs/ocrMatchReview';
import {httpOcrMatchTransport} from '../docs/ocrMatchReviewHttp';
import {AfUkepSigningPanel} from '../edo/AfUkepSigningPanel';
import {
  createUkepSigningController,
  readUkepSignRoute,
  writeUkepSignRoute,
  type UkepDevicePort,
  type UkepReviewScope,
  type UkepTransportPort,
} from '../edo/ukepSigning';
import {httpUkepTransport} from '../edo/ukepSigningHttp';
import {AfEdoHistoryPanel} from '../edo/AfEdoHistoryPanel';
import {
  createEdoHistoryController,
  readEdoHistoryRoute,
  writeEdoHistoryRoute,
  type EdoHistoryScope,
  type EdoHistoryTransportPort,
} from '../edo/edoHistory';
import {httpEdoHistoryTransport} from '../edo/edoHistoryHttp';
import {AfBulkDecisionPanel} from '../bank/AfBulkDecisionPanel';
import {
  createBulkDecisionController,
  readBulkDecisionRoute,
  writeBulkDecisionRoute,
  type BulkDecisionScope,
  type BulkDecisionTransportPort,
  type BulkRowProposal,
} from '../bank/bulkDecision';
import {httpBulkDecisionTransport} from '../bank/bulkDecisionHttp';
import {AfBatchPostingPanel} from '../bank/AfBatchPostingPanel';
import {
  createBatchPostingController,
  readBatchPostingRoute,
  writeBatchPostingRoute,
  type BatchPostingScope,
  type BatchPostingTransportPort,
} from '../bank/batchPostingResult';
import {httpBatchPostingTransport} from '../bank/batchPostingResultHttp';
import {AfBudgetRequestReviewPanel} from '../bank/AfBudgetRequestReviewPanel';
import {AfBankHistoryPanel} from '../bank/AfBankHistoryPanel';
import {AfBankSettlementPanel} from '../bank/AfBankSettlementPanel';
import {useBankHistoryShell} from '../bank/useBankHistoryShell';
import {SupplierPickerPanel} from '../workbench/SupplierPickerPanel';
import {usePartiesSection,writePartiesRoute} from './usePartiesSection';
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
import {AfTaxReturnFilingPanel} from '../tax/AfTaxReturnFilingPanel';
import {createTaxReturnFilingController} from '../tax/taxReturnFiling';
import {BROWSER_UNAVAILABLE_TAX_SIGNER,createHttpTaxReturnFilingPort} from '../tax/taxReturnHttp';
import {
  TAX_FILING_CLIENT_VERSION,
  readTaxFilingRoute,
  writeTaxFilingRoute,
  type TaxReturnFilingPort,
  type TaxReturnScope,
  type TaxReturnSignerPort,
} from '../tax/taxReturnTypes';
import {AfRuleUpdateImpactPanel} from '../tax/AfRuleUpdateImpactPanel';
import {createHttpRuleUpdatePorts} from '../tax/ruleUpdateImpactHttp';
import {
  RuleUpdateImpactController,
  isRuleUpdateRoutePresent,
  readRuleUpdateRoute,
  writeRuleUpdateRoute,
  type RuleUpdateActor,
  type RuleUpdatePorts,
  type RuleUpdateTab,
} from '../tax/ruleUpdateImpact';
import {
  FINBRIDGE_ASSIGN_FORBIDDEN_MESSAGE,
  FINBRIDGE_FORBIDDEN_MESSAGE,
  FINBRIDGE_FOREIGN_SCOPE_MESSAGE,
  FINBRIDGE_MISSING_FACT_MESSAGE,
  FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE,
  makeFinBridgeIdempotencyKey,
  readFinBridgeRoute,
  scopeKeyForFact,
  writeFinBridgeRoute,
  type FinBridgeDraftAssignment,
  type FinBridgeEffectsSnapshot,
  type FinBridgeExposureDiff,
  type FinBridgeLoadStatus,
  type FinBridgeOpeningItem,
  type FinBridgePendingAttempt,
  type FinBridgeTab,
  type FinBridgeThreeWayReceipt,
} from './finbridgeReconciliation';
import {FinBridgeReconPanel,type FinBridgeSelectedFact} from './FinBridgeReconPanel';
import {SeatSessionsPanel} from './SeatSessionsPanel';
import {clearAllSeatSessionsStores} from './seatSessionsStore';

const roles=['owner','cfo','chief_accountant','primary_accountant','bank_treasury_operator',
  'hr_payroll','warehouse_marketplace','external_auditor','org_admin','instance_admin'] as const;
type PersonaId=typeof roles[number];
type Workspace=Page & {
  catalogue?:Catalogue; directives?:Directive[]; cancelledDirectiveIds?:string[]; toolbarSlot?:string;
  approvals?:Handoff[];signingIntent?:SigningIntentEnvelope;formSession?:string};
type Panel='inspector'|'chat'|'review'|'reverse'|'';
export type ReversalTargetContext={
  readonly sourceVersion?:string|number;
  readonly sourceCurrency?:string;
  readonly originalTotalMinor?:string;
  readonly originalLineMinor?:string;
  readonly proposedLineMinor?:string;
  readonly periodClosed?:boolean;
  readonly periodLabel?:string;
  readonly allowedFallbackPeriod?:string;
  readonly canReverse?:boolean;
  readonly partialEmissions?:readonly unknown[];
  readonly buildPartialPayload?:(deltaMinor:string,currency:string)=>unknown[]|null;
};
const props=withDefaults(defineProps<{api:PersonaTransport;signer?:SigningBridgePort|undefined;registry?:ContributionRegistry|undefined;orgId?:string|undefined;orgTitle?:string|undefined;installationId?:string|undefined;formAction?:FormActionHandler|undefined;clock?:(()=>number)|undefined;bankImportClient?:BankStatementImportClient|undefined;paymentOrderHandoffClient?:PaymentOrderHandoffClient|undefined;holdingTransport?:HoldingTransportPort|undefined;deferralTransport?:DeferralTransportPort|undefined;deferralPermissions?:DeferralPermissions|undefined;deferralShowRequest?:boolean|undefined;cashReconciliationBasis?:CashReconciliationBasis|null|undefined;cashShowBreakdown?:boolean|undefined;cashCompositionPageSize?:number|undefined;onCashBasisAccessRequest?:((sourceId:string)=>void)|undefined;budgetPlanFactTransport?:BudgetPlanFactTransportPort|undefined;budgetPlanFactShowPublish?:boolean|undefined;budgetPlanFactClientVersion?:string|undefined;budgetPlanFactAllowedPeriods?:readonly string[]|undefined;budgetPlanFactPublishDraft?:(()=>PublishPlanInput)|undefined;budgetWhatIfTransport?:BudgetWhatIfTransportPort|undefined;budgetWhatIfLimitId?:string|undefined;ocrMatchTransport?:OcrMatchTransportPort|undefined;ukepTransport?:UkepTransportPort|undefined;ukepDevice?:UkepDevicePort|undefined;ukepClientVersion?:string|undefined;edoHistoryTransport?:EdoHistoryTransportPort|undefined;edoSendEnabled?:boolean|undefined;bulkDecisionTransport?:BulkDecisionTransportPort|undefined;bulkDecisionProposals?:readonly BulkRowProposal[]|undefined;batchPostingTransport?:BatchPostingTransportPort|undefined;budgetReviewTransport?:BudgetReviewTransportPort|undefined;showBudgetReviewApprovalActions?:boolean|undefined;allowDraftHandoff?:boolean|undefined;isAssistantActor?:boolean|undefined;bankHistoryLoader?:BankHistoryLoader|undefined;bankDraftClient?:BankDraftClient|undefined;bankSettlementClient?:BankSettlementClient|undefined;bankSettlementBasis?:{movement:SettlementMovementFact|null;request:PaymentRequestBasis|null}|undefined;bankAllowEditing?:boolean|undefined;bankAllowDraftCreation?:boolean|undefined;bankAllowSettlementMatching?:boolean|undefined;onNavigateBankDocument?:((href:string)=>void)|undefined;reversalContext?:ReversalTargetContext|undefined;checkReversalSourceState?:((entryId:string,expectedVersion?:string|number)=>Promise<ReversalSourceCheck>)|undefined;auditorAuditTrailLoader?:AuditTrailLoader|undefined;orgProfileLoader?:OrgProfileLoader|undefined;actorId?:string|undefined;orgArchiveTransport?:OrgArchiveTransport|undefined;orgArchiveSupportChannel?:string|undefined;orgArchiveServiceTerminated?:boolean|undefined;partnerHandoverTransport?:PartnerHandoverTransport|undefined;taxFilingPort?:TaxReturnFilingPort|undefined;taxSigner?:TaxReturnSignerPort|undefined;taxClientVersion?:string|undefined;taxArchiveDocumentId?:string|undefined;taxHumanProofToken?:string|undefined;taxIsAssistantActor?:boolean|undefined;ruleUpdatePorts?:RuleUpdatePorts|undefined;ruleUpdateAttemptKey?:string|undefined;ruleUpdateSignedBundle?:Readonly<Record<string,unknown>>|undefined;ruleUpdatePreviewFilters?:Readonly<Record<string,unknown>>|undefined}>(),{deferralShowRequest:true,cashShowBreakdown:true,budgetPlanFactShowPublish:true,showBudgetReviewApprovalActions:true,edoSendEnabled:true,bankAllowEditing:true,bankAllowDraftCreation:true,bankAllowSettlementMatching:true});
const emit=defineEmits<{signed:[signature:string];action:[command:string,id:string];change:[field:string,value:string|boolean];scopeChange:[scope:{orgId:string;orgTitle:string;role:string}];returnToCompanies:[]}>();
const choices=shallowRef<Destination[]>([]),active=shallowRef<Destination>(),page=shallowRef<Workspace>();
const actionResult=shallowRef<FormActionOutcome|null>(null);
const pendingActionConfirm=shallowRef<{request:FormActionRequest;prompt:string;triggerEl:HTMLElement|null}|null>(null);
const actionBusy=ref(false);
let actionInitiatorEl:HTMLElement|null=null;
const chief=shallowRef<Page>(),entry=ref(''),panel=ref<Panel>(''),section=ref(''),error=ref('');
const primaryOcrOpen=ref(false);
const domain=ref(''),busy=ref(false),reload=ref(0),reversed=ref(false),mismatch=ref(false);
const WIDE_BREAKPOINT_PX=1366;
const SAFE_DAY_RE=/^\d{4}-\d{2}-\d{2}$/;
const SAFE_REF_RE=/^[A-Za-z0-9._:-]{1,64}$/;
const LOCAL_HELP_LINES:readonly string[]=[
  'Ввод текста: сочетания клавиш (в том числе Shift+R / «К») не срабатывают внутри полей поиска, имени и причины.',
  'Исправление записи: используйте видимую кнопку «Исправить документ» или Shift+R вне текстового поля.',
  'Потеря связи: в браузере работа идёт по сети (локальная база доступна в настольном и мобильном клиенте); при наличии разрешённого снимка видны его дата и ограничение.',
  'Прерванное действие: не повторяйте отправку вручную — дождитесь связи и сверьте квитанцию по ключу операции.',
  'Поддержка: сообщайте только код обращения. Не передавайте документы, текст переписки и реквизиты.',
];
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
  journalReadStatus?:JournalReadStatus|undefined;
  journalEntries?:readonly JournalEntryRef[]|undefined;
  journalPostingGroupId?:string|undefined;
  journalRequestId?:string|undefined;
  journalReason?:string|undefined;
  supportRef:string;
  note:string;
};
function safeRef(raw:string|undefined):string {
  const trimmed=(raw??'').trim();
  return SAFE_REF_RE.test(trimmed)?trimmed:'';
}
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
  trial_balance:'ОСВ',
  tax_registers:'Налоговые регистры',
  audit_trail:'История изменений',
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
  parties:'Контрагенты',
  recon:'Сверка',
  treasury:'Казначейство',
  payment_drafts:'Поручения к передаче',
  requests:'Заявки',
  calendar:'Календарь',
  bdds:'БДДС',
  what_if:'Сценарии',
  hr_orders:'Кадровые документы',
  timesheets:'Табели',
  payroll_runs:'Расчёт зарплаты',
  pii_cards:'Сотрудники',
  finbridge_recon:'Сверка с Billium',
};
const sectionLabel=(key:string):string=>SECTION_LABELS[key]??key;
const navSectionLabel=(key:string):string=>{
  if(active.value?.role==='instance_admin' && key==='plugins')return 'Пакеты установки';
  if(active.value?.role==='instance_admin' && key==='roles')return 'Администраторы';
  return sectionLabel(key);
};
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
const serverOffsetMs=ref<number|null>(null);
let lastNavPermissionsVersion='';
let lastNavValidToSecs:number|null=null;
let expiryTimer:ReturnType<typeof setTimeout>|null=null;
function nowEpochMs():number {
  return props.clock?props.clock():Date.now();
}
function effectiveNowSecs():number {
  return Math.floor((nowEpochMs()+(serverOffsetMs.value??0))/1000);
}
function updateServerClock(source:object|undefined){
  const srv=readServerTimeSecs(source);
  if(srv===null)return;
  const offset=computeServerOffsetMs(srv,nowEpochMs());
  if(offset!==null)serverOffsetMs.value=offset;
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
const savedTargetsCtrl=new SavedTargetController();
const savedTargetsRev=ref(0);
function bumpSavedTargets(){
  savedTargetsRev.value=savedTargetsCtrl.revision;
}
function currentSavedTargetScope():SavedTargetScope {
  return {
    actorId:page.value?.actorId??chief.value?.actorId??'',
    orgId:activeOrg.value,
    role:active.value?.role??'',
    permissionsVersion:activePermissionsVersion.value,
  };
}
const savedFavorites=computed<readonly SavedTargetRef[]>(()=>{
  void savedTargetsRev.value;
  return savedTargetsCtrl.currentFavorites;
});
const savedRecents=computed<readonly SavedTargetRef[]>(()=>{
  void savedTargetsRev.value;
  return savedTargetsCtrl.currentRecents;
});
const savedTargetsStatus=computed(()=>{
  void savedTargetsRev.value;
  return savedTargetsCtrl.status;
});
const savedTargetsNotice=computed(()=>{
  void savedTargetsRev.value;
  return savedTargetsCtrl.notice;
});
const savedTargetsSupportRef=computed(()=>{
  void savedTargetsRev.value;
  return savedTargetsCtrl.supportRef;
});
const isCurrentDocFavorite=computed(()=>{
  void savedTargetsRev.value;
  return Boolean(lastDraft.value && savedTargetsCtrl.isFavorite(lastDraft.value));
});
function savedTargetLabel(item:SavedTargetRef):string {
  void savedTargetsRev.value;
  return savedTargetsCtrl.safeDisplayLabel(item);
}
function toggleCurrentFavorite(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!active.value||!lastDraft.value)return;
  savedTargetsCtrl.syncScope(currentSavedTargetScope(),false);
  if(savedTargetsCtrl.isFavorite(lastDraft.value)){
    savedTargetsCtrl.removeFavorite(lastDraft.value);
  } else {
    const matched=page.value?.drafts?.find(d=>d.id===lastDraft.value);
    if(!matched)return;
    savedTargetsCtrl.addFavorite({
      targetId:matched.id,
      routeKey:active.value.screenKey,
      ...(matched.number?{docNumber:matched.number}:{}),
      version:matched.revision,
    });
    savedTargetsCtrl.markVerifiedFromLivePage({
      targetId:matched.id,
      routeKey:active.value.screenKey,
      ...(matched.number?{number:matched.number}:{}),
      version:matched.revision,
    });
  }
  bumpSavedTargets();
}
function removeSavedFavorite(targetId:string){
  savedTargetsCtrl.removeFavorite(targetId);
  bumpSavedTargets();
}
async function openSavedTarget(item:SavedTargetRef,via:SavedTargetKind){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!page.value||!active.value)return;
  if(!savedTargetsCtrl.requestLeaveWithGuard(hasUnsavedRoleEdits())){
    bumpSavedTargets();
    return;
  }
  const scope=currentSavedTargetScope();
  savedTargetsCtrl.syncScope(scope,false);
  const res=await savedTargetsCtrl.openTarget(
    item.targetId,
    item.routeKey||active.value.screenKey,
    via,
    async params=>resolveDraftTargetViaScreen(
      props.api,
      params.routeKey||active!.value!.screenKey,
      params.scope,
      params.targetId,
      params.signal,
    ),
    {refScope:item.scope,...(session.value?.signal?{outerSignal:session.value.signal}:{})},
  );
  bumpSavedTargets();
  if(!res||!res.page){
    lastDraft.value='';
    bookmarkOrg.value='';
    writeQueueRoute({docId:''},'replace');
    return;
  }
  if(!matchesExpectedOrg(scope.orgId,res.page,scope.role,activePermissionsVersion.value)){
    savedTargetsCtrl.clearResolved(false);
    bumpSavedTargets();
    rejectOrgMismatch();
    return;
  }
  const matched=res.page.drafts?.find(d=>d.id===res.targetId);
  if(!matched){
    savedTargetsCtrl.clearResolved(false);
    savedTargetsCtrl.status='denied';
    savedTargetsCtrl.notice=SAVED_TARGET_DENIED_MSG;
    bumpSavedTargets();
    return;
  }
  lastDraft.value=res.targetId;
  bookmarkOrg.value=scope.orgId;
  missingRequestedDoc.value=false;
  primaryOcrOpen.value=false;
  routeNotice.value='';
  writeQueueRoute({docId:res.targetId},'push');
  page.value=res.page;
  if(scope.role==='chief_accountant'||scope.role==='primary_accountant')chief.value=res.page;
  savedTargetsCtrl.recordRecent({
    targetId:matched.id,
    routeKey:res.routeKey,
    ...(matched.number?{docNumber:matched.number}:{}),
    version:matched.revision,
  });
  savedTargetsCtrl.markVerifiedFromLivePage({
    targetId:matched.id,
    routeKey:res.routeKey,
    ...(matched.number?{number:matched.number}:{}),
    version:matched.revision,
  });
  bumpSavedTargets();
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
const adminRolesStatus=ref<OrgRolesStatus>('idle');
const adminRolesDefs=shallowRef<OrgRoleDefinition[]>([]);
const adminRolesAssignments=shallowRef<OrgRoleAssignmentItem[]>([]);
const adminRolesRevocations=shallowRef<OrgRoleRevocationEntry[]>([]);
const adminRoleSelected=shallowRef<OrgRoleAssignmentItem|null>(null);
const adminRolesCanRead=ref(false);
const adminRolesCanGrant=ref(false);
const adminRolesComplete=ref(false);
const adminRolesNextCursor=ref<string|null>(null);
const adminRolesError=ref('');
const adminRolesSupportRef=ref('');
const adminRolesNotice=ref('');
const adminRolesFocusAssignmentId=ref('');
let adminRolesRequestSeq=0;
let adminRolesAbort:AbortController|null=null;
function resetAdminRolesState(clearUrl=false){
  adminRolesAbort?.abort();
  adminRolesAbort=null;
  adminRolesRequestSeq++;
  adminRolesStatus.value='idle';
  adminRolesDefs.value=[];
  adminRolesAssignments.value=[];
  adminRolesRevocations.value=[];
  adminRoleSelected.value=null;
  adminRolesCanRead.value=false;
  adminRolesCanGrant.value=false;
  adminRolesComplete.value=false;
  adminRolesNextCursor.value=null;
  adminRolesError.value='';
  adminRolesSupportRef.value='';
  adminRolesNotice.value='';
  adminRolesFocusAssignmentId.value='';
  if(clearUrl)writeOrgRolesRoute({assignmentId:''},'replace');
}
async function loadOrgRoles(opts:{cursor?:string;resetSelected?:boolean;requestedAssignmentId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!props.api.listOrgRoles){
    adminRolesStatus.value='unconfigured';
    adminRolesDefs.value=[];
    adminRolesAssignments.value=[];
    adminRolesRevocations.value=[];
    adminRoleSelected.value=null;
    adminRolesCanRead.value=false;
    adminRolesCanGrant.value=false;
    adminRolesComplete.value=false;
    adminRolesNextCursor.value=null;
    adminRolesError.value='';
    adminRolesSupportRef.value='';
    return;
  }
  adminRolesAbort?.abort();
  const controller=new AbortController();
  adminRolesAbort=controller;
  const reqSeq=++adminRolesRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  adminRolesStatus.value=isAppend?'loading_more':'loading';
  adminRolesError.value='';
  adminRolesSupportRef.value='';
  if(!isAppend){
    adminRolesNotice.value='';
    if(opts.resetSelected!==false)adminRoleSelected.value=null;
  }
  try{
    const resp=await props.api.listOrgRoles(
      {orgId:org,...(opts.cursor?{cursor:opts.cursor}:{}),limit:20},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==adminRolesRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((resp.financialData as boolean)===true){
      resetAdminRolesState(true);
      adminRolesStatus.value='forbidden';
      adminRolesError.value=ORG_ROLES_FINANCIAL_REFUSED_MESSAGE;
      return;
    }
    if(resp.scopeKind!=='org'||(org&&resp.orgId&&resp.orgId!==org)||resp.assignments.some(a=>a.scopeKind!=='org'||(org&&a.orgId!==org))){
      resetAdminRolesState(true);
      adminRolesStatus.value='forbidden';
      adminRolesError.value=ORG_ROLES_SCOPE_MISMATCH_MESSAGE;
      rejectOrgMismatch();
      return;
    }
    if(perms&&resp.permissionsVersion&&resp.permissionsVersion!==perms){
      resetAdminRolesState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(resp.serverTimeSecs!==undefined){
      updateServerClock(resp);
    }
    adminRolesCanRead.value=true;
    adminRolesCanGrant.value=resp.canGrantRole;
    adminRolesDefs.value=[...resp.roles];
    const merged=isAppend?mergeOrgRoleAssignments(adminRolesAssignments.value,resp.assignments):[...resp.assignments];
    adminRolesAssignments.value=merged;
    adminRolesRevocations.value=isAppend?mergeOrgRoleRevocations(adminRolesRevocations.value,resp.revocations):[...resp.revocations];
    adminRolesComplete.value=resp.complete;
    adminRolesNextCursor.value=resp.nextCursor??null;
    adminRolesStatus.value=merged.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedAssignmentId??'';
    if(wanted){
      const match=merged.find(i=>i.id===wanted);
      if(match){
        adminRoleSelected.value=match;
      } else {
        // Never auto-substitute another assignment when requested assignment is gone.
        adminRoleSelected.value=null;
        adminRolesNotice.value=ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE;
      }
    } else if(adminRoleSelected.value){
      const cur=adminRoleSelected.value;
      const refreshed=merged.find(i=>i.id===cur.id);
      adminRoleSelected.value=refreshed??null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==adminRolesRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      adminRolesDefs.value=[];
      adminRolesAssignments.value=[];
      adminRolesRevocations.value=[];
      adminRoleSelected.value=null;
      adminRolesCanRead.value=false;
      adminRolesCanGrant.value=false;
      adminRolesComplete.value=false;
      adminRolesNextCursor.value=null;
      adminRolesNotice.value='';
      adminRolesStatus.value='forbidden';
      adminRolesError.value=ORG_ROLES_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)adminRolesSupportRef.value=safeRef(e.requestId);
      return;
    }
    adminRolesStatus.value='error';
    adminRolesError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить назначения компании.';
    adminRolesSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAppend){
      adminRolesFocusAssignmentId.value=adminRoleSelected.value?.id??adminRolesAssignments.value[0]?.id??'';
    }
  }finally{
    if(adminRolesAbort===controller)adminRolesAbort=null;
  }
}
function reviewOrgRoleAssignment(assignmentId?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!adminRolesCanRead.value||adminRolesStatus.value==='unconfigured')return;
  if(assignmentId){
    const match=adminRolesAssignments.value.find(i=>i.id===assignmentId)??null;
    if(match){
      adminRoleSelected.value=match;
      adminRolesNotice.value='';
      adminRolesFocusAssignmentId.value=match.id;
      writeOrgRolesRoute({section:'roles',assignmentId:match.id},'push');
    } else {
      adminRoleSelected.value=null;
      adminRolesNotice.value=ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE;
    }
    return;
  }
  void loadOrgRoles({resetSelected:false});
}
function closeOrgRoleDetail(){
  adminRoleSelected.value=null;
  adminRolesNotice.value='';
  writeOrgRolesRoute({assignmentId:''},'replace');
}
function onOrgRolesInviteStep(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='org_admin')return;
  if(!adminRolesCanGrant.value){
    adminRolesNotice.value=ORG_ROLES_FORBIDDEN_MESSAGE;
    return;
  }
  adminRolesNotice.value=ORG_ROLES_INVITE_SEPARATE_MESSAGE;
}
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
const instanceSysStatus=ref<InstanceSystemStatus>('idle');
const instanceSysVersion=ref('');
const instanceSysLagSecs=ref<number|null>(null);
const instanceSysLastBackup=ref('');
const instanceSysLastConfirmedBackup=ref('');
const instanceSysCheckedAt=ref('');
const instanceSysServices=shallowRef<NodeServiceStatusItem[]>([]);
const instanceSysSelected=shallowRef<NodeServiceStatusItem|null>(null);
const instanceSysCanRead=ref(false);
const instanceSysComplete=ref(false);
const instanceSysNextCursor=ref<string|null>(null);
const instanceSysError=ref('');
const instanceSysSupportRef=ref('');
const instanceSysNotice=ref('');
const instanceSysFocusTarget=ref('');
let instanceSysRequestSeq=0;
let instanceSysAbort:AbortController|null=null;
function resetInstanceSystemState(clearUrl=false){
  instanceSysAbort?.abort();
  instanceSysAbort=null;
  instanceSysRequestSeq++;
  instanceSysStatus.value='idle';
  instanceSysVersion.value='';
  instanceSysLagSecs.value=null;
  instanceSysLastBackup.value='';
  instanceSysLastConfirmedBackup.value='';
  instanceSysCheckedAt.value='';
  instanceSysServices.value=[];
  instanceSysSelected.value=null;
  instanceSysCanRead.value=false;
  instanceSysComplete.value=false;
  instanceSysNextCursor.value=null;
  instanceSysError.value='';
  instanceSysSupportRef.value='';
  instanceSysNotice.value='';
  instanceSysFocusTarget.value='';
  if(clearUrl)writeSystemServiceParam('','replace');
}
async function loadInstanceSystem(opts:{cursor?:string;resetSelected?:boolean;requestedServiceId?:string;requestedInstId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!props.api.getInstanceSystemStatus){
    resetInstanceSystemState(false);
    instanceSysStatus.value='unconfigured';
    return;
  }
  const instId=(opts.requestedInstId??activeInstallationId.value).trim();
  instanceSysAbort?.abort();
  const controller=new AbortController();
  instanceSysAbort=controller;
  const reqSeq=++instanceSysRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  instanceSysStatus.value=isAppend?'loading_more':'loading';
  instanceSysError.value='';
  instanceSysSupportRef.value='';
  if(!isAppend){
    instanceSysNotice.value='';
    if(opts.resetSelected!==false)instanceSysSelected.value=null;
  }
  try{
    const resp=await props.api.getInstanceSystemStatus(
      {installationId:instId,...(opts.cursor?{cursor:opts.cursor}:{}),limit:20},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==instanceSysRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const check=validateSystemSnapshot(resp,instId);
    if(!check.ok){
      resetInstanceSystemState(true);
      instanceSysStatus.value='forbidden';
      instanceSysError.value=INSTANCE_SYSTEM_MISMATCH_MESSAGE;
      return;
    }
    if(perms&&resp.permissionsVersion&&resp.permissionsVersion!==perms){
      resetInstanceSystemState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    instanceSysCanRead.value=resp.canReadNodeStatus;
    if(!resp.canReadNodeStatus){
      resetInstanceSystemState(true);
      instanceSysStatus.value='forbidden';
      instanceSysError.value=INSTANCE_SYSTEM_FORBIDDEN_MESSAGE;
      return;
    }
    instanceSysCheckedAt.value=resp.checkedAtUtc;
    if(resp.connectionLost){
      instanceSysSelected.value=null;
      instanceSysStatus.value='unknown_outcome';
      instanceSysError.value=INSTANCE_SYSTEM_UNKNOWN_MESSAGE;
      return;
    }
    instanceSysVersion.value=resp.nodeVersion;
    instanceSysLagSecs.value=resp.lagSecs;
    instanceSysLastBackup.value=resp.lastBackupUtc;
    if(resp.lastBackupUtc)instanceSysLastConfirmedBackup.value=resp.lastBackupUtc;
    const merged=isAppend?mergeNodeServices(instanceSysServices.value,resp.services):[...resp.services];
    instanceSysServices.value=merged;
    instanceSysComplete.value=resp.complete;
    instanceSysNextCursor.value=resp.nextCursor??null;
    instanceSysStatus.value=merged.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedServiceId??'';
    if(wanted){
      const match=merged.find(s=>s.serviceId===wanted);
      if(match){
        instanceSysSelected.value=match;
      } else {
        instanceSysSelected.value=null;
        instanceSysNotice.value=INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE;
      }
    } else if(instanceSysSelected.value){
      const cur=instanceSysSelected.value;
      instanceSysSelected.value=merged.find(s=>s.serviceId===cur.serviceId)??null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==instanceSysRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      resetInstanceSystemState(true);
      instanceSysStatus.value='forbidden';
      instanceSysError.value=INSTANCE_SYSTEM_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)instanceSysSupportRef.value=safeRef(e.requestId);
      return;
    }
    if(!isAppend && instanceSysLastConfirmedBackup.value){
      instanceSysSelected.value=null;
      instanceSysStatus.value='unknown_outcome';
      instanceSysError.value=INSTANCE_SYSTEM_UNKNOWN_MESSAGE;
      instanceSysSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      return;
    }
    instanceSysStatus.value='error';
    instanceSysError.value=e instanceof PersonaProblem?e.message:'Не удалось проверить состояние узла.';
    instanceSysSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAppend){
      instanceSysFocusTarget.value=instanceSysSelected.value?.serviceId??instanceSysServices.value[0]?.serviceId??'';
    }
  }finally{
    if(instanceSysAbort===controller)instanceSysAbort=null;
  }
}
function showInstanceSystemService(serviceId?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!instanceSysCanRead.value||instanceSysStatus.value==='unconfigured')return;
  if(serviceId){
    const match=instanceSysServices.value.find(s=>s.serviceId===serviceId)??null;
    if(match){
      instanceSysSelected.value=match;
      instanceSysNotice.value='';
      instanceSysFocusTarget.value=match.serviceId;
      writeSystemServiceParam(match.serviceId,'push');
    } else {
      instanceSysSelected.value=null;
      instanceSysNotice.value=INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE;
    }
    return;
  }
  void loadInstanceSystem({resetSelected:false});
}
function closeInstanceSystemDetail(){
  instanceSysSelected.value=null;
  instanceSysNotice.value='';
  writeSystemServiceParam('','replace');
}
function clarifyInstanceConnection(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!instanceSysCanRead.value){
    instanceSysNotice.value=INSTANCE_SYSTEM_FORBIDDEN_MESSAGE;
    return;
  }
  instanceSysNotice.value=INSTANCE_SYSTEM_CONNECT_CHECK_NOTE;
  void loadInstanceSystem({resetSelected:false});
}
const instanceLicStatus=ref<InstanceLicensingStatus>('idle');
const instanceLicEdition=ref('');
const instanceLicPlaneA=ref('');
const instanceLicMaxSeats=ref<number|null>(null);
const instanceLicPinnedCount=ref<number|null>(null);
const instanceLicPinnedSupported=ref(false);
const instanceLicLeases=shallowRef<SeatLeaseSummary[]>([]);
const instanceLicSelected=shallowRef<SeatLeaseSummary|null>(null);
const instanceLicCheckedAt=ref<number|null>(null);
const instanceLicCanReadEnvelope=ref(false);
const instanceLicCanReadSeats=ref(false);
const instanceLicComplete=ref(false);
const instanceLicNextCursor=ref<string|null>(null);
const instanceLicError=ref('');
const instanceLicSupportRef=ref('');
const instanceLicNotice=ref('');
const instanceLicFocusTarget=ref('');
let instanceLicRequestSeq=0;
let instanceLicAbort:AbortController|null=null;
function resetInstanceLicensingState(clearUrl=false){
  instanceLicAbort?.abort();
  instanceLicAbort=null;
  instanceLicRequestSeq++;
  instanceLicStatus.value='idle';
  instanceLicEdition.value='';
  instanceLicPlaneA.value='';
  instanceLicMaxSeats.value=null;
  instanceLicPinnedCount.value=null;
  instanceLicPinnedSupported.value=false;
  instanceLicLeases.value=[];
  instanceLicSelected.value=null;
  instanceLicCheckedAt.value=null;
  instanceLicCanReadEnvelope.value=false;
  instanceLicCanReadSeats.value=false;
  instanceLicComplete.value=false;
  instanceLicNextCursor.value=null;
  instanceLicError.value='';
  instanceLicSupportRef.value='';
  instanceLicNotice.value='';
  instanceLicFocusTarget.value='';
  if(clearUrl)writeLicensingLeaseParam('','replace');
}
async function loadInstanceLicensing(opts:{cursor?:string;resetSelected?:boolean;requestedLeaseId?:string;requestedInstId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!props.api.getInstanceLicensing){
    resetInstanceLicensingState(false);
    instanceLicStatus.value='unconfigured';
    return;
  }
  const instId=(opts.requestedInstId??activeInstallationId.value).trim();
  instanceLicAbort?.abort();
  const controller=new AbortController();
  instanceLicAbort=controller;
  const reqSeq=++instanceLicRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  instanceLicStatus.value=isAppend?'loading_more':'loading';
  instanceLicError.value='';
  instanceLicSupportRef.value='';
  if(!isAppend){
    instanceLicNotice.value='';
    if(opts.resetSelected!==false)instanceLicSelected.value=null;
  }
  try{
    const resp=await props.api.getInstanceLicensing(
      {installationId:instId,...(opts.cursor?{cursor:opts.cursor}:{}),limit:20},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==instanceLicRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const check=validateLicensingSnapshot(resp,instId);
    if(!check.ok){
      resetInstanceLicensingState(true);
      instanceLicStatus.value='forbidden';
      instanceLicError.value=INSTANCE_LICENSING_MISMATCH_MESSAGE;
      return;
    }
    if(perms&&resp.permissionsVersion&&resp.permissionsVersion!==perms){
      resetInstanceLicensingState(true);
      lockProtectedView('Права доступа изменились. Проверьте доступ заново.',{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(resp.serverTimeSecs!==undefined)updateServerClock(resp);
    instanceLicCanReadEnvelope.value=resp.canReadEnvelope;
    instanceLicCanReadSeats.value=resp.canReadSeats;
    if(!resp.canReadEnvelope && !resp.canReadSeats){
      resetInstanceLicensingState(true);
      instanceLicStatus.value='forbidden';
      instanceLicError.value=INSTANCE_LICENSING_FORBIDDEN_MESSAGE;
      return;
    }
    instanceLicEdition.value=resp.edition;
    instanceLicPlaneA.value=resp.planeAState;
    instanceLicMaxSeats.value=resp.maxSeats;
    instanceLicPinnedCount.value=resp.pinnedCount;
    instanceLicPinnedSupported.value=resp.pinnedSupported;
    instanceLicCheckedAt.value=resp.checkedAtSecs;
    const merged=isAppend?mergeSeatLeases(instanceLicLeases.value,resp.activeLeases):[...resp.activeLeases];
    instanceLicLeases.value=merged;
    instanceLicComplete.value=resp.complete;
    instanceLicNextCursor.value=resp.nextCursor??null;
    if(resp.outcomeUnknown){
      instanceLicSelected.value=null;
      instanceLicStatus.value='unknown_outcome';
      instanceLicError.value=INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE;
      return;
    }
    instanceLicStatus.value=merged.length===0&&resp.complete?'empty':'ok';
    const wanted=opts.requestedLeaseId??'';
    if(wanted){
      const match=merged.find(l=>l.leaseId===wanted);
      if(match){
        instanceLicSelected.value=match;
      } else {
        instanceLicSelected.value=null;
        instanceLicNotice.value=INSTANCE_LICENSING_MISSING_LEASE_MESSAGE;
      }
    } else if(instanceLicSelected.value){
      const cur=instanceLicSelected.value;
      instanceLicSelected.value=merged.find(l=>l.leaseId===cur.leaseId)??null;
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==instanceLicRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      resetInstanceLicensingState(true);
      instanceLicStatus.value='forbidden';
      instanceLicError.value=INSTANCE_LICENSING_FORBIDDEN_MESSAGE;
      if(e instanceof PersonaProblem)instanceLicSupportRef.value=safeRef(e.requestId);
      return;
    }
    instanceLicStatus.value='error';
    instanceLicError.value=e instanceof PersonaProblem?e.message:'Не удалось получить состояние мест установки.';
    instanceLicSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAppend){
      instanceLicFocusTarget.value=instanceLicSelected.value?.leaseId??instanceLicLeases.value[0]?.leaseId??'';
    }
  }finally{
    if(instanceLicAbort===controller)instanceLicAbort=null;
  }
}
function showInstanceSeatLease(leaseId?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!instanceLicCanReadSeats.value||instanceLicStatus.value==='unconfigured')return;
  if(leaseId){
    const match=instanceLicLeases.value.find(l=>l.leaseId===leaseId)??null;
    if(match){
      instanceLicSelected.value=match;
      instanceLicNotice.value='';
      instanceLicFocusTarget.value=match.leaseId;
      writeLicensingLeaseParam(match.leaseId,'push');
    } else {
      instanceLicSelected.value=null;
      instanceLicNotice.value=INSTANCE_LICENSING_MISSING_LEASE_MESSAGE;
    }
    return;
  }
  void loadInstanceLicensing({resetSelected:false});
}
function closeInstanceSeatDetail(){
  instanceLicSelected.value=null;
  instanceLicNotice.value='';
  writeLicensingLeaseParam('','replace');
}
function checkInstanceEnvelope(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='instance_admin')return;
  if(!instanceLicCanReadEnvelope.value){
    instanceLicNotice.value=INSTANCE_LICENSING_FORBIDDEN_MESSAGE;
    return;
  }
  instanceLicNotice.value=INSTANCE_LICENSING_ENVELOPE_CHECK_NOTE;
  void loadInstanceLicensing({resetSelected:false});
}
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
      resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
    resetInstancePluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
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
async function checkInstancePluginCompatibility(moduleId:string, version?:string){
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
  if(existing && !existing.sourceConfirmed){
    instancePluginsNotice.value=existing.unavailableReason||INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE;
    instancePluginsSupportRef.value='';
    return;
  }
  const reqInst=existing?.installationId||activeInstallationId.value;
  const reqVersion=version??existing?.version;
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
        ...(reqVersion?{version:reqVersion}:{}),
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
      resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
    resetInstancePluginsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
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
const wmsMovPeriod=ref('');
const wmsMovSelectedId=ref('');
const wmsMovFocusTarget=ref('');
const wmsMovLastOpenerId=ref('');
function setWmsMovFocus(target:string){
  wmsMovFocusTarget.value='';
  void nextTick(()=>{
    wmsMovFocusTarget.value=target;
  });
}
function openWmsMovSource(moveId:string){
  wmsMovSelectedId.value=moveId;
  wmsMovLastOpenerId.value=moveId;
  setWmsMovFocus('source_close');
}
function closeWmsMovSource(){
  const back=wmsMovLastOpenerId.value;
  wmsMovSelectedId.value='';
  setWmsMovFocus(back?`move:${back}`:'period');
}
function selectWmsMovPeriod(period:string){
  wmsMovPeriod.value=period;
  wmsMovSelectedId.value='';
}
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
  wmsMovSelectedId.value='';
  wmsMovFocusTarget.value='';
  wmsMovLastOpenerId.value='';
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
  const dir=wmsDirectionId.value;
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
    if(controller.signal.aborted||reqSeq!==wmsStockRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||dir!==wmsDirectionId.value||protectedViewLocked.value)return;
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
    if(dir && resp.directionId && resp.directionId!==dir){
      wmsStockItems.value=[];
      wmsSelectedLot.value=null;
      clearWarehouseMovesState();
      wmsStockStatus.value='error';
      wmsStockError.value=WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE;
      return;
    }
    if(dir && resp.items.some(i=>i.directionId && i.directionId!==dir)){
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
const hrOrdersStatus=ref<HrOrdersStatus>('idle');
const hrOrdersPeriod=ref('2026-04');
const hrSelectedEmployeeId=ref('');
const hrSelectedContractId=ref('');
const hrAvailableContracts=shallowRef<HrContractRef[]>([]);
const hrOrderItems=shallowRef<HrOrderSummary[]>([]);
const hrSelectedOrder=shallowRef<HrOrderSummary|null>(null);
const hrPanelMode=ref<HrOrderPanelMode>('none');
const hrOrderDraft=shallowRef<HrOrderDraftState>(createEmptyHrOrderDraft('2026-04'));
const hrCanReadEmployee=ref(false);
const hrCanManageOrder=ref(false);
const hrCanAccessDate=ref(false);
const hrPeriodResponsible=ref('');
const hrOrdersComplete=ref(false);
const hrOrdersNextCursor=ref<string|null>(null);
const hrOrdersSnapshotLabel=ref('');
const hrOrdersError=ref('');
const hrOrdersSupportRef=ref('');
const hrOrdersNotice=ref('');
const hrFocusTarget=ref('');
const hrLastOpenerOrderId=ref('');
let hrOrdersRequestSeq=0;
let hrPrepareRequestSeq=0;
let hrOrdersAbort:AbortController|null=null;
let hrPrepareAbort:AbortController|null=null;
function setHrFocusTarget(target:string){
  hrFocusTarget.value='';
  void nextTick(()=>{
    hrFocusTarget.value=target;
  });
}
function resetHrOrdersState(clearUrl=false){
  hrOrdersAbort?.abort();
  hrOrdersAbort=null;
  hrPrepareAbort?.abort();
  hrPrepareAbort=null;
  hrOrdersRequestSeq++;
  hrPrepareRequestSeq++;
  hrOrdersStatus.value='idle';
  hrSelectedEmployeeId.value='';
  hrSelectedContractId.value='';
  hrAvailableContracts.value=[];
  hrOrderItems.value=[];
  hrSelectedOrder.value=null;
  hrPanelMode.value='none';
  hrOrderDraft.value=createEmptyHrOrderDraft(hrOrdersPeriod.value||'2026-04');
  hrCanReadEmployee.value=false;
  hrCanManageOrder.value=false;
  hrCanAccessDate.value=false;
  hrPeriodResponsible.value='';
  hrOrdersComplete.value=false;
  hrOrdersNextCursor.value=null;
  hrOrdersSnapshotLabel.value='';
  hrOrdersError.value='';
  hrOrdersSupportRef.value='';
  hrOrdersNotice.value='';
  hrFocusTarget.value='';
  hrLastOpenerOrderId.value='';
  if(clearUrl)writeHrOrdersRoute({section:'',period:'',employeeId:'',contractId:'',orderId:''},'replace');
}
function hasPendingHrDraft():boolean {
  const s=hrOrderDraft.value.status;
  return s==='submitting'||s==='unknown_outcome'||s==='reconciling';
}
function clearHrOrdersViewDataOnly(){
  hrOrdersAbort?.abort();
  hrOrdersAbort=null;
  hrOrdersRequestSeq++;
  hrOrderItems.value=[];
  hrSelectedOrder.value=null;
  if(hrPanelMode.value==='detail')hrPanelMode.value='none';
  hrOrdersComplete.value=false;
  hrOrdersNextCursor.value=null;
}
function normalizeHrPeriod():string {
  const fromRoute=readHrOrdersRoute().period;
  if(fromRoute && isValidPeriod(fromRoute))return fromRoute;
  if(hrOrdersPeriod.value && isValidPeriod(hrOrdersPeriod.value))return hrOrdersPeriod.value;
  const fromActive=activePeriod.value.slice(0,7);
  if(isValidPeriod(fromActive))return fromActive;
  return '2026-04';
}
async function loadHrOrders(opts:{cursor?:string;requestedOrderId?:string;preservePanel?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(!active.value.navSections?.includes('hr_orders'))return;
  if(!props.api.listHrOrders){
    hrOrdersStatus.value='unconfigured';
    hrOrderItems.value=[];
    hrAvailableContracts.value=[];
    hrSelectedOrder.value=null;
    hrPanelMode.value='none';
    hrCanReadEmployee.value=false;
    hrCanManageOrder.value=false;
    hrCanAccessDate.value=false;
    hrPeriodResponsible.value='';
    hrOrdersComplete.value=false;
    hrOrdersNextCursor.value=null;
    hrOrdersSnapshotLabel.value='';
    hrOrdersError.value='';
    hrOrdersSupportRef.value='';
    hrOrdersNotice.value='';
    return;
  }
  hrOrdersAbort?.abort();
  const controller=new AbortController();
  hrOrdersAbort=controller;
  const reqSeq=++hrOrdersRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const period=normalizeHrPeriod();
  hrOrdersPeriod.value=period;
  const emp=hrSelectedEmployeeId.value;
  const contract=hrSelectedContractId.value;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  hrOrdersStatus.value=isAppend?'loading_more':'loading';
  hrOrdersError.value='';
  hrOrdersSupportRef.value='';
  if(!isAppend){
    hrOrdersNotice.value='';
    if(!opts.preservePanel && !hasPendingHrDraft()){
      hrSelectedOrder.value=null;
      if(hrPanelMode.value==='detail')hrPanelMode.value='none';
    }
  }
  try{
    const resp=await props.api.listHrOrders(
      {
        orgId:org,
        period,
        ...(emp?{employeeId:emp}:{}),
        ...(contract?{contractId:contract}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrOrdersRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetHrOrdersState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetHrOrdersState(true);
      lockProtectedView(HR_ORDERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrCanReadEmployee.value=resp.canReadEmployee;
    hrCanManageOrder.value=resp.canManageOrder;
    hrCanAccessDate.value=resp.canAccessDate;
    hrPeriodResponsible.value=resp.periodResponsible??'';
    hrOrdersSnapshotLabel.value=resp.snapshotLabel??'';
    if(!resp.canReadEmployee){
      clearHrOrdersViewDataOnly();
      hrOrdersStatus.value='forbidden';
      hrOrdersError.value=HR_ORDERS_FORBIDDEN_MESSAGE;
      return;
    }
    if(resp.availableContracts){
      hrAvailableContracts.value=[...resp.availableContracts];
    }
    const merged=isAppend?mergeHrOrders(hrOrderItems.value,resp.items):[...resp.items];
    hrOrderItems.value=merged;
    hrOrdersComplete.value=resp.complete;
    hrOrdersNextCursor.value=resp.nextCursor??null;
    const filtered=contract?merged.filter(i=>i.contractId===contract):merged;
    hrOrdersStatus.value=filtered.length===0?'empty':'ok';
    const wantOrder=opts.requestedOrderId??'';
    if(wantOrder){
      const match=merged.find(i=>i.orderId===wantOrder && (!contract || i.contractId===contract));
      if(match){
        hrSelectedOrder.value=match;
        hrLastOpenerOrderId.value=match.orderId;
        hrPanelMode.value='detail';
        setHrFocusTarget('detail_close');
      } else if(resp.complete){
        hrSelectedOrder.value=null;
        if(hrPanelMode.value==='detail')hrPanelMode.value='none';
        hrOrdersNotice.value=HR_ORDERS_MISSING_TARGET_MESSAGE;
        writeHrOrdersRoute({orderId:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrOrdersRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const status=isHttp?e.status:0;
    clearHrOrdersViewDataOnly();
    hrOrdersSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(status===401||status===403){
      hrCanReadEmployee.value=false;
      hrCanManageOrder.value=false;
      hrOrdersStatus.value='forbidden';
      hrOrdersError.value=HR_ORDERS_FORBIDDEN_MESSAGE;
    } else {
      hrOrdersStatus.value='error';
      hrOrdersError.value='Не удалось загрузить кадровые документы. Повторите чтение.';
    }
  }
}
function selectHrContract(employeeId:string,contractId:string){
  hrSelectedEmployeeId.value=employeeId;
  hrSelectedContractId.value=contractId;
  hrSelectedOrder.value=null;
  if(hrPanelMode.value==='detail')hrPanelMode.value='none';
  if(!hasPendingHrDraft()){
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      employeeId,
      contractId,
    };
  }
  writeHrOrdersRoute({
    section:'hr_orders',
    period:hrOrdersPeriod.value,
    employeeId,
    contractId,
    orderId:'',
  },'push');
  void loadHrOrders({preservePanel:hasPendingHrDraft()});
}
function openHrOrderDetail(orderId:string){
  const order=hrOrderItems.value.find(i=>i.orderId===orderId);
  if(!order||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  hrSelectedOrder.value=order;
  hrLastOpenerOrderId.value=order.orderId;
  hrPanelMode.value='detail';
  hrOrdersNotice.value='';
  writeHrOrdersRoute({
    section:'hr_orders',
    period:hrOrdersPeriod.value,
    employeeId:hrSelectedEmployeeId.value||order.employeeId,
    contractId:hrSelectedContractId.value||order.contractId,
    orderId:order.orderId,
  },'push');
  setHrFocusTarget('detail_close');
}
function closeHrOrderDetail(){
  const prevId=hrSelectedOrder.value?.orderId||hrLastOpenerOrderId.value;
  hrSelectedOrder.value=null;
  hrPanelMode.value='none';
  writeHrOrdersRoute({section:'hr_orders',orderId:''},'replace');
  setHrFocusTarget(prevId?`order:${prevId}`:'new_order');
}
function returnToHrOrderDateAndContract(){
  const order=hrSelectedOrder.value;
  if(!order)return;
  if(!hasPendingHrDraft()){
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      employeeId:order.employeeId,
      contractId:order.contractId,
      effectiveDate:order.effectiveDate,
      postingPeriod:order.postingPeriod,
      durationDaysMilli:order.durationDaysMilli,
    };
  }
  hrSelectedEmployeeId.value=order.employeeId;
  hrSelectedContractId.value=order.contractId;
  hrSelectedOrder.value=null;
  hrPanelMode.value='prepare';
  writeHrOrdersRoute({
    section:'hr_orders',
    period:order.postingPeriod||hrOrdersPeriod.value,
    employeeId:order.employeeId,
    contractId:order.contractId,
    orderId:'',
  },'replace');
  setHrFocusTarget('prepare_date');
}
function openHrOrderPrepare(){
  if(hrOrdersStatus.value==='unconfigured'||hrOrdersStatus.value==='forbidden'||!hrCanReadEmployee.value||!hrCanManageOrder.value)return;
  if(!hasPendingHrDraft()){
    const contract=hrSelectedContractId.value||hrOrderDraft.value.contractId;
    const emp=hrSelectedEmployeeId.value||hrOrderDraft.value.employeeId;
    const fallback=hrAvailableContracts.value.find(c=>c.contractId===contract)||hrAvailableContracts.value[0];
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      employeeId:emp||fallback?.employeeId||'',
      contractId:contract||fallback?.contractId||'',
      postingPeriod:hrOrdersPeriod.value||'2026-04',
      status:hrOrderDraft.value.status==='saved'?'idle':hrOrderDraft.value.status,
      error:'',
      supportRef:'',
      result:hrOrderDraft.value.status==='saved'?null:hrOrderDraft.value.result,
    };
  }
  hrSelectedOrder.value=null;
  hrPanelMode.value='prepare';
  setHrFocusTarget('prepare_date');
}
function handleHrSelectEmployeeStep(){
  openHrOrderPrepare();
}
function updateHrOrderDraft(patch:Partial<HrOrderDraftState>){
  if(hasPendingHrDraft())return;
  hrOrderDraft.value={
    ...hrOrderDraft.value,
    ...patch,
    ...(patch.status===undefined && hrOrderDraft.value.status==='saved'?{status:'idle',result:null}:{}),
  };
}
function closeHrOrderPrepare(){
  hrPanelMode.value='none';
  setHrFocusTarget('new_order');
}
async function submitHrOrderPrepare(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(hasPendingHrDraft())return;
  if(!props.api.prepareHrOrder||!hrCanReadEmployee.value||!hrCanManageOrder.value)return;
  if(!hrCanAccessDate.value){
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      status:'date_denied',
      error:HR_ORDERS_DATE_DENIED_MESSAGE,
      periodResponsible:hrPeriodResponsible.value,
    };
    return;
  }
  const d=hrOrderDraft.value;
  if(!d.contractId||!isValidEffectiveDate(d.effectiveDate)||!isValidPeriod(d.postingPeriod)||!isValidDurationDaysMilli(d.durationDaysMilli)){
    return;
  }
  const attemptKey=d.attemptKey||makeHrOrderAttemptKey();
  hrPrepareAbort?.abort();
  const controller=new AbortController();
  hrPrepareAbort=controller;
  const reqSeq=++hrPrepareRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrOrderDraft.value={
    ...d,
    attemptKey,
    status:'submitting',
    error:'',
    supportRef:'',
    periodResponsible:'',
    result:null,
  };
  try{
    const res=await props.api.prepareHrOrder(
      {
        orgId:org,
        employeeId:d.employeeId,
        contractId:d.contractId,
        orderKind:d.orderKind||'LATE_ABSENCE',
        effectiveDate:d.effectiveDate.trim(),
        postingPeriod:d.postingPeriod.trim(),
        durationDaysMilli:d.durationDaysMilli.trim(),
        note:d.note.trim(),
        attemptKey,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrPrepareRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(org && res.orgId && res.orgId!==org){
      resetHrOrdersState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrOrdersState(true);
      lockProtectedView(HR_ORDERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(res.basisAllowed===false){
      hrOrderDraft.value={
        ...hrOrderDraft.value,
        status:'basis_denied',
        error:HR_ORDERS_BASIS_DENIED_MESSAGE,
        periodResponsible:res.periodResponsible||hrPeriodResponsible.value,
        result:null,
      };
      return;
    }
    if(res.dateAllowed===false){
      hrOrderDraft.value={
        ...hrOrderDraft.value,
        status:'date_denied',
        error:HR_ORDERS_DATE_DENIED_MESSAGE,
        periodResponsible:res.periodResponsible||hrPeriodResponsible.value,
        result:null,
      };
      return;
    }
    hrOrderItems.value=mergeHrOrders(hrOrderItems.value,[orderSummaryFromPrepareResult(res)]);
    hrOrdersStatus.value='ok';
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      status:'saved',
      attemptKey:res.attemptKey||attemptKey,
      receiptRef:res.receiptRef??'',
      error:'',
      supportRef:'',
      periodResponsible:'',
      result:res,
    };
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrPrepareRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const supportRef=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      hrOrderDraft.value={
        ...hrOrderDraft.value,
        status:'forbidden',
        error:HR_ORDERS_FORBIDDEN_MESSAGE,
        supportRef,
        periodResponsible:hrPeriodResponsible.value,
        result:null,
      };
      return;
    }
    if(isNetworkFailure(e)){
      hrOrderDraft.value={
        ...hrOrderDraft.value,
        status:'unknown_outcome',
        error:HR_ORDERS_UNKNOWN_OUTCOME_MESSAGE,
        supportRef,
      };
      return;
    }
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      status:'error',
      error:'Не удалось сохранить черновик приказа.',
      supportRef,
    };
  }
}
async function rereadHrPendingOrder(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  const d=hrOrderDraft.value;
  if(!d.attemptKey||!props.api.rereadHrOrder)return;
  hrPrepareAbort?.abort();
  const controller=new AbortController();
  hrPrepareAbort=controller;
  const reqSeq=++hrPrepareRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrOrderDraft.value={
    ...d,
    status:'reconciling',
    error:'',
    supportRef:'',
  };
  try{
    const res=await props.api.rereadHrOrder(
      {
        orgId:org,
        attemptKey:d.attemptKey,
        ...(d.employeeId?{employeeId:d.employeeId}:{}),
        ...(d.contractId?{contractId:d.contractId}:{}),
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrPrepareRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(!res){
      hrOrderDraft.value={
        ...hrOrderDraft.value,
        status:'unknown_outcome',
        error:'Приказ пока не найден при повторном чтении. Повторная запись остаётся заблокированной.',
      };
      return;
    }
    if(org && res.orgId && res.orgId!==org){
      resetHrOrdersState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrOrdersState(true);
      lockProtectedView(HR_ORDERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrOrderItems.value=mergeHrOrders(hrOrderItems.value,[orderSummaryFromPrepareResult(res)]);
    hrOrdersStatus.value='ok';
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      status:'saved',
      receiptRef:res.receiptRef??'',
      error:'',
      supportRef:'',
      periodResponsible:res.periodResponsible??'',
      result:res,
    };
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrPrepareRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    const supportRef=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      resetHrOrdersState(true);
      lockProtectedView(HR_ORDERS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrOrderDraft.value={
      ...hrOrderDraft.value,
      status:'unknown_outcome',
      error:HR_ORDERS_UNKNOWN_OUTCOME_MESSAGE,
      supportRef,
    };
  }
}
function openHrOrdersFromPayrollRuns(){
  navigate('hr_orders');
}
const hrTsStatus=ref<HrTimesheetsStatus>('idle');
const hrTsPeriod=ref('2026-03');
const hrTsSelectedDept=ref('');
const hrTsAvailableDepts=shallowRef<HrDepartmentRef[]>([]);
const hrTsAllowedDeptIds=shallowRef<string[]>([]);
const hrTsItems=shallowRef<HrTimesheetDeviationRow[]>([]);
const hrTsSelectedRow=shallowRef<HrTimesheetDeviationRow|null>(null);
const hrTsPanelMode=ref<HrTimesheetPanelMode>('none');
const hrTsClarify=shallowRef<HrTimesheetClarifyState>(createEmptyClarifyState());
const hrTsCanReadEmp=ref(false);
const hrTsCanReadDept=ref(false);
const hrTsResponsible=ref('');
const hrTsComplete=ref(false);
const hrTsNextCursor=ref<string|null>(null);
const hrTsSnapshotLabel=ref('');
const hrTsError=ref('');
const hrTsSupportRef=ref('');
const hrTsNotice=ref('');
const hrTsFocusTarget=ref('');
const hrTsLastOpenerRowId=ref('');
let hrTsReqSeq=0;
let hrTsClarifySeq=0;
let hrTsAbort:AbortController|null=null;
let hrTsClarifyAbort:AbortController|null=null;
function setHrTsFocusTarget(target:string){
  hrTsFocusTarget.value='';
  void nextTick(()=>{
    hrTsFocusTarget.value=target;
  });
}
function hasPendingHrTsClarify():boolean {
  const s=hrTsClarify.value.status;
  return s==='submitting'||s==='unknown_outcome'||s==='reconciling';
}
function resetHrTimesheetsState(clearUrl=false){
  hrTsAbort?.abort();
  hrTsAbort=null;
  hrTsClarifyAbort?.abort();
  hrTsClarifyAbort=null;
  hrTsReqSeq++;
  hrTsClarifySeq++;
  hrTsStatus.value='idle';
  hrTsSelectedDept.value='';
  hrTsAvailableDepts.value=[];
  hrTsAllowedDeptIds.value=[];
  hrTsItems.value=[];
  hrTsSelectedRow.value=null;
  hrTsPanelMode.value='none';
  hrTsClarify.value=createEmptyClarifyState();
  hrTsCanReadEmp.value=false;
  hrTsCanReadDept.value=false;
  hrTsResponsible.value='';
  hrTsComplete.value=false;
  hrTsNextCursor.value=null;
  hrTsSnapshotLabel.value='';
  hrTsError.value='';
  hrTsSupportRef.value='';
  hrTsNotice.value='';
  hrTsFocusTarget.value='';
  hrTsLastOpenerRowId.value='';
  if(clearUrl)writeHrTimesheetsRoute({section:'',period:'',departmentId:'',rowId:''},'replace');
}
function clearHrTsViewDataOnly(){
  hrTsAbort?.abort();
  hrTsAbort=null;
  hrTsReqSeq++;
  hrTsItems.value=[];
  hrTsSelectedRow.value=null;
  if(hrTsPanelMode.value==='detail')hrTsPanelMode.value='none';
  hrTsComplete.value=false;
  hrTsNextCursor.value=null;
}
function normalizeHrTsPeriod():string {
  const fromRoute=readHrTimesheetsRoute().period;
  if(fromRoute && isValidTimesheetPeriod(fromRoute))return fromRoute;
  if(hrTsPeriod.value && isValidTimesheetPeriod(hrTsPeriod.value))return hrTsPeriod.value;
  return '2026-03';
}
async function loadHrTimesheets(opts:{cursor?:string;requestedRowId?:string;preservePanel?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(!active.value.navSections?.includes('timesheets'))return;
  if(!props.api.listHrTimesheets){
    hrTsStatus.value='unconfigured';
    hrTsItems.value=[];
    hrTsAvailableDepts.value=[];
    hrTsAllowedDeptIds.value=[];
    hrTsSelectedRow.value=null;
    hrTsPanelMode.value='none';
    hrTsCanReadEmp.value=false;
    hrTsCanReadDept.value=false;
    hrTsResponsible.value='';
    hrTsComplete.value=false;
    hrTsNextCursor.value=null;
    hrTsSnapshotLabel.value='';
    hrTsError.value='';
    hrTsSupportRef.value='';
    hrTsNotice.value='';
    return;
  }
  hrTsAbort?.abort();
  const controller=new AbortController();
  hrTsAbort=controller;
  const reqSeq=++hrTsReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const period=normalizeHrTsPeriod();
  hrTsPeriod.value=period;
  const dept=hrTsSelectedDept.value;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  hrTsStatus.value=isAppend?'loading_more':'loading';
  hrTsError.value='';
  hrTsSupportRef.value='';
  if(!isAppend){
    hrTsNotice.value='';
    if(!opts.preservePanel && !hasPendingHrTsClarify()){
      hrTsSelectedRow.value=null;
      if(hrTsPanelMode.value==='detail')hrTsPanelMode.value='none';
    }
  }
  try{
    const resp=await props.api.listHrTimesheets(
      {
        orgId:org,
        period,
        ...(dept?{departmentId:dept}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrTsReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetHrTimesheetsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetHrTimesheetsState(true);
      lockProtectedView(HR_TIMESHEETS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrTsCanReadEmp.value=resp.canReadEmployee;
    hrTsCanReadDept.value=resp.canReadDepartmentTimesheet;
    hrTsResponsible.value=resp.responsible??'';
    hrTsSnapshotLabel.value=resp.snapshotLabel??'';
    if(!resp.canReadEmployee || !resp.canReadDepartmentTimesheet){
      clearHrTsViewDataOnly();
      hrTsStatus.value='forbidden';
      hrTsError.value=HR_TIMESHEETS_FORBIDDEN_MESSAGE;
      return;
    }
    const allowed=new Set(resp.allowedDepartmentIds);
    hrTsAllowedDeptIds.value=[...resp.allowedDepartmentIds];
    if(resp.availableDepartments){
      hrTsAvailableDepts.value=resp.availableDepartments.filter(d=>allowed.size===0||allowed.has(d.departmentId));
    }
    const safeRows=resp.items.filter(r=>r.departmentAllowed!==false && (allowed.size===0 || allowed.has(r.departmentId)));
    const merged=isAppend?mergeTimesheetRows(hrTsItems.value,safeRows):[...safeRows];
    hrTsItems.value=merged;
    hrTsComplete.value=resp.complete;
    hrTsNextCursor.value=resp.nextCursor??null;
    const filtered=dept?merged.filter(i=>i.departmentId===dept):merged;
    hrTsStatus.value=filtered.length===0?'empty':'ok';
    const wantRow=opts.requestedRowId??'';
    if(wantRow){
      const match=merged.find(i=>i.rowId===wantRow && (!dept || i.departmentId===dept));
      if(match){
        hrTsSelectedRow.value=match;
        hrTsLastOpenerRowId.value=match.rowId;
        hrTsPanelMode.value='detail';
        setHrTsFocusTarget('detail_close');
      } else if(resp.complete){
        hrTsSelectedRow.value=null;
        if(hrTsPanelMode.value==='detail')hrTsPanelMode.value='none';
        hrTsNotice.value=HR_TIMESHEETS_MISSING_TARGET_MESSAGE;
        writeHrTimesheetsRoute({rowId:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrTsReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    clearHrTsViewDataOnly();
    hrTsSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      hrTsCanReadEmp.value=false;
      hrTsCanReadDept.value=false;
      hrTsStatus.value='forbidden';
      hrTsError.value=HR_TIMESHEETS_FORBIDDEN_MESSAGE;
    } else {
      hrTsStatus.value='error';
      hrTsError.value='Не удалось загрузить табель. Повторите чтение.';
    }
  }
}
function selectHrTsPeriodAndDept(period:string,deptId:string){
  hrTsPeriod.value=period;
  hrTsSelectedDept.value=deptId;
  hrTsSelectedRow.value=null;
  if(hrTsPanelMode.value==='detail')hrTsPanelMode.value='none';
  writeHrTimesheetsRoute({section:'timesheets',period,departmentId:deptId,rowId:''},'push');
  void loadHrTimesheets({preservePanel:hasPendingHrTsClarify()});
}
function openHrTsRow(rowId:string){
  const row=hrTsItems.value.find(i=>i.rowId===rowId);
  if(!row||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  hrTsSelectedRow.value=row;
  hrTsLastOpenerRowId.value=row.rowId;
  hrTsPanelMode.value='detail';
  hrTsNotice.value='';
  writeHrTimesheetsRoute({section:'timesheets',period:hrTsPeriod.value,departmentId:hrTsSelectedDept.value||row.departmentId,rowId:row.rowId},'push');
  setHrTsFocusTarget('detail_close');
}
function closeHrTsDetail(){
  const backId=hrTsLastOpenerRowId.value;
  hrTsSelectedRow.value=null;
  hrTsPanelMode.value='none';
  writeHrTimesheetsRoute({section:'timesheets',rowId:''},'replace');
  setHrTsFocusTarget(backId?`row:${backId}`:'check_time');
}
function applyHrTsClarifyResult(res:import('./hrTimesheets').HrTimesheetClarifyResult,attemptKey:string){
  const existing=hrTsItems.value.find(r=>r.rowId===res.rowId);
  const updated:HrTimesheetDeviationRow|null=res.updatedRow
    ? res.updatedRow
    : existing
      ? {
          ...existing,
          basisOrderId:res.basisOrderId,
          ...(res.basisAllowed!==undefined?{basisAllowed:res.basisAllowed}:{}),
          ...(res.displacedDaysMilli!==undefined?{displacedDaysMilli:res.displacedDaysMilli}:{}),
          ...(res.remainingDaysMilli!==undefined?{remainingDaysMilli:res.remainingDaysMilli}:{}),
          autoAccrualCount:res.autoAccrualCount,
          status:res.status,
          ...(res.responsible!==undefined?{responsible:res.responsible}:{}),
        }
      : null;
  if(updated){
    hrTsItems.value=mergeTimesheetRows(hrTsItems.value,[updated]);
    if(hrTsSelectedRow.value?.rowId===updated.rowId)hrTsSelectedRow.value=updated;
  }
  hrTsClarify.value={
    rowId:res.rowId,
    departmentId:res.departmentId,
    attemptKey:res.attemptKey||attemptKey,
    status:res.basisOrderId?'linked':'notified',
    receiptRef:res.receiptRef??'',
    error:'',
    supportRef:'',
    responsible:res.responsible??'',
    duplicateOfExisting:Boolean(res.duplicateOfExisting),
    result:res,
  };
}
async function requestHrTsClarification(rowId:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(!props.api.requestTimesheetClarification||hasPendingHrTsClarify())return;
  const row=hrTsItems.value.find(r=>r.rowId===rowId);
  if(!row)return;
  const attemptKey=hrTsClarify.value.rowId===rowId && hrTsClarify.value.attemptKey
    ? hrTsClarify.value.attemptKey
    : makeTimesheetAttemptKey();
  hrTsClarifyAbort?.abort();
  const controller=new AbortController();
  hrTsClarifyAbort=controller;
  const reqSeq=++hrTsClarifySeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrTsClarify.value={...createEmptyClarifyState(),rowId:row.rowId,departmentId:row.departmentId,attemptKey,status:'submitting'};
  try{
    const res=await props.api.requestTimesheetClarification(
      {orgId:org,period:row.period,departmentId:row.departmentId,rowId:row.rowId,attemptKey},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrTsClarifySeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(org && res.orgId && res.orgId!==org){
      resetHrTimesheetsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrTimesheetsState(true);
      lockProtectedView(HR_TIMESHEETS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(res.basisAllowed===false){
      hrTsClarify.value={...hrTsClarify.value,status:'basis_denied',error:HR_TIMESHEETS_FORBIDDEN_MESSAGE,responsible:res.responsible??''};
      return;
    }
    applyHrTsClarifyResult(res,attemptKey);
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrTsClarifySeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const supportRef=e instanceof PersonaProblem?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      hrTsClarify.value={...hrTsClarify.value,status:'forbidden',error:HR_TIMESHEETS_FORBIDDEN_MESSAGE,supportRef};
      return;
    }
    if(isNetworkFailure(e)){
      hrTsClarify.value={...hrTsClarify.value,status:'unknown_outcome',error:HR_TIMESHEETS_UNKNOWN_OUTCOME_MESSAGE,supportRef};
      return;
    }
    hrTsClarify.value={...hrTsClarify.value,status:'error',error:'Не удалось запросить уточнение.',supportRef};
  }
}
async function rereadHrTsPending(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  const c=hrTsClarify.value;
  if(!c.attemptKey||!props.api.rereadTimesheetClarification)return;
  hrTsClarifyAbort?.abort();
  const controller=new AbortController();
  hrTsClarifyAbort=controller;
  const reqSeq=++hrTsClarifySeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrTsClarify.value={...c,status:'reconciling',error:'',supportRef:''};
  try{
    const res=await props.api.rereadTimesheetClarification(
      {orgId:org,attemptKey:c.attemptKey,...(c.rowId?{rowId:c.rowId}:{}),...(c.departmentId?{departmentId:c.departmentId}:{})},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrTsClarifySeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(!res){
      hrTsClarify.value={...hrTsClarify.value,status:'unknown_outcome',error:'Уведомление пока не найдено при повторном чтении. Повторная отправка заблокирована.'};
      return;
    }
    if(org && res.orgId && res.orgId!==org){
      resetHrTimesheetsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrTimesheetsState(true);
      lockProtectedView(HR_TIMESHEETS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    applyHrTsClarifyResult(res,c.attemptKey);
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrTsClarifySeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const supportRef=e instanceof PersonaProblem?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      resetHrTimesheetsState(true);
      lockProtectedView(HR_TIMESHEETS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrTsClarify.value={...hrTsClarify.value,status:'unknown_outcome',error:HR_TIMESHEETS_UNKNOWN_OUTCOME_MESSAGE,supportRef};
  }
}
function openTimesheetsFromPayrollRuns(){
  navigate('timesheets');
}
const hrPrStatus=ref<HrPayrollRunsStatus>('idle');
const hrPrPeriod=ref('2026-04');
const hrPrItems=shallowRef<HrPayrollRunRow[]>([]);
const hrPrSelectedRow=shallowRef<HrPayrollRunRow|null>(null);
const hrPrPanelMode=ref<HrPayrollPanelMode>('none');
const hrPrPreview=shallowRef<HrPayrollPreviewState>(createEmptyPayrollPreviewState());
const hrPrCanReadSummary=ref(false);
const hrPrCanReadSensitive=ref(false);
const hrPrCanCalculate=ref(false);
const hrPrResponsible=ref('');
const hrPrComplete=ref(false);
const hrPrNextCursor=ref<string|null>(null);
const hrPrSnapshotLabel=ref('');
const hrPrError=ref('');
const hrPrSupportRef=ref('');
const hrPrNotice=ref('');
const hrPrFocusTarget=ref('');
const hrPrLastOpenerRowId=ref('');
let hrPrReqSeq=0;
let hrPrPreviewSeq=0;
let hrPrAbort:AbortController|null=null;
let hrPrPreviewAbort:AbortController|null=null;
function setHrPrFocusTarget(target:string){
  hrPrFocusTarget.value='';
  void nextTick(()=>{
    hrPrFocusTarget.value=target;
  });
}
function hasPendingHrPrPreview():boolean {
  const s=hrPrPreview.value.status;
  return s==='submitting'||s==='unknown_outcome'||s==='reconciling';
}
function resetHrPayrollRunsState(clearUrl=false){
  hrPrAbort?.abort();
  hrPrAbort=null;
  hrPrPreviewAbort?.abort();
  hrPrPreviewAbort=null;
  hrPrReqSeq++;
  hrPrPreviewSeq++;
  hrPrStatus.value='idle';
  hrPrItems.value=[];
  hrPrSelectedRow.value=null;
  hrPrPanelMode.value='none';
  hrPrPreview.value=createEmptyPayrollPreviewState();
  hrPrCanReadSummary.value=false;
  hrPrCanReadSensitive.value=false;
  hrPrCanCalculate.value=false;
  hrPrResponsible.value='';
  hrPrComplete.value=false;
  hrPrNextCursor.value=null;
  hrPrSnapshotLabel.value='';
  hrPrError.value='';
  hrPrSupportRef.value='';
  hrPrNotice.value='';
  hrPrFocusTarget.value='';
  hrPrLastOpenerRowId.value='';
  if(clearUrl)writeHrPayrollRunsRoute({section:'',period:'',rowId:''},'replace');
}
function clearHrPrViewDataOnly(){
  hrPrAbort?.abort();
  hrPrAbort=null;
  hrPrReqSeq++;
  hrPrItems.value=[];
  hrPrSelectedRow.value=null;
  if(hrPrPanelMode.value==='detail')hrPrPanelMode.value='none';
  hrPrComplete.value=false;
  hrPrNextCursor.value=null;
}
function normalizeHrPrPeriod():string {
  const fromRoute=readHrPayrollRunsRoute().period;
  if(fromRoute && isValidPayrollPeriod(fromRoute))return fromRoute;
  if(hrPrPeriod.value && isValidPayrollPeriod(hrPrPeriod.value))return hrPrPeriod.value;
  return '2026-04';
}
async function loadHrPayrollRuns(opts:{cursor?:string;requestedRowId?:string;preservePanel?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(!active.value.navSections?.includes('payroll_runs'))return;
  if(!props.api.listHrPayrollRuns){
    hrPrStatus.value='unconfigured';
    hrPrItems.value=[];
    hrPrSelectedRow.value=null;
    hrPrPanelMode.value='none';
    hrPrCanReadSummary.value=false;
    hrPrCanReadSensitive.value=false;
    hrPrCanCalculate.value=false;
    hrPrResponsible.value='';
    hrPrComplete.value=false;
    hrPrNextCursor.value=null;
    hrPrSnapshotLabel.value='';
    hrPrError.value='';
    hrPrSupportRef.value='';
    hrPrNotice.value='';
    return;
  }
  hrPrAbort?.abort();
  const controller=new AbortController();
  hrPrAbort=controller;
  const reqSeq=++hrPrReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const period=normalizeHrPrPeriod();
  hrPrPeriod.value=period;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  hrPrStatus.value=isAppend?'loading_more':'loading';
  hrPrError.value='';
  hrPrSupportRef.value='';
  if(!isAppend){
    hrPrNotice.value='';
    if(!opts.preservePanel && !hasPendingHrPrPreview()){
      hrPrSelectedRow.value=null;
      if(hrPrPanelMode.value==='detail')hrPrPanelMode.value='none';
    }
  }
  try{
    const resp=await props.api.listHrPayrollRuns(
      {
        orgId:org,
        period,
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:20,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrPrReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetHrPayrollRunsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetHrPayrollRunsState(true);
      lockProtectedView(HR_PAYROLL_RUNS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrPrCanReadSummary.value=resp.canReadSummary;
    hrPrCanReadSensitive.value=resp.canReadSensitive;
    hrPrCanCalculate.value=resp.canCalculate;
    hrPrResponsible.value=resp.responsible??'';
    hrPrSnapshotLabel.value=resp.snapshotLabel??'';
    if(!resp.canReadSummary){
      clearHrPrViewDataOnly();
      hrPrStatus.value='forbidden';
      hrPrError.value=HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE;
      return;
    }
    const sanitized=resp.items.map(r=>
      resp.canReadSensitive && r.sensitiveAllowed!==false
        ? r
        : {...r,previousAmountMinor:'',newAmountMinor:'',deltaAmountMinor:'',sensitiveAllowed:false},
    );
    const merged=isAppend?mergePayrollRunRows(hrPrItems.value,sanitized):[...sanitized];
    hrPrItems.value=merged;
    hrPrComplete.value=resp.complete;
    hrPrNextCursor.value=resp.nextCursor??null;
    hrPrStatus.value=merged.length===0?'empty':'ok';
    const wantRow=opts.requestedRowId??'';
    if(wantRow){
      const match=merged.find(i=>i.rowId===wantRow);
      if(match){
        hrPrSelectedRow.value=match;
        hrPrLastOpenerRowId.value=match.rowId;
        hrPrPanelMode.value='detail';
        setHrPrFocusTarget('detail_close');
      } else if(resp.complete){
        hrPrSelectedRow.value=null;
        if(hrPrPanelMode.value==='detail')hrPrPanelMode.value='none';
        hrPrNotice.value=HR_PAYROLL_RUNS_MISSING_TARGET_MESSAGE;
        writeHrPayrollRunsRoute({rowId:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrPrReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    clearHrPrViewDataOnly();
    hrPrSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      hrPrCanReadSummary.value=false;
      hrPrCanReadSensitive.value=false;
      hrPrCanCalculate.value=false;
      hrPrStatus.value='forbidden';
      hrPrError.value=HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE;
    } else {
      hrPrStatus.value='error';
      hrPrError.value='Не удалось загрузить расчёты зарплаты. Повторите чтение.';
    }
  }
}
function selectHrPrPeriod(period:string){
  hrPrPeriod.value=period;
  hrPrSelectedRow.value=null;
  if(hrPrPanelMode.value==='detail')hrPrPanelMode.value='none';
  writeHrPayrollRunsRoute({section:'payroll_runs',period,rowId:''},'push');
  void loadHrPayrollRuns({preservePanel:hasPendingHrPrPreview()});
}
function openHrPrRow(rowId:string){
  const row=hrPrItems.value.find(i=>i.rowId===rowId);
  if(!row||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  hrPrSelectedRow.value=row;
  hrPrLastOpenerRowId.value=row.rowId;
  hrPrPanelMode.value='detail';
  hrPrNotice.value='';
  writeHrPayrollRunsRoute({section:'payroll_runs',period:hrPrPeriod.value,rowId:row.rowId},'push');
  setHrPrFocusTarget('detail_close');
}
function closeHrPrDetail(){
  const backId=hrPrLastOpenerRowId.value;
  hrPrSelectedRow.value=null;
  hrPrPanelMode.value='none';
  writeHrPayrollRunsRoute({section:'payroll_runs',rowId:''},'replace');
  setHrPrFocusTarget(backId?`row:${backId}`:'preview_payroll');
}
function applyHrPrPreviewResult(res:import('./hrPayrollRuns').HrPayrollPreviewResult,attemptKey:string){
  const existing=hrPrItems.value.find(r=>r.rowId===res.rowId);
  const allowSensitive=hrPrCanReadSensitive.value && res.sensitiveAllowed!==false;
  const updated:HrPayrollRunRow|null=res.updatedRow
    ? (allowSensitive
        ? res.updatedRow
        : {...res.updatedRow,previousAmountMinor:'',newAmountMinor:'',deltaAmountMinor:'',sensitiveAllowed:false})
    : existing
      ? {
          ...existing,
          runVersion:res.runVersion??existing.runVersion,
          basisOrderId:res.basisOrderId,
          ...(res.basisAllowed!==undefined?{basisAllowed:res.basisAllowed}:{}),
          ...(res.sensitiveAllowed!==undefined?{sensitiveAllowed:res.sensitiveAllowed}:{}),
          ...(allowSensitive && res.previousAmountMinor!==undefined?{previousAmountMinor:res.previousAmountMinor}:{}),
          ...(allowSensitive && res.newAmountMinor!==undefined?{newAmountMinor:res.newAmountMinor}:{}),
          ...(allowSensitive && res.deltaAmountMinor!==undefined?{deltaAmountMinor:res.deltaAmountMinor}:{}),
          ...(res.previousDaysMilli!==undefined?{previousDaysMilli:res.previousDaysMilli}:{}),
          ...(res.newDaysMilli!==undefined?{newDaysMilli:res.newDaysMilli}:{}),
          ...(res.awaitingDecision!==undefined?{awaitingDecision:res.awaitingDecision}:{}),
          autoWithholdCount:res.autoWithholdCount,
          repeatAccrualCount:res.repeatAccrualCount,
          signatureCount:res.signatureCount,
          ...(res.responsible!==undefined?{responsible:res.responsible}:{}),
        }
      : null;
  if(updated){
    hrPrItems.value=mergePayrollRunRows(hrPrItems.value,[updated]);
    if(hrPrSelectedRow.value?.rowId===updated.rowId)hrPrSelectedRow.value=updated;
  }
  hrPrPreview.value={
    rowId:res.rowId,
    runVersion:res.runVersion??existing?.runVersion??'',
    attemptKey:res.attemptKey||attemptKey,
    status:'ready',
    receiptRef:res.receiptRef??'',
    error:'',
    supportRef:'',
    responsible:res.responsible??'',
    duplicateOfExisting:Boolean(res.duplicateOfExisting),
    result:res,
  };
}
async function runHrPrRowPreview(rowId:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  if(!props.api.previewHrPayrollRun||hasPendingHrPrPreview())return;
  if(!hrPrCanReadSummary.value||!hrPrCanCalculate.value)return;
  const row=hrPrItems.value.find(r=>r.rowId===rowId);
  if(!row)return;
  const attemptKey=hrPrPreview.value.rowId===rowId && hrPrPreview.value.attemptKey
    ? hrPrPreview.value.attemptKey
    : makePayrollPreviewAttemptKey();
  hrPrPreviewAbort?.abort();
  const controller=new AbortController();
  hrPrPreviewAbort=controller;
  const reqSeq=++hrPrPreviewSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrPrPreview.value={...createEmptyPayrollPreviewState(),rowId:row.rowId,runVersion:row.runVersion,attemptKey,status:'submitting'};
  try{
    const res=await props.api.previewHrPayrollRun(
      {orgId:org,period:row.postingPeriod,rowId:row.rowId,runVersion:row.runVersion,attemptKey},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrPrPreviewSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(org && res.orgId && res.orgId!==org){
      resetHrPayrollRunsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrPayrollRunsState(true);
      lockProtectedView(HR_PAYROLL_RUNS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    if(res.basisAllowed===false){
      hrPrPreview.value={...hrPrPreview.value,status:'basis_denied',error:HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE,responsible:res.responsible??''};
      return;
    }
    applyHrPrPreviewResult(res,attemptKey);
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrPrPreviewSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const supportRef=e instanceof PersonaProblem?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      hrPrPreview.value={...hrPrPreview.value,status:'forbidden',error:HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE,supportRef};
      return;
    }
    if(isNetworkFailure(e)){
      hrPrPreview.value={...hrPrPreview.value,status:'unknown_outcome',error:HR_PAYROLL_RUNS_UNKNOWN_OUTCOME_MESSAGE,supportRef};
      return;
    }
    hrPrPreview.value={...hrPrPreview.value,status:'error',error:'Не удалось выполнить предварительный расчёт.',supportRef};
  }
}
async function rereadHrPrPending(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  const p=hrPrPreview.value;
  if(!p.attemptKey||!props.api.rereadHrPayrollPreview)return;
  hrPrPreviewAbort?.abort();
  const controller=new AbortController();
  hrPrPreviewAbort=controller;
  const reqSeq=++hrPrPreviewSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const perms=activePermissionsVersion.value;
  hrPrPreview.value={...p,status:'reconciling',error:'',supportRef:''};
  try{
    const res=await props.api.rereadHrPayrollPreview(
      {orgId:org,attemptKey:p.attemptKey,...(p.rowId?{rowId:p.rowId}:{})},
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==hrPrPreviewSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(!res){
      hrPrPreview.value={...hrPrPreview.value,status:'unknown_outcome',error:'Результат расчёта пока не найден при повторном чтении. Повторная отправка заблокирована.'};
      return;
    }
    if(org && res.orgId && res.orgId!==org){
      resetHrPayrollRunsState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && res.permissionsVersion && res.permissionsVersion!==perms){
      resetHrPayrollRunsState(true);
      lockProtectedView(HR_PAYROLL_RUNS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    applyHrPrPreviewResult(res,p.attemptKey);
  }catch(e){
    if(controller.signal.aborted||reqSeq!==hrPrPreviewSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const supportRef=e instanceof PersonaProblem?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      resetHrPayrollRunsState(true);
      lockProtectedView(HR_PAYROLL_RUNS_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    hrPrPreview.value={...hrPrPreview.value,status:'unknown_outcome',error:HR_PAYROLL_RUNS_UNKNOWN_OUTCOME_MESSAGE,supportRef};
  }
}
const hrPiiStatus=ref<HrPiiCardsStatus>('idle');
const hrPiiFilter=ref('');
const hrPiiItems=ref<HrEmployeeMaskedItem[]>([]);
const hrPiiSelected=ref<HrEmployeeCardDetail|null>(null);
const hrPiiComplete=ref(false);
const hrPiiNextCursor=ref<string|null>(null);
const hrPiiPermVersion=ref('');
const hrPiiCanReadEmployee=ref(false);
const hrPiiCanReadPii=ref(false);
const hrPiiCanRevealSensitive=ref(false);
const hrPiiError=ref('');
const hrPiiErrorCode=ref('');
const hrPiiSupportRef=ref('');
const hrPiiNotice=ref('');
const hrPiiFocusTarget=ref<HrPiiFocusTarget|''>('');
let hrPiiListSeq=0;
let hrPiiDetailSeq=0;
let hrPiiListCtrl:AbortController|null=null;
let hrPiiDetailCtrl:AbortController|null=null;
const hrPiiClient=createHrPiiHttpClient();
function setHrPiiFocusTarget(t:HrPiiFocusTarget|''){
  hrPiiFocusTarget.value='';
  void nextTick(()=>{hrPiiFocusTarget.value=t;});
}
function resetHrPiiCardsState(clearFilter=false){
  hrPiiListSeq++;
  hrPiiDetailSeq++;
  hrPiiListCtrl?.abort();
  hrPiiDetailCtrl?.abort();
  hrPiiListCtrl=null;
  hrPiiDetailCtrl=null;
  hrPiiStatus.value='idle';
  hrPiiItems.value=[];
  hrPiiSelected.value=null;
  hrPiiComplete.value=false;
  hrPiiNextCursor.value=null;
  hrPiiPermVersion.value='';
  hrPiiCanReadEmployee.value=false;
  hrPiiCanReadPii.value=false;
  hrPiiCanRevealSensitive.value=false;
  hrPiiError.value='';
  hrPiiErrorCode.value='';
  hrPiiSupportRef.value='';
  hrPiiNotice.value='';
  hrPiiFocusTarget.value='';
  if(clearFilter)hrPiiFilter.value='';
}
function syncHrPiiAbilities(){
  const abilities=(active.value as {abilities?:readonly string[]}|null)?.abilities??[];
  const explicit=abilities.length>0;
  hrPiiCanReadEmployee.value=explicit?abilities.includes('hr.employee.read'):true;
  hrPiiCanReadPii.value=explicit?abilities.includes('pii.subject.read'):true;
  hrPiiCanRevealSensitive.value=explicit?abilities.includes('payroll.sensitive.read'):false;
}
async function loadHrPiiCards(opts:{cursor?:string;requestedEmployeeId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  hrPiiListCtrl?.abort();
  const controller=new AbortController();
  hrPiiListCtrl=controller;
  const reqSeq=++hrPiiListSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  syncHrPiiAbilities();
  hrPiiStatus.value=opts.cursor?'loading_more':'loading';
  hrPiiError.value='';
  hrPiiErrorCode.value='';
  hrPiiSupportRef.value='';
  const res=await hrPiiClient.list({
    filter:hrPiiFilter.value||undefined,
    cursor:opts.cursor,
    expectedOrgId:org||undefined,
    signal:controller.signal,
  });
  if(controller.signal.aborted||reqSeq!==hrPiiListSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  if(!res.ok){
    if(res.error.code==='aborted')return;
    if(res.error.status===401||res.error.status===403){
      const refCode=res.error.supportRef;
      const errCode=res.error.code;
      resetHrPiiCardsState(false);
      hrPiiStatus.value='forbidden';
      hrPiiError.value=errCode==='aifina.client.scope_mismatch'?res.error.detail:HR_PII_CARDS_FORBIDDEN_MESSAGE;
      hrPiiErrorCode.value=errCode;
      hrPiiSupportRef.value=refCode;
      return;
    }
    hrPiiStatus.value='error';
    hrPiiError.value=res.error.detail;
    hrPiiErrorCode.value=res.error.code;
    hrPiiSupportRef.value=res.error.supportRef;
    return;
  }
  if(hrPiiPermVersion.value && res.data.permissionsVersion && res.data.permissionsVersion!==hrPiiPermVersion.value){
    // Permissions epoch shifted during navigation/refresh — strip any prior reveal.
    if(hrPiiSelected.value)hrPiiSelected.value=stripRevealedFields(hrPiiSelected.value);
    hrPiiNotice.value=HR_PII_CARDS_REVOKED_MESSAGE;
  }
  hrPiiPermVersion.value=res.data.permissionsVersion;
  hrPiiCanReadEmployee.value=res.data.canReadEmployee;
  hrPiiCanReadPii.value=res.data.canReadPii;
  hrPiiItems.value=mergeHrEmployeeItems(hrPiiItems.value,res.data.items,Boolean(opts.cursor));
  hrPiiComplete.value=res.data.complete;
  hrPiiNextCursor.value=res.data.nextCursor;
  hrPiiStatus.value=hrPiiItems.value.length===0?'empty':'ready';
  if(opts.requestedEmployeeId){
    await openHrPiiEmployee(opts.requestedEmployeeId,{syncRoute:false});
  }
}
async function openHrPiiEmployee(employeeId:string,opts:{revealPurpose?:string;syncRoute?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='hr_payroll')return;
  hrPiiDetailCtrl?.abort();
  const controller=new AbortController();
  hrPiiDetailCtrl=controller;
  const reqSeq=++hrPiiDetailSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  if(opts.syncRoute!==false){
    writeHrPiiCardsRoute({section:'pii_cards',employeeId,filter:hrPiiFilter.value},'push');
  }
  const res=await hrPiiClient.open({
    employeeId,
    revealPurpose:opts.revealPurpose,
    expectedOrgId:org||undefined,
    signal:controller.signal,
  });
  if(controller.signal.aborted||reqSeq!==hrPiiDetailSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  if(!res.ok){
    if(res.error.code==='aborted')return;
    if(res.error.status===401||res.error.status===403){
      const refCode=res.error.supportRef;
      const errCode=res.error.code;
      if(opts.revealPurpose && hrPiiSelected.value && errCode==='aifina.auth.permission_denied' && hrPiiStatus.value==='ready'){
        // Reveal revoked or denied: clear revealed value, history, hints, preview; return to masked card.
        hrPiiSelected.value=null;
        hrPiiItems.value=[];
        hrPiiNextCursor.value=null;
        hrPiiComplete.value=false;
        hrPiiStatus.value='forbidden';
        hrPiiError.value=HR_PII_CARDS_REVOKED_MESSAGE;
        hrPiiErrorCode.value=errCode;
        hrPiiSupportRef.value=refCode;
        hrPiiNotice.value=HR_PII_CARDS_REVEAL_DENIED_MESSAGE;
        writeHrPiiCardsRoute({section:'pii_cards',employeeId:'',filter:hrPiiFilter.value},'replace');
        return;
      }
      resetHrPiiCardsState(false);
      hrPiiStatus.value='forbidden';
      hrPiiError.value=errCode==='aifina.client.scope_mismatch'?res.error.detail:HR_PII_CARDS_FORBIDDEN_MESSAGE;
      hrPiiErrorCode.value=errCode;
      hrPiiSupportRef.value=refCode;
      return;
    }
    // Fail-closed: never leave previously revealed value on error/503.
    if(hrPiiSelected.value)hrPiiSelected.value=stripRevealedFields(hrPiiSelected.value);
    hrPiiError.value=res.error.detail;
    hrPiiErrorCode.value=res.error.code;
    hrPiiSupportRef.value=res.error.supportRef;
    return;
  }
  if(hrPiiPermVersion.value && res.data.permissionsVersion && res.data.permissionsVersion!==hrPiiPermVersion.value && opts.revealPurpose){
    hrPiiSelected.value=stripRevealedFields(res.data);
    hrPiiPermVersion.value=res.data.permissionsVersion;
    hrPiiNotice.value=HR_PII_CARDS_REVOKED_MESSAGE;
    return;
  }
  hrPiiPermVersion.value=res.data.permissionsVersion||hrPiiPermVersion.value;
  hrPiiSelected.value=res.data;
  hrPiiError.value='';
  hrPiiErrorCode.value='';
  hrPiiSupportRef.value='';
  setHrPiiFocusTarget('detail_close');
}
function closeHrPiiEmployee(){
  hrPiiDetailSeq++;
  hrPiiDetailCtrl?.abort();
  hrPiiSelected.value=null;
  writeHrPiiCardsRoute({section:'pii_cards',employeeId:'',filter:hrPiiFilter.value},'push');
  setHrPiiFocusTarget('heading');
}
function applyHrPiiFilter(nextFilter:string){
  hrPiiFilter.value=nextFilter;
  hrPiiSelected.value=null;
  writeHrPiiCardsRoute({section:'pii_cards',employeeId:'',filter:nextFilter},'replace');
  void loadHrPiiCards();
}
function openHrOrderFromPayrollBasis(orderId:string,period:string){
  if(!active.value?.navSections?.includes('hr_orders'))return;
  hrOrdersPeriod.value=period;
  writeHrOrdersRoute({section:'hr_orders',period,orderId},'push');
  section.value='hr_orders';
  setHrFocusTarget('detail_close');
  void loadHrOrders({requestedOrderId:orderId,preservePanel:hasPendingHrDraft()});
}
const cfoPnlStatus=ref<CfoMgmtPnlStatus>('idle');
const cfoPnlPeriod=ref('2026-12');
const cfoPnlSelectedDir=ref('');
const cfoPnlAllowedDirs=shallowRef<string[]>([]);
const cfoPnlRestrictedScope=ref(false);
const cfoPnlCanReadMgmt=ref(false);
const cfoPnlRevenueMinor=ref<string|null>(null);
const cfoPnlGrandTotalMinor=ref<string|null>(null);
const cfoPnlExportRef=ref<string|null>(null);
const cfoPnlExportMsg=ref('');
const cfoPnlItems=shallowRef<CfoMgmtPnlArticleRow[]>([]);
const cfoPnlSelectedArticle=shallowRef<CfoMgmtPnlArticleRow|null>(null);
const cfoPnlPanelMode=ref<CfoMgmtPnlPanelMode>('none');
const cfoPnlResponsible=ref('');
const cfoPnlComplete=ref(false);
const cfoPnlNextCursor=ref<string|null>(null);
const cfoPnlSnapshotLabel=ref('');
const cfoPnlError=ref('');
const cfoPnlSupportRef=ref('');
const cfoPnlNotice=ref('');
const cfoPnlFocusTarget=ref('');
const cfoPnlLastOpenerId=ref('');
let cfoPnlReqSeq=0;
let cfoPnlAbort:AbortController|null=null;
function setCfoPnlFocusTarget(target:string){
  cfoPnlFocusTarget.value='';
  void nextTick(()=>{
    cfoPnlFocusTarget.value=target;
  });
}
function resetCfoMgmtPnlState(clearUrl=false){
  cfoPnlAbort?.abort();
  cfoPnlAbort=null;
  cfoPnlReqSeq++;
  cfoPnlStatus.value='idle';
  cfoPnlSelectedDir.value='';
  cfoPnlAllowedDirs.value=[];
  cfoPnlRestrictedScope.value=false;
  cfoPnlCanReadMgmt.value=false;
  cfoPnlRevenueMinor.value=null;
  cfoPnlGrandTotalMinor.value=null;
  cfoPnlExportRef.value=null;
  cfoPnlExportMsg.value='';
  cfoPnlItems.value=[];
  cfoPnlSelectedArticle.value=null;
  cfoPnlPanelMode.value='none';
  cfoPnlResponsible.value='';
  cfoPnlComplete.value=false;
  cfoPnlNextCursor.value=null;
  cfoPnlSnapshotLabel.value='';
  cfoPnlError.value='';
  cfoPnlSupportRef.value='';
  cfoPnlNotice.value='';
  cfoPnlFocusTarget.value='';
  cfoPnlLastOpenerId.value='';
  if(clearUrl)writeCfoMgmtPnlRoute({section:'',period:'',directionId:'',articleId:''},'replace');
}
function clearCfoPnlViewDataOnly(){
  cfoPnlAbort?.abort();
  cfoPnlAbort=null;
  cfoPnlReqSeq++;
  cfoPnlItems.value=[];
  cfoPnlSelectedArticle.value=null;
  cfoPnlPanelMode.value='none';
  cfoPnlRevenueMinor.value=null;
  cfoPnlGrandTotalMinor.value=null;
  cfoPnlExportRef.value=null;
  cfoPnlComplete.value=false;
  cfoPnlNextCursor.value=null;
}
function normalizeCfoPnlPeriod():string {
  const fromRoute=readCfoMgmtPnlRoute().period;
  if(fromRoute && isValidPnlPeriod(fromRoute))return fromRoute;
  if(cfoPnlPeriod.value && isValidPnlPeriod(cfoPnlPeriod.value))return cfoPnlPeriod.value;
  return '2026-12';
}
async function loadCfoMgmtPnl(opts:{cursor?:string;requestedArticleId?:string}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='cfo')return;
  if(!active.value.navSections?.includes('mgmt_pnl'))return;
  if(!props.api.listCfoMgmtPnl){
    cfoPnlStatus.value='unconfigured';
    clearCfoPnlViewDataOnly();
    cfoPnlCanReadMgmt.value=false;
    cfoPnlAllowedDirs.value=[];
    cfoPnlRestrictedScope.value=false;
    cfoPnlExportMsg.value='';
    cfoPnlError.value='';
    cfoPnlSupportRef.value='';
    cfoPnlNotice.value='';
    return;
  }
  cfoPnlAbort?.abort();
  const controller=new AbortController();
  cfoPnlAbort=controller;
  const reqSeq=++cfoPnlReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value.role;
  const period=normalizeCfoPnlPeriod();
  cfoPnlPeriod.value=period;
  const dir=cfoPnlSelectedDir.value;
  const perms=activePermissionsVersion.value;
  const isAppend=Boolean(opts.cursor);
  cfoPnlStatus.value=isAppend?'loading_more':'loading';
  cfoPnlError.value='';
  cfoPnlSupportRef.value='';
  if(!isAppend){
    cfoPnlNotice.value='';
    cfoPnlSelectedArticle.value=null;
    cfoPnlPanelMode.value='none';
  }
  try{
    const resp=await props.api.listCfoMgmtPnl(
      {
        orgId:org,
        period,
        ...(dir?{directionId:dir}:{}),
        ...(opts.cursor?{cursor:opts.cursor}:{}),
        limit:25,
      },
      controller.signal,
    );
    if(controller.signal.aborted||reqSeq!==cfoPnlReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && resp.orgId && resp.orgId!==org) || resp.items.some(i=>org && i.orgId && i.orgId!==org)){
      resetCfoMgmtPnlState(true);
      rejectOrgMismatch();
      return;
    }
    if(perms && resp.permissionsVersion && resp.permissionsVersion!==perms){
      resetCfoMgmtPnlState(true);
      lockProtectedView(CFO_MGMT_PNL_REVOKED_MESSAGE,{isAuth:true,awaitResume:false,clearChoices:true,preserveReceipt:true});
      return;
    }
    cfoPnlCanReadMgmt.value=resp.canReadMgmt;
    cfoPnlResponsible.value=resp.responsible??'';
    cfoPnlSnapshotLabel.value=resp.snapshotLabel??'';
    if(!resp.canReadMgmt){
      clearCfoPnlViewDataOnly();
      cfoPnlStatus.value='forbidden';
      cfoPnlError.value=CFO_MGMT_PNL_FORBIDDEN_MESSAGE;
      return;
    }
    const hadExport=Boolean(cfoPnlExportRef.value);
    const allowed=new Set(resp.allowedDirectionIds);
    cfoPnlAllowedDirs.value=[...resp.allowedDirectionIds];
    cfoPnlRestrictedScope.value=resp.restrictedScope;
    // Narrowing scope drops grand totals, revenue, and previous export handles immediately (Z193).
    if(resp.restrictedScope){
      cfoPnlRevenueMinor.value=null;
      cfoPnlGrandTotalMinor.value=null;
      cfoPnlExportRef.value=null;
      cfoPnlExportMsg.value=(hadExport || resp.exportRef)?CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE:'';
    } else {
      cfoPnlRevenueMinor.value=resp.complete?(resp.revenueRubMinor??null):null;
      cfoPnlGrandTotalMinor.value=resp.complete?(resp.grandTotalRubMinor??null):null;
      cfoPnlExportRef.value=resp.exportRef??null;
      cfoPnlExportMsg.value='';
    }
    const safeRows=resp.items.filter(r=>allowed.size===0||allowed.has(r.directionId));
    const merged=isAppend?mergePnlArticles(cfoPnlItems.value,safeRows):[...safeRows];
    cfoPnlItems.value=merged;
    cfoPnlComplete.value=resp.complete;
    cfoPnlNextCursor.value=resp.nextCursor??null;
    const filtered=dir?merged.filter(i=>i.directionId===dir):merged;
    cfoPnlStatus.value=filtered.length===0?'empty':'ok';
    const wantId=opts.requestedArticleId??'';
    if(wantId){
      const match=merged.find(i=>i.articleId===wantId && (!dir || i.directionId===dir));
      if(match){
        cfoPnlSelectedArticle.value=match;
        cfoPnlLastOpenerId.value=match.articleId;
        cfoPnlPanelMode.value='detail';
        setCfoPnlFocusTarget('detail_close');
      } else if(resp.complete){
        cfoPnlSelectedArticle.value=null;
        cfoPnlPanelMode.value='none';
        cfoPnlNotice.value=CFO_MGMT_PNL_MISSING_TARGET_MESSAGE;
        writeCfoMgmtPnlRoute({articleId:''},'replace');
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==cfoPnlReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    const isHttp=e instanceof PersonaProblem;
    clearCfoPnlViewDataOnly();
    cfoPnlSupportRef.value=isHttp?safeOpaqueRef(e.requestId??''):'';
    if(isAuthFailure(e)){
      cfoPnlCanReadMgmt.value=false;
      cfoPnlStatus.value='forbidden';
      cfoPnlError.value=CFO_MGMT_PNL_FORBIDDEN_MESSAGE;
    } else {
      cfoPnlStatus.value='error';
      cfoPnlError.value='Не удалось загрузить управленческий отчёт.';
    }
  }
}
function selectCfoPnlPeriodAndDir(period:string,dirId:string){
  cfoPnlPeriod.value=period;
  cfoPnlSelectedDir.value=dirId;
  writeCfoMgmtPnlRoute({section:'mgmt_pnl',period,directionId:dirId,articleId:''},'push');
  void loadCfoMgmtPnl();
}
function resetCfoPnlFilterAndReload(){
  cfoPnlSelectedDir.value='';
  cfoPnlNotice.value='';
  writeCfoMgmtPnlRoute({section:'mgmt_pnl',period:cfoPnlPeriod.value,directionId:'',articleId:''},'replace');
  void loadCfoMgmtPnl();
}
function openCfoPnlArticle(articleId:string){
  const row=cfoPnlItems.value.find(i=>i.articleId===articleId);
  if(!row||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  cfoPnlSelectedArticle.value=row;
  cfoPnlLastOpenerId.value=row.articleId;
  cfoPnlPanelMode.value='detail';
  cfoPnlNotice.value='';
  writeCfoMgmtPnlRoute({section:'mgmt_pnl',period:cfoPnlPeriod.value,directionId:cfoPnlSelectedDir.value||row.directionId,articleId:row.articleId},'push');
  setCfoPnlFocusTarget('detail_close');
}
function closeCfoPnlDetail(){
  const backId=cfoPnlLastOpenerId.value;
  cfoPnlSelectedArticle.value=null;
  cfoPnlPanelMode.value='none';
  writeCfoMgmtPnlRoute({section:'mgmt_pnl',articleId:''},'replace');
  setCfoPnlFocusTarget(backId?`row:${backId}`:'open_article');
}
async function requestCfoPnlExport(){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||active.value?.role!=='cfo')return;
  if(cfoPnlRestrictedScope.value || !cfoPnlExportRef.value){
    cfoPnlExportMsg.value=CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE;
    return;
  }
  if(!props.api.requestCfoMgmtPnlExport)return;
  try{
    await props.api.requestCfoMgmtPnlExport({orgId:activeOrg.value,exportRef:cfoPnlExportRef.value});
    cfoPnlExportMsg.value='Выгрузка готова.';
  }catch(e){
    if(isAuthFailure(e)){
      cfoPnlExportRef.value=null;
      cfoPnlExportMsg.value=CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE;
    } else {
      cfoPnlExportMsg.value='Не удалось получить выгрузку.';
    }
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

const wmsStkStatus=ref<StocktakePanelStatus>('idle');
const wmsStkFilter=ref('');
const wmsStkWarehouseFilter=ref('');
const wmsStkItems=ref<StocktakeRecord[]>([]);
const wmsStkSelected=ref<StocktakeRecord|null>(null);
const wmsStkComplete=ref(false);
const wmsStkNextCursor=ref<string|null>(null);
const wmsStkCanRecord=ref(false);
const wmsStkCanApprove=ref(false);
const wmsStkPending=ref<StocktakePendingAction|null>(null);
const wmsStkError=ref('');
const wmsStkSupportRef=ref('');
const wmsStkNotice=ref('');
const wmsStkFocusTarget=ref<StocktakeFocusTarget|''>('');
let wmsStkReqSeq=0;
const stocktakeClient=createStocktakeHttpClient();
function setWmsStkFocusTarget(t:StocktakeFocusTarget|''){
  wmsStkFocusTarget.value='';
  void nextTick(()=>{wmsStkFocusTarget.value=t;});
}
function nextStocktakeKey(action:string,id:string):string{
  return `stk_${action}_${id}_${Date.now()}_${Math.random().toString(36).slice(2,8)}`;
}
function resetWarehouseStocktakesState(clearPending=false){
  wmsStkReqSeq++;
  wmsStkStatus.value='idle';
  wmsStkItems.value=[];
  wmsStkSelected.value=null;
  wmsStkComplete.value=false;
  wmsStkNextCursor.value=null;
  wmsStkCanRecord.value=false;
  wmsStkCanApprove.value=false;
  wmsStkError.value='';
  wmsStkSupportRef.value='';
  wmsStkNotice.value='';
  wmsStkFocusTarget.value='';
  if(clearPending){
    wmsStkPending.value=null;
    wmsStkFilter.value='';
    wmsStkWarehouseFilter.value='';
  }
}
function syncStocktakeAbilities(){
  const abilities=(active.value as {abilities?:readonly string[]}|null)?.abilities??[];
  wmsStkCanRecord.value=abilities.includes('inventory.stocktake.record');
  wmsStkCanApprove.value=abilities.includes('inventory.stocktake.approve_writeoff');
}
async function loadWarehouseStocktakes(opts:{cursor?:string;resetSelected?:boolean;requestedStocktakeId?:string}={}){
  const reqSeq=++wmsStkReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  syncStocktakeAbilities();
  wmsStkStatus.value='loading';
  wmsStkError.value='';
  wmsStkSupportRef.value='';
  const res=await stocktakeClient.list({
    status:wmsStkFilter.value||undefined,
    warehouseId:wmsStkWarehouseFilter.value||undefined,
    cursor:opts.cursor,
    expectedOrgId:org||undefined,
  });
  if(reqSeq!==wmsStkReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  if(!res.ok){
    if(res.error.status===401||res.error.status===403){
      wmsStkItems.value=[];
      wmsStkSelected.value=null;
      wmsStkPending.value=null;
      wmsStkStatus.value='forbidden';
      wmsStkError.value=res.error.detail||WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE;
      wmsStkSupportRef.value=res.error.supportRef;
      return;
    }
    wmsStkStatus.value='error';
    wmsStkError.value=res.error.detail;
    wmsStkSupportRef.value=res.error.supportRef;
    return;
  }
  const merged=opts.cursor?[...wmsStkItems.value,...res.data.items]:res.data.items;
  const byId=new Map<string,StocktakeRecord>();
  for(const row of merged)byId.set(row.stocktakeId,row);
  wmsStkItems.value=Array.from(byId.values());
  wmsStkComplete.value=res.data.complete;
  wmsStkNextCursor.value=res.data.nextCursor;
  wmsStkStatus.value=wmsStkItems.value.length===0?'empty':'ready';
  if(opts.requestedStocktakeId){
    await selectWarehouseStocktake(opts.requestedStocktakeId,{syncRoute:false});
  } else if(opts.resetSelected!==false && wmsStkSelected.value){
    wmsStkSelected.value=byId.get(wmsStkSelected.value.stocktakeId)??null;
  }
}
async function selectWarehouseStocktake(stocktakeId:string,opts:{syncRoute?:boolean}={}){
  const reqSeq=++wmsStkReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  if(opts.syncRoute!==false){
    writeWarehouseStocktakesRoute({section:'stocktakes',status:wmsStkFilter.value,warehouseId:wmsStkWarehouseFilter.value,stocktakeId},'push');
  }
  const res=await stocktakeClient.get(stocktakeId,org||undefined);
  if(reqSeq!==wmsStkReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  if(!res.ok){
    if(res.error.status===401||res.error.status===403){
      wmsStkItems.value=[];
      wmsStkSelected.value=null;
      wmsStkPending.value=null;
      wmsStkStatus.value='forbidden';
      wmsStkError.value=res.error.detail||WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE;
      wmsStkSupportRef.value=res.error.supportRef;
      return;
    }
    wmsStkError.value=res.error.detail;
    wmsStkSupportRef.value=res.error.supportRef;
    return;
  }
  wmsStkSelected.value=res.data;
  setWmsStkFocusTarget('detail_close');
}
function closeWarehouseStocktake(){
  wmsStkSelected.value=null;
  writeWarehouseStocktakesRoute({section:'stocktakes',status:wmsStkFilter.value,warehouseId:wmsStkWarehouseFilter.value,stocktakeId:''},'push');
  setWmsStkFocusTarget('heading');
}
async function runStocktakeMutation(action:StocktakePendingAction){
  const reqSeq=++wmsStkReqSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  wmsStkNotice.value='';
  wmsStkError.value='';
  wmsStkSupportRef.value='';
  const res=action.action==='record'
    ? await stocktakeClient.record(action.stocktakeId,String(action.payload.rawQtyMicro??''),action.idempotencyKey)
    : action.action==='return'
      ? await stocktakeClient.returnSheet(action.stocktakeId,String(action.payload.reason??''),action.idempotencyKey)
      : action.action==='approve'
        ? await stocktakeClient.approve(action.stocktakeId,action.idempotencyKey)
        : await stocktakeClient.open(action.payload,action.idempotencyKey);
  if(reqSeq!==wmsStkReqSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  if(!res.ok){
    if(res.error.unknownOutcome){
      wmsStkPending.value=action;
    } else if(res.error.status===401||res.error.status===403){
      if(res.error.code!=='aifina.auth.sod_conflict'){
        wmsStkItems.value=[];
        wmsStkSelected.value=null;
        wmsStkPending.value=null;
        wmsStkStatus.value='forbidden';
      }
    }
    wmsStkError.value=res.error.detail;
    wmsStkSupportRef.value=res.error.supportRef;
    return;
  }
  wmsStkPending.value=null;
  wmsStkNotice.value=res.idempotencyReplayed?'Повтор подтверждён по прежней квитанции.':'Операция сохранена.';
  await loadWarehouseStocktakes({resetSelected:false});
  if(seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
  await selectWarehouseStocktake(res.data.aggregateId);
}
async function recordWarehouseStocktake(stocktakeId:string,rawQtyMicro:string){
  await runStocktakeMutation({
    action:'record',
    stocktakeId,
    idempotencyKey:nextStocktakeKey('record',stocktakeId),
    payload:{stocktakeId,rawQtyMicro},
  });
}
async function openWarehouseStocktakeRevision(previousStocktakeId:string){
  const prev=wmsStkItems.value.find(i=>i.stocktakeId===previousStocktakeId)??wmsStkSelected.value;
  if(!prev)return;
  await runStocktakeMutation({
    action:'open_v2',
    stocktakeId:previousStocktakeId,
    idempotencyKey:nextStocktakeKey('open_v2',previousStocktakeId),
    payload:{
      warehouseId:prev.warehouseId,
      itemVariantId:prev.itemVariantId,
      custody:prev.custody,
      commission:prev.commission,
      previousStocktakeId,
    },
  });
}
async function returnWarehouseStocktake(stocktakeId:string,reason:string){
  await runStocktakeMutation({
    action:'return',
    stocktakeId,
    idempotencyKey:nextStocktakeKey('return',stocktakeId),
    payload:{stocktakeId,reason},
  });
}
async function approveWarehouseStocktake(stocktakeId:string){
  await runStocktakeMutation({
    action:'approve',
    stocktakeId,
    idempotencyKey:nextStocktakeKey('approve',stocktakeId),
    payload:{stocktakeId},
  });
}
async function checkPendingWarehouseStocktake(){
  if(!wmsStkPending.value)return;
  await selectWarehouseStocktake(wmsStkPending.value.stocktakeId);
}
async function retryPendingWarehouseStocktake(){
  if(!wmsStkPending.value)return;
  await runStocktakeMutation(wmsStkPending.value);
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
function currentDirectionScope():string {
  return canonicalDirectionScope(
    readMetaString(page.value,['directionScope','direction_scope','visibleDirectionIds','directionId','direction_id'])
    || readMetaString(active.value,['directionScope','direction_scope','visibleDirectionIds','directionId','direction_id'])
    || (active.value?.role==='warehouse_marketplace'?wmsDirectionId.value:''),
  );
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
  const expectedDir=currentDirectionScope()||(cursorOverride?canonicalDirectionScope(paletteScope.value?.directionScope??''):'');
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
    if(res.status!=='legacy_limited' && res.status!=='forbidden'){
      const scopeCheck=checkSearchScope(res.scope,{
        orgId:org,
        role,
        permissionsVersion:perms,
        directionScope:expectedDir,
      });
      if(scopeCheck!=='ok'){
        paletteItems.value=[];
        paletteNextCursor.value=null;
        paletteSelectedKey.value='';
        paletteScope.value=null;
        paletteStatus.value='error';
        paletteError.value=scopeCheck==='missing'
          ? 'Ответ поиска не содержит подтверждённую область.'
          : 'Область ответа поиска не совпадает с текущим контекстом. Начните поиск заново.';
        paletteFocusTargetKey.value='';
        return;
      }
      paletteScope.value=res.scope;
    } else if(res.scope){
      paletteScope.value=res.scope;
    }
    if(res.status==='forbidden'){
      paletteQuery.value='';
      paletteItems.value=[];
      paletteNextCursor.value=null;
      paletteSelectedKey.value='';
      paletteScope.value=null;
      paletteStatus.value='forbidden';
      paletteError.value='Поиск недоступен для текущей роли или срока назначения.';
      return;
    }
    const allowed=res.items.filter(item=>isSearchTargetAllowed(item,{
      activeOrg:org,
      activeRole:role,
      allowedRoles,
      allowedSections,
      activeDirectionScope:expectedDir||canonicalDirectionScope(res.scope?.directionScope??''),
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
    activeDirectionScope:currentDirectionScope()||canonicalDirectionScope(paletteScope.value?.directionScope??''),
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
          && (!item.screenId || c.schema.schemaId===item.screenId)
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
      paletteStatus.value='error';
      paletteError.value='Обработчик команды модуля недоступен в текущем окне.';
      paletteFocusTargetKey.value='';
      return;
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
    if(role==='chief_accountant'||role==='primary_accountant')chief.value=fresh;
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
  clearAllSeatSessionsStores();
  if(opts.preserveReceipt===false){
    savedTargetsCtrl.clearResolved(true);
    bumpSavedTargets();
    reset(true);
  } else {
    savedTargetsCtrl.clearResolved(false);
    bumpSavedTargets();
    resetGlobalPalette(true);
    resetAdminRolesState(true);
    resetAdminPluginsState(true);
    resetAdminStudioState(true);
    resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
    resetInstancePluginsState(true);
    resetWarehouseStockState(true);
    resetWarehouseSellersState(true);
    resetWarehouseStocktakesState(true);
    resetHrOrdersState(true);
    resetHrTimesheetsState(true);
    resetHrPayrollRunsState(true);
    resetHrPiiCardsState(true);
    resetCfoMgmtPnlState(true);
    resetMonthCloseState(true);
    bankImport.reset(true);
    partiesSection.reset(true);
    paymentHandoff.reset(true);
    holdingCtrl.handleSessionExpired();
    deferralCtrl.setScope({...buildDeferralScope(),permissions:{...buildDeferralScope().permissions,canViewDay:false,canRequestDeferral:false,canDecideDeferral:false,basisAccessible:false}},{preservePendingSameOrg:true});
    planFactCtrl.setScope({...buildPlanFactScope(),canRead:false,canPublish:false});
    whatIfCtrl.setScope({...buildWhatIfScope(),canRead:false});
    edoHistoryCtrl.switchScope({...buildEdoHistoryScope(),sessionExpired:true,canRead:false,canReply:false});
    ocrMatchCtrl.expireSession();
    ukepCtrl.expireSession();
    taxFilingCtrl.switchScope({...buildTaxFilingScope(),sessionExpired:true,canRead:false,canExport:false,canSign:false,canSubmit:false,canReadArchive:false},{preservePendingSameIdentity:true});
    ruleUpdateCtrl.setActor(buildRuleUpdateActor());
    batchPostingCtrl.expireSession();
    batchPostingOpen.value=false;
    bulkDecisionCtrl.switchScope({...buildBulkDecisionScope(),sessionExpired:true,canRead:false,canAccept:false,canEnqueue:false});
    bulkDecisionOpen.value=false;
    resetFinBridgeState(true);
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
  activeFieldError.value=null;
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
  const nowMs=nowEpochMs()+(serverOffsetMs.value??0);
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
const ownerBasisDoc=shallowRef<Draft|null>(null);
const ownerBasisDenied=ref('');
const ownerBasisSupportRef=ref('');
const ownerBasisMissingNotice=ref('');
const ownerBasisOriginSignalId=ref('');
let ownerBasisSeq=0;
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
const cashExpectedPolicyEpoch=ref<number|null>(null);
const cashAsOfDay=ref('');
const cashHorizonDays=ref<30|90>(30);
const cashCurrency=ref('');
const cashDayKind=ref<CashDayKind|''>('');
const cashOriginSignalId=ref('');
const cashPanelState=shallowRef<CashDayPanelState>({kind:'idle'});
const cashReconciliationBasis=shallowRef<CashReconciliationBasis|null>(null);
const cashLastConfirmedVersion=ref('');
const cashAccessRequestedMessage=ref('');
let cashRequestSeq=0;
const cashBasisState=shallowRef<CashBasisAccessState|null>(null);
let cashBasisSeq=0;
let cashBasisAbort:AbortController|null=null;
const ownerBankGuideOpen=ref(false);
let ownerBankGuideTriggerEl:HTMLElement|null=null;
const taxDeadlineState=shallowRef<TaxDeadlinePanelState>({kind:'idle'});
const taxBasisState=shallowRef<TaxDeadlineBasisState>({kind:'idle'});
const taxCalendarGuideOpen=ref(false);
let taxCalendarGuideTriggerEl:HTMLElement|null=null;
let taxRequestSeq=0;
let taxBasisSeq=0;
let taxBasisItemsAccum:TaxDeadlineBasisItem[]=[];
let taxDeadlineTriggerEl:HTMLElement|null=null;
const dayCompState=shallowRef<CashDayCompositionStatus|null>(null);
let dayCompSeq=0;
let dayCompContext:{snapshotId:string;asOfDay:string;horizonDays:30|90;currency:CurrencyCode;day:string;policyEpoch:number|null;endOffset:number;items:ForecastTraceEntry[];rowCount:number}|null=null;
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
  reopenUnsaved?:(focus?:boolean)=>void;
  discardUnsaved?:()=>void;
  focusLineField?:(field:string)=>boolean;
}|null>(null);
const pendingRoleSwitch=shallowRef<{
  destination:Destination;
  activate:boolean;
  triggerEl:HTMLElement|null;
  rollbackUrl?:string;
  reopenUnsaved?:boolean;
  fromPopState?:boolean;
}|null>(null);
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
  revision?:number;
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
let rolePopStateSeq=0;
let initialRole='';
let lastCommittedRoleUrl='';
let selectController:AbortController|null=null;
function currentLocationUrl():string {
  if(typeof window==='undefined')return '/';
  return `${window.location.pathname}${window.location.search}${window.location.hash}`;
}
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
  writeHrOrdersRoute({period:'',employeeId:'',contractId:'',orderId:''},'replace');
  writeHrTimesheetsRoute({period:'',departmentId:'',rowId:''},'replace');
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
const supportCtrl=new SupportCodeRecoveryController();
const supportRev=ref(0);
type WorkbenchFieldError={
  docId:string;
  lineId:string;
  lineIndex:number;
  field:string;
  message:string;
  confirmed:boolean;
  orgId:string;
  role:string;
};
const activeFieldError=ref<WorkbenchFieldError|null>(null);
const scopedFieldError=computed<WorkbenchFieldError|null>(()=>{
  const fe=activeFieldError.value;
  if(!fe || !fe.confirmed || mismatch.value || errorIsAuth.value || protectedViewLocked.value)return null;
  if(fe.orgId!==activeOrg.value || fe.role!==(active.value?.role??''))return null;
  return fe;
});
function onWorkbenchFieldError(info:{docId:string;lineId:string;lineIndex:number;field:string;message:string;confirmed:boolean}|null){
  if(!info){
    activeFieldError.value=null;
    return;
  }
  activeFieldError.value={
    ...info,
    orgId:activeOrg.value,
    role:active.value?.role??'',
  };
}
const helpContextState=computed<OfflineHelpState>(()=>{
  if(errorIsAuth.value)return 'forbidden';
  if(lastAction.value?.status==='uncertain' || currentSaveAttempt.value?.status==='uncertain')return 'unknown_outcome';
  if(!page.value || !active.value)return 'pre_menu';
  if(scopedFieldError.value)return 'field_error';
  if(active.value.role==='chief_accountant' && entry.value){
    return 'ready';
  }
  if(active.value.role==='owner' && (ownerActiveKey.value==='cash' || section.value==='statements' || section.value==='bank_statements')){
    return 'empty';
  }
  if(page.value.queueEmptyConfirmed || (Array.isArray(page.value.drafts) && page.value.drafts.length===0 && !page.value.nextCursor)){
    return 'empty';
  }
  return 'generic';
});
const contextualHelp=computed<OfflineHelpResolution>(()=>{
  const state=helpContextState.value;
  const fe=scopedFieldError.value;
  const screenId=state==='pre_menu'
    ? 'app.launch_gate'
    : (state==='field_error' && fe
      ? (active.value?.screenKey??'studio.chief_workbench')
      : (state==='ready' && active.value?.role==='chief_accountant' ? 'studio.journal' : (active.value?.screenKey??'*')));
  const role=state==='pre_menu'?'*':(active.value?.role??'*');
  return resolveOfflineHelp({
    screenId,
    role,
    state,
    field:state==='field_error' && fe ? fe.field : null,
    confirmedFailure:state==='field_error' && Boolean(fe?.confirmed),
  });
});
const supportDraft=computed(()=>{
  const phase=!page.value || !active.value
    ? 'pre_menu'
    : (lastAction.value?.status==='uncertain' ? 'post_submit_unknown' : 'workspace');
  const errorClass=errorIsAuth.value
    ? 'auth_denied'
    : (lastAction.value?.status==='uncertain' ? 'unknown_outcome' : (error.value ? 'request_failed' : 'none'));
  return buildSanitizedSupportReport({
    code:errorSupportRef.value||lastAction.value?.supportRef||'unavailable',
    phase,
    version:`help-v${OFFLINE_HELP_VERSION}`,
    errorClass,
  });
});
const supportClipboardPreview=computed(()=>formatSupportClipboardText(supportDraft.value));
const supportCopyNotice=computed(()=>{
  void supportRev.value;
  return supportCtrl.notice;
});
async function copySupportCode(){
  supportCtrl.prepareReport({
    code:supportDraft.value.code,
    phase:supportDraft.value.phase,
    version:supportDraft.value.version,
    errorClass:supportDraft.value.errorClass,
  });
  await supportCtrl.copyPreparedReport(async text=>{
    if(typeof navigator!=='undefined' && navigator.clipboard?.writeText){
      await navigator.clipboard.writeText(text);
      return;
    }
    throw new Error('clipboard_unavailable');
  });
  supportRev.value=supportCtrl.revision;
}
function runHelpCommand(){
  const cmd=contextualHelp.value.command;
  if(!cmd || !cmd.readOnly || errorIsAuth.value || protectedViewLocked.value || mismatch.value)return;
  if(cmd.actionId==='field.focus'){
    const target=scopedFieldError.value?.field ?? contextualHelp.value.returnTo.targetField ?? '';
    helpOpen.value=false;
    if(target && workbenchRef.value?.focusLineField?.(target))return;
    void nextTick(()=>{
      const fallbackEl=shellRoot.value?.querySelector<HTMLElement>('[data-af-line-issue="true"], [data-af-dim-select], [data-af-line-id]');
      fallbackEl?.focus();
    });
    return;
  }
  if(cmd.actionId==='correction.preview' && entry.value){
    helpOpen.value=false;
    open('reverse');
    return;
  }
  if(cmd.actionId==='view.refresh'){
    helpOpen.value=false;
    reload.value++;
  }
}
const lastActionsByScope=ref<Record<string,LastActionState>>({});
const currentActionScopeKey=computed(()=>`${activeOrg.value||'default'}::${active.value?.role||attemptedRole.value||'default'}`);
const lastAction=computed<LastActionState|null>({
  get:()=>mismatch.value||errorIsAuth.value||protectedViewLocked.value?null:(lastActionsByScope.value[currentActionScopeKey.value]??null),
  set:next=>{
    const key=currentActionScopeKey.value;
    if(next===null){
      if(!(key in lastActionsByScope.value))return;
      const copy={...lastActionsByScope.value};
      delete copy[key];
      lastActionsByScope.value=copy;
      return;
    }
    lastActionsByScope.value={...lastActionsByScope.value,[key]:next};
  },
});
const helpToggle=ref<HTMLButtonElement>(),errorHelpToggle=ref<HTMLButtonElement>();
const lastActionStatusLabel=computed(()=>{
  const act=lastAction.value;
  if(act?.status==='committed'){
    if(act.journalReadStatus==='forbidden')return 'Подтверждено · нет доступа к журналу';
    if(act.journalReadStatus==='unavailable')return 'Подтверждено · журнал недоступен';
    if(act.journalReadStatus==='not_found')return 'Подтверждено · проводки обновляются';
    return 'Подтверждено';
  }
  if(act?.status==='rejected')return 'Отклонено';
  return 'Проверяем результат';
});
const lastActionSummary=computed(()=>{
  const act=lastAction.value;
  if(!act)return '';
  const parts=[`Последнее действие · ${act.goal}`,lastActionStatusLabel.value,act.attemptKey];
  if(act.receiptRef)parts.push(act.receiptRef);
  if(act.journalPostingGroupId)parts.push(`группа ${act.journalPostingGroupId}`);
  if(act.journalEntries && act.journalEntries.length>0){
    parts.push(act.journalEntries.map(e=>e.bookCode?`${e.bookCode}:${e.journalEntryId}`:e.journalEntryId).join(', '));
  } else if(act.journalEntryId){
    parts.push(act.journalEntryId);
  }
  if(act.journalRequestId)parts.push(`Код обращения (журнал): ${act.journalRequestId}`);
  if(act.supportRef)parts.push(`Код обращения: ${act.supportRef}`);
  if(act.status==='uncertain' && act.note.includes('службу поддержки'))parts.push(act.note);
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
  return 'Режим · Сеть. Локальная база доступна только в настольном и мобильном клиенте; справка открыта без сети.';
});
const canReconcileLastAction=computed(()=>Boolean(
  lastAction.value?.status==='uncertain'
  && !mismatch.value
  && !errorIsAuth.value,
));
const canRetryJournalReadLastAction=computed(()=>Boolean(
  lastAction.value?.status==='committed'
  && lastAction.value.journalReadStatus==='unavailable'
  && !mismatch.value
  && !errorIsAuth.value
  && props.api.readJournalGroup,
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
    || (!error.value && (canReconcileLastAction.value || canRetryJournalReadLastAction.value))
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
const missingRequestedDoc=ref(false);
const lastAttemptedRoute=ref('');
const form=ref<InstanceType<typeof AfFormRenderer>>();
const session=shallowRef<AbortController>();
const dialog=ref<HTMLDialogElement>(),signing=ref(false),signed=ref(false);
const schema=computed(()=>page.value?.screen.document.schemaJson);
const sections=computed(()=>active.value?.navSections?.slice(0,8)??[]);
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
  if((active.value?.role==='chief_accountant'||active.value?.role==='primary_accountant') && workbenchRef.value?.hasUnsaved?.()){
    return true;
  }
  return hasDirtyApprovalDraft();
}
function clearRoleDraftEdits(){
  if(active.value?.role==='chief_accountant'||active.value?.role==='primary_accountant'){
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
  if(!pending)return;
  if(pending.rollbackUrl && typeof window!=='undefined'){
    window.history.replaceState(window.history.state,'',pending.rollbackUrl);
    lastCommittedRoleUrl=pending.rollbackUrl;
  }
  if(pending.reopenUnsaved){
    workbenchRef.value?.reopenUnsaved?.(true);
    return;
  }
  if(pending.triggerEl){
    void nextTick(()=>scrollAndFocus(pending.triggerEl));
  }
}
async function rereadCurrentRoleScreen(
  seq:number,
  org:string,
  role:string,
  screenKey:string,
  expected:{docId:string;orgId:string;revision?:number|undefined;receiptRef?:string|undefined;idempotencyKey?:string|undefined},
  signal:AbortSignal,
):Promise<boolean>{
  if(!expected.docId)return false;
  try{
    const fresh=await props.api.screen(screenKey,'='+expected.docId,signal);
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return false;
    if(!matchesExpectedOrg(org,fresh)){
      rejectOrgMismatch();
      return false;
    }
    const matched=fresh.drafts?.find(d=>d.id===expected.docId);
    if(!matched)return false;
    if(expected.orgId && matched.orgId && matched.orgId!==expected.orgId){
      rejectOrgMismatch();
      return false;
    }
    if(expected.revision!==undefined && expected.revision>0 && matched.revision!==expected.revision){
      return false;
    }
    if(expected.idempotencyKey && matched.idempotencyKey && matched.idempotencyKey!==expected.idempotencyKey){
      return false;
    }
    page.value=fresh;
    if(role==='chief_accountant'||role==='primary_accountant')chief.value=fresh;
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
  const screenDir=readMetaString(page.value,['directionId','direction_id'])||readMetaString(active.value,['directionId','direction_id']);
  const saveInput:DraftSaveInput={
    ...draft,
    ...(existing?.docId?{docId:existing.docId}:{}),
    ...(org?{orgId:org}:{}),
    ...(screenDir?{directionId:screenDir}:{}),
  };
  saveBeforeSwitchBusy.value=true;
  currentSaveAttempt.value={
    idempotencyKey,
    status:'pending',
    docId:existing?.docId??'',
    ...(existing?.revision!==undefined?{revision:existing.revision}:{}),
    receiptRef:'',
    rereadVerified:false,
    note:'Сохраняем черновик…',
    supportRef:'',
  };
  try{
    const ack=await saveFn(saveInput,idempotencyKey,signal);
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || currentRole!==(active.value?.role??''))return;
    if(org && ack.orgId && ack.orgId!==org){
      rejectOrgMismatch();
      return;
    }
    const receiptRef=safeRef(ack.cmdReceiptId);
    const docId=safeRef(ack.aggregateId);
    if(!docId || !receiptRef || (existing?.docId && docId!==existing.docId)){
      currentSaveAttempt.value={
        idempotencyKey,
        status:'uncertain',
        docId:existing?.docId||docId,
        ...(ack.revision!==undefined?{revision:ack.revision}:{}),
        receiptRef,
        rereadVerified:false,
        note:'Получена неполная или несовпадающая квитанция сохранения. Сверьте результат перед повтором.',
        supportRef:'',
      };
      return;
    }
    try{
      const verified=await rereadCurrentRoleScreen(
        seq,
        org,
        currentRole,
        currentScreenKey,
        {docId,orgId:org,revision:ack.revision,receiptRef,idempotencyKey},
        signal,
      );
      if(!verified){
        if(!errorIsAuth.value && !mismatch.value){
          currentSaveAttempt.value={
            idempotencyKey,
            status:'uncertain',
            docId,
            ...(ack.revision!==undefined?{revision:ack.revision}:{}),
            receiptRef,
            rereadVerified:false,
            note:'Сохранение подтверждено квитанцией, но повторное чтение не подтвердило документ и версию. Сверьте квитанцию без повтора.',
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
        ...(ack.revision!==undefined?{revision:ack.revision}:{}),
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
    await select(pending.destination,pending.activate,true,!pending.fromPopState);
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
        ...(existing?.revision!==undefined?{revision:existing.revision}:{}),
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
        ...(existing?.revision!==undefined?{revision:existing.revision}:{}),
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
      outcome=await props.api.reconcilePost(saveAttempt.docId,saveAttempt.revision??0,saveAttempt.idempotencyKey,signal);
    } else {
      outcome={outcome:'unknown',reason:'Сверка квитанции недоступна. Повтор отправки остаётся заблокированным.'};
    }
    if(signal.aborted || seq!==scopeSeq.value || org!==activeOrg.value || currentRole!==(active.value?.role??''))return;
    if(outcome.outcome==='posted'){
      const outcomeOrg=outcome.orgId??outcome.draft?.orgId??'';
      if(org && outcomeOrg && outcomeOrg!==org){
        rejectOrgMismatch();
        return;
      }
      const rawOutcomeReceipt=outcome.cmdReceiptId?safeRef(outcome.cmdReceiptId):'';
      if(saveAttempt.receiptRef && rawOutcomeReceipt && rawOutcomeReceipt!==saveAttempt.receiptRef){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          note:'Квитанция сверки не совпадает с исходной квитанцией сохранения. Повтор заблокирован.',
        };
        return;
      }
      const receiptRef=rawOutcomeReceipt||saveAttempt.receiptRef;
      const outcomeDocId=safeRef(outcome.docId||outcome.draft?.id||'');
      if(saveAttempt.docId && outcomeDocId && outcomeDocId!==saveAttempt.docId){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          note:'Сверка вернула другой документ. Повтор заблокирован.',
        };
        return;
      }
      const verifiedDocId=outcomeDocId||saveAttempt.docId;
      const expectedRevision=outcome.revision??outcome.draft?.revision??saveAttempt.revision;
      if(saveAttempt.revision!==undefined && saveAttempt.revision>0 && expectedRevision!==undefined && expectedRevision!==saveAttempt.revision){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          note:'Версия документа в квитанции не совпадает с исходной попыткой. Повтор заблокирован.',
        };
        return;
      }
      if(!receiptRef || !verifiedDocId || !currentScreenKey){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          ...(verifiedDocId?{docId:verifiedDocId}:{}),
          ...(receiptRef?{receiptRef}:{}),
          note:'Квитанция не содержит идентификатор документа или подтверждение операции. Повтор заблокирован.',
        };
        return;
      }
      const verified=await rereadCurrentRoleScreen(
        seq,
        org,
        currentRole,
        currentScreenKey,
        {docId:verifiedDocId,orgId:org,revision:expectedRevision,receiptRef,idempotencyKey:saveAttempt.idempotencyKey},
        signal,
      ).catch(()=>false);
      if(errorIsAuth.value || mismatch.value)return;
      if(!verified){
        currentSaveAttempt.value={
          ...saveAttempt,
          status:'uncertain',
          docId:verifiedDocId,
          ...(expectedRevision!==undefined?{revision:expectedRevision}:{}),
          receiptRef,
          note:'Квитанция получена, но повторное чтение не подтвердило документ и версию. Повтор заблокирован.',
        };
        return;
      }
      const pending=pendingRoleSwitch.value;
      currentSaveAttempt.value=null;
      clearRoleDraftEdits();
      pendingRoleSwitch.value=null;
      if(pending)await select(pending.destination,pending.activate,true,!pending.fromPopState);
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
  await select(pending.destination,pending.activate,true,!pending.fromPopState);
}
function formatApprovalMoney(raw:unknown):string {
  try{return formatMoneyMinor(raw as {minor:string;currency:string});}
  catch{return '';}
}
const report=computed(()=>['reports','trial_balance'].includes(section.value));
const chiefTaxesActive=computed(()=>
  active.value?.role==='chief_accountant'
  && section.value==='taxes'
  && Boolean(active.value?.navSections?.includes('taxes')));
const monthCloseActive=computed(()=>section.value==='close' && Boolean(active.value?.navSections?.includes('close')));
const bankStatementsActive=computed(()=>Boolean(
  active.value
  && active.value.role!=='owner'
  && (section.value==='statements' || section.value==='bank_statements')
  && active.value.navSections?.some(s=>s==='statements'||s==='bank_statements'),
));
const partiesActive=computed(()=>Boolean(
  active.value
  && section.value==='parties'
  && active.value.navSections?.includes('parties'),
));
const reconActive=computed(()=>Boolean(
  active.value
  && section.value==='recon'
  && active.value.navSections?.includes('recon'),
));
const partiesSection=usePartiesSection({
  getApi:()=>props.api,
  getOrgId:()=>activeOrg.value||props.orgId||'',
  getRole:()=>active.value?.role??'',
  getActorKey:()=>page.value?.actorId||active.value?.role||'anon',
});
const bankImport=useBankStatementImportShell({
  getClient:()=>props.bankImportClient??httpBankStatementImportClient,
  getOrgId:()=>activeOrg.value||props.orgId||'',
  getRole:()=>active.value?.role??'',
  getPeriod:()=>activePeriod.value,
});
const paymentHandoffActive=computed(()=>
  ((section.value==='treasury' && active.value?.role!=='cfo') || section.value==='payment_drafts')
  && Boolean(active.value?.navSections?.some(s=>s==='treasury'||s==='payment_drafts')));
const paymentHandoff=usePaymentOrderHandoffShell({
  getClient:()=>props.paymentOrderHandoffClient??httpPaymentOrderHandoffClient,
  getOrgId:()=>activeOrg.value||props.orgId||'',
  getRole:()=>active.value?.role??'',
  getPolicyEpoch:()=>{
    const parsed=Number(String(activePermissionsVersion.value).replace(/\D+/g,''));
    return Number.isFinite(parsed) && parsed>0 ? parsed : 0;
  },
  isAssistantActor:()=>props.isAssistantActor===true,
  allowDraftHandoff:()=>props.allowDraftHandoff!==false,
  ...(props.clock?{nowMs:props.clock}:{}),
});
function readHoldingAllowedDirections():readonly string[] {
  for(const src of [active.value,page.value]){
    if(!src)continue;
    const rec=src as unknown as Record<string,unknown>;
    for(const key of ['allowedDirections','directionIds'] as const){
      const raw=rec[key];
      if(Array.isArray(raw)){
        const dirs=raw.filter((x):x is string=>typeof x==='string' && x.trim().length>0).map(x=>x.trim());
        if(dirs.length>0)return dirs;
      }
    }
  }
  return ['*'];
}
const holdingAllowedDirections=computed<readonly string[]>(()=>readHoldingAllowedDirections());
function buildHoldingScope(overrideOrgId?:string):HoldingContextScope {
  const parsedEpoch=Number(String(activePermissionsVersion.value).replace(/\D+/g,''));
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:active.value?.role??'',
    policyEpoch:Number.isFinite(parsedEpoch) && parsedEpoch>0 ? parsedEpoch : 0,
    allowedDirections:readHoldingAllowedDirections(),
    canRead:Boolean(active.value?.navSections?.includes('consolidation'))
      && !protectedViewLocked.value && !errorIsAuth.value && !mismatch.value,
  };
}
const holdingConsolidationActive=computed(()=>
  section.value==='consolidation'
  && Boolean(active.value?.navSections?.includes('consolidation')));
const holdingCtrl=createHoldingConsolidationController(
  {
    readConsolidated:(scope,input)=>(props.holdingTransport??httpHoldingTransport).readConsolidated(scope,input),
  },
  buildHoldingScope(),
  activePeriod.value||'2026-03',
);
watch(
  ()=>[
    activeOrg.value,
    active.value?.role??'',
    activePermissionsVersion.value,
    Boolean(active.value?.navSections?.includes('consolidation')),
    holdingAllowedDirections.value.join(','),
    protectedViewLocked.value,
  ] as const,
  ([_org,_role,_ver,_canNav,_dirs,locked])=>{
    if(locked)return;
    holdingCtrl.setScope(buildHoldingScope());
  },
);
const deferralPanelOpen=ref(false);
function parsePolicyEpochNum():number {
  const parsedEpoch=Number(String(activePermissionsVersion.value).replace(/\D+/g,''));
  return Number.isFinite(parsedEpoch) && parsedEpoch>0 ? parsedEpoch : 0;
}
function buildDeferralScope(overrideOrgId?:string):DeferralScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value || errorIsAuth.value || mismatch.value;
  const epoch=cashSnapshot.value?.policyEpoch ?? parsePolicyEpochNum();
  const perms:DeferralPermissions=props.deferralPermissions ?? {
    canViewDay:!locked,
    canRequestDeferral:!locked && (role==='owner'||role==='bank_treasury_operator'||role==='cfo'),
    canDecideDeferral:!locked && role==='bank_treasury_operator',
    basisAccessible:!locked && !ownerBasisDenied.value,
    policyEpoch:epoch,
  };
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissions:perms,
  };
}
const deferralCtrl=createCalendarDeferralController(
  props.deferralTransport ?? httpDeferralTransport,
  buildDeferralScope(),
  props.clock,
);
const deferralVisible=computed(()=>
  deferralPanelOpen.value
  || Boolean(deferralCtrl.draft.value)
  || Boolean(deferralCtrl.activeRecord.value)
  || Boolean(deferralCtrl.pendingOutcome.value)
  || deferralCtrl.phase.value==='unknown_outcome'
  || deferralCtrl.phase.value==='stale_snapshot');
let lastDeferralScopeKey='';
watch(
  ()=>[
    activeOrg.value,
    active.value?.role??'',
    activePermissionsVersion.value,
    protectedViewLocked.value,
    errorIsAuth.value,
    mismatch.value,
    ownerBasisDenied.value,
    props.deferralPermissions,
  ] as const,
  ()=>{
    const next=buildDeferralScope();
    const key=`${next.orgId}|${next.roleId}|${next.permissions.policyEpoch}|${next.permissions.canViewDay}|${next.permissions.canRequestDeferral}|${next.permissions.canDecideDeferral}|${next.permissions.basisAccessible}`;
    if(key===lastDeferralScopeKey)return;
    lastDeferralScopeKey=key;
    deferralCtrl.setScope(next);
  },
);
function requestCashDayDeferral(flow:ForecastTraceEntry):void {
  const snap=cashSnapshot.value;
  const sourceDay=flow.day || activeDay.value || cashAsOfDay.value || snap?.asOfDay || '';
  const targetDay=(()=>{
    if(!SAFE_DAY_RE.test(sourceDay))return sourceDay;
    const d=new Date(`${sourceDay}T00:00:00Z`);
    d.setUTCDate(d.getUTCDate()+2);
    return d.toISOString().slice(0,10);
  })();
  const flowMinor=BigInt(flow.contribution.p50.minor);
  const absFlowAmount={
    minor:(flowMinor<0n ? -flowMinor : flowMinor).toString() as typeof flow.contribution.p50.minor,
    currency:flow.contribution.p50.currency,
  };
  if(snap){
    const dayMoves=snap.drilldownTrace
      .filter(item=>item.day)
      .map((item,idx)=>{
        const m=BigInt(item.contribution.p50.minor);
        return {
          id:item.sourceId || `mov_${idx}`,
          label:item.reason || item.sourceId || 'Платёж',
          day:item.day,
          amount:{
            minor:(m<0n ? -m : m).toString() as typeof item.contribution.p50.minor,
            currency:item.contribution.p50.currency,
          },
        };
      });
    deferralCtrl.setBaselineSeries(computeDeferralSeriesSummary({
      snapshotId:snap.id,
      currency:snap.currency,
      openingCash:snap.freeCashB0,
      paidRPreserved:{minor:'0' as typeof snap.freeCashB0.minor,currency:snap.currency},
      movements:dayMoves,
      linkConfirmed:true,
    }));
  }
  const obligationId=safeRef(flow.sourceId || sourceDay) || `pay_${sourceDay||'day'}`;
  const snapId=safeRef(snap?.id || cashExpectedSnapshotId.value) || 'snap_live';
  deferralCtrl.setScope(buildDeferralScope());
  deferralCtrl.startDraft({
    attemptKey:`def_${obligationId}_${snapId}`.slice(0,96),
    obligationId,
    sourceDay,
    requestedDay:targetDay,
    reason:'',
    snapshotId:snapId,
    requestedRemainder:absFlowAmount,
  });
  deferralPanelOpen.value=true;
}
function closeDeferralPanel():void {
  deferralPanelOpen.value=false;
  writeDeferralRoute({deferralAttemptKey:'',deferralId:'',obligationId:''},'replace');
}
function buildPlanFactScope(overrideOrgId?:string):PlanFactScope {
  const role=active.value?.role??'';
  const hasBdds=Boolean(active.value?.navSections?.includes('bdds'));
  const locked=protectedViewLocked.value || errorIsAuth.value || mismatch.value;
  const periods=props.budgetPlanFactAllowedPeriods
    ?? (activePeriod.value ? [activePeriod.value] : ['2026-12','2027-01']);
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    canRead:hasBdds && !locked,
    canPublish:hasBdds && !locked && (role==='cfo'||role==='org_admin'),
    policyEpoch:parsePolicyEpochNum(),
    allowedPeriods:periods,
    clientVersion:props.budgetPlanFactClientVersion ?? '1.0',
  };
}
const budgetPlanFactActive=computed(()=>
  section.value==='bdds' && Boolean(active.value?.navSections?.includes('bdds')));
const whatIfActive=computed(()=>
  section.value==='what_if' && Boolean(active.value?.navSections?.includes('what_if')));
const planFactCtrl=createBudgetPlanFactController(
  props.budgetPlanFactTransport ?? httpBudgetPlanFactTransport,
  buildPlanFactScope(),
  props.clock,
);
function buildWhatIfScope(overrideOrgId?:string):WhatIfScope {
  const role=active.value?.role??'';
  const hasWhatIf=Boolean(active.value?.navSections?.includes('what_if'));
  const locked=protectedViewLocked.value || errorIsAuth.value || mismatch.value;
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    roleId:role,
    canRead:hasWhatIf && !locked,
    policyEpoch:parsePolicyEpochNum(),
    clientVersion:props.budgetPlanFactClientVersion ?? '1.0',
  };
}
const defaultWhatIfTransport=createHttpBudgetWhatIfTransport({
  limitId:()=>props.budgetWhatIfLimitId || planFactCtrl.activeRevision.value?.articleId || '',
});
const whatIfCtrl=createBudgetWhatIfController(
  props.budgetWhatIfTransport ?? defaultWhatIfTransport,
  buildWhatIfScope(),
);
watch(
  ()=>[
    activeOrg.value,
    active.value?.role??'',
    activePermissionsVersion.value,
    Boolean(active.value?.navSections?.includes('bdds')),
    Boolean(active.value?.navSections?.includes('what_if')),
    activePeriod.value,
    protectedViewLocked.value,
    errorIsAuth.value,
    mismatch.value,
    props.budgetPlanFactClientVersion,
  ] as const,
  ()=>{
    planFactCtrl.setScope(buildPlanFactScope());
    whatIfCtrl.setScope(buildWhatIfScope());
  },
);
const CLEAN_BROWSER_UKEP_DEVICE:UkepDevicePort={
  probeAvailable:async()=>false,
  listCertificates:async()=>[],
  signChallenge:async()=>({status:'cancelled'}),
};
function buildOcrMatchScope(overrideOrgId?:string):OcrReviewScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasPrimary=Boolean(active.value?.navSections?.includes('primary_docs'));
  const canDraft=hasPrimary && !locked && (role==='primary_accountant'||role==='chief_accountant');
  const canPost=hasPrimary && !locked && role==='chief_accountant';
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    sessionExpired:protectedViewLocked.value,
    canDraft,
    canRead:hasPrimary && !locked,
    canResolvePair:canDraft,
    canPost,
  };
}
const primaryWorkbenchActive=computed(()=>
  active.value?.role==='primary_accountant'
  && (!section.value || section.value==='primary_docs')
  && Boolean(active.value?.navSections?.includes('primary_docs'))
  && !primaryOcrOpen.value);
const ocrMatchActive=computed(()=>
  active.value?.role!=='external_auditor'
  && (active.value?.role!=='primary_accountant' || primaryOcrOpen.value)
  && section.value==='primary_docs'
  && Boolean(active.value?.navSections?.includes('primary_docs')));
const auditorDocsActive=computed(()=>
  active.value?.role==='external_auditor'
  && section.value==='primary_docs'
  && Boolean(active.value?.navSections?.includes('primary_docs')));
const auditorTaxRegistersActive=computed(()=>
  active.value?.role==='external_auditor'
  && section.value==='tax_registers'
  && Boolean(active.value?.navSections?.includes('tax_registers')));
const auditorAuditTrailActive=computed(()=>
  active.value?.role==='external_auditor'
  && section.value==='audit_trail'
  && Boolean(active.value?.navSections?.includes('audit_trail')));
const auditorInitialDocId=ref('');
function readAuditorDocId():string {
  if(typeof window==='undefined')return '';
  return (new URLSearchParams(window.location.search).get('docId')??'').trim();
}
const ocrMatchCtrl=createOcrMatchReviewController({
  transport:props.ocrMatchTransport ?? httpOcrMatchTransport(),
  initialScope:buildOcrMatchScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
function buildUkepScope(overrideOrgId?:string):UkepReviewScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasEdo=Boolean(active.value?.navSections?.includes('edo'));
  const canSign=hasEdo && !locked && (role==='chief_accountant'||role==='owner'||role==='cfo');
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    clientVersion:props.ukepClientVersion ?? '1.0',
    sessionExpired:protectedViewLocked.value,
    canRead:hasEdo && !locked,
    canSign,
  };
}
const taxFilingOpen=ref(false);
function buildTaxFilingScope(overrideOrgId?:string):TaxReturnScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasReports=Boolean(active.value?.navSections?.some(s=>s==='reports'||s==='trial_balance'||s==='taxes'));
  const assistant=props.taxIsAssistantActor===true || props.isAssistantActor===true;
  const canRead=hasReports && !locked;
  const canExport=canRead && role!=='external_auditor';
  const canSign=canRead && !assistant && (role==='chief_accountant'||role==='owner'||role==='org_admin');
  const canSubmit=canSign;
  const canReadArchive=canRead && Boolean(props.taxArchiveDocumentId) && (role==='owner'||role==='chief_accountant'||role==='external_auditor');
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    clientVersion:props.taxClientVersion ?? TAX_FILING_CLIENT_VERSION,
    sessionExpired:protectedViewLocked.value,
    canRead,
    canExport,
    canSign,
    canSubmit,
    canReadArchive,
    isAssistantActor:assistant,
    ...(props.taxArchiveDocumentId?{archiveDocumentId:props.taxArchiveDocumentId}:{}),
  };
}
const taxFilingCtrl=createTaxReturnFilingController({
  port:props.taxFilingPort ?? createHttpTaxReturnFilingPort(),
  signer:props.taxSigner ?? BROWSER_UNAVAILABLE_TAX_SIGNER,
  initialScope:buildTaxFilingScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
watch(()=>props.taxSigner,(next)=>{
  taxFilingCtrl.setSigner(next ?? BROWSER_UNAVAILABLE_TAX_SIGNER);
});
function openTaxFilingSubView(){
  taxFilingOpen.value=true;
  taxFilingCtrl.switchScope(buildTaxFilingScope());
  if(!taxFilingCtrl.snapshots.value.length)void taxFilingCtrl.loadSnapshots();
}
const CHIEF_TAXES_ROUTE_REVOKED_MESSAGE='Назначение «Налоги» отозвано или недоступно для текущей версии прав. Показан разрешённый раздел.';
function revokeChiefTaxesRoute(allowedOverride?:readonly string[]){
  const allowed=allowedOverride??active.value?.navSections??[];
  taxFilingOpen.value=false;
  taxFilingCtrl.clearSensitiveDetails(true);
  const fallback=allowed.includes('primary_docs')?'primary_docs':(allowed[0]??'');
  section.value=fallback;
  routeNotice.value=CHIEF_TAXES_ROUTE_REVOKED_MESSAGE;
  if(typeof window!=='undefined'){
    const u=new URL(window.location.href);
    if(u.searchParams.get('section')==='taxes'){
      if(fallback)u.searchParams.set('section',fallback);
      else u.searchParams.delete('section');
    }
    for(const k of ['taxView','taxReturnId','taxFilter','taxAttempt','taxSubId','taxFocus'])u.searchParams.delete(k);
    const nextUrl=`${u.pathname}${u.search}${u.hash}`;
    const curUrl=`${window.location.pathname}${window.location.search}${window.location.hash}`;
    if(nextUrl!==curUrl)window.history.replaceState(window.history.state,'',nextUrl);
  }
}
function closeTaxFilingSubView(){
  taxFilingOpen.value=false;
  ruleUpdateOpen.value=false;
  writeTaxFilingRoute({clear:true},'replace');
  writeRuleUpdateRoute({ruleUpdates:''},'replace');
}
const ruleUpdateOpen=ref(false);
function buildRuleUpdateActor(overrideOrgId?:string):RuleUpdateActor {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const abilities:string[]=[];
  if(!locked){
    if(role==='owner'||role==='cfo'||role==='chief_accountant'||role==='hr_payroll'||role==='external_auditor'){
      abilities.push('tax.register.read');
    }
    if(role==='org_admin'){
      abilities.push('tax.regcontent.manage');
    }
  }
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    roleId:role,
    abilities,
  };
}
const ruleUpdateCtrl=new RuleUpdateImpactController(
  buildRuleUpdateActor(),
  props.ruleUpdatePorts ?? createHttpRuleUpdatePorts({
    ...(props.taxClientVersion?{clientVersion:props.taxClientVersion}:{}),
    ...(props.ruleUpdatePreviewFilters?{previewFilters:props.ruleUpdatePreviewFilters}:{}),
    ...(props.ruleUpdateSignedBundle?{signedBundlePayload:props.ruleUpdateSignedBundle}:{}),
  }),
);
function openRuleUpdateSubView(opts?:{tab?:RuleUpdateTab;packId?:string;period?:string;knowledgeAt?:string;push?:boolean;refresh?:boolean}){
  ruleUpdateOpen.value=true;
  taxFilingOpen.value=false;
  ruleUpdateCtrl.setActor(buildRuleUpdateActor());
  const route=readRuleUpdateRoute(typeof window==='undefined'?'':window.location.search);
  const nextTab=opts?.tab ?? route.tab;
  const nextPackId=opts?.packId ?? route.packId ?? ruleUpdateCtrl.getState().packId;
  const nextPeriod=opts?.period ?? route.period ?? (ruleUpdateCtrl.getState().period || activePeriod.value);
  const nextKnowledgeAt=opts?.knowledgeAt ?? route.knowledgeAt ?? ruleUpdateCtrl.getState().knowledgeAt;
  ruleUpdateCtrl.applyRoute({tab:nextTab,packId:nextPackId,period:nextPeriod,knowledgeAt:nextKnowledgeAt});
  writeRuleUpdateRoute({
    ruleUpdates:'1',
    tab:nextTab,
    ...(nextPackId?{packId:nextPackId}:{}),
    ...(nextPeriod?{period:nextPeriod}:{}),
    ...(nextKnowledgeAt?{knowledgeAt:nextKnowledgeAt}:{}),
  },opts?.push===false?'replace':'push');
  if(nextTab==='journal'){
    void ruleUpdateCtrl.openJournal();
  } else if((opts?.refresh!==false && nextPackId) || opts?.refresh===true){
    void ruleUpdateCtrl.refreshImpact({packId:nextPackId,period:nextPeriod,knowledgeAt:nextKnowledgeAt});
  }
}
function closeRuleUpdateSubView(){
  ruleUpdateOpen.value=false;
  writeRuleUpdateRoute({ruleUpdates:''},'replace');
}
function onReturnFromRuleUpdates(payload:{period?:string;packId?:string}){
  closeRuleUpdateSubView();
  if(payload?.period && /^\d{4}-\d{2}$/.test(payload.period)){
    activePeriod.value=payload.period;
  }
  const role=active.value?.role??'';
  const allowed=active.value?.navSections??[];
  if(role==='chief_accountant' && allowed.includes('taxes')){
    section.value='taxes';
    taxFilingOpen.value=true;
    taxFilingCtrl.switchScope(buildTaxFilingScope());
    if(typeof window!=='undefined'){
      const u=new URL(window.location.href);
      u.searchParams.set('section','taxes');
      window.history.pushState(null,'',`${u.pathname}${u.search}${u.hash}`);
    }
    if(!taxFilingCtrl.snapshots.value.length)void taxFilingCtrl.loadSnapshots();
  }
}
const ukepActive=computed(()=>
  section.value==='edo' && Boolean(active.value?.navSections?.includes('edo')));
const ukepCtrl=createUkepSigningController({
  transport:props.ukepTransport ?? httpUkepTransport({clientVersion:props.ukepClientVersion ?? '1.0'}),
  device:props.ukepDevice ?? CLEAN_BROWSER_UKEP_DEVICE,
  initialScope:buildUkepScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
function buildBatchPostingScope(overrideOrgId?:string):BatchPostingScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasSection=Boolean(active.value?.navSections?.includes('approvals')||active.value?.navSections?.includes('statements')||active.value?.navSections?.includes('bank_statements'));
  const canPost=hasSection && !locked && role==='chief_accountant';
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    sessionExpired:protectedViewLocked.value,
    canRead:hasSection && !locked,
    canPost,
  };
}
const batchPostingOpen=ref(false);
const batchPostingActive=computed(()=>
  batchPostingOpen.value && (section.value==='approvals' || section.value==='statements' || section.value==='bank_statements'));
const batchPostingCtrl=createBatchPostingController({
  transport:props.batchPostingTransport ?? httpBatchPostingTransport(),
  initialScope:buildBatchPostingScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
function buildBulkDecisionScope(overrideOrgId?:string):BulkDecisionScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasSection=Boolean(active.value?.navSections?.includes('approvals')||active.value?.navSections?.includes('statements')||active.value?.navSections?.includes('bank_statements'));
  const canAccept=hasSection && !locked && (role==='chief_accountant' || role==='bank_treasury_operator');
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    sessionExpired:protectedViewLocked.value,
    canRead:hasSection && !locked,
    canAccept,
    canEnqueue:canAccept && role==='bank_treasury_operator',
  };
}
const bulkDecisionOpen=ref(false);
const bulkDecisionActive=computed(()=>
  bulkDecisionOpen.value && (section.value==='approvals' || section.value==='statements' || section.value==='bank_statements'));
const bulkDecisionCtrl=createBulkDecisionController({
  transport:props.bulkDecisionTransport ?? httpBulkDecisionTransport(),
  initialScope:buildBulkDecisionScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
function resolveBulkPeriod():{start:string;end:string} {
  const raw=(activePeriod.value||'').trim();
  if(/^\d{4}-\d{2}-\d{2}$/.test(raw)) return {start:raw,end:raw};
  if(/^\d{4}-\d{2}$/.test(raw)){
    const [yStr,mStr]=raw.split('-');
    const y=Number.parseInt(yStr??'2026',10);
    const m=Number.parseInt(mStr??'12',10);
    const lastDay=new Date(Date.UTC(y,m,0)).getUTCDate();
    return {start:`${raw}-01`,end:`${raw}-${String(lastDay).padStart(2,'0')}`};
  }
  return {start:'2026-12-01',end:'2026-12-31'};
}
async function loadBulkDecisionSnapshot():Promise<void> {
  bulkDecisionCtrl.switchScope(buildBulkDecisionScope());
  const nextScope=bulkDecisionCtrl.scope.value;
  if(!nextScope.canAccept||nextScope.sessionExpired) return;
  const list=bankImport.accounts.value;
  const selId=bankImport.selectedAccountId.value;
  const chosen=selId ? list.find(a=>a.accountId===selId||a.connectionId===selId) : list[0];
  if(!chosen){
    bulkDecisionCtrl.errorCode.value='aifina.bank.account_required';
    bulkDecisionCtrl.errorMessage.value=selId
      ? `Счёт ${selId} больше не доступен. Выберите счёт вручную перед построением снимка.`
      : 'Выберите счёт в разделе «Выписки» перед построением снимка предложений.';
    return;
  }
  const period=resolveBulkPeriod();
  const proposals=props.bulkDecisionProposals ?? bulkDecisionCtrl.currentProposals.value;
  const ts=props.clock?props.clock():Date.now();
  await bulkDecisionCtrl.createSnapshot({
    connectionId:chosen.connectionId,
    accountId:chosen.accountId,
    periodStart:period.start,
    periodEnd:period.end,
    criterion:'unambiguous_expense',
    intentKey:`rev_${chosen.accountId}_${period.start}_${ts}`.slice(0,96),
    proposals,
  });
}
function toggleBulkDecisionPanel():void {
  const opening=!bulkDecisionOpen.value;
  bulkDecisionOpen.value=opening;
  if(opening){
    bulkDecisionCtrl.switchScope(buildBulkDecisionScope());
    if(!bulkDecisionCtrl.snapshot.value && buildBulkDecisionScope().canAccept){
      void loadBulkDecisionSnapshot();
    }
  }
}
function buildEdoHistoryScope(overrideOrgId?:string):EdoHistoryScope {
  const role=active.value?.role??'';
  const locked=protectedViewLocked.value||errorIsAuth.value||mismatch.value;
  const hasEdo=Boolean(active.value?.navSections?.includes('edo'));
  const canReply=hasEdo && !locked && (role==='chief_accountant' || role==='primary_accountant');
  return {
    orgId:overrideOrgId!==undefined?overrideOrgId:(activeOrg.value||props.orgId||''),
    actorId:page.value?.actorId??'',
    roleId:role,
    permissionVersion:activePermissionsVersion.value,
    sessionExpired:protectedViewLocked.value,
    canRead:hasEdo && !locked,
    canReply,
    sendEnabled:props.edoSendEnabled!==false,
  };
}
const edoHistoryOpen=ref(false);
const edoHistoryCtrl=createEdoHistoryController({
  transport:props.edoHistoryTransport ?? httpEdoHistoryTransport({clientVersion:props.ukepClientVersion ?? '1.0'}),
  initialScope:buildEdoHistoryScope(),
  ...(props.clock?{clockMs:props.clock}:{}),
});
watch(
  ()=>[
    activeOrg.value,
    active.value?.role??'',
    activePermissionsVersion.value,
    Boolean(active.value?.navSections?.includes('primary_docs')),
    Boolean(active.value?.navSections?.includes('edo')),
    Boolean(active.value?.navSections?.includes('approvals')),
    protectedViewLocked.value,
    errorIsAuth.value,
    mismatch.value,
    props.ukepClientVersion,
    props.edoSendEnabled,
    props.taxClientVersion,
    props.taxArchiveDocumentId,
    props.taxIsAssistantActor,
  ] as const,
  ()=>{
    ocrMatchCtrl.switchScope(buildOcrMatchScope());
    ukepCtrl.switchScope(buildUkepScope());
    edoHistoryCtrl.switchScope(buildEdoHistoryScope());
    bulkDecisionCtrl.switchScope(buildBulkDecisionScope());
    batchPostingCtrl.switchScope(buildBatchPostingScope());
    taxFilingCtrl.switchScope(buildTaxFilingScope());
    ruleUpdateCtrl.setActor(buildRuleUpdateActor());
  },
);
onBeforeUnmount(()=>{
  ocrMatchCtrl.dispose();
  ukepCtrl.dispose();
  edoHistoryCtrl.dispose();
  bulkDecisionCtrl.dispose();
  batchPostingCtrl.dispose();
});
const fbViewOpen=ref(false);
const finbridgeReconActive=computed(()=>{
  if(active.value?.navSections?.includes('finbridge_recon') && section.value==='finbridge_recon')return true;
  return active.value?.role==='chief_accountant' && section.value==='edo' && fbViewOpen.value;
});
const fbStatus=ref<FinBridgeLoadStatus>('idle');
const fbStreamId=ref('sub_billium_default');
const fbCurrency=ref('RUB');
const fbCursor=ref('');
const fbEffectVersion=ref('');
const fbReasonFilter=ref('all');
const fbSearchQuery=ref('');
const fbActiveTab=ref<FinBridgeTab>('overview');
const fbSnapshot=shallowRef<FinBridgeEffectsSnapshot|null>(null);
const fbBaseSnapshot=shallowRef<FinBridgeEffectsSnapshot|null>(null);
const fbError=ref('');
const fbSupportRef=ref('');
const fbNotice=ref('');
const fbSelectedFact=shallowRef<FinBridgeSelectedFact|null>(null);
const fbMissingFactRef=ref('');
const fbFocusFactRef=ref('');
const fbAssignBusy=ref(false);
// Stored outside FinBridgeReconPanel so resize/close/reopen never lose drafts or unknown_outcome.
const fbPendingAttemptsByScope=ref<Record<string,FinBridgePendingAttempt>>({});
const fbDraftAssignmentsByScope=ref<Record<string,FinBridgeDraftAssignment>>({});
let fbRequestSeq=0;
let fbAbort:AbortController|null=null;
const fbCurrentScopeKey=computed(()=>{
  const fact=fbSelectedFact.value?.factRef??'';
  if(!fact)return '';
  return scopeKeyForFact(activeOrg.value,fbStreamId.value,fact);
});
const fbCurrentDraft=computed<FinBridgeDraftAssignment>(()=>{
  const key=fbCurrentScopeKey.value;
  if(!key)return {assignee:'',note:''};
  return fbDraftAssignmentsByScope.value[key]??{assignee:'',note:''};
});
const fbCurrentPendingAttempt=computed<FinBridgePendingAttempt|null>(()=>{
  const key=fbCurrentScopeKey.value;
  if(!key)return null;
  return fbPendingAttemptsByScope.value[key]??null;
});
function resetFinBridgeState(clearUrl=false,clearAttempts=true){
  fbAbort?.abort();
  fbAbort=null;
  fbRequestSeq++;
  fbViewOpen.value=false;
  fbStatus.value='idle';
  fbSnapshot.value=null;
  fbBaseSnapshot.value=null;
  fbError.value='';
  fbSupportRef.value='';
  fbNotice.value='';
  fbSelectedFact.value=null;
  fbMissingFactRef.value='';
  fbFocusFactRef.value='';
  fbAssignBusy.value=false;
  if(clearAttempts){
    fbPendingAttemptsByScope.value={};
    fbDraftAssignmentsByScope.value={};
  }
  if(clearUrl){
    fbCursor.value='';
    fbEffectVersion.value='';
    fbReasonFilter.value='all';
    fbSearchQuery.value='';
    fbActiveTab.value='overview';
    writeFinBridgeRoute({fbView:'',streamId:'',currency:'',cursor:'',effectVersion:'',reason:'',factRef:'',tab:'',query:''},'replace');
  }
}
function findFactInSnapshot(snap:FinBridgeEffectsSnapshot,factRef:string):FinBridgeSelectedFact|null{
  const diff=snap.threeWay?.exposureDiffs.find(d=>d.sourceFactRef===factRef);
  if(diff)return {kind:'diff',factRef,item:diff};
  const opening=snap.openings.find(o=>o.sourceFactRef===factRef);
  if(opening)return {kind:'opening',factRef,item:opening};
  return null;
}
function openFinBridgeRecon(opts:{cursor?:string;factRef?:string;pushRoute?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  fbViewOpen.value=true;
  if(opts.cursor!==undefined)fbCursor.value=opts.cursor;
  writeFinBridgeRoute({
    section:active.value?.navSections?.includes('finbridge_recon')?'finbridge_recon':'edo',
    fbView:'billium_recon',
    streamId:fbStreamId.value,
    currency:fbCurrency.value,
    cursor:fbCursor.value,
    effectVersion:fbEffectVersion.value,
    reason:fbReasonFilter.value==='all'?'':fbReasonFilter.value,
    tab:fbActiveTab.value,
    query:fbSearchQuery.value,
    factRef:opts.factRef??'',
  },opts.pushRoute===false?'replace':'push');
  void loadFinBridgeRecon({requestedFactRef:opts.factRef});
}
async function loadFinBridgeRecon(opts:{requestedFactRef?:string|undefined}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  if(!props.api.loadFinBridgeEffects){
    fbStatus.value='unconfigured';
    fbSnapshot.value=null;
    fbBaseSnapshot.value=null;
    fbSelectedFact.value=null;
    fbError.value='';
    fbSupportRef.value='';
    return;
  }
  fbAbort?.abort();
  const controller=new AbortController();
  fbAbort=controller;
  const reqSeq=++fbRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const stream=fbStreamId.value;
  const cur=fbCurrency.value;
  const perms=activePermissionsVersion.value;
  fbStatus.value='loading';
  fbError.value='';
  fbSupportRef.value='';
  fbNotice.value='';
  fbMissingFactRef.value='';
  try{
    const snap=await props.api.loadFinBridgeEffects({
      orgId:org,
      streamId:stream,
      currency:cur,
      ...(fbCursor.value?{cursor:fbCursor.value}:{}),
      ...(fbEffectVersion.value?{effectVersion:fbEffectVersion.value}:{}),
      ...(fbReasonFilter.value && fbReasonFilter.value!=='all'?{quarantineReason:fbReasonFilter.value}:{}),
    },controller.signal);
    if(controller.signal.aborted||reqSeq!==fbRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if((org && snap.orgId && snap.orgId!==org) || (stream && snap.streamId && snap.streamId!==stream) || (cur && snap.currency && snap.currency.toUpperCase()!==cur.toUpperCase())){
      fbSnapshot.value=null;
      fbBaseSnapshot.value=null;
      fbSelectedFact.value=null;
      fbStatus.value='error';
      fbError.value=FINBRIDGE_FOREIGN_SCOPE_MESSAGE;
      return;
    }
    if(perms && snap.permissionsVersion && snap.permissionsVersion!==perms){
      resetFinBridgeState(true,true);
      fbStatus.value='forbidden';
      fbError.value=FINBRIDGE_FORBIDDEN_MESSAGE;
      return;
    }
    if(!snap.canRead){
      fbSnapshot.value=null;
      fbBaseSnapshot.value=null;
      fbSelectedFact.value=null;
      fbStatus.value='forbidden';
      fbError.value=FINBRIDGE_FORBIDDEN_MESSAGE;
      return;
    }
    fbBaseSnapshot.value=snap;
    fbSnapshot.value=snap;
    fbStatus.value=snap.threeWay||snap.checkpoint||snap.openings.length>0?'ready':'empty';
    const wanted=opts.requestedFactRef||fbSelectedFact.value?.factRef||readFinBridgeRoute().factRef||'';
    if(wanted){
      const match=findFactInSnapshot(snap,wanted);
      if(match){
        fbSelectedFact.value=match;
      } else {
        // Never auto-substitute another fact when requested target is gone.
        fbSelectedFact.value=null;
        fbMissingFactRef.value=wanted;
      }
    }
  }catch(e){
    if(controller.signal.aborted||reqSeq!==fbRequestSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      fbSnapshot.value=null;
      fbBaseSnapshot.value=null;
      fbSelectedFact.value=null;
      fbNotice.value='';
      fbStatus.value='forbidden';
      fbError.value=FINBRIDGE_FORBIDDEN_MESSAGE;
      fbSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      writeFinBridgeRoute({factRef:''},'replace');
      return;
    }
    fbStatus.value='error';
    fbError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить сверку с Billium.';
    fbSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
  }finally{
    if(fbAbort===controller)fbAbort=null;
  }
}
function selectFinBridgeReceiptVersion(receipt:FinBridgeThreeWayReceipt){
  const base=fbBaseSnapshot.value;
  if(!base)return;
  fbSnapshot.value={
    ...base,
    cutoffCursor:receipt.cutoffCursor,
    effectVersion:receipt.effectVersion,
    threeWay:receipt,
  };
  fbActiveTab.value='overview';
  fbNotice.value=receipt.legacyTwoOfThree
    ?'Открыта историческая квитанция (2 из 3). Переход по ней запрещён.'
    :`Открыта версия расчёта v${receipt.effectVersion} (правило ${receipt.ruleVersion}).`;
}
function openFinBridgeDiffFact(diff:FinBridgeExposureDiff){
  fbMissingFactRef.value='';
  fbSelectedFact.value={kind:'diff',factRef:diff.sourceFactRef,item:diff};
  writeFinBridgeRoute({
    section:active.value?.navSections?.includes('finbridge_recon')?'finbridge_recon':'edo',
    fbView:'billium_recon',
    streamId:fbStreamId.value,
    currency:fbCurrency.value,
    cursor:fbCursor.value,
    effectVersion:fbEffectVersion.value,
    reason:fbReasonFilter.value==='all'?'':fbReasonFilter.value,
    tab:fbActiveTab.value,
    query:fbSearchQuery.value,
    factRef:diff.sourceFactRef,
  },'push');
}
function openFinBridgeOpeningFact(opening:FinBridgeOpeningItem){
  fbMissingFactRef.value='';
  fbSelectedFact.value={kind:'opening',factRef:opening.sourceFactRef,item:opening};
  writeFinBridgeRoute({
    section:active.value?.navSections?.includes('finbridge_recon')?'finbridge_recon':'edo',
    fbView:'billium_recon',
    streamId:fbStreamId.value,
    currency:fbCurrency.value,
    cursor:fbCursor.value,
    effectVersion:fbEffectVersion.value,
    reason:fbReasonFilter.value==='all'?'':fbReasonFilter.value,
    tab:fbActiveTab.value,
    query:fbSearchQuery.value,
    factRef:opening.sourceFactRef,
  },'push');
}
function closeFinBridgeFact(){
  const prevRef=fbSelectedFact.value?.factRef??'';
  fbSelectedFact.value=null;
  fbMissingFactRef.value='';
  writeFinBridgeRoute({factRef:''},'replace');
  if(prevRef){
    fbFocusFactRef.value='';
    void nextTick(()=>{fbFocusFactRef.value=prevRef;});
  }
}
function updateFinBridgeDraft(patch:{assignee?:string;note?:string}){
  const key=fbCurrentScopeKey.value;
  if(!key)return;
  const prev=fbDraftAssignmentsByScope.value[key]??{assignee:'',note:''};
  fbDraftAssignmentsByScope.value={
    ...fbDraftAssignmentsByScope.value,
    [key]:{
      assignee:patch.assignee!==undefined?patch.assignee:prev.assignee,
      note:patch.note!==undefined?patch.note:prev.note,
    },
  };
}
async function assignFinBridgeCase(){
  const fact=fbSelectedFact.value;
  const snap=fbSnapshot.value;
  if(!fact||!snap||protectedViewLocked.value||errorIsAuth.value||mismatch.value)return;
  if(!snap.canManage){
    fbNotice.value=FINBRIDGE_ASSIGN_FORBIDDEN_MESSAGE;
    return;
  }
  const key=scopeKeyForFact(activeOrg.value,fbStreamId.value,fact.factRef);
  const existing=fbPendingAttemptsByScope.value[key];
  if(existing && (existing.status==='submitting'||existing.status==='unknown_outcome'))return;
  const draft=fbDraftAssignmentsByScope.value[key]??{assignee:'',note:''};
  const assignee=draft.assignee.trim();
  if(!assignee)return;
  if(!props.api.assignFinBridgeCase){
    fbNotice.value='HTTP-команда назначения дела пока не подключена в aifina-api.';
    return;
  }
  const attemptKey=makeFinBridgeIdempotencyKey();
  const org=activeOrg.value;
  const stream=fbStreamId.value;
  const seq=scopeSeq.value;
  fbAssignBusy.value=true;
  fbPendingAttemptsByScope.value={
    ...fbPendingAttemptsByScope.value,
    [key]:{
      scopeKey:key,
      orgId:org,
      streamId:stream,
      sourceFactRef:fact.factRef,
      cutoffCursor:snap.cutoffCursor,
      assignee,
      note:draft.note.trim(),
      idempotencyKey:attemptKey,
      status:'submitting',
      message:'Отправка назначения дела…',
    },
  };
  try{
    const res=await props.api.assignFinBridgeCase({
      orgId:org,
      streamId:stream,
      sourceFactRef:fact.factRef,
      cutoffCursor:snap.cutoffCursor,
      assignee,
      note:draft.note.trim(),
      idempotencyKey:attemptKey,
      ...(fact.kind==='diff'?{kind:fact.item.kind}:{}),
    });
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    fbPendingAttemptsByScope.value={
      ...fbPendingAttemptsByScope.value,
      [key]:{
        scopeKey:key,
        orgId:org,
        streamId:stream,
        sourceFactRef:fact.factRef,
        cutoffCursor:snap.cutoffCursor,
        assignee:res.assignee,
        note:draft.note.trim(),
        idempotencyKey:res.attemptKey||attemptKey,
        status:'accepted',
        caseId:res.caseId,
        cmdReceiptId:res.cmdReceiptId,
        effects:res.effects,
        message:res.idempotencyReplayed
          ?'Дело подтверждено по прежней квитанции.'
          :'Дело назначено на разбор.',
      },
    };
  }catch(e){
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      fbSnapshot.value=null;
      fbBaseSnapshot.value=null;
      fbSelectedFact.value=null;
      fbStatus.value='forbidden';
      fbError.value=FINBRIDGE_FORBIDDEN_MESSAGE;
      fbSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
      return;
    }
    const uncertain=isNetworkFailure(e) || !(e instanceof PersonaProblem && e.status>=400 && e.status<500);
    fbPendingAttemptsByScope.value={
      ...fbPendingAttemptsByScope.value,
      [key]:{
        scopeKey:key,
        orgId:org,
        streamId:stream,
        sourceFactRef:fact.factRef,
        cutoffCursor:snap.cutoffCursor,
        assignee,
        note:draft.note.trim(),
        idempotencyKey:attemptKey,
        status:uncertain?'unknown_outcome':'rejected_no_effect',
        message:uncertain?FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE:(e instanceof PersonaProblem?e.message:'Назначение отклонено.'),
        ...(e instanceof PersonaProblem && safeRef(e.requestId)?{supportRef:safeRef(e.requestId)}:{}),
      },
    };
  }finally{
    fbAssignBusy.value=false;
  }
}
async function checkFinBridgeOutcome(){
  const fact=fbSelectedFact.value;
  if(!fact||!props.api.lookupFinBridgeActionResult||protectedViewLocked.value)return;
  const key=scopeKeyForFact(activeOrg.value,fbStreamId.value,fact.factRef);
  const attempt=fbPendingAttemptsByScope.value[key];
  if(!attempt)return;
  const org=activeOrg.value;
  const seq=scopeSeq.value;
  try{
    const res=await props.api.lookupFinBridgeActionResult({
      orgId:org,
      attemptKey:attempt.idempotencyKey,
      sourceFactRef:fact.factRef,
    });
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(res.orgId && res.orgId!==org){
      fbError.value=FINBRIDGE_FOREIGN_SCOPE_MESSAGE;
      return;
    }
    if(res.status==='accepted' && res.found){
      fbPendingAttemptsByScope.value={
        ...fbPendingAttemptsByScope.value,
        [key]:{
          ...attempt,
          status:'accepted',
          ...(res.caseId?{caseId:res.caseId}:{}),
          ...(res.cmdReceiptId?{cmdReceiptId:res.cmdReceiptId}:{}),
          ...(res.effects?{effects:res.effects}:{}),
          ...(res.assignee?{assignee:res.assignee}:{}),
          message:res.message??'Исход подтверждён: найдено одно дело по исходной квитанции.',
        },
      };
      return;
    }
    if(res.status==='rejected_no_effect'){
      fbPendingAttemptsByScope.value={
        ...fbPendingAttemptsByScope.value,
        [key]:{
          ...attempt,
          status:'rejected_no_effect',
          message:res.message??'Операция отклонена без эффекта.',
        },
      };
      return;
    }
    fbPendingAttemptsByScope.value={
      ...fbPendingAttemptsByScope.value,
      [key]:{
        ...attempt,
        status:'unknown_outcome',
        message:res.message??FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE,
      },
    };
  }catch(e){
    if(seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      fbSnapshot.value=null;
      fbBaseSnapshot.value=null;
      fbSelectedFact.value=null;
      fbStatus.value='forbidden';
      fbError.value=FINBRIDGE_FORBIDDEN_MESSAGE;
      fbSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):'';
    }
  }
}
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
const mcDecisionPart=shallowRef<McLatePartDetail|null>(null);
const mcDecisionOption=shallowRef<McLateDateOption|null>(null);
const mcDecisionReceipt=shallowRef<McDateDecisionReceipt|null>(null);
const mcDecisionPosting=shallowRef<McLatePostingReceipt|null>(null);
const mcDecisionComparison=shallowRef<McRunComparison|null>(null);
const mcDecisionAttempts=shallowRef<Partial<Record<McDecisionStepKind,McStepAttempt>>>({});
const mcDecisionActiveRunId=ref('mcr_m1');
const mcDecisionDecemberState=ref<McPeriodLockState>('SOFT_CLOSED');
const mcDecisionSourceRevoked=ref(false);
const mcDecisionErrorCode=ref('');
const mcDecisionErrorMessage=ref('');
const mcDecisionReason=ref('');
const mcDecisionPartKey=ref('');
let mcDecisionEpoch=0;
const mcDecisionPerms=computed(()=>resolveDecisionPermissions({
  role:active.value?.role??'',
  clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
}));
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
    mcBookCode.value='RSBU';
    mcPeriod.value='';
    mcTab.value='readiness';
    mcSourceFilter.value='all';
    mcSearchQuery.value='';
    mcPendingAttempt.value=null;
    mcDecisionEpoch++;
    mcDecisionPart.value=null;
    mcDecisionOption.value=null;
    mcDecisionReceipt.value=null;
    mcDecisionPosting.value=null;
    mcDecisionComparison.value=null;
    mcDecisionAttempts.value={};
    mcDecisionActiveRunId.value='mcr_m1';
    mcDecisionDecemberState.value='SOFT_CLOSED';
    mcDecisionSourceRevoked.value=false;
    mcDecisionErrorCode.value='';
    mcDecisionErrorMessage.value='';
    mcDecisionReason.value='';
    mcDecisionPartKey.value='';
    writeMonthCloseRoute({section:'',book:'',period:'',tab:'readiness',filter:'all',query:'',findingKey:'',pos:null,runId:'',partKey:''},'replace');
  }
}
function makeDecisionIntentKey(prefix:string):string{
  const rand=typeof crypto!=='undefined' && typeof crypto.randomUUID==='function'
    ? crypto.randomUUID().replaceAll('-','').slice(0,12)
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2,6)}`;
  return `${prefix}-${mcBookCode.value.toLowerCase()}-${(mcPeriod.value||activePeriod.value).replace('-','')}-${rand}`.slice(0,96);
}
function setDecisionAttempt(step:McDecisionStepKind,attempt:McStepAttempt){
  mcDecisionAttempts.value={...mcDecisionAttempts.value,[step]:attempt};
}
function revokeDecisionSourceAccess(code='aifina.auth.permission_denied'){
  mcDecisionEpoch++;
  mcDecisionSourceRevoked.value=true;
  mcDecisionPart.value=null;
  mcDecisionOption.value=null;
  mcDecisionReceipt.value=null;
  mcDecisionPosting.value=null;
  mcDecisionComparison.value=null;
  mcDecisionErrorCode.value=code;
  mcDecisionErrorMessage.value=MC_SOURCE_REVOKED_MESSAGE;
}
function handleDecisionStepError(
  step:McDecisionStepKind,
  intentKey:string,
  body:Readonly<Record<string,unknown>>,
  sendCount:number,
  e:unknown,
){
  const code=e instanceof PersonaProblem?e.code:'';
  const status=e instanceof PersonaProblem?e.status:0;
  const detail=e instanceof PersonaProblem?e.message:'';
  if(status===426||code==='aifina.contract.incompatible_version'){
    setDecisionAttempt(step,{step,intentKey,status:'read_only_client',sendCount,receiptId:'',effects:0,replayed:false,errorCode:code,note:MC_READONLY_CLIENT_MESSAGE,frozenBody:body});
    mcDecisionErrorCode.value=code;
    mcDecisionErrorMessage.value=MC_READONLY_CLIENT_MESSAGE;
    return;
  }
  if(isAuthFailure(e)){
    setDecisionAttempt(step,{step,intentKey,status:'forbidden',sendCount,receiptId:'',effects:0,replayed:false,errorCode:code,note:MC_DECISION_FORBIDDEN_MESSAGE});
    revokeDecisionSourceAccess(code||'aifina.auth.permission_denied');
    return;
  }
  if(status===503||status===408||isNetworkFailure(e)){
    setDecisionAttempt(step,{step,intentKey,status:'unknown_outcome',sendCount,receiptId:'',effects:0,replayed:false,errorCode:code,note:MC_STEP_UNKNOWN_OUTCOME_MESSAGE,frozenBody:body});
    mcDecisionErrorCode.value=code;
    mcDecisionErrorMessage.value=MC_STEP_UNKNOWN_OUTCOME_MESSAGE;
    return;
  }
  setDecisionAttempt(step,{step,intentKey,status:'rejected',sendCount,receiptId:'',effects:0,replayed:false,errorCode:code,note:detail||'Действие отклонено.',frozenBody:body});
  mcDecisionErrorCode.value=code;
  mcDecisionErrorMessage.value=detail||'Действие отклонено.';
}
async function openMonthCloseDecision(sourceRunId?:string,externalPartKey?:string,opts:{pushRoute?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  const runId=sourceRunId||mcDecisionActiveRunId.value||'mcr_m1';
  const partKey=externalPartKey||mcDecisionPartKey.value||'shift-S';
  mcDecisionActiveRunId.value=runId;
  mcDecisionPartKey.value=partKey;
  mcTab.value='decision';
  mcDecisionErrorCode.value='';
  mcDecisionErrorMessage.value='';
  writeMonthCloseRoute({
    section:'close',
    book:mcBookCode.value||'RSBU',
    period:mcPeriod.value||activePeriod.value,
    tab:'decision',
    runId,
    partKey,
  },opts.pushRoute===false?'replace':'push');
  if(!props.api.loadMonthCloseLatePart || !mcDecisionPerms.value.canReadSource){
    if(!mcDecisionPerms.value.canReadSource)revokeDecisionSourceAccess();
    return;
  }
  const ep=mcDecisionEpoch;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  try{
    const loaded=await props.api.loadMonthCloseLatePart({
      orgId:org,
      bookCode:mcBookCode.value||'RSBU',
      postingPeriod:mcPeriod.value||activePeriod.value,
      sourceRunId:runId,
      externalPartKey:partKey,
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
    });
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(loaded.orgId!==org){
      revokeDecisionSourceAccess('aifina.auth.permission_denied');
      return;
    }
    mcDecisionSourceRevoked.value=false;
    mcDecisionPart.value=loaded;
    mcDecisionOption.value=loaded.options[0]??null;
    mcDecisionDecemberState.value=loaded.periodState;
  }catch(e){
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      revokeDecisionSourceAccess(e instanceof PersonaProblem?e.code:'aifina.auth.permission_denied');
    }else{
      mcDecisionErrorCode.value=e instanceof PersonaProblem?e.code:'';
      mcDecisionErrorMessage.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить позднюю часть.';
    }
  }
}
async function runDecisionD1(intentKey:string,body:Readonly<Record<string,unknown>>,priorSend:number){
  if(!props.api.recordLateDateDecision)return;
  const ep=mcDecisionEpoch;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const sendCount=priorSend+1;
  mcDecisionErrorCode.value='';
  mcDecisionErrorMessage.value='';
  setDecisionAttempt('decisionD1',{step:'decisionD1',intentKey,status:'submitting',sendCount,receiptId:'',effects:0,replayed:false,errorCode:'',note:'',frozenBody:body});
  try{
    const receipt=await props.api.recordLateDateDecision({
      orgId:org,
      intentKey,
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
      body,
    });
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(receipt.groupConfirmed||receipt.postingGroupId){
      mcDecisionErrorCode.value='aifina.ledger.date_decision_must_not_confirm_group';
      mcDecisionErrorMessage.value='Решение D1 не может само подтверждать группу проводок.';
      setDecisionAttempt('decisionD1',{step:'decisionD1',intentKey,status:'rejected',sendCount,receiptId:'',effects:0,replayed:false,errorCode:mcDecisionErrorCode.value,note:mcDecisionErrorMessage.value,frozenBody:body});
      return;
    }
    mcDecisionReceipt.value=receipt;
    setDecisionAttempt('decisionD1',{
      step:'decisionD1',
      intentKey,
      status:'committed',
      sendCount,
      receiptId:receipt.decisionId,
      effects:receipt.replayedWithoutNewDecision?0:1,
      replayed:receipt.replayedWithoutNewDecision,
      errorCode:'',
      note:receipt.resolution==='redirect_open_period'?MC_NO_SILENT_REDIRECT_MESSAGE:'D1 записано без проведения группы проводок.',
      frozenBody:body,
    });
  }catch(e){
    if(ep!==mcDecisionEpoch||protectedViewLocked.value)return;
    handleDecisionStepError('decisionD1',intentKey,body,sendCount,e);
  }
}
async function submitDecisionD1(){
  const check=validateD1Submission({
    part:mcDecisionPart.value,
    option:mcDecisionOption.value,
    reason:mcDecisionReason.value,
    permissions:mcDecisionPerms.value,
  });
  if(!check.ok){
    mcDecisionErrorCode.value=check.code;
    mcDecisionErrorMessage.value=check.message;
    if(check.code==='aifina.contract.incompatible_version'){
      setDecisionAttempt('decisionD1',{step:'decisionD1',intentKey:makeDecisionIntentKey('d1'),status:'read_only_client',sendCount:0,receiptId:'',effects:0,replayed:false,errorCode:check.code,note:check.message});
    }
    return;
  }
  const part=mcDecisionPart.value!;
  const option=mcDecisionOption.value!;
  const intentKey=makeDecisionIntentKey('d1');
  const body=buildD1CommandBody({
    intentKey,
    orgId:activeOrg.value,
    actorId:page.value?.actorId??'',
    bookCode:mcBookCode.value||'RSBU',
    part,
    option,
    reason:mcDecisionReason.value,
  });
  await runDecisionD1(intentKey,body,0);
}
async function retryDecisionD1(){
  const prev=mcDecisionAttempts.value.decisionD1;
  if(!prev?.frozenBody)return;
  await runDecisionD1(prev.intentKey,prev.frozenBody,prev.sendCount);
}
async function runPostByD1(postingIntentKey:string,body:Readonly<Record<string,unknown>>,priorSend:number){
  if(!props.api.postLatePartByDecision)return;
  const ep=mcDecisionEpoch;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const sendCount=priorSend+1;
  mcDecisionErrorCode.value='';
  mcDecisionErrorMessage.value='';
  setDecisionAttempt('postPart',{step:'postPart',intentKey:postingIntentKey,status:'submitting',sendCount,receiptId:'',effects:0,replayed:false,errorCode:'',note:'',frozenBody:body});
  try{
    const receipt=await props.api.postLatePartByDecision({
      orgId:org,
      postingIntentKey,
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
      body,
    });
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    mcDecisionPosting.value=receipt;
    setDecisionAttempt('postPart',{
      step:'postPart',
      intentKey:postingIntentKey,
      status:'committed',
      sendCount,
      receiptId:receipt.postingGroupId,
      effects:receipt.replayedWithoutNewPosting?0:1,
      replayed:receipt.replayedWithoutNewPosting,
      errorCode:'',
      note:'Группа S проведена один раз; M1 остаётся прежней до C2.',
      frozenBody:body,
    });
  }catch(e){
    if(ep!==mcDecisionEpoch||protectedViewLocked.value)return;
    handleDecisionStepError('postPart',postingIntentKey,body,sendCount,e);
  }
}
async function submitPostByD1(explicitKey?:string){
  const d1=mcDecisionReceipt.value;
  const part=mcDecisionPart.value;
  if(!d1||!part){
    mcDecisionErrorCode.value='aifina.ledger.late_date_decision_required';
    mcDecisionErrorMessage.value=MC_DECISION_REQUIRED_MESSAGE;
    return;
  }
  const postingIntentKey=(explicitKey??makeDecisionIntentKey('p1')).trim();
  if(!postingIntentKey||postingIntentKey===d1.intentKey){
    mcDecisionErrorCode.value='aifina.ledger.separate_posting_key_required';
    mcDecisionErrorMessage.value=MC_SEPARATE_POST_KEY_MESSAGE;
    return;
  }
  if(!mcDecisionPerms.value.canPostLateDoc){
    mcDecisionErrorCode.value='aifina.auth.permission_denied';
    mcDecisionErrorMessage.value=MC_DECISION_FORBIDDEN_MESSAGE;
    return;
  }
  const body=buildPostByDecisionBody({
    postingIntentKey,
    orgId:activeOrg.value,
    actorId:page.value?.actorId??'',
    bookCode:mcBookCode.value||'RSBU',
    part,
    decision:d1,
    reason:mcDecisionReason.value||'Проведение по решению D1',
  });
  await runPostByD1(postingIntentKey,body,0);
}
async function retryPostByD1(){
  const prev=mcDecisionAttempts.value.postPart;
  if(!prev?.frozenBody)return;
  await runPostByD1(prev.intentKey,prev.frozenBody,prev.sendCount);
}
async function runRecloseC2(intentKey:string,predecessor:string,body:Readonly<Record<string,unknown>>,priorSend:number){
  if(!props.api.triggerMonthCloseReclose)return;
  const ep=mcDecisionEpoch;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const sendCount=priorSend+1;
  mcDecisionErrorCode.value='';
  mcDecisionErrorMessage.value='';
  setDecisionAttempt('recloseC2',{step:'recloseC2',intentKey,status:'submitting',sendCount,receiptId:'',effects:0,replayed:false,errorCode:'',note:'',frozenBody:body});
  try{
    const cmp=await props.api.triggerMonthCloseReclose({
      orgId:org,
      intentKey,
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
      predecessorRunId:predecessor,
      body,
    });
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(org && cmp.orgId && cmp.orgId!==org){
      revokeDecisionSourceAccess('aifina.auth.permission_denied');
      return;
    }
    mcDecisionComparison.value=cmp;
    mcDecisionActiveRunId.value=cmp.activeRunId;
    setDecisionAttempt('recloseC2',{
      step:'recloseC2',
      intentKey,
      status:'committed',
      sendCount,
      receiptId:cmp.m2RunId,
      effects:cmp.replayed?0:1,
      replayed:cmp.replayed,
      errorCode:'',
      note:'M2 активна; заменённые записи M1 сторнированы 1-к-1.',
      frozenBody:body,
    });
  }catch(e){
    if(ep!==mcDecisionEpoch||protectedViewLocked.value)return;
    handleDecisionStepError('recloseC2',intentKey,body,sendCount,e);
  }
}
async function submitRecloseC2(explicitPredecessor?:string){
  if(mcDecisionPerms.value.readOnlyClient){
    setDecisionAttempt('recloseC2',{step:'recloseC2',intentKey:makeDecisionIntentKey('c2'),status:'read_only_client',sendCount:0,receiptId:'',effects:0,replayed:false,errorCode:'aifina.contract.incompatible_version',note:MC_READONLY_CLIENT_MESSAGE});
    mcDecisionErrorCode.value='aifina.contract.incompatible_version';
    mcDecisionErrorMessage.value=MC_READONLY_CLIENT_MESSAGE;
    return;
  }
  if(!mcDecisionPerms.value.canRerunClose){
    mcDecisionErrorCode.value='aifina.auth.permission_denied';
    mcDecisionErrorMessage.value=MC_DECISION_FORBIDDEN_MESSAGE;
    return;
  }
  const pred=explicitPredecessor??mcDecisionActiveRunId.value;
  if(pred!==mcDecisionActiveRunId.value){
    mcDecisionErrorCode.value='aifina.ledger.predecessor_mismatch';
    mcDecisionErrorMessage.value=MC_PREDECESSOR_DRIFT_MESSAGE;
    return;
  }
  const intentKey=makeDecisionIntentKey('c2');
  const body=buildRecloseC2Body({
    intentKey,
    orgId:activeOrg.value,
    bookCode:mcBookCode.value||'RSBU',
    postingPeriod:mcPeriod.value||activePeriod.value,
    expectedPredecessorRunId:pred,
    partKey:mcDecisionPart.value?.externalPartKey??mcDecisionPartKey.value,
    decisionId:mcDecisionReceipt.value?.decisionId??'',
    ...(mcDecisionPosting.value?{postingGroupId:mcDecisionPosting.value.postingGroupId}:{}),
  });
  await runRecloseC2(intentKey,pred,body,0);
}
async function retryRecloseC2(){
  const prev=mcDecisionAttempts.value.recloseC2;
  if(!prev?.frozenBody)return;
  const pred=typeof prev.frozenBody['expectedPredecessorRunId']==='string'?prev.frozenBody['expectedPredecessorRunId']:mcDecisionActiveRunId.value;
  await runRecloseC2(prev.intentKey,pred,prev.frozenBody,prev.sendCount);
}
async function submitPeriodReopen(approverActorId:string){
  const part=mcDecisionPart.value;
  const currentState=part?.periodState??mcDecisionDecemberState.value;
  const currentEpoch=part?.periodEpoch??1;
  const guard=validateReopenGuard({
    currentState,
    currentEpoch,
    expectedEpoch:currentEpoch,
    requesterActorId:page.value?.actorId??'',
    approverActorId,
  });
  if(!guard.ok){
    mcDecisionErrorCode.value=guard.code;
    mcDecisionErrorMessage.value=guard.message;
    return;
  }
  if(!props.api.requestPeriodReopen){
    mcDecisionErrorCode.value='aifina.ledger.route_not_mounted';
    mcDecisionErrorMessage.value='HTTP-маршрут открытия периода ещё не подключён в aifina-api.';
    return;
  }
  const intentKey=makeDecisionIntentKey('reopen');
  const ep=mcDecisionEpoch;
  try{
    const res=await props.api.requestPeriodReopen({
      orgId:activeOrg.value,
      intentKey,
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
      bookCode:mcBookCode.value||'RSBU',
      postingPeriod:mcPeriod.value||activePeriod.value,
      currentState,
      currentEpoch,
      expectedEpoch:currentEpoch,
      requesterActorId:page.value?.actorId??'',
      approverActorId,
      reason:mcDecisionReason.value||'Открытие периода двумя участниками',
    });
    if(ep!==mcDecisionEpoch||protectedViewLocked.value)return;
    mcDecisionDecemberState.value=res.periodState;
    if(mcDecisionPart.value){
      mcDecisionPart.value={...mcDecisionPart.value,periodState:res.periodState,periodEpoch:res.periodEpoch};
    }
    setDecisionAttempt('reopenPeriod',{step:'reopenPeriod',intentKey,status:'committed',sendCount:1,receiptId:res.approvalId,effects:res.replayed?0:1,replayed:res.replayed,errorCode:'',note:'Период возвращён в мягкое закрытие.'});
  }catch(e){
    if(ep!==mcDecisionEpoch||protectedViewLocked.value)return;
    handleDecisionStepError('reopenPeriod',intentKey,{},1,e);
  }
}
async function reconcileDecisionStep(step:McDecisionStepKind){
  const cur=mcDecisionAttempts.value[step];
  if(!cur?.intentKey||!props.api.lookupMonthCloseStepReceipt)return;
  const ep=mcDecisionEpoch;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  try{
    const res=await props.api.lookupMonthCloseStepReceipt({
      orgId:org,
      intentKey:cur.intentKey,
      commandKey:commandKeyForStep(step),
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
    });
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(res.comparison?.orgId && org && res.comparison.orgId!==org){
      revokeDecisionSourceAccess('aifina.auth.permission_denied');
      return;
    }
    if(res.status==='committed'||res.decision||res.posting||res.comparison){
      mcDecisionSourceRevoked.value=false;
      mcDecisionErrorCode.value='';
      mcDecisionErrorMessage.value='';
    }
    setDecisionAttempt(step,{
      step,
      intentKey:cur.intentKey,
      status:res.status,
      sendCount:cur.sendCount,
      receiptId:res.receiptId,
      effects:res.effects,
      replayed:res.replayed,
      errorCode:res.errorCode,
      note:res.note,
      ...(cur.frozenBody?{frozenBody:cur.frozenBody}:{}),
    });
    if(res.decision)mcDecisionReceipt.value=res.decision;
    if(res.posting)mcDecisionPosting.value=res.posting;
    if(res.comparison){
      mcDecisionComparison.value=res.comparison;
      mcDecisionActiveRunId.value=res.comparison.activeRunId;
    }
  }catch(e){
    if(ep!==mcDecisionEpoch||seq!==scopeSeq.value||org!==activeOrg.value||protectedViewLocked.value)return;
    if(isAuthFailure(e)){
      revokeDecisionSourceAccess(e instanceof PersonaProblem?e.code:'aifina.auth.permission_denied');
    }else{
      mcDecisionErrorCode.value=e instanceof PersonaProblem?e.code:'';
      mcDecisionErrorMessage.value=`Не удалось сверить квитанцию по ключу ${cur.intentKey}.`;
    }
  }
}
function makeMonthCloseIntentKey():string {
  const rand=typeof crypto!=='undefined' && typeof crypto.randomUUID==='function'
    ? crypto.randomUUID().replaceAll('-','')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2,12)}`;
  return `mc-${mcBookCode.value.toLowerCase()}-${(mcPeriod.value||activePeriod.value).replace('-','')}-${rand}`.slice(0,96);
}
async function openMonthCloseConsent(requestedRunId?:string,opts:{pushRoute?:boolean}={}){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  mcTab.value='consent';
  mcError.value='';
  writeMonthCloseRoute({
    section:'close',
    book:mcBookCode.value,
    period:mcPeriod.value||activePeriod.value,
    tab:'consent',
    ...(requestedRunId?{runId:requestedRunId}:{runId:''}),
  },opts.pushRoute===false?'replace':'push');
  if(props.api.loadMonthCloseConsentDraft){
    const seq=scopeSeq.value;
    const org=activeOrg.value;
    const role=active.value?.role??'';
    try{
      const draft=await props.api.loadMonthCloseConsentDraft({
        orgId:org,
        bookCode:mcBookCode.value,
        postingPeriod:mcPeriod.value||activePeriod.value,
      });
      if(seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
      mcConsentDraft.value=draft;
    }catch(e){
      if(seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
      mcConsentDraft.value=null;
      mcError.value=e instanceof PersonaProblem?e.message:'Не удалось загрузить состав согласия.';
    }
  }
  await loadMonthCloseHistory(requestedRunId);
}
function addMonthCloseWarningAck(ack:McWarningAck){
  const draft=mcConsentDraft.value;
  if(!draft||!mcRoleCaps.value.canAckWarning)return;
  mcConsentDraft.value={
    ...draft,
    warningAcks:[
      ...draft.warningAcks,
      {
        ...ack,
        exceptionId:ack.exceptionId??ack.ruleCode,
        snapshotDigest:ack.snapshotDigest??draft.expectedReconciliationDigest,
        recordedAtMs:ack.recordedAtMs??Date.now(),
      },
    ],
  };
}
async function submitMonthClose(reuseKey?:string){
  if(protectedViewLocked.value||errorIsAuth.value||mismatch.value||!monthCloseActive.value)return;
  const draft=mcConsentDraft.value;
  if(!draft)return;
  const intentKey=reuseKey??makeMonthCloseIntentKey();
  const org=activeOrg.value;
  const liveSnap=mcSnapshot.value;
  const activeRunId=mcRuns.value.find(r=>r.status==='SUCCEEDED')?.id??null;
  const precheck=validateConsentBeforeSubmit(
    draft,
    {
      policyVersion:liveSnap?.policyVersion??draft.expectedPolicyVersion,
      reconciliationDigest:liveSnap?.reconciliationDigest??draft.expectedReconciliationDigest,
      financialFingerprint:liveSnap?.financialFingerprint??draft.expectedFinancialFingerprint,
      hasBlockingFinding:mcHasBlocking.value,
      activeRunId,
    },
    mcRoleCaps.value,
  );
  if(!precheck.ok){
    mcPendingAttempt.value={
      intentKey,
      orgId:org,
      bookCode:draft.bookCode,
      postingPeriod:draft.postingPeriod,
      policyVersion:draft.expectedPolicyVersion,
      reconciliationDigest:draft.expectedReconciliationDigest,
      financialFingerprint:draft.expectedFinancialFingerprint,
      budgetVersion:draft.budget.budgetVersion,
      outcome:precheck.code==='aifina.contract.incompatible_version'
        ?'read_only_client'
        :precheck.code==='aifina.authz.permission_denied'
          ?'forbidden'
          :'rejected',
      message:precheck.message,
    };
    return;
  }
  if(!props.api.submitMonthCloseRun){
    mcPendingAttempt.value={
      intentKey,
      orgId:org,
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
  const payload=buildMonthCloseRunPayload(intentKey,draft,page.value?.actorId);
  const seq=scopeSeq.value;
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
    if(e instanceof PersonaProblem && (e.status===426 || e.code==='aifina.contract.incompatible_version')){
      mcPendingAttempt.value={
        ...mcPendingAttempt.value!,
        outcome:'read_only_client',
        message:MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
        ...(reqId?{supportRef:reqId}:{}),
      };
      return;
    }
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
      clientVersion:mcConsentDraft.value?.clientContractVersion??MONTH_CLOSE_CLIENT_VERSION,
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
    if(e instanceof PersonaProblem && (e.status===426 || e.code==='aifina.contract.incompatible_version')){
      mcPendingAttempt.value={
        ...cur,
        outcome:'read_only_client',
        message:MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
      };
      return;
    }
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
    resetFinBridgeState(true);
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
    resetFinBridgeState(true);
      mcStatus.value='forbidden';
      mcError.value=MONTH_CLOSE_FOREIGN_ORG_MESSAGE;
      return;
    }
    if(perms && snap.permissionsVersion && snap.permissionsVersion!==perms){
      resetMonthCloseState(true);
    resetFinBridgeState(true);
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
      ownerRole:item.ownerRole,
      itemCount:item.itemCount,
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
        originConfirmed:item.originConfirmed,
        sourceCode:item.ruleCode,
        displayCode:item.displayCode,
        ...(refV2?.origin.checkVersion?{checkVersion:refV2.origin.checkVersion}:{}),
        ...(opts.candidateId?{candidateId:opts.candidateId}:{}),
        ...(item.listPosition!==undefined?{position:item.listPosition}:{}),
      },
      controller.signal,
    );
    if(controller.signal.aborted||dSeq!==mcDrilldownSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    if(org && detail.orgId && detail.orgId!==org){
      mcDrilldown.value=null;
      mcNotice.value='';
      mcDrilldownStatus.value='forbidden';
      mcDrilldownError.value=MONTH_CLOSE_FOREIGN_ORG_MESSAGE;
      return;
    }
    mcDrilldown.value={
      ...detail,
      ownerRole:detail.ownerRole??item.ownerRole,
      itemCount:detail.itemCount??item.itemCount,
      readonlyOnly:detail.readonlyOnly || !item.originConfirmed,
    };
    mcDrilldownStatus.value='open';
  }catch(e){
    if(controller.signal.aborted||dSeq!==mcDrilldownSeq||seq!==scopeSeq.value||org!==activeOrg.value||role!==(active.value?.role??'')||protectedViewLocked.value)return;
    mcDrilldown.value=null;
    if(isAuthFailure(e)){
      mcNotice.value='';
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
watch(currentDirectionScope,(next,prev)=>{
  if(next!==prev){
    resetGlobalPalette(true);
  }
});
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
  && (section.value==='approvals' || section.value==='requests' || (section.value==='treasury' && active.value.role!=='cfo'))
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
  // Matches crates/aifina-authz/src/persona_masks.rs: bank_treasury_operator has create only, not approve.
  const canApprove=Boolean(canRead && role==='cfo');
  return {
    orgId:activeOrg.value||'',
    actorId:page.value?.actorId??'',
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
watch([()=>Boolean(page.value && budgetReviewActive.value),activeOrg,()=>page.value?.actorId??''],([isActive])=>{
  if(!isActive)return;
  const route=readReviewRoute();
  void (async()=>{
    await budgetReviewController.load();
    if(route.attemptKey){
      await budgetReviewController.restoreFromRoute(route);
    }
  })();
});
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
  active:computed(()=>bankStatementsActive.value || reconActive.value),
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
async function retryJournalReadLastAction(){
  const act=lastAction.value;
  if(!act || act.status!=='committed' || !props.api.readJournalGroup || mismatch.value)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const read=await props.api.readJournalGroup(act.docId,{
    ...(org?{expectedOrgId:org}:{}),
    ...(act.receiptRef?{expectedReceiptId:act.receiptRef}:{}),
  });
  if(seq!==scopeSeq.value || org!==activeOrg.value || lastAction.value?.attemptKey!==act.attemptKey)return;
  lastAction.value={
    ...act,
    status:'committed',
    receiptRef:act.receiptRef,
    journalEntryId:read.status==='found'?(read.journalEntryId??act.journalEntryId):act.journalEntryId,
    journalReadStatus:read.status,
    journalEntries:read.entries,
    journalPostingGroupId:read.postingGroupId??act.journalPostingGroupId,
    journalRequestId:read.requestId,
    journalReason:read.reason,
  };
  if(read.status==='found' && read.journalEntryId){
    entry.value=read.journalEntryId;
    reversed.value=false;
  }
}
const lastOsvDocument=shallowRef<{documentId:string;accountId:string;entryId:string;bookCode:string;side:OsvSide}|null>(null);
function onTrialBalanceOpenDocument(documentId:string,context:{accountId:string;entryId:string;bookCode:string;side:OsvSide}){
  lastOsvDocument.value={documentId,...context};
  if(active.value?.role==='external_auditor'){
    auditorInitialDocId.value=documentId;
  }
  entry.value=context.entryId;
  reversed.value=false;
  lastAction.value={
    goal:'Переход из ОСВ к документу',
    status:'committed',
    attemptKey:documentId,
    docId:documentId,
    revision:0,
    idempotencyKey:'',
    receiptRef:'',
    journalEntryId:context.entryId,
    supportRef:'',
    note:`Открыт документ ${documentId} по счёту ${context.accountId} (${context.side==='debit'?'Дт':'Кт'}, книга ${context.bookCode}).`,
  };
}
function onTrialBalanceAccessRevoked(reason:string){
  lastOsvDocument.value=null;
  auditorInitialDocId.value='';
  lockProtectedView(reason,{isAuth:true,clearChoices:true,preserveReceipt:true});
}
function onAuditorOpenDocument(docId:string){
  auditorInitialDocId.value=docId;
  section.value='primary_docs';
  if(typeof window!=='undefined'){
    const u=new URL(window.location.href);
    u.searchParams.set('section','primary_docs');
    u.searchParams.set('docId',docId);
    const nextUrl=`${u.pathname}${u.search}${u.hash}`;
    const curUrl=`${window.location.pathname}${window.location.search}${window.location.hash}`;
    if(nextUrl!==curUrl)window.history.pushState(window.history.state,'',nextUrl);
  }
}
const resolvedReversalContext=computed<ReversalTargetContext>(()=>{
  if(props.reversalContext)return props.reversalContext;
  const act=lastAction.value;
  if(act && act.journalEntryId===entry.value){
    return {
      sourceVersion:act.revision,
      sourceCurrency:'RUB',
      canReverse:!errorIsAuth.value && !mismatch.value,
    };
  }
  return {
    sourceCurrency:'RUB',
    canReverse:!errorIsAuth.value && !mismatch.value,
  };
});
async function checkReversalSourceState(entryId:string,expectedVersion?:string|number):Promise<ReversalSourceCheck>{
  if(mismatch.value || errorIsAuth.value){
    return {status:'forbidden',reason:'Контекст компании или полномочия не подтверждены.'};
  }
  if(props.checkReversalSourceState){
    return props.checkReversalSourceState(entryId,expectedVersion);
  }
  const act=lastAction.value;
  if(act && act.docId && act.journalEntryId===entryId && props.api.readJournalGroup){
    const read=await props.api.readJournalGroup(act.docId,{
      ...(activeOrg.value?{expectedOrgId:activeOrg.value}:{}),
      ...(act.receiptRef?{expectedReceiptId:act.receiptRef}:{}),
    });
    if(read.status==='forbidden'){
      return {status:'forbidden',...(read.requestId?{requestId:read.requestId}:{}),...(read.reason?{reason:read.reason}:{})};
    }
    if(read.status==='found' && read.journalEntryId && read.journalEntryId!==entryId){
      return {status:'stale_version',currentVersion:read.journalEntryId};
    }
  }
  return {status:'ok',...(expectedVersion!==undefined?{currentVersion:expectedVersion}:{})};
}
function onReversalRefreshSource(){
  const dest=active.value;
  if(dest){
    void rereadCurrentScreenAfterAction(scopeSeq.value,activeOrg.value,dest.role,dest.screenKey);
  }
}
function onReversalEscalate(reason:'authority_revoked'|'period_closed'|'version_conflict'){
  const label=reason==='authority_revoked'
    ?'Передано решение: отзыв полномочий'
    :reason==='period_closed'
      ?'Передано решение: закрытый период'
      :'Передано решение: конфликт версий';
  lastAction.value={
    goal:'Эскалация исправления',
    status:'rejected',
    attemptKey:entry.value,
    docId:lastAction.value?.docId??entry.value,
    revision:lastAction.value?.revision??0,
    idempotencyKey:'',
    receiptRef:lastAction.value?.receiptRef??'',
    journalEntryId:entry.value||null,
    supportRef:'',
    note:label,
  };
  closePanel(true);
}
async function reconcileLastAction(){
  const act=lastAction.value;
  if(!act || act.status!=='uncertain' || reconcilingLastAction.value || mismatch.value)return;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const actor=page.value?.actorId||active.value?.role||'';
  let authErr:unknown=null;
  reconcilingLastAction.value=true;
  try {
    const hasLookup=Boolean(props.api.reconcilePost || props.api.lookupJournal);
    const lookupFn:AttemptOutcomeLookupFn|null=hasLookup?async({orgId,actorId,attemptKey})=>{
      try {
        if(props.api.reconcilePost){
          const res=await props.api.reconcilePost(act.docId,act.revision,attemptKey);
          if(res.outcome==='posted'){
            return {
              orgId:res.orgId??orgId,
              actorId,
              attemptKey,
              status:'committed',
              ...(res.cmdReceiptId?{receiptId:res.cmdReceiptId}:{}),
              ...(res.journalEntryId?{postingGroupId:res.journalEntryId}:{}),
            };
          }
          if(res.outcome==='draft'){
            return {
              orgId:res.draft?.orgId??orgId,
              actorId,
              attemptKey,
              status:'rejected',
              reason:'Подтверждено: документ остался в черновиках.',
            };
          }
          return {
            orgId,
            actorId,
            attemptKey,
            status:'pending',
            reason:res.reason,
          };
        }
        const jrn=await props.api.lookupJournal!(act.docId);
        return jrn
          ? {orgId,actorId,attemptKey,status:'committed',postingGroupId:jrn}
          : {orgId,actorId,attemptKey,status:'pending',reason:'Квитанция ещё не подтверждена.'};
      } catch(err){
        if(isAuthFailure(err))authErr=err;
        throw err;
      }
    }:null;
    const rec=await supportCtrl.lookupAttemptOutcome(
      {orgId:org,actorId:actor,attemptKey:act.idempotencyKey||act.attemptKey},
      lookupFn,
    );
    supportRev.value=supportCtrl.revision;
    if(authErr!==null)throw authErr;
    if(seq!==scopeSeq.value || org!==activeOrg.value || lastAction.value?.attemptKey!==act.attemptKey || !rec)return;
    if(rec.status==='committed'){
      const receiptRef=rec.receiptId && CMD_RECEIPT_RE.test(rec.receiptId)?rec.receiptId:act.receiptRef;
      const journalEntryId=rec.postingGroupId ?? act.journalEntryId ?? null;
      lastAction.value={...act,status:'committed',receiptRef,journalEntryId,note:'Подтверждено чтением квитанции без повтора.'};
      if(journalEntryId){entry.value=journalEntryId;reversed.value=false;}
      snapshotOffline.value=false;
      if(!errorIsAuth.value)error.value='';
    } else if(rec.status==='rejected'){
      lastAction.value={...act,status:'rejected',note:rec.reason||'Подтверждено: документ остался в черновиках.'};
    } else if(rec.status==='unavailable'){
      lastAction.value={...act,status:'uncertain',note:supportCtrl.notice||`Статус попытки недоступен. ${SUPPORT_CONTACT_FALLBACK}`};
    } else {
      lastAction.value={...act,status:'uncertain',note:'Проверяем результат — квитанция ещё не подтверждена.'};
    }
  } catch(e){
    if(seq!==scopeSeq.value || org!==activeOrg.value)return;
    if(isAuthFailure(e)){
      reset(false);
      problem(e);
      return;
    }
    errorSupportRef.value=e instanceof PersonaProblem?safeRef(e.requestId):errorSupportRef.value;
    lastAction.value={...act,status:'uncertain',note:`Не удалось сверить квитанцию. Повтор отправки остановлен. ${SUPPORT_CONTACT_FALLBACK}`};
    problem(e);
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
    const rolesRoute=readOrgRolesRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='roles'){
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
        void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      } else if(adminRoute.section==='plugins'){
        resetAdminRolesState(false);
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
      if(fallback==='roles')void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      else resetAdminRolesState(false);
    }
  }
  if(active.value?.role==='instance_admin'){
    const instRoute=readInstanceAdminRoute();
    const allowed=active.value.navSections??[];
    if(instRoute.section && allowed.includes(instRoute.section)){
      section.value=instRoute.section;
      if(instRoute.section==='plugins'){
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:instRoute.instId||activeInstallationId.value});
      } else if(instRoute.section==='licensing'){
        resetInstancePluginsState(false);
        resetInstanceSystemState(false);
        void loadInstanceLicensing({requestedLeaseId:readLicensingLeaseParam(),requestedInstId:instRoute.instId||activeInstallationId.value});
      } else if(instRoute.section==='system'){
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        void loadInstanceSystem({requestedServiceId:readSystemServiceParam(),requestedInstId:instRoute.instId||activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
      }
    }
  }
  if(active.value?.role==='warehouse_marketplace'){
    const wRoute=readWarehouseStockRoute();
    const sRoute=readWarehouseSellersRoute();
    const stkRoute=readWarehouseStocktakesRoute();
    const allowed=active.value.navSections??[];
    if(wRoute.section && allowed.includes(wRoute.section)){
      section.value=wRoute.section;
      if(wRoute.section==='stock'||wRoute.section==='movements'){
        resetWarehouseSellersState(false);
        if(wRoute.directionId)wmsDirectionId.value=wRoute.directionId;
        if(wRoute.warehouseId)wmsWarehouseId.value=wRoute.warehouseId;
        void loadWarehouseStock({requestedLotId:wRoute.lotId});
      } else if(wRoute.section==='sellers'){
        resetWarehouseStockState(false);
        resetWarehouseStocktakesState(false);
        wmsCabinetId.value=sRoute.cabinetId;
        wmsSellerDetailView.value=sRoute.view;
        void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
      } else if(wRoute.section==='stocktakes'){
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
        wmsStkFilter.value=stkRoute.status;
        wmsStkWarehouseFilter.value=stkRoute.warehouseId;
        setWmsStkFocusTarget(stkRoute.stocktakeId?'detail_close':'heading');
        void loadWarehouseStocktakes({resetSelected:true,requestedStocktakeId:stkRoute.stocktakeId});
      } else {
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
        resetWarehouseStocktakesState(false);
      }
    } else if(wRoute.section==='movements' && !allowed.includes('movements')){
      resetWarehouseStockState(false);
      section.value=allowed.includes('stock')?'stock':(allowed[0]??'');
      routeNotice.value=WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE;
      writeWarehouseStockRoute({section:section.value,lotId:''},'replace');
    } else if(stkRoute.section==='stocktakes' && !allowed.includes('stocktakes')){
      resetWarehouseStocktakesState(true);
      const fallback=allowed.includes('stock')?'stock':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE;
      writeWarehouseStocktakesRoute({section:fallback,status:'',warehouseId:'',stocktakeId:''},'replace');
    }
  }
  if(active.value?.role==='cfo'){
    const pRoute=readCfoMgmtPnlRoute();
    const allowed=active.value.navSections??[];
    if(pRoute.section==='mgmt_pnl' && !allowed.includes('mgmt_pnl')){
      resetCfoMgmtPnlState(false);
      const fallback=allowed.includes('treasury')?'treasury':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE;
      writeCfoMgmtPnlRoute({section:fallback,period:'',directionId:'',articleId:''},'replace');
    } else if(pRoute.section==='mgmt_pnl' && allowed.includes('mgmt_pnl')){
      section.value='mgmt_pnl';
      if(pRoute.period)cfoPnlPeriod.value=pRoute.period;
      cfoPnlSelectedDir.value=pRoute.directionId;
      setCfoPnlFocusTarget(pRoute.articleId?'detail_close':'heading');
      void loadCfoMgmtPnl({requestedArticleId:pRoute.articleId});
    }
  }
  if(active.value?.role==='hr_payroll'){
    const hRoute=readHrOrdersRoute();
    const tsRoute=readHrTimesheetsRoute();
    const prRoute=readHrPayrollRunsRoute();
    const piiRoute=readHrPiiCardsRoute();
    const allowed=active.value.navSections??[];
    if(hRoute.section==='hr_orders' && !allowed.includes('hr_orders')){
      resetHrOrdersState(false);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_ORDERS_ROUTE_REVOKED_MESSAGE;
      writeHrOrdersRoute({section:fallback,period:'',employeeId:'',contractId:'',orderId:''},'replace');
    } else if(tsRoute.section==='timesheets' && !allowed.includes('timesheets')){
      resetHrTimesheetsState(false);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE;
      writeHrTimesheetsRoute({section:fallback,period:'',departmentId:'',rowId:''},'replace');
    } else if(prRoute.section==='payroll_runs' && !allowed.includes('payroll_runs')){
      resetHrPayrollRunsState(false);
      const fallback=allowed.includes('hr_orders')?'hr_orders':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE;
      writeHrPayrollRunsRoute({section:fallback,period:'',rowId:''},'replace');
    } else if(piiRoute.section==='pii_cards' && !allowed.includes('pii_cards')){
      resetHrPiiCardsState(true);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_PII_CARDS_ROUTE_REVOKED_MESSAGE;
      writeHrPiiCardsRoute({section:fallback,employeeId:'',filter:''},'replace');
    } else if(hRoute.section && allowed.includes(hRoute.section)){
      section.value=hRoute.section;
      if(hRoute.section==='hr_orders'){
        resetHrPiiCardsState(false);
        if(hRoute.period)hrOrdersPeriod.value=hRoute.period;
        hrSelectedEmployeeId.value=hRoute.employeeId;
        hrSelectedContractId.value=hRoute.contractId;
        setHrFocusTarget(hRoute.orderId?'detail_close':'heading');
        void loadHrOrders({requestedOrderId:hRoute.orderId,preservePanel:hasPendingHrDraft()});
      } else if(hRoute.section==='timesheets'){
        resetHrPiiCardsState(false);
        if(tsRoute.period)hrTsPeriod.value=tsRoute.period;
        hrTsSelectedDept.value=tsRoute.departmentId;
        setHrTsFocusTarget(tsRoute.rowId?'detail_close':'heading');
        void loadHrTimesheets({requestedRowId:tsRoute.rowId,preservePanel:hasPendingHrTsClarify()});
      } else if(hRoute.section==='payroll_runs'){
        resetHrPiiCardsState(false);
        if(prRoute.period)hrPrPeriod.value=prRoute.period;
        setHrPrFocusTarget(prRoute.rowId?'detail_close':'heading');
        void loadHrPayrollRuns({requestedRowId:prRoute.rowId,preservePanel:hasPendingHrPrPreview()});
      } else if(hRoute.section==='pii_cards'){
        hrPiiFilter.value=piiRoute.filter;
        setHrPiiFocusTarget(piiRoute.employeeId?'detail_close':'heading');
        void loadHrPiiCards({requestedEmployeeId:piiRoute.employeeId});
      } else {
        resetHrPiiCardsState(false);
        if(!hasPendingHrDraft()){
          hrPanelMode.value='none';
          hrSelectedOrder.value=null;
        }
        if(!hasPendingHrTsClarify()){
          hrTsPanelMode.value='none';
          hrTsSelectedRow.value=null;
        }
        if(!hasPendingHrPrPreview()){
          hrPrPanelMode.value='none';
          hrPrSelectedRow.value=null;
        }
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
function cancelCashBasis(){
  cashBasisSeq++;
  cashBasisAbort?.abort();
  cashBasisAbort=null;
}
function clearCashDayState(clearUrl=false){
  cashRequestSeq++;
  cancelCashBasis();
  dayCompSeq++;
  cashSnapshot.value=null;
  cashReconciliationBasis.value=null;
  cashAccessRequestedMessage.value='';
  cashExpectedSnapshotId.value='';
  cashExpectedPermissionsVersion.value='';
  cashExpectedPolicyEpoch.value=null;
  cashAsOfDay.value='';
  cashHorizonDays.value=30;
  cashCurrency.value='';
  cashDayKind.value='';
  cashOriginSignalId.value='';
  cashPanelState.value={kind:'idle'};
  cashBasisState.value=null;
  dayCompState.value=null;
  dayCompContext=null;
  ownerBankGuideOpen.value=false;
  ownerBankGuideTriggerEl=null;
  clearOwnerTaxState(clearUrl);
  if(clearUrl){
    cashLastConfirmedVersion.value='';
    writeCashDayRoute({asOfDay:'',day:'',snapshotId:'',horizonDays:null,currency:'',dayKind:'',period:''},'replace');
  }
}
function clearOwnerTaxState(clearUrl=false){
  taxRequestSeq++;
  taxBasisSeq++;
  taxBasisItemsAccum=[];
  taxDeadlineState.value={kind:'idle'};
  taxBasisState.value={kind:'idle'};
  taxCalendarGuideOpen.value=false;
  taxCalendarGuideTriggerEl=null;
  taxDeadlineTriggerEl=null;
  if(clearUrl){
    writeTaxDeadlineRoute({deadlineId:'',basisId:''},'replace');
  }
}
function openOwnerTaxCalendarGuide(ev?:Event){
  taxCalendarGuideTriggerEl=ev?.currentTarget instanceof HTMLElement?ev.currentTarget:null;
  if(panel.value==='inspector'){
    closePanel(false);
  }
  taxCalendarGuideOpen.value=true;
  void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-tax-calendar-guide]')?.focus());
}
function closeOwnerTaxCalendarGuide(){
  taxCalendarGuideOpen.value=false;
  const trigger=taxCalendarGuideTriggerEl;
  taxCalendarGuideTriggerEl=null;
  void nextTick(()=>{
    if(trigger?.isConnected){
      trigger.focus();
      return;
    }
    shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-when-empty="check_calendar"],[data-af-tax-when-empty="check_calendar"]')?.focus();
  });
}
function closeOwnerTaxBasis(){
  taxBasisSeq++;
  taxBasisItemsAccum=[];
  taxBasisState.value={kind:'idle'};
  writeTaxDeadlineRoute({basisId:''},'replace');
  void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-heading],[data-af-owner-heading]')?.focus());
}
function backFromTaxDeadline(){
  taxBasisSeq++;
  const trigger=taxDeadlineTriggerEl;
  taxDeadlineTriggerEl=null;
  if(panel.value==='inspector'){
    closePanel(false);
  }
  if(ownerFilter.value==='calendar'){
    ownerFilter.value='';
    writeOwnerRoute({section:'taxes',filter:'',row:ownerSelectedRow.value},'replace');
  }
  void nextTick(()=>{
    if(trigger?.isConnected){
      trigger.focus();
      return;
    }
    shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-primary="open_deadline"],[data-af-owner-heading]')?.focus();
  });
}
async function loadOwnerTaxDeadline(opts:{deadlineId?:string;syncUrl?:boolean;urlMode?:'push'|'replace'}={}){
  if(!ownerAllowedKeys.value.includes('taxes')){
    clearOwnerTaxState(false);
    ownerNavNotice.value='Раздел «Налоги» недоступен для текущей роли.';
    return;
  }
  const seq=++taxRequestSeq;
  const scope=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const expectedPerms=readPermissionsVersion(page.value);
  taxBasisSeq++;
  taxBasisItemsAccum=[];
  taxBasisState.value={kind:'idle'};
  if(!props.api.loadTaxDeadline){
    const fallback=extractTaxDeadlineFromBinding(page.value?.screen.bindings?.['tax_reserve'],org||null);
    if(!fallback){
      taxDeadlineState.value={
        kind:'empty',
        message:'Нет подтверждённых налоговых сроков. Проверьте настройку календаря с бухгалтером.',
      };
      return;
    }
    const coverage=evaluateTaxReserveCoverage(fallback.obligation,fallback.reserve,fallback.calendarConfirmed);
    taxDeadlineState.value={kind:'ready',deadline:fallback,coverage,fromLegacyFallback:true};
    if(opts.syncUrl){
      writeTaxDeadlineRoute({deadlineId:fallback.id},opts.urlMode??'replace');
    }
    void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-deadline-id]')?.focus());
    return;
  }
  taxDeadlineState.value={kind:'loading'};
  try{
    const loaded=await props.api.loadTaxDeadline({
      ...(org?{orgId:org}:{}),
      ...(opts.deadlineId?{deadlineId:opts.deadlineId}:{}),
      ...(expectedPerms?{permissionsVersion:expectedPerms}:{}),
    },session.value?.signal);
    if(seq!==taxRequestSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role)return;
    if(!loaded){
      taxDeadlineState.value={
        kind:'empty',
        message:'Ближайших налоговых сроков в выбранном периоде нет.',
      };
      return;
    }
    if(org && loaded.orgId && loaded.orgId!==org){
      clearOwnerTaxState(false);
      rejectOrgMismatch();
      return;
    }
    const safeBasisId=loaded.basisId && !isChiefTaxCalculationKey(loaded.basisId)?loaded.basisId:null;
    const sanitized={...loaded,basisId:safeBasisId,chiefCalcKey:null};
    if(expectedPerms && sanitized.permissionsVersion && sanitized.permissionsVersion!==expectedPerms){
      clearOwnerTaxState(false);
      errorIsAuth.value=true;
      error.value='Версия полномочий изменилась. Выполните повторный вход для просмотра налогового срока.';
      return;
    }
    const coverage=evaluateTaxReserveCoverage(sanitized.obligation,sanitized.reserve,sanitized.calendarConfirmed);
    taxDeadlineState.value={kind:'ready',deadline:sanitized,coverage,fromLegacyFallback:false};
    if(opts.syncUrl){
      writeTaxDeadlineRoute({deadlineId:sanitized.id},opts.urlMode??'replace');
    }
    void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-deadline-id]')?.focus());
  }catch(e){
    if(seq!==taxRequestSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role)return;
    if(isAbort(e))return;
    const status=e instanceof PersonaProblem?e.status:0;
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAuthFailure(e)){
      clearOwnerTaxState(false);
      errorIsAuth.value=true;
      taxDeadlineState.value={
        kind:'error',
        message:'Доступ к налоговому сроку ограничен или полномочия отозваны. Выполните повторный вход.',
        ...(supportRef?{supportRef}:{}),
        retryable:false,
      };
      return;
    }
    taxDeadlineState.value={
      kind:'error',
      message:'Не удалось загрузить ближайший налоговый срок. Повторите запрос.',
      ...(supportRef?{supportRef}:{}),
      retryable:isNetworkFailure(e) || status>=500 || status===408 || status===429,
    };
  }
}
async function loadOwnerTaxBasis(loadMore=false){
  const cur=taxDeadlineState.value;
  if(cur.kind!=='ready' || !cur.deadline.basisId)return;
  const deadlineId=cur.deadline.id;
  const basisId=cur.deadline.basisId;
  if(isChiefTaxCalculationKey(basisId)){
    taxBasisState.value={
      kind:'denied',
      deadlineId,
      basisId,
      message:'Расчёт налогов главного бухгалтера недоступен через роль руководителя.',
    };
    return;
  }
  const prevReady=taxBasisState.value.kind==='ready' && taxBasisState.value.basisId===basisId
    ? taxBasisState.value
    : null;
  if(loadMore && (!prevReady || !prevReady.hasMore))return;
  const seq=++taxBasisSeq;
  const scope=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const expectedPerms=readPermissionsVersion(page.value);
  const cursor=loadMore?prevReady?.nextCursor??null:null;
  const nextPageNum=loadMore?(prevReady?.page??1)+1:1;
  if(!loadMore){
    taxBasisItemsAccum=[];
    taxBasisState.value={kind:'loading',deadlineId,basisId,loadedCount:0};
    writeTaxDeadlineRoute({deadlineId,basisId},'replace');
  } else if(prevReady){
    taxBasisState.value={...prevReady,loadingMore:true};
  }
  if(!props.api.loadTaxDeadlineBasis){
    taxBasisState.value={
      kind:'denied',
      deadlineId,
      basisId,
      message:'Источник основания недоступен в текущей конфигурации. Обратитесь к бухгалтеру.',
      ...(expectedPerms?{lastConfirmedVersion:expectedPerms}:{}),
    };
    void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-basis-denied]')?.focus());
    return;
  }
  try{
    const res=await props.api.loadTaxDeadlineBasis({
      ...(org?{orgId:org}:{}),
      deadlineId,
      basisId,
      cursor,
      page:nextPageNum,
    },session.value?.signal);
    if(seq!==taxBasisSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role)return;
    if(org && res.orgId && res.orgId!==org){
      taxBasisItemsAccum=[];
      taxBasisState.value={
        kind:'denied',
        deadlineId,
        basisId,
        message:'Основание относится к другой организации. Данные не показаны.',
      };
      void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-basis-denied]')?.focus());
      return;
    }
    if(res.deadlineId && res.deadlineId!==deadlineId){
      taxBasisItemsAccum=[];
      taxBasisState.value={
        kind:'denied',
        deadlineId,
        basisId,
        message:'Получено основание другого срока. Данные не показаны.',
      };
      return;
    }
    const merged=loadMore?[...taxBasisItemsAccum,...res.items]:[...res.items];
    taxBasisItemsAccum=merged;
    taxBasisState.value={
      kind:'ready',
      deadlineId,
      basisId,
      items:merged,
      page:res.page,
      pageCount:res.pageCount,
      hasMore:res.hasMore,
      nextCursor:res.nextCursor,
      basisVersion:res.basisVersion,
      loadingMore:false,
    };
    void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-basis-id]')?.focus());
  }catch(e){
    if(seq!==taxBasisSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role)return;
    if(isAbort(e))return;
    const status=e instanceof PersonaProblem?e.status:0;
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAuthFailure(e)){
      taxBasisItemsAccum=[];
      taxBasisState.value={
        kind:'denied',
        deadlineId,
        basisId,
        message:'Доступ к основанию обязательства ограничен. Показан разрешённый итог; для доступа обратитесь к главному бухгалтеру.',
        ...(expectedPerms?{lastConfirmedVersion:expectedPerms}:{}),
        ...(supportRef?{supportRef}:{}),
      };
      void nextTick(()=>shellRoot.value?.querySelector<HTMLElement>('[data-af-tax-basis-denied]')?.focus());
      return;
    }
    taxBasisState.value={
      kind:'error',
      deadlineId,
      basisId,
      message:'Не удалось загрузить основание обязательства.',
      ...(supportRef?{supportRef}:{}),
      retryable:isNetworkFailure(e) || status>=500 || status===408 || status===429,
    };
  }
}
function applyForecastReconciliationBasis(snapshot:ForecastSnapshot,day:string,replace=false){
  const incoming=snapshot.reconciliationBasis??null;
  if(!incoming){
    if(replace){
      cashReconciliationBasis.value=null;
      cashBasisState.value=null;
      cashAccessRequestedMessage.value='';
    }
    return;
  }
  if(incoming.snapshotId && snapshot.id && incoming.snapshotId!==snapshot.id){
    // Never silently drop a newer basis when a stale older snapshotId arrives out of order.
    const current=cashReconciliationBasis.value;
    if(current && incoming.version<current.version && !replace){
      return;
    }
    cashReconciliationBasis.value=null;
    cashBasisState.value={
      kind:'snapshot_changed',
      expectedSnapshotId:snapshot.id,
      actualSnapshotId:incoming.snapshotId,
      targetDay:day||snapshot.asOfDay,
    };
    return;
  }
  if(incoming.authDenied){
    const lastConfirmed=cashLastConfirmedVersion.value||incoming.lastConfirmedVersion||'';
    cashReconciliationBasis.value={
      ...incoming,
      ...(lastConfirmed?{lastConfirmedVersion:lastConfirmed}:{}),
    };
    cashBasisState.value={
      kind:'denied',
      sourceId:incoming.snapshotId||snapshot.id,
      message:'Доступ к основанию ограничен. Реквизиты и детализация скрыты.',
      ...(lastConfirmed?{lastConfirmedVersion:lastConfirmed}:{}),
      ...(incoming.supportRef?{supportRef:incoming.supportRef}:{}),
    };
    return;
  }
  const current=replace?null:cashReconciliationBasis.value;
  const next=selectMonotonicReconciliationBasis(current,incoming);
  if(current && next===current && incoming.version<current.version){
    return;
  }
  cashReconciliationBasis.value=next;
  cashLastConfirmedVersion.value=next.lastConfirmedVersion||snapshot.id||cashLastConfirmedVersion.value;
  if(replace || cashBasisState.value?.kind==='snapshot_changed' || cashBasisState.value?.kind==='denied'){
    cashBasisState.value=null;
    cashAccessRequestedMessage.value='';
  }
}
async function openCashDayBasis(flow:ForecastTraceEntry){
  if(active.value?.role!=='owner' || !ownerAllowedKeys.value.includes('cash'))return;
  const sourceId=flow.sourceId??'';
  const lastConfirmedVersion=cashLastConfirmedVersion.value||cashSnapshot.value?.id||cashExpectedSnapshotId.value;
  if(!sourceId || flow.accessDenied){
    cashBasisState.value={
      kind:'denied',
      sourceId:sourceId||flow.reason,
      ...(lastConfirmedVersion?{lastConfirmedVersion}:{}),
      message:'Доступ к первичному документу ограничен. Показан разрешённый итог; для доступа обратитесь к главному бухгалтеру или администратору доступа.',
    };
    void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-cash-basis-denied]')?.focus());
    return;
  }
  cashBasisAbort?.abort();
  const controller=new AbortController();
  cashBasisAbort=controller;
  const seq=++cashBasisSeq;
  const scope=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  cashAccessRequestedMessage.value='';
  cashBasisState.value={kind:'loading',sourceId};
  try{
    const res=await props.api.screen('studio.chief_workbench','='+sourceId,controller.signal);
    if(controller.signal.aborted || seq!==cashBasisSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role || active.value?.role!=='owner')return;
    const incoming=res.drafts??[];
    if(org && ((res.orgId && res.orgId!==org) || incoming.some(d=>d.orgId && d.orgId!==org))){
      clearCashDayState(true);
      rejectOrgMismatch();
      return;
    }
    const found=incoming.find(d=>d.id===sourceId);
    if(!found){
      cashBasisState.value={
        kind:'denied',
        sourceId,
        ...(lastConfirmedVersion?{lastConfirmedVersion}:{}),
        message:'Основание недоступно или скрыто. Для доступа обратитесь к главному бухгалтеру или администратору доступа.',
      };
      void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-cash-basis-denied]')?.focus());
      return;
    }
    const version=flow.sourceVersion?`${flow.sourceVersion} (r${found.revision})`:`r${found.revision}`;
    cashBasisState.value={
      kind:'allowed',
      sourceId:found.id,
      version,
      title:`${found.docKind?`${found.docKind} `:''}${found.number||found.id}`,
      amount:flow.contribution.p50,
      note:flow.reason||'Режим только для чтения. Чтение не меняет статус документа и не отправляет платежи.',
    };
    void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-cash-basis-detail]')?.focus());
  }catch(e){
    if(controller.signal.aborted || seq!==cashBasisSeq || scope!==scopeSeq.value || activeOrg.value!==org || (active.value?.role??'')!==role || active.value?.role!=='owner')return;
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(isAuthFailure(e)){
      cashBasisState.value={
        kind:'denied',
        sourceId,
        ...(lastConfirmedVersion?{lastConfirmedVersion}:{}),
        message:'Доступ к первичному документу ограничен. Показан разрешённый итог; для доступа обратитесь к главному бухгалтеру или администратору доступа.',
        ...(supportRef?{supportRef}:{}),
      };
    }else{
      cashBasisState.value={
        kind:'denied',
        sourceId,
        ...(lastConfirmedVersion?{lastConfirmedVersion}:{}),
        message:'Не удалось открыть документ-основание. Реквизиты не раскрыты.',
        ...(supportRef?{supportRef}:{}),
      };
    }
    void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-cash-basis-denied]')?.focus());
  }finally{
    if(cashBasisAbort===controller)cashBasisAbort=null;
  }
}
function requestCashDayAccess(sourceId:string){
  props.onCashBasisAccessRequest?.(sourceId);
  const prevSupport=cashBasisState.value?.kind==='denied'?cashBasisState.value.supportRef:undefined;
  const lastConfirmedVersion=cashLastConfirmedVersion.value||cashSnapshot.value?.id||cashExpectedSnapshotId.value;
  cashAccessRequestedMessage.value=`Запрос доступа отправлен. Последняя подтверждённая версия: ${lastConfirmedVersion||'не подтверждена'}.`;
  cashBasisState.value={
    kind:'denied',
    sourceId,
    ...(lastConfirmedVersion?{lastConfirmedVersion}:{}),
    message:'Запрос доступа передаётся администратору доступа без смены роли и без раскрытия реквизитов. Ожидайте подтверждения.',
    ...(prevSupport?{supportRef:prevSupport}:{}),
  };
}
function closeCashDayBasis(){
  cancelCashBasis();
  cashBasisState.value=null;
  void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-cash-day-heading]')?.focus());
}
function openOwnerBankGuide(ev?:Event){
  ownerBankGuideTriggerEl=ev?.currentTarget instanceof HTMLElement?ev.currentTarget:null;
  ownerBankGuideOpen.value=true;
  void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-owner-bank-guide]')?.focus());
}
function closeOwnerBankGuide(){
  ownerBankGuideOpen.value=false;
  const trigger=ownerBankGuideTriggerEl;
  ownerBankGuideTriggerEl=null;
  void nextTick(()=>{
    if(trigger?.isConnected){
      trigger.focus();
      return;
    }
    contentEl.value?.querySelector<HTMLElement>('[data-af-owner-when-empty="connect_bank"]')?.focus();
  });
}
async function loadOwnerDayComposition(opts:{
  snapshotId:string;
  asOfDay:string;
  horizonDays:30|90;
  currency:CurrencyCode;
  day:string;
  policyEpoch:number|null;
  offset:number;
  append:boolean;
}){
  if(!props.api.loadDayComposition)return;
  const seq=++dayCompSeq;
  const scope=scopeSeq.value;
  const org=activeOrg.value;
  const role=active.value?.role??'';
  const signal=session.value?.signal;
  const prevItems=opts.append && dayCompContext && dayCompContext.snapshotId===opts.snapshotId && dayCompContext.day===opts.day
    ? dayCompContext.items
    : [];
  const prevTotal=opts.append && dayCompContext && dayCompContext.snapshotId===opts.snapshotId && dayCompContext.day===opts.day
    ? dayCompContext.rowCount
    : null;
  dayCompState.value={kind:'loading',loadedCount:prevItems.length,rowCount:prevTotal};
  try{
    const limit=props.cashCompositionPageSize ?? 50;
    const pageData:DayCompositionPage=await props.api.loadDayComposition({
      asOfDay:opts.asOfDay,
      horizonDays:opts.horizonDays,
      currency:opts.currency,
      day:opts.day,
      snapshotId:opts.snapshotId,
      ...(org?{expectedOrgId:org}:{}),
      ...(opts.policyEpoch!==null?{expectedPolicyEpoch:opts.policyEpoch}:{}),
      expectedPurpose:'cash_day_composition',
      expectedScenario:'p50',
      offset:opts.offset,
      limit,
    },signal);
    if(signal?.aborted || seq!==dayCompSeq || scope!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    if(org && pageData.orgId && pageData.orgId!==org){
      dayCompState.value=null;
      dayCompContext=null;
      rejectOrgMismatch();
      return;
    }
    const expectedPerms=cashExpectedPermissionsVersion.value||(opts.policyEpoch!==null?`p${opts.policyEpoch}`:'');
    if(expectedPerms && pageData.permissionsVersion && pageData.permissionsVersion!==expectedPerms){
      dayCompContext=null;
      dayCompState.value={
        kind:'error',
        message:`Версия прав изменилась (${expectedPerms} → ${pageData.permissionsVersion}). Требуется полное обновление.`,
      };
      return;
    }
    if(pageData.snapshotId!==opts.snapshotId){
      dayCompContext=null;
      dayCompState.value={
        kind:'snapshot_changed',
        expectedId:opts.snapshotId,
        actualId:pageData.snapshotId,
        message:`Версия снимка изменилась (${opts.snapshotId} → ${pageData.snapshotId}). Продолжение остановлено — обновите расчёт целиком.`,
      };
      return;
    }
    const merged=opts.append ? [...prevItems,...pageData.items] : [...pageData.items];
    dayCompContext={
      snapshotId:pageData.snapshotId,
      asOfDay:pageData.asOfDay,
      horizonDays:pageData.horizonDays,
      currency:pageData.currency,
      day:pageData.day,
      policyEpoch:pageData.policyEpoch,
      endOffset:pageData.endOffset,
      items:merged,
      rowCount:pageData.rowCount,
    };
    if(pageData.hasMore){
      dayCompState.value={
        kind:'partial',
        loadedCount:merged.length,
        rowCount:pageData.rowCount,
        items:merged,
        snapshotId:pageData.snapshotId,
      };
    }else{
      dayCompState.value={
        kind:'complete',
        loadedCount:merged.length,
        rowCount:pageData.rowCount,
        items:merged,
        snapshotId:pageData.snapshotId,
      };
    }
  }catch(e){
    if(signal?.aborted || seq!==dayCompSeq || scope!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??''))return;
    const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
    if(e instanceof PersonaProblem && e.status===409){
      dayCompContext=null;
      dayCompState.value={
        kind:'snapshot_changed',
        expectedId:opts.snapshotId,
        actualId:'unknown',
        message:e.message||'Версия снимка изменилась во время постраничного чтения. Обновите расчёт целиком.',
      };
      return;
    }
    if(isAuthFailure(e)){
      dayCompContext=null;
      dayCompState.value={
        kind:'error',
        message:e instanceof PersonaProblem?e.message:'Доступ к составу дня запрещён.',
        ...(supportRef?{supportRef}:{}),
      };
      return;
    }
    dayCompState.value={
      kind:'error',
      message:e instanceof PersonaProblem?e.message:'Не удалось загрузить страницу состава дня.',
      ...(supportRef?{supportRef}:{}),
    };
  }
}
function loadMoreCashDayComposition(){
  const ctx=dayCompContext;
  if(!ctx)return;
  void loadOwnerDayComposition({
    snapshotId:ctx.snapshotId,
    asOfDay:ctx.asOfDay,
    horizonDays:ctx.horizonDays,
    currency:ctx.currency,
    day:ctx.day,
    policyEpoch:ctx.policyEpoch,
    offset:ctx.endOffset,
    append:true,
  });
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
function presentLogisticsAlert(
  alert:LogisticsVarianceAlert,
  expectedPeriod?:Pick<LogisticsVarianceQuery,'baseStart'|'baseEnd'|'currentStart'|'currentEnd'>,
){
  const comparison=evaluateLogisticsComparison(alert,activeOrg.value||undefined,expectedPeriod);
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
    if(activeOrg.value && (!parsed.orgId || parsed.orgId!==activeOrg.value)){
      logisticsAlert.value=null;
      logisticsPanelState.value={kind:'error',message:'Сведения о логистике не подтверждены для текущей организации. Сравнение остановлено.',retryable:false};
      return;
    }
    presentLogisticsAlert(parsed);
    logisticsQuery.value={
      alertId:parsed.id,
      ...(parsed.orgId?{orgId:parsed.orgId}:{}),
      ...(parsed.basisRef?{basisRef:parsed.basisRef}:{}),
      baseStart:parsed.basePeriod.startDay,
      baseEnd:parsed.basePeriod.endDay,
      currentStart:parsed.currentPeriod.startDay,
      currentEnd:parsed.currentPeriod.endDay,
      currency:parsed.currency,
      basePeriod:parsed.basePeriod,
      currentPeriod:parsed.currentPeriod,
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
    // Never copy old amounts onto changed dates without reading the source.
    logisticsPanelState.value={
      kind:'error',
      message:'Пересчёт выбранного периода недоступен: источник логистики не подключён.',
      retryable:false,
    };
    return;
  }
  logisticsPanelState.value={kind:'loading'};
  try{
    const loaded=await props.api.loadLogisticsBreakdown(opts.query,session.value?.signal);
    if(seq!==logisticsRequestSeq || scope!==scopeSeq.value || org!==activeOrg.value)return;
    if(org && (!loaded.orgId || loaded.orgId!==org)){
      logisticsAlert.value=null;
      logisticsPanelState.value={kind:'error',message:'Сведения о логистике не подтверждены для текущей организации. Сравнение остановлено.',retryable:false};
      return;
    }
    presentLogisticsAlert(loaded,{
      baseStart:opts.query.baseStart,
      baseEnd:opts.query.baseEnd,
      currentStart:opts.query.currentStart,
      currentEnd:opts.query.currentEnd,
    });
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
function syncEmbeddedForecast(screen:Workspace['screen']|undefined,skipDefaultDay=false){
  if(!screen)return;
  if(screen.forecast===undefined || screen.forecast===null){
    const details=extractOwnerSignalDetails(screen,'forecast_minimum');
    if(!details)return;
    if(details.state==='unavailable'){
      cashSnapshot.value=null;
      cashExpectedSnapshotId.value='';
      cashPanelState.value={
        kind:'unavailable',
        expectedId:details.snapshotId??'',
        message:'Запрошенная версия снимка недоступна. Обновите прогноз целиком.',
      };
      return;
    }
    if(!cashAsOfDay.value && details.asOfDay)cashAsOfDay.value=details.asOfDay;
    if(!cashCurrency.value && details.currency)cashCurrency.value=details.currency;
    if(details.horizonDays)cashHorizonDays.value=details.horizonDays;
    if(!cashExpectedSnapshotId.value && details.snapshotId)cashExpectedSnapshotId.value=details.snapshotId;
    if(!cashExpectedPermissionsVersion.value && details.permissionsVersion){
      cashExpectedPermissionsVersion.value=details.permissionsVersion;
    }
    if(!skipDefaultDay && !activeDay.value){
      activeDay.value=details.minimumTarget?.day??details.firstGapTarget?.day??details.minimum?.day??details.firstGap?.day??'';
    }
    return;
  }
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
    if(cashExpectedPolicyEpoch.value===null && parsed.policyEpoch!==null){
      cashExpectedPolicyEpoch.value=parsed.policyEpoch;
    }
    if(!skipDefaultDay && !activeDay.value){
      activeDay.value=resolveMinimumDay(parsed)??resolveFirstGapDay(parsed)??'';
    }
    applyForecastReconciliationBasis(parsed,activeDay.value,false);
  }catch(e){
    cashSnapshot.value=null;
    cashReconciliationBasis.value=null;
    cashBasisState.value=null;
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
  preserveEmptyDay?:boolean;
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
  const expectedPolicyEpoch=opts.replaceSnapshot?null:cashExpectedPolicyEpoch.value;
  if(opts.dayKind!==undefined)cashDayKind.value=opts.dayKind;
  activeDay.value=day;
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
    cancelCashBasis();
    cashBasisState.value=null;
    dayCompSeq++;
    dayCompState.value=null;
    dayCompContext=null;
    cashPanelState.value={kind:'loading',day,snapshotId:expectedSnapshotId};
    try{
      const loaded=await props.api.loadForecastSnapshot(
        {
          asOfDay,
          horizonDays,
          currency:currency as CurrencyCode,
          ...(expectedSnapshotId?{snapshotId:expectedSnapshotId}:{}),
        },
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
        ...(expectedPolicyEpoch!==null?{policyEpoch:expectedPolicyEpoch}:{}),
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
        if(opts.replaceSnapshot || cashExpectedPolicyEpoch.value===null){
          cashExpectedPolicyEpoch.value=verification.snapshot.policyEpoch;
        }
        if(!opts.preserveEmptyDay && verification.day)activeDay.value=verification.day;
        if(opts.syncUrl!==false){
          writeCashDayRoute({
            asOfDay:verification.snapshot.asOfDay,
            day:opts.preserveEmptyDay?'':(verification.day||day),
            snapshotId:verification.snapshot.id,
            horizonDays:verification.snapshot.horizonDays,
            currency:verification.snapshot.currency,
            dayKind:cashDayKind.value,
            period:activePeriod.value,
          },'replace');
        }
        applyForecastReconciliationBasis(
          verification.snapshot,
          opts.preserveEmptyDay?'':(verification.day||day),
          opts.replaceSnapshot===true,
        );
      }else{
        cancelCashBasis();
        cashReconciliationBasis.value=null;
        cashBasisState.value=null;
      }
      cashPanelState.value={kind:'verified',verification};
      if(verification.status==='ok' && props.api.loadDayComposition && verification.day && verification.snapshot.id){
        void loadOwnerDayComposition({
          snapshotId:verification.snapshot.id,
          asOfDay:verification.snapshot.asOfDay,
          horizonDays:verification.snapshot.horizonDays,
          currency:verification.snapshot.currency,
          day:verification.day,
          policyEpoch:verification.snapshot.policyEpoch,
          offset:0,
          append:false,
        });
      }else{
        dayCompSeq++;
        dayCompState.value=null;
        dayCompContext=null;
      }
    }catch(e){
      if(signal?.aborted || reqId!==cashRequestSeq || seq!==scopeSeq.value || org!==activeOrg.value || role!==(active.value?.role??'')){
        return;
      }
      cancelCashBasis();
      cashReconciliationBasis.value=null;
      cashBasisState.value=null;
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
    ...(expectedPolicyEpoch!==null?{policyEpoch:expectedPolicyEpoch}:{}),
    ...(day?{day}:{}),
  });
  if(verification.status==='ok'){
    applyForecastReconciliationBasis(verification.snapshot,verification.day||day,opts.replaceSnapshot===true);
  }else{
    cashReconciliationBasis.value=null;
    cashBasisState.value=null;
  }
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
  goToOwnerSection('cash','forecast_minimum',recordBack,'forecast_minimum',false);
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
  cancelCashBasis();
  cashBasisState.value=null;
  cashAccessRequestedMessage.value='';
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
  // Explicit full refresh: re-reads cockpit header/signals + period/freshness AND forecast composition atomically.
  const dest=active.value;
  if(!dest || dest.role!=='owner' || !ownerAllowedKeys.value.includes('cash')){
    cashSnapshot.value=null;
    cashPanelState.value={kind:'error',message:'Раздел «Деньги» недоступен для текущей роли.',retryable:false};
    return;
  }
  const reqId=++cashRequestSeq;
  const seq=scopeSeq.value;
  const org=activeOrg.value;
  const signal=session.value?.signal;
  const targetDay=activeDay.value;
  const targetKind=cashDayKind.value;
  cashPanelState.value={kind:'loading',day:targetDay,snapshotId:''};
  void (async()=>{
    let nextAsOf=cashAsOfDay.value;
    let nextHorizon:30|90=cashHorizonDays.value;
    let nextCurrency=cashCurrency.value;
    try{
      const refreshedPage=await props.api.screen(dest.screenKey,undefined,signal);
      if(signal?.aborted || reqId!==cashRequestSeq || seq!==scopeSeq.value || org!==activeOrg.value || active.value?.role!=='owner'){
        return;
      }
      if(org && refreshedPage.orgId && refreshedPage.orgId!==org){
        rejectOrgMismatch();
        return;
      }
      applyContextMeta(refreshedPage);
      applyContextMeta(refreshedPage.screen);
      page.value=refreshedPage;
      const details=extractOwnerSignalDetails(refreshedPage.screen,'forecast_minimum');
      if(details){
        if(details.asOfDay)nextAsOf=details.asOfDay;
        if(details.horizonDays)nextHorizon=details.horizonDays;
        if(details.currency)nextCurrency=details.currency;
      } else if(refreshedPage.screen.forecast!==undefined && refreshedPage.screen.forecast!==null){
        const emb=parseForecastSnapshot(refreshedPage.screen.forecast);
        if(emb.orgId && org && emb.orgId!==org){
          rejectOrgMismatch();
          return;
        }
        nextAsOf=emb.asOfDay;
        nextHorizon=emb.horizonDays;
        nextCurrency=emb.currency;
        cashSnapshot.value=emb;
      }
    }catch(e){
      if(signal?.aborted || reqId!==cashRequestSeq || seq!==scopeSeq.value || org!==activeOrg.value || active.value?.role!=='owner'){
        return;
      }
      const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
      cashSnapshot.value=null;
      cashPanelState.value={
        kind:'error',
        message:e instanceof PersonaProblem?e.message:'Не удалось обновить заголовок и состав дня.',
        ...(supportRef?{supportRef}:{}),
        retryable:!isAuthFailure(e) && isNetworkFailure(e),
      };
      return;
    }
    await loadOwnerCashDay({
      day:targetDay,
      dayKind:targetKind,
      asOfDay:nextAsOf,
      horizonDays:nextHorizon,
      currency:nextCurrency,
      replaceSnapshot:true,
      syncUrl:true,
      urlMode:'replace',
    });
  })();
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
function clearOwnerBasisState(){
  ownerBasisSeq++;
  ownerBasisDoc.value=null;
  ownerBasisDenied.value='';
  ownerBasisSupportRef.value='';
  ownerBasisMissingNotice.value='';
  ownerBasisOriginSignalId.value='';
}
async function openOwnerSignalBasis(signalId:string,basisDocId:string){
  const seq=++ownerBasisSeq;
  const org=activeOrg.value;
  ownerBasisDoc.value=null;
  ownerBasisDenied.value='';
  ownerBasisSupportRef.value='';
  ownerBasisMissingNotice.value='';
  ownerBasisOriginSignalId.value=signalId;
  try{
    const res=await props.api.screen('studio.chief_workbench','='+basisDocId,session.value?.signal);
    if(seq!==ownerBasisSeq || activeOrg.value!==org || active.value?.role!=='owner')return;
    const incoming=res.drafts??[];
    if(org && ((res.orgId && res.orgId!==org) || incoming.some(d=>d.orgId && d.orgId!==org))){
      clearOwnerBasisState();
      rejectOrgMismatch();
      return;
    }
    const found=incoming.find(d=>d.id===basisDocId);
    if(!found){
      ownerBasisMissingNotice.value='Документ-основание не найден в доступной области.';
      return;
    }
    ownerBasisDoc.value=found;
    void nextTick(()=>contentEl.value?.querySelector<HTMLElement>('[data-af-basis-viewer]')?.focus());
  }catch(e){
    if(seq!==ownerBasisSeq || activeOrg.value!==org || active.value?.role!=='owner')return;
    ownerBasisDoc.value=null;
    const isAuth=e instanceof PersonaProblem && (e.status===401 || e.status===403 || e.code.startsWith('aifina.auth.'));
    if(e instanceof PersonaProblem && e.requestId)ownerBasisSupportRef.value=e.requestId;
    if(isAuth){
      ownerBasisDenied.value='Недостаточно прав для просмотра документа-основания. Для открытия войдите под ролью с правом чтения первичных документов.';
    } else {
      ownerBasisMissingNotice.value='Не удалось загрузить документ-основание. Повторите попытку.';
    }
  }
}
function closeOwnerSignalBasis(){
  const origin=ownerBasisOriginSignalId.value;
  clearOwnerBasisState();
  if(origin){
    void nextTick(()=>contentEl.value?.querySelector<HTMLButtonElement>(`[data-af-signal-basis="${CSS.escape(origin)}"]`)?.focus());
  }
}
function reset(clearOrgState=false) {
  chat.value?.seal();
  epoch.value++;
  clearCashDayState(clearOrgState);
  clearLogisticsState(clearOrgState);
  clearOwnerBasisState();
  lastOsvDocument.value=null;
  auditorInitialDocId.value='';
  error.value=errorSupportRef.value=panel.value=section.value=domain.value=entry.value=routeNotice.value=ownerNavNotice.value='';
  missingRequestedDoc.value=false;
  primaryOcrOpen.value=false;
  activeFieldError.value=null;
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
    supportCtrl.bindContext('','');
    supportRev.value=supportCtrl.revision;
    savedTargetsCtrl.clearResolved(true);
    bumpSavedTargets();
    resetGlobalPalette(true);
    resetAdminRolesState(true);
    resetAdminPluginsState(true);
    resetAdminStudioState(true);
    resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
    resetInstancePluginsState(true);
    resetWarehouseStockState(true);
    resetWarehouseSellersState(true);
    resetWarehouseStocktakesState(true);
    resetHrOrdersState(true);
    resetHrTimesheetsState(true);
    resetHrPayrollRunsState(true);
    resetHrPiiCardsState(true);
    resetCfoMgmtPnlState(true);
    resetMonthCloseState(true);
    bankImport.reset(true);
    partiesSection.reset(true);
    paymentHandoff.reset(true);
    holdingCtrl.setScope({...buildHoldingScope(''),canRead:false});
    deferralCtrl.setScope({...buildDeferralScope(''),permissions:{...buildDeferralScope('').permissions,canViewDay:false,canRequestDeferral:false,canDecideDeferral:false,basisAccessible:false}},{preservePendingSameOrg:false});
    deferralPanelOpen.value=false;
    planFactCtrl.setScope({...buildPlanFactScope(''),canRead:false,canPublish:false});
    whatIfCtrl.setScope({...buildWhatIfScope(''),canRead:false});
    edoHistoryCtrl.switchScope({...buildEdoHistoryScope(''),sessionExpired:true,canRead:false,canReply:false});
    ocrMatchCtrl.switchScope({...buildOcrMatchScope(''),canRead:false,canDraft:false,canResolvePair:false,canPost:false});
    ukepCtrl.switchScope({...buildUkepScope(''),canRead:false,canSign:false});
    taxFilingCtrl.switchScope({...buildTaxFilingScope(''),canRead:false,canExport:false,canSign:false,canSubmit:false,canReadArchive:false});
    taxFilingOpen.value=false;
    ruleUpdateCtrl.setActor(buildRuleUpdateActor(''));
    ruleUpdateOpen.value=false;
    batchPostingCtrl.switchScope({...buildBatchPostingScope(''),canRead:false,canPost:false});
    batchPostingOpen.value=false;
    bulkDecisionCtrl.switchScope({...buildBulkDecisionScope(''),canRead:false,canAccept:false,canEnqueue:false});
    bulkDecisionOpen.value=false;
    resetFinBridgeState(true);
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
  if(id){
    missingRequestedDoc.value=false;
  primaryOcrOpen.value=false;
    routeNotice.value='';
    const matched=page.value?.drafts?.find(d=>d.id===id);
    if(matched && active.value && !protectedViewLocked.value && !errorIsAuth.value && !mismatch.value){
      savedTargetsCtrl.syncScope(currentSavedTargetScope(),false);
      savedTargetsCtrl.recordRecent({
        targetId:matched.id,
        routeKey:active.value.screenKey,
        ...(matched.number?{docNumber:matched.number}:{}),
        version:matched.revision,
      });
      savedTargetsCtrl.markVerifiedFromLivePage({
        targetId:matched.id,
        routeKey:active.value.screenKey,
        ...(matched.number?{number:matched.number}:{}),
        version:matched.revision,
      });
      bumpSavedTargets();
    }
  }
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
async function select(d:Destination,activate=true,bypassUnsavedGuard=false,syncHistory=true) {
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
  if(prevRole && prevRole!==d.role){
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
  notifyScope(d.role);
  busy.value=true;
  try {
    if(activate)await props.api.activate(d.role,signal);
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
    let missingDocOnLoad=false;
    if(requestedDoc && (!result.drafts || !result.drafts.some(item=>item.id===requestedDoc))){
      routeNotice.value=`Документ ${requestedDoc} не найден в доступной очереди.`;
      missingDocOnLoad=true;
      lastDraft.value='';
      savedTargetsCtrl.clearResolved(false);
      savedTargetsCtrl.status='denied';
      savedTargetsCtrl.notice=SAVED_TARGET_DENIED_MSG;
      bumpSavedTargets();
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
    missingRequestedDoc.value=missingDocOnLoad;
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
    if(navMeta){
      activePeriod.value=navMeta.period;
      activeFreshness.value=navMeta.freshness;
      activeDay.value=navMeta.selectedDay;
    } else if(activate && prevRole!==d.role){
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
    savedTargetsCtrl.syncScope({
      actorId:result.actorId??'',
      orgId:expectedOrg,
      role:d.role,
      permissionsVersion:activePermissionsVersion.value,
    },true);
    if(requestedDoc && !missingDocOnLoad){
      const matchedReq=result.drafts?.find(item=>item.id===requestedDoc);
      if(matchedReq){
        savedTargetsCtrl.markVerifiedFromLivePage({
          targetId:matchedReq.id,
          routeKey:d.screenKey,
          ...(matchedReq.number?{number:matchedReq.number}:{}),
          version:matchedReq.revision,
        });
      }
    }
    bumpSavedTargets();
    if(d.role==='owner'){
      pruneOwnerHistory(ownerAllowedKeys.value);
    }
    if(syncHistory && activate && choices.value.length>1){
      writeRoleRoute({role:d.role},prevRole && prevRole!==d.role?'push':'replace');
    }
    lastCommittedRoleUrl=currentLocationUrl();
    if(d.role==='external_auditor'){
      const allowed=d.navSections??[];
      const urlSec=typeof window!=='undefined'?new URLSearchParams(window.location.search).get('section')??'':'';
      const targetSection=urlSec && allowed.includes(urlSec)
        ? urlSec
        : (allowed.includes('trial_balance')?'trial_balance':(allowed[0]??''));
      section.value=targetSection;
      auditorInitialDocId.value=targetSection==='primary_docs'?readAuditorDocId():'';
    }
    if(d.role==='org_admin'){
      const adminRoute=readOrgAdminRoute();
      const rolesRoute=readOrgRolesRoute();
      const studioRoute=readOrgStudioRoute();
      const allowed=d.navSections??[];
      const targetSection=adminRoute.section && allowed.includes(adminRoute.section)
        ? adminRoute.section
        : (allowed.includes('roles')?'roles':(allowed[0]??''));
      section.value=targetSection;
      if(targetSection==='roles'){
        void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      } else if(targetSection==='plugins'){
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
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
        activeInstallationId.value=resolvedInst;
      }
      if(targetSection==='plugins'){
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:activeInstallationId.value});
      } else if(targetSection==='licensing'){
        resetInstancePluginsState(false);
        resetInstanceSystemState(false);
        void loadInstanceLicensing({requestedLeaseId:readLicensingLeaseParam(),requestedInstId:activeInstallationId.value});
      } else if(targetSection==='system'){
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        void loadInstanceSystem({requestedServiceId:readSystemServiceParam(),requestedInstId:activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
      }
    }
    if(d.role==='warehouse_marketplace'){
      const wRoute=readWarehouseStockRoute();
      const sRoute=readWarehouseSellersRoute();
      const stkRoute=readWarehouseStocktakesRoute();
      const allowed=d.navSections??[];
      const targetSection=wRoute.section && allowed.includes(wRoute.section)
        ? wRoute.section
        : (allowed.includes('stock')?'stock':(allowed[0]??''));
      section.value=targetSection;
      const routeDir=wRoute.directionId || readMetaString(d,['directionId','direction_id']) || readMetaString(result,['directionId','direction_id']);
      if(routeDir!==wmsDirectionId.value){
        resetWarehouseStockState(false);
        wmsDirectionId.value=routeDir;
      }
      wmsWarehouseId.value=wRoute.warehouseId;
      wmsCabinetId.value=sRoute.cabinetId;
      wmsSellerDetailView.value=sRoute.view;
      if(wRoute.section==='movements' && !allowed.includes('movements')){
        resetWarehouseStockState(false);
        section.value=allowed.includes('stock')?'stock':(allowed[0]??'');
        routeNotice.value=WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE;
        writeWarehouseStockRoute({section:section.value,lotId:''},'replace');
      } else if(stkRoute.section==='stocktakes' && !allowed.includes('stocktakes')){
        resetWarehouseStocktakesState(true);
        const fallback=allowed.includes('stock')?'stock':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE;
        writeWarehouseStocktakesRoute({section:fallback,status:'',warehouseId:'',stocktakeId:''},'replace');
      } else if(targetSection==='stock'||targetSection==='movements'){
        resetWarehouseSellersState(false);
        void loadWarehouseStock({requestedLotId:wRoute.lotId});
      } else if(targetSection==='sellers'){
        resetWarehouseStockState(false);
        resetWarehouseStocktakesState(false);
        void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
      } else if(targetSection==='stocktakes'){
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
        wmsStkFilter.value=stkRoute.status;
        wmsStkWarehouseFilter.value=stkRoute.warehouseId;
        setWmsStkFocusTarget(stkRoute.stocktakeId?'detail_close':'heading');
        void loadWarehouseStocktakes({resetSelected:true,requestedStocktakeId:stkRoute.stocktakeId});
      } else {
        resetWarehouseStockState(false);
        resetWarehouseSellersState(false);
        resetWarehouseStocktakesState(false);
      }
    }
    if(d.role==='cfo'){
      const pRoute=readCfoMgmtPnlRoute();
      const allowed=d.navSections??[];
      if(pRoute.section==='mgmt_pnl' && !allowed.includes('mgmt_pnl')){
        resetCfoMgmtPnlState(false);
        const fallback=allowed.includes('treasury')?'treasury':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE;
        writeCfoMgmtPnlRoute({section:fallback,period:'',directionId:'',articleId:''},'replace');
      } else if(pRoute.section==='mgmt_pnl' && allowed.includes('mgmt_pnl')){
        section.value='mgmt_pnl';
        if(pRoute.period)cfoPnlPeriod.value=pRoute.period;
        cfoPnlSelectedDir.value=pRoute.directionId;
        setCfoPnlFocusTarget(pRoute.articleId?'detail_close':'heading');
        void loadCfoMgmtPnl({requestedArticleId:pRoute.articleId});
      }
    }
    if(d.role==='hr_payroll'){
      const hRoute=readHrOrdersRoute();
      const tsRoute=readHrTimesheetsRoute();
      const prRoute=readHrPayrollRunsRoute();
      const piiRoute=readHrPiiCardsRoute();
      const allowed=d.navSections??[];
      if(hRoute.section==='hr_orders' && !allowed.includes('hr_orders')){
        resetHrOrdersState(false);
        const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=HR_ORDERS_ROUTE_REVOKED_MESSAGE;
        writeHrOrdersRoute({section:fallback,period:'',employeeId:'',contractId:'',orderId:''},'replace');
      } else if(tsRoute.section==='timesheets' && !allowed.includes('timesheets')){
        resetHrTimesheetsState(false);
        const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE;
        writeHrTimesheetsRoute({section:fallback,period:'',departmentId:'',rowId:''},'replace');
      } else if(prRoute.section==='payroll_runs' && !allowed.includes('payroll_runs')){
        resetHrPayrollRunsState(false);
        const fallback=allowed.includes('hr_orders')?'hr_orders':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE;
        writeHrPayrollRunsRoute({section:fallback,period:'',rowId:''},'replace');
      } else if(piiRoute.section==='pii_cards' && !allowed.includes('pii_cards')){
        resetHrPiiCardsState(true);
        const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
        section.value=fallback;
        routeNotice.value=HR_PII_CARDS_ROUTE_REVOKED_MESSAGE;
        writeHrPiiCardsRoute({section:fallback,employeeId:'',filter:''},'replace');
      } else {
        const targetSection=hRoute.section && allowed.includes(hRoute.section)
          ? hRoute.section
          : (allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??''));
        section.value=targetSection;
        if(hRoute.period)hrOrdersPeriod.value=hRoute.period;
        hrSelectedEmployeeId.value=hRoute.employeeId;
        hrSelectedContractId.value=hRoute.contractId;
        if(tsRoute.period)hrTsPeriod.value=tsRoute.period;
        hrTsSelectedDept.value=tsRoute.departmentId;
        if(prRoute.period)hrPrPeriod.value=prRoute.period;
        if(targetSection==='hr_orders'){
          resetHrPiiCardsState(false);
          setHrFocusTarget(hRoute.orderId?'detail_close':'heading');
          void loadHrOrders({requestedOrderId:hRoute.orderId,preservePanel:hasPendingHrDraft()});
        } else if(targetSection==='timesheets'){
          resetHrPiiCardsState(false);
          setHrTsFocusTarget(tsRoute.rowId?'detail_close':'heading');
          void loadHrTimesheets({requestedRowId:tsRoute.rowId,preservePanel:hasPendingHrTsClarify()});
        } else if(targetSection==='payroll_runs'){
          resetHrPiiCardsState(false);
          setHrPrFocusTarget(prRoute.rowId?'detail_close':'heading');
          void loadHrPayrollRuns({requestedRowId:prRoute.rowId,preservePanel:hasPendingHrPrPreview()});
        } else if(targetSection==='pii_cards'){
          hrPiiFilter.value=piiRoute.filter;
          setHrPiiFocusTarget(piiRoute.employeeId?'detail_close':'heading');
          void loadHrPiiCards({requestedEmployeeId:piiRoute.employeeId});
        } else {
          resetHrPiiCardsState(false);
          if(!hasPendingHrDraft()){
            hrPanelMode.value='none';
            hrSelectedOrder.value=null;
          }
          if(!hasPendingHrTsClarify()){
            hrTsPanelMode.value='none';
            hrTsSelectedRow.value=null;
          }
        }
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
        if(mcRoute.tab==='decision'){
          void openMonthCloseDecision(mcRoute.runId||undefined,mcRoute.partKey||undefined,{pushRoute:false});
        } else if(mcRoute.tab==='consent'){
          void openMonthCloseConsent(mcRoute.runId||undefined,{pushRoute:false});
        } else {
          mcTab.value='readiness';
          void loadMonthCloseReadiness({
            ...(mcRoute.findingKey?{requestedFindingKey:mcRoute.findingKey}:{}),
            preserveFilters:true,
          });
        }
      }
    }
    if(d.navSections?.some(s=>s==='statements'||s==='bank_statements')){
      const bankRoute=readBankImportRoute();
      if(bankRoute.section==='statements'||bankRoute.section==='bank_statements'){
        section.value=bankRoute.section;
        void bankImport.openSection(bankRoute.section,{route:bankRoute});
      }
    }
    if(d.navSections?.includes('parties') && typeof window!=='undefined' && new URLSearchParams(window.location.search).get('section')==='parties'){
      section.value='parties';
      partiesSection.openSection(false);
    }
    if(d.navSections?.includes('recon') && typeof window!=='undefined' && new URLSearchParams(window.location.search).get('section')==='recon'){
      section.value='recon';
    }
    if(d.navSections?.some(s=>s==='treasury'||s==='payment_drafts')){
      const handoffRoute=readPaymentOrderHandoffRoute();
      if(d.role==='cfo' && handoffRoute.section==='treasury'){
        section.value='treasury';
      } else if(handoffRoute.section==='treasury'||handoffRoute.section==='payment_drafts'){
        section.value=handoffRoute.section;
        void paymentHandoff.openSection(handoffRoute.section,{route:handoffRoute});
      }
    }
    if(d.navSections?.includes('consolidation')){
      const hRoute=readHoldingRoute(typeof window==='undefined'?'':window.location.search);
      if(hRoute.period||hRoute.direction||hRoute.snapshotId||hRoute.lineId||hRoute.pairId){
        section.value='consolidation';
        holdingCtrl.setScope(buildHoldingScope());
        holdingCtrl.restoreFromRoute(hRoute);
        void holdingCtrl.openComposition({
          ...(hRoute.snapshotId?{snapshotId:hRoute.snapshotId}:{}),
        });
      }
    }
    if(d.navSections?.includes('bdds')){
      const pRoute=readPlanFactRoute(typeof window==='undefined'?'':window.location.search);
      planFactCtrl.setScope(buildPlanFactScope());
      if(pRoute.period||pRoute.articleId||pRoute.revisionId||pRoute.attemptKey){
        section.value='bdds';
        if(pRoute.attemptKey){
          void planFactCtrl.restoreFromRoute(pRoute);
        }else{
          void planFactCtrl.load(pRoute.period||undefined);
        }
      }
    }
    if(d.navSections?.includes('what_if') && typeof window!=='undefined' && new URLSearchParams(window.location.search).get('section')==='what_if'){
      section.value='what_if';
      planFactCtrl.setScope({...buildPlanFactScope(),canRead:true,canPublish:false});
      whatIfCtrl.setScope(buildWhatIfScope());
      void planFactCtrl.load(planFactCtrl.activePeriod.value||undefined);
    }
    if(d.role!=='external_auditor' && d.navSections?.includes('primary_docs')){
      const oRoute=readOcrMatchRoute(typeof window==='undefined'?'':window.location.search);
      ocrMatchCtrl.switchScope(buildOcrMatchScope());
      if(oRoute.docId||oRoute.attemptKey){
        if(d.role==='primary_accountant')primaryOcrOpen.value=true;
        section.value='primary_docs';
        void ocrMatchCtrl.restoreFromRoute();
      } else if(d.role==='primary_accountant'){
        primaryOcrOpen.value=false;
      }
    }
    if(d.navSections?.includes('edo')){
      const uRoute=readUkepSignRoute(typeof window==='undefined'?'':window.location.search);
      ukepCtrl.switchScope(buildUkepScope());
      if(uRoute.envelopeId||uRoute.attemptKey){
        section.value='edo';
        void ukepCtrl.restoreFromRoute();
      }
      const ehRoute=readEdoHistoryRoute(typeof window==='undefined'?'':window.location.search);
      edoHistoryCtrl.switchScope(buildEdoHistoryScope());
      if(ehRoute.documentId||ehRoute.deliveryKey||ehRoute.focusKey||(d.role==='primary_accountant'&&ehRoute.section==='edo')){
        section.value='edo';
        edoHistoryOpen.value=true;
        if(ehRoute.documentId||ehRoute.deliveryKey||ehRoute.focusKey){
          void edoHistoryCtrl.restoreFromRoute(typeof window==='undefined'?'':window.location.search);
        } else {
          void edoHistoryCtrl.loadHistory();
        }
      }
    }
    if(d.role==='chief_accountant' && typeof window!=='undefined'){
      const sp=new URLSearchParams(window.location.search);
      const urlSec=sp.get('section')??'';
      const allowed=d.navSections??[];
      const hasTaxQuery=sp.has('taxView')||sp.has('taxReturnId')||sp.has('taxAttempt');
      if(urlSec==='taxes'){
        if(!allowed.includes('taxes')){
          revokeChiefTaxesRoute(allowed);
        } else {
          section.value='taxes';
          taxFilingOpen.value=true;
          taxFilingCtrl.switchScope(buildTaxFilingScope());
          if(hasTaxQuery){
            const tRoute=readTaxFilingRoute(window.location.search);
            void taxFilingCtrl.restoreFromRoute(tRoute);
          } else {
            void taxFilingCtrl.loadSnapshots();
          }
        }
      }
    }
    if(d.navSections?.some(s=>s==='reports'||s==='trial_balance') && typeof window!=='undefined'){
      const sp=new URLSearchParams(window.location.search);
      const isChiefTaxes=d.role==='chief_accountant' && sp.get('section')==='taxes';
      if(!isChiefTaxes && (sp.has('taxView')||sp.has('taxReturnId')||sp.has('taxAttempt'))){
        const tRoute=readTaxFilingRoute(window.location.search);
        section.value=d.navSections.includes('reports')?'reports':'trial_balance';
        taxFilingOpen.value=true;
        taxFilingCtrl.switchScope(buildTaxFilingScope());
        void taxFilingCtrl.restoreFromRoute(tRoute);
      }
    }
    if(typeof window!=='undefined' && isRuleUpdateRoutePresent(window.location.search)){
      const rRoute=readRuleUpdateRoute(window.location.search);
      const sp=new URLSearchParams(window.location.search);
      const urlSec=sp.get('section')??'';
      if(d.role==='chief_accountant' && d.navSections?.includes('taxes') && urlSec==='taxes'){
        section.value='taxes';
      } else if(d.navSections?.includes('reports') && (!urlSec || urlSec==='reports')){
        section.value='reports';
      } else if(d.role==='org_admin' && d.navSections?.includes('plugins') && !urlSec){
        section.value='plugins';
      }
      openRuleUpdateSubView({
        tab:rRoute.tab,
        packId:rRoute.packId,
        period:rRoute.period,
        knowledgeAt:rRoute.knowledgeAt,
        push:false,
        refresh:Boolean(rRoute.packId),
      });
    }
    if(d.navSections?.includes('approvals')||d.navSections?.includes('statements')||d.navSections?.includes('bank_statements')){
      const bulkRoute=readBulkDecisionRoute(typeof window==='undefined'?'':window.location.search);
      bulkDecisionCtrl.switchScope(buildBulkDecisionScope());
      if(bulkRoute.acceptIntentKey||bulkRoute.reviewIntentKey){
        section.value=d.navSections?.includes('statements')?'statements':(d.navSections?.includes('bank_statements')?'bank_statements':'approvals');
        bulkDecisionOpen.value=true;
        if(bulkRoute.focusKey) bulkDecisionCtrl.setFocusReturnKey(bulkRoute.focusKey);
        void bulkDecisionCtrl.restoreFromRoute();
      }
      const bpRoute=readBatchPostingRoute(typeof window==='undefined'?'':window.location.search);
      batchPostingCtrl.switchScope(buildBatchPostingScope());
      if(bpRoute.intentKey){
        section.value='approvals';
        batchPostingOpen.value=true;
        void batchPostingCtrl.restoreFromRoute();
      }
    }
    const defRoute=readDeferralRoute(typeof window==='undefined'?'':window.location.search);
    if(defRoute.deferralAttemptKey){
      const next=buildDeferralScope();
      lastDeferralScopeKey=`${next.orgId}|${next.roleId}|${next.permissions.policyEpoch}|${next.permissions.canViewDay}|${next.permissions.canRequestDeferral}|${next.permissions.canDecideDeferral}|${next.permissions.basisAccessible}`;
      deferralCtrl.setScope(next);
      deferralPanelOpen.value=true;
      void deferralCtrl.restoreFromRoute(defRoute);
    }
    if(d.role==='chief_accountant' || d.navSections?.includes('finbridge_recon')){
      const fbRoute=readFinBridgeRoute();
      if(fbRoute.fbView==='billium_recon' || (fbRoute.section==='finbridge_recon' && d.navSections?.includes('finbridge_recon'))){
        section.value=fbRoute.section==='finbridge_recon'&&d.navSections?.includes('finbridge_recon')?'finbridge_recon':'edo';
        if(fbRoute.streamId)fbStreamId.value=fbRoute.streamId;
        if(fbRoute.currency)fbCurrency.value=fbRoute.currency;
        fbCursor.value=fbRoute.cursor;
        fbEffectVersion.value=fbRoute.effectVersion;
        fbReasonFilter.value=fbRoute.reason||'all';
        fbSearchQuery.value=fbRoute.query;
        fbActiveTab.value=fbRoute.tab;
        fbViewOpen.value=true;
        void loadFinBridgeRecon({requestedFactRef:fbRoute.factRef||undefined});
      }
    }
    if(d.role==='owner'){
      const cashRoute=readCashDayRoute();
      if(cashRoute.period)activePeriod.value=cashRoute.period;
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
          if(savedReturn.ownerRow)reconcileOwnerSelectedRow(savedReturn.ownerSection,savedReturn.ownerRow,false);
        } else {
          const fallback=ownerAllowedKeys.value[0]??'cockpit';
          ownerActiveKey.value=fallback;
          section.value=fallback;
          ownerFilter.value='';
          ownerNavNotice.value=`Раздел «${sectionLabel(savedReturn.ownerSection)}» больше недоступен для текущей роли. Показан разрешённый раздел.`;
        }
      }
      syncEmbeddedForecast(result.screen,Boolean(savedReturn?.day));
      let validatedReturnDay='';
      let returnDayRejected=false;
      if(savedReturn?.day){
        const effectivePeriod=activePeriod.value;
        const inSnapshot=cashSnapshot.value
          ? cashSnapshot.value.dailySeries.some(p=>p.day===savedReturn.day)
          : true;
        const inPeriod=isDayCompatibleWithPeriod(savedReturn.day,effectivePeriod);
        if(inSnapshot && inPeriod){
          validatedReturnDay=savedReturn.day;
          activeDay.value=savedReturn.day;
        } else {
          // Incompatible day in newly loaded period/snapshot: never auto-substitute or pass it downstream.
          returnDayRejected=true;
          activeDay.value='';
          cashDayKind.value='';
          cashAsOfDay.value=cashSnapshot.value?.asOfDay??'';
          cashExpectedSnapshotId.value=cashSnapshot.value?.id??'';
          cashExpectedPermissionsVersion.value=cashSnapshot.value?.permissionsVersion??'';
          if(cashSnapshot.value){
            cashCurrency.value=cashSnapshot.value.currency;
            cashHorizonDays.value=cashSnapshot.value.horizonDays;
          }
          ownerNavNotice.value=`Сохранённый день ${savedReturn.day} не входит в текущий период ${effectivePeriod}. Выберите дату заново.`;
          writeDetailRoute({day:''},'replace');
          writeCashDayRoute({
            asOfDay:cashSnapshot.value?.asOfDay??'',
            day:'',
            snapshotId:cashSnapshot.value?.id??'',
            horizonDays:cashSnapshot.value?.horizonDays??cashHorizonDays.value,
            currency:cashSnapshot.value?.currency??cashCurrency.value,
            dayKind:'',
            period:effectivePeriod,
          },'replace');
        }
      }
      if(savedReturn?.ownerSection==='cash' && ownerActiveKey.value==='cash' && !returnDayRejected){
        if(!cashSnapshot.value){
          if(savedReturn.cashAsOfDay)cashAsOfDay.value=savedReturn.cashAsOfDay;
          if(savedReturn.cashHorizonDays)cashHorizonDays.value=savedReturn.cashHorizonDays;
          if(savedReturn.cashCurrency)cashCurrency.value=savedReturn.cashCurrency;
          if(savedReturn.cashSnapshotId)cashExpectedSnapshotId.value=savedReturn.cashSnapshotId;
          if(savedReturn.cashPermissionsVersion)cashExpectedPermissionsVersion.value=savedReturn.cashPermissionsVersion;
        }
        if(savedReturn.cashDayKind)cashDayKind.value=savedReturn.cashDayKind;
      }
      syncEmbeddedLogistics(result);
      if(!savedReturn){
        syncOwnerRouteFromUrl('replace');
      } else {
        writeOwnerRoute({section:ownerActiveKey.value,filter:ownerFilter.value,row:ownerSelectedRow.value},'replace');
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
      if(ownerActiveKey.value==='taxes'){
        const taxRoute=readTaxDeadlineRoute();
        if(ownerFilter.value==='calendar' || taxRoute.deadlineId){
          void loadOwnerTaxDeadline({
            ...(taxRoute.deadlineId?{deadlineId:taxRoute.deadlineId}:{}),
            syncUrl:true,
            urlMode:'replace',
          });
        }
      }
      const routeDayCompatible=Boolean(
        cashRoute.day
        && isDayCompatibleWithPeriod(cashRoute.day,activePeriod.value)
        && (!cashSnapshot.value || (cashRoute.snapshotId && cashSnapshot.value.id!==cashRoute.snapshotId) || cashSnapshot.value.dailySeries.some(p=>p.day===cashRoute.day)),
      );
      if(ownerActiveKey.value==='cash' && (validatedReturnDay || routeDayCompatible || cashSnapshot.value || cashRoute.snapshotId || cashRoute.asOfDay)){
        const targetDay=returnDayRejected
          ? ''
          : (validatedReturnDay || (routeDayCompatible?cashRoute.day:'') || activeDay.value);
        void loadOwnerCashDay({
          day:targetDay,
          dayKind:returnDayRejected?'':(savedReturn?.cashDayKind||cashRoute.dayKind||cashDayKind.value),
          preserveEmptyDay:returnDayRejected,
          ...(cashExpectedSnapshotId.value?{snapshotId:cashExpectedSnapshotId.value}:(!returnDayRejected && cashRoute.snapshotId?{snapshotId:cashRoute.snapshotId}:{})),
          ...(cashAsOfDay.value?{asOfDay:cashAsOfDay.value}:(!returnDayRejected && cashRoute.asOfDay?{asOfDay:cashRoute.asOfDay}:{})),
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
    if(d.role==='chief_accountant' || d.role==='primary_accountant'){
      chief.value=result;
      if(savedReturn && activeOrg.value===expectedOrg){
        focusRestoredReturnTarget(savedReturn);
      }
    }
    notifyScope(d.role);
  } catch(e){
    if(!signal.aborted && seq===scopeSeq.value){
      if(isAuthFailure(e)){
        await handleRoleRevocation(d.role,prevActive?.role??'',e,true);
      } else if(isSchemaError(e)){
        const next=new Set(unsupportedRoutes.value);
        next.add(d.screenKey);
        unsupportedRoutes.value=next;
        reset(false);
        problem(e);
      } else if(hadSnapshot && !protectedViewLocked.value && !resumeVerificationPending.value && isNetworkFailure(e)){
        snapshotOffline.value=true;
        attemptedRole.value=prevActive?.role??'';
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
    resetInstanceSystemState(true);
    resetInstanceLicensingState(true);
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
        initialRole=matched.role;
        notifyScope(matched.role);
        await select(matched,nav.active?.role!==matched.role);
        lastCommittedRoleUrl=currentLocationUrl();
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
        initialRole=nav.active.role;
        if(choices.value.length>1){
          writeRoleRoute({role:nav.active.role},'replace');
        }
        notifyScope(nav.active.role);
        await select(nav.active,false);
        lastCommittedRoleUrl=currentLocationUrl();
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
  savedTargetsCtrl.clearResolved(true);
  bumpSavedTargets();
  selectController?.abort();
  selectController=null;
  session.value?.abort();
  scopeSeq.value++;
  reset(true);
  if(detail?.orgId){
    ruleUpdateCtrl.setActor(buildRuleUpdateActor(detail.orgId));
  }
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
    const org=activeOrg.value;
    const signal=session.value?.signal;
    return {seq,org,signal};
  };
  const stillCurrent=(c:{seq:number;org:string;signal:AbortSignal|undefined})=>
    !c.signal?.aborted && c.seq===scopeSeq.value && c.org===activeOrg.value;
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
    ...(api.saveDraft ? {
      saveDraft: async (draft, idempotencyKey, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.saveDraft!(draft, idempotencyKey, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        if (c.org && result.orgId && result.orgId !== c.org) {
          rejectOrgMismatch();
          throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
        }
        return result;
      },
    } : {}),
    ...(api.reconcileDraft ? {
      reconcileDraft: async (docId, idempotencyKey, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.reconcileDraft!(docId, idempotencyKey, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        const resOrg = result.outcome === 'posted' ? (result.orgId ?? result.draft?.orgId) : result.outcome === 'draft' ? result.draft?.orgId : undefined;
        if (c.org && resOrg && resOrg !== c.org) {
          rejectOrgMismatch();
          throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
        }
        return result;
      },
    } : {}),
    ...(api.submitDraftHandoff ? {
      submitDraftHandoff: async (docId, input, idempotencyKey, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.submitDraftHandoff!(docId, input, idempotencyKey, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        if (c.org && result.orgId && result.orgId !== c.org) {
          rejectOrgMismatch();
          throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
        }
        return result;
      },
    } : {}),
    ...(api.getDraftHandoff ? {
      getDraftHandoff: async (docId, revision, signal) => {
        const c = capture();
        const merged = signal && c.signal ? AbortSignal.any([signal, c.signal]) : (signal ?? c.signal);
        const result = await api.getDraftHandoff!(docId, revision, merged);
        if (!stillCurrent(c)) throw new DOMException('Scope changed', 'AbortError');
        if (c.org && result?.orgId && result.orgId !== c.org) {
          rejectOrgMismatch();
          throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
        }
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
      if(stillCurrent(c)){
        lastAction.value={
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
        };
      }
      try {
        const ack=seatGrant?await api.post(draft,seatGrant):await api.post(draft);
        if(stillCurrent(c)){
          if(!ack.foreignReceipt && isValidPostReceipt(draft,ack)){
            lastAction.value={
              goal:'Проведение документа',
              status:'committed',
              attemptKey,
              docId:draft.id,
              revision:draft.revision,
              idempotencyKey:draft.idempotencyKey,
              receiptRef:ack.cmdReceiptId,
              journalEntryId:ack.journalEntryId??null,
              journalReadStatus:ack.journalReadStatus,
              journalEntries:ack.journalEntries,
              journalPostingGroupId:ack.journalPostingGroupId,
              journalRequestId:ack.journalRequestId,
              journalReason:ack.journalReason,
              supportRef:'',
              note:ack.journalReadStatus==='unavailable'
                ?'Квитанция получена. Журнал недоступен — повторите только чтение.'
                :ack.journalReadStatus==='forbidden'
                  ?'Квитанция получена. Нет доступа к чтению журнала.'
                  :'Квитанция получена.',
            };
            if(page.value===current && ack.journalEntryId){
              entry.value=ack.journalEntryId;
              reversed.value=false;
            }
          } else {
            lastAction.value={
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
            };
          }
        }
        return ack;
      } catch(e){
        if(stillCurrent(c)){
          const supportRef=e instanceof PersonaProblem?safeRef(e.requestId):'';
          if(isDefinitivePostRejection(e)){
            lastAction.value={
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
            };
          } else {
            lastAction.value={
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
            };
            if(isNetworkFailure(e) && page.value && !mismatch.value)snapshotOffline.value=true;
          }
        }
        throw e;
      }
    },
    ...(api.reconcilePost?{
      reconcilePost:async(docId,expectedRevision,idempotencyKey,signal)=>{
        const c=capture();
        const result=await api.reconcilePost!(docId,expectedRevision,idempotencyKey,signal);
        if(stillCurrent(c) && lastAction.value?.docId===docId && lastAction.value.idempotencyKey===idempotencyKey){
          const prev=lastAction.value;
          const resOrg=result.outcome==='posted'?result.orgId:(result.outcome==='draft'?result.draft?.orgId:undefined);
          if(resOrg && resOrg!==c.org){
            lastAction.value={...prev,status:'uncertain',note:`Ответ относится к другой области и скрыт. ${SUPPORT_CONTACT_FALLBACK}`};
            return result;
          }
          if(result.outcome==='posted'){
            const receiptRef=result.cmdReceiptId && CMD_RECEIPT_RE.test(result.cmdReceiptId)?result.cmdReceiptId:prev.receiptRef;
            const journalEntryId=result.journalEntryId??prev.journalEntryId??null;
            lastAction.value={...prev,status:'committed',receiptRef,journalEntryId,note:'Подтверждено чтением квитанции без повтора.'};
            if(journalEntryId){entry.value=journalEntryId;reversed.value=false;}
            snapshotOffline.value=false;
          } else if(result.outcome==='draft'){
            lastAction.value={...prev,status:'rejected',note:'Подтверждено: документ остался в черновиках.'};
          } else {
            lastAction.value={...prev,status:'uncertain',note:'Проверяем результат — квитанция ещё не подтверждена.'};
          }
        }
        return result;
      },
    }:{}),
    ...(api.readJournalGroup?{
      readJournalGroup:async(docId,options)=>{
        const c=capture();
        const read=await api.readJournalGroup!(docId,options);
        if(stillCurrent(c) && lastAction.value?.docId===docId && lastAction.value.status==='committed'){
          const prev=lastAction.value;
          lastAction.value={
            ...prev,
            journalEntryId:read.status==='found'?(read.journalEntryId??prev.journalEntryId):prev.journalEntryId,
            journalReadStatus:read.status,
            journalEntries:read.entries,
            journalPostingGroupId:read.postingGroupId??prev.journalPostingGroupId,
            journalRequestId:read.requestId,
            journalReason:read.reason,
          };
          if(read.status==='found' && read.journalEntryId){
            entry.value=read.journalEntryId;
            reversed.value=false;
          }
        }
        return read;
      },
    }:{}),
    ...(api.lookupJournal?{
      lookupJournal:async(docId,signal)=>{
        const c=capture();
        const journalEntryId=await api.lookupJournal!(docId,signal);
        if(stillCurrent(c) && journalEntryId && lastAction.value?.docId===docId && lastAction.value.status==='committed'){
          lastAction.value={...lastAction.value,journalEntryId};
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
function goToOwnerSection(nextKey:OwnerRouteKey,nextFilter='',recordBack=true,nextRow='',autoLoadCash=true){
  if(!ownerAllowedKeys.value.includes(nextKey)){
    ownerNavNotice.value=`Раздел «${sectionLabel(nextKey)}» недоступен для текущей роли.`;
    return;
  }
  domain.value='';
  if(nextKey!=='cash')ownerBankGuideOpen.value=false;
  if(nextKey!=='taxes')taxCalendarGuideOpen.value=false;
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
  if(autoLoadCash && nextKey==='cash' && cashPanelState.value.kind==='idle'){
    const snap=cashSnapshot.value;
    const targetDay=activeDay.value || (snap?(resolveFirstGapDay(snap)??resolveMinimumDay(snap)??''):'');
    const asOfDay=cashAsOfDay.value || snap?.asOfDay || '';
    const currency=cashCurrency.value || snap?.currency || '';
    if((snap || (props.api.loadForecastSnapshot && asOfDay && currency)) && targetDay){
      const dayKind:CashDayKind=snap && resolveFirstGapDay(snap)===targetDay?'first_gap':(snap && resolveMinimumDay(snap)===targetDay?'minimum':(cashDayKind.value||'day'));
      void loadOwnerCashDay({
        day:targetDay,
        dayKind,
        snapshotId:cashExpectedSnapshotId.value || snap?.id || '',
        asOfDay,
        horizonDays:cashHorizonDays.value || snap?.horizonDays || 30,
        currency,
        syncUrl:true,
        urlMode:'replace',
      });
    }
  }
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
    const details=extractOwnerSignalDetails(page.value?.screen,'forecast_minimum');
    const serverTarget=details?.firstGapTarget??details?.minimumTarget??null;
    if(serverTarget){
      openOwnerDayDrilldown({
        signalId:'forecast_minimum',
        day:serverTarget.day,
        dayKind:serverTarget.isFirstGap?'first_gap':'minimum',
        snapshotId:serverTarget.snapshotId,
        asOfDay:serverTarget.asOfDay,
        horizonDays:serverTarget.horizonDays,
        currency:serverTarget.currency,
        ...(serverTarget.permissionsVersion?{permissionsVersion:serverTarget.permissionsVersion}:{}),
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
    taxDeadlineTriggerEl=shellRoot.value?.querySelector<HTMLElement>('[data-af-owner-primary="open_deadline"]')??null;
    ownerFilter.value='calendar';
    ownerInspectorMode.value='deadline';
    writeOwnerRoute({section:'taxes',filter:'calendar',row:ownerSelectedRow.value},'replace');
    open('inspector',true);
    void loadOwnerTaxDeadline({syncUrl:true,urlMode:'replace'});
  } else if(item.routeKey==='pnl'){
    ownerInspectorMode.value='explain';
    open('inspector',true);
  } else if(item.routeKey==='approvals'){
    ownerInspectorMode.value='';
    open('review');
  }
}
function reverifyRoleOnPopState(targetRole:string,switchRole:boolean){
  const signal=session.value?.signal;
  if(!signal || signal.aborted)return;
  const verifySeq=++rolePopStateSeq;
  const seq=switchRole?++scopeSeq.value:scopeSeq.value;
  const org=activeOrg.value;
  const prevRole=active.value?.role??'';
  void (async()=>{
    try{
      const nav=await props.api.shell(signal);
      if(signal.aborted || verifySeq!==rolePopStateSeq || activeOrg.value!==org)return;
      if(switchRole && seq!==scopeSeq.value)return;
      if(org && nav.orgId && nav.orgId!==org){
        rejectOrgMismatch();
        return;
      }
      updateServerClock(nav);
      const navPerms=readPermissionsVersion(nav);
      const navValidTo=readValidToSecs(nav);
      lastNavPermissionsVersion=navPerms;
      lastNavValidToSecs=navValidTo;
      if(isExpiredAt(navValidTo,effectiveNowSecs())){
        lockProtectedView('Срок действия назначения истёк. Прежние данные закрыты.',{isAuth:true,clearChoices:true,preserveReceipt:true});
        return;
      }
      if(!switchRole && navPerms && activePermissionsVersion.value && navPerms!==activePermissionsVersion.value){
        lockProtectedView('Версия прав изменилась. Выполните повторную проверку допуска.',{isAuth:true,clearChoices:true,preserveReceipt:true});
        return;
      }
      const permitted=nav.destinations.filter(d=>roles.includes(d.role as PersonaId) && !isExpiredAt(pickEarliestValidToSecs([readValidToSecs(d),navValidTo]),effectiveNowSecs()));
      choices.value=permitted;
      if(prevRole && !permitted.some(d=>d.role===prevRole)){
        clearScopeArtifacts(org,prevRole);
      }
      const target=permitted.find(d=>d.role===targetRole);
      if(!target){
        await handleRoleRevocation(targetRole,prevRole,undefined,false);
        return;
      }
      if(switchRole){
        await select(target,true,false,false);
      } else {
        if(navPerms)activePermissionsVersion.value=navPerms;
        armExpiryTimer(pickEarliestValidToSecs([readValidToSecs(target),navValidTo]));
        lastCommittedRoleUrl=currentLocationUrl();
      }
    }catch(e){
      if(signal.aborted || verifySeq!==rolePopStateSeq || activeOrg.value!==org)return;
      if(switchRole && seq!==scopeSeq.value)return;
      if(isAuthFailure(e)){
        await handleRoleRevocation(targetRole,prevRole,e,true);
      } else {
        problem(e);
      }
    }
  })();
}
function onPopState(event?:PopStateEvent){
  if(mismatch.value)return;
  if(protectedViewLocked.value||resumeVerificationPending.value||isCurrentAssignmentExpired()){
    resumeVerificationPending.value=true;
    protectedViewLocked.value=true;
    reload.value++;
    return;
  }
  const routeRole=readRoleRoute();
  const targetRole=routeRole||(choices.value.length>1?initialRole:'');
  if(targetRole && targetRole!==(active.value?.role??'')){
    event?.stopImmediatePropagation?.();
    const knownDest=choices.value.find(c=>c.role===targetRole);
    if(knownDest && active.value && !mismatch.value && hasUnsavedRoleEdits()){
      const rollbackUrl=lastCommittedRoleUrl||currentLocationUrl();
      const reopenUnsaved=(active.value.role==='chief_accountant'||active.value.role==='primary_accountant') && Boolean(workbenchRef.value?.hasUnsaved?.());
      const triggerEl=document.activeElement instanceof HTMLElement && shellRoot.value?.contains(document.activeElement)
        ? document.activeElement
        : null;
      pendingRoleSwitch.value={
        destination:knownDest,
        activate:true,
        triggerEl,
        rollbackUrl,
        reopenUnsaved,
        fromPopState:true,
      };
      void nextTick(()=>{
        shellRoot.value?.querySelector<HTMLButtonElement>('[data-af-switch-stay]')?.focus();
      });
      return;
    }
    reverifyRoleOnPopState(targetRole,true);
    return;
  }
  if(routeRole && active.value && routeRole===active.value.role){
    // Always re-verify access on history navigation even when role name is unchanged.
    reverifyRoleOnPopState(routeRole,false);
  }
  if(!page.value)return;
  if(paletteReturnActive.value && !paletteOpen.value && !readQueueRoute().docId){
    returnToGlobalPalette();
    return;
  }
  if(active.value?.role==='external_auditor'){
    const allowed=active.value.navSections??[];
    const urlSec=typeof window!=='undefined'?new URLSearchParams(window.location.search).get('section')??'':'';
    const targetSection=urlSec && allowed.includes(urlSec)
      ? urlSec
      : (allowed.includes('trial_balance')?'trial_balance':(allowed[0]??''));
    section.value=targetSection;
    auditorInitialDocId.value=targetSection==='primary_docs'?readAuditorDocId():'';
  }
  if(active.value?.role==='org_admin'){
    const adminRoute=readOrgAdminRoute();
    const rolesRoute=readOrgRolesRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='roles'){
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
        void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      } else if(adminRoute.section==='plugins'){
        resetAdminRolesState(false);
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
      if(fallback==='roles')void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      else resetAdminRolesState(false);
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
          resetInstanceLicensingState(false);
          resetInstanceSystemState(false);
          activeInstallationId.value=instRoute.instId;
        }
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
        void loadInstancePlugins({requestedPkgId:instRoute.pkgId,requestedInstId:activeInstallationId.value});
      } else if(instRoute.section==='licensing'){
        if(instRoute.instId && !props.installationId && instRoute.instId!==activeInstallationId.value){
          resetInstancePluginsState(false);
          resetInstanceLicensingState(false);
          resetInstanceSystemState(false);
          activeInstallationId.value=instRoute.instId;
        }
        resetInstancePluginsState(false);
        resetInstanceSystemState(false);
        void loadInstanceLicensing({requestedLeaseId:readLicensingLeaseParam(),requestedInstId:activeInstallationId.value});
      } else if(instRoute.section==='system'){
        if(instRoute.instId && !props.installationId && instRoute.instId!==activeInstallationId.value){
          resetInstancePluginsState(false);
          resetInstanceLicensingState(false);
          resetInstanceSystemState(false);
          activeInstallationId.value=instRoute.instId;
        }
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        void loadInstanceSystem({requestedServiceId:readSystemServiceParam(),requestedInstId:activeInstallationId.value});
      } else {
        resetInstancePluginsState(false);
        resetInstanceLicensingState(false);
        resetInstanceSystemState(false);
      }
    } else if(allowed.includes('system')){
      section.value='system';
      resetInstancePluginsState(false);
      resetInstanceLicensingState(false);
      void loadInstanceSystem({requestedServiceId:readSystemServiceParam(),requestedInstId:activeInstallationId.value});
    }
  }
  if(active.value?.role==='warehouse_marketplace'){
    const wRoute=readWarehouseStockRoute();
    const sRoute=readWarehouseSellersRoute();
    const stkRoute=readWarehouseStocktakesRoute();
    const allowed=active.value.navSections??[];
    const targetSection=wRoute.section && allowed.includes(wRoute.section)
      ? wRoute.section
      : (allowed.includes('stock')?'stock':(allowed[0]??''));
    section.value=targetSection;
    if(wRoute.section==='movements' && !allowed.includes('movements')){
      resetWarehouseStockState(false);
      section.value=allowed.includes('stock')?'stock':(allowed[0]??'');
      routeNotice.value=WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE;
      writeWarehouseStockRoute({section:section.value,lotId:''},'replace');
    } else if(stkRoute.section==='stocktakes' && !allowed.includes('stocktakes')){
      resetWarehouseStocktakesState(true);
      const fallback=allowed.includes('stock')?'stock':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE;
      writeWarehouseStocktakesRoute({section:fallback,status:'',warehouseId:'',stocktakeId:''},'replace');
    } else if(targetSection==='stock'||targetSection==='movements'){
      resetWarehouseSellersState(false);
      const nextDir=wRoute.directionId || wmsDirectionId.value;
      if(nextDir!==wmsDirectionId.value){
        resetWarehouseStockState(false);
        wmsDirectionId.value=nextDir;
      }
      wmsWarehouseId.value=wRoute.warehouseId;
      void loadWarehouseStock({requestedLotId:wRoute.lotId});
    } else if(targetSection==='sellers'){
      resetWarehouseStockState(false);
      resetWarehouseStocktakesState(false);
      wmsCabinetId.value=sRoute.cabinetId;
      wmsSellerDetailView.value=sRoute.view;
      void loadSellerReports({requestedCabinetId:sRoute.cabinetId,requestedReportId:sRoute.reportId,requestedView:sRoute.view});
    } else if(targetSection==='stocktakes'){
      resetWarehouseStockState(false);
      resetWarehouseSellersState(false);
      wmsStkFilter.value=stkRoute.status;
      wmsStkWarehouseFilter.value=stkRoute.warehouseId;
      setWmsStkFocusTarget(stkRoute.stocktakeId?'detail_close':'heading');
      void loadWarehouseStocktakes({resetSelected:true,requestedStocktakeId:stkRoute.stocktakeId});
    } else {
      resetWarehouseStockState(false);
      resetWarehouseSellersState(false);
      resetWarehouseStocktakesState(false);
    }
  }
  if(active.value?.role==='hr_payroll'){
    const hRoute=readHrOrdersRoute();
    const tsRoute=readHrTimesheetsRoute();
    const prRoute=readHrPayrollRunsRoute();
    const piiRoute=readHrPiiCardsRoute();
    const allowed=active.value.navSections??[];
    if(hRoute.section==='hr_orders' && !allowed.includes('hr_orders')){
      resetHrOrdersState(false);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_ORDERS_ROUTE_REVOKED_MESSAGE;
      writeHrOrdersRoute({section:fallback,period:'',employeeId:'',contractId:'',orderId:''},'replace');
    } else if(tsRoute.section==='timesheets' && !allowed.includes('timesheets')){
      resetHrTimesheetsState(false);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE;
      writeHrTimesheetsRoute({section:fallback,period:'',departmentId:'',rowId:''},'replace');
    } else if(prRoute.section==='payroll_runs' && !allowed.includes('payroll_runs')){
      resetHrPayrollRunsState(false);
      const fallback=allowed.includes('hr_orders')?'hr_orders':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE;
      writeHrPayrollRunsRoute({section:fallback,period:'',rowId:''},'replace');
    } else if(piiRoute.section==='pii_cards' && !allowed.includes('pii_cards')){
      resetHrPiiCardsState(true);
      const fallback=allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=HR_PII_CARDS_ROUTE_REVOKED_MESSAGE;
      writeHrPiiCardsRoute({section:fallback,employeeId:'',filter:''},'replace');
    } else {
      const targetSection=hRoute.section && allowed.includes(hRoute.section)
        ? hRoute.section
        : (allowed.includes('payroll_runs')?'payroll_runs':(allowed[0]??''));
      section.value=targetSection;
      if(hRoute.period)hrOrdersPeriod.value=hRoute.period;
      hrSelectedEmployeeId.value=hRoute.employeeId;
      hrSelectedContractId.value=hRoute.contractId;
      if(tsRoute.period)hrTsPeriod.value=tsRoute.period;
      hrTsSelectedDept.value=tsRoute.departmentId;
      if(prRoute.period)hrPrPeriod.value=prRoute.period;
      if(targetSection==='hr_orders'){
        resetHrPiiCardsState(false);
        setHrFocusTarget(hRoute.orderId?'detail_close':'heading');
        void loadHrOrders({requestedOrderId:hRoute.orderId,preservePanel:hasPendingHrDraft()});
      } else if(targetSection==='timesheets'){
        resetHrPiiCardsState(false);
        setHrTsFocusTarget(tsRoute.rowId?'detail_close':'heading');
        void loadHrTimesheets({requestedRowId:tsRoute.rowId,preservePanel:hasPendingHrTsClarify()});
      } else if(targetSection==='payroll_runs'){
        resetHrPiiCardsState(false);
        setHrPrFocusTarget(prRoute.rowId?'detail_close':'heading');
        void loadHrPayrollRuns({requestedRowId:prRoute.rowId,preservePanel:hasPendingHrPrPreview()});
      } else if(targetSection==='pii_cards'){
        hrPiiFilter.value=piiRoute.filter;
        setHrPiiFocusTarget(piiRoute.employeeId?'detail_close':'heading');
        void loadHrPiiCards({requestedEmployeeId:piiRoute.employeeId});
      } else {
        resetHrPiiCardsState(false);
      }
    }
  }
  if(active.value?.role==='cfo'){
    const pRoute=readCfoMgmtPnlRoute();
    const allowed=active.value.navSections??[];
    if(pRoute.section==='mgmt_pnl' && !allowed.includes('mgmt_pnl')){
      resetCfoMgmtPnlState(false);
      const fallback=allowed.includes('treasury')?'treasury':(allowed[0]??'');
      section.value=fallback;
      routeNotice.value=CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE;
      writeCfoMgmtPnlRoute({section:fallback,period:'',directionId:'',articleId:''},'replace');
    } else if(pRoute.section==='mgmt_pnl' && allowed.includes('mgmt_pnl')){
      section.value='mgmt_pnl';
      if(pRoute.period)cfoPnlPeriod.value=pRoute.period;
      cfoPnlSelectedDir.value=pRoute.directionId;
      if(!pRoute.articleId){
        cfoPnlSelectedArticle.value=null;
        cfoPnlPanelMode.value='none';
      }
      setCfoPnlFocusTarget(pRoute.articleId?'detail_close':'heading');
      void loadCfoMgmtPnl({requestedArticleId:pRoute.articleId});
    } else if(section.value==='mgmt_pnl'){
      resetCfoMgmtPnlState(false);
      section.value=pRoute.section && allowed.includes(pRoute.section)
        ? pRoute.section
        : (allowed.includes('treasury')?'treasury':(allowed[0]??''));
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
      if(mcRoute.tab==='decision'){
        void openMonthCloseDecision(mcRoute.runId||undefined,mcRoute.partKey||undefined,{pushRoute:false});
      } else if(mcRoute.tab==='consent'){
        void openMonthCloseConsent(mcRoute.runId||undefined,{pushRoute:false});
      } else {
        mcTab.value='readiness';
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
      }
    } else if(section.value==='close'){
      resetMonthCloseState(false);
    }
  }
  if(active.value?.navSections?.some(s=>s==='statements'||s==='bank_statements')){
    const bankRoute=readBankImportRoute();
    if(bankRoute.section==='statements'||bankRoute.section==='bank_statements'){
      section.value=bankRoute.section;
      void bankImport.openSection(bankRoute.section,{route:bankRoute});
    } else if(section.value==='statements'||section.value==='bank_statements'){
      bankImport.reset(false);
    }
  }
  if(bankStatementsActive.value || reconActive.value){
    void bankHistoryShell.syncFromRoute();
  }
  if(active.value?.navSections?.includes('parties') && typeof window!=='undefined' && new URLSearchParams(window.location.search).get('section')==='parties'){
    section.value='parties';
    partiesSection.openSection(false);
  } else if(section.value==='parties'){
    partiesSection.reset(false);
    if(active.value?.role==='primary_accountant' && active.value?.navSections?.includes('primary_docs')){
      section.value='primary_docs';
    }
  }
  if(active.value?.navSections?.some(s=>s==='treasury'||s==='payment_drafts')){
    const handoffRoute=readPaymentOrderHandoffRoute();
    if(active.value?.role==='cfo' && handoffRoute.section==='treasury'){
      section.value='treasury';
    } else if(handoffRoute.section==='treasury'||handoffRoute.section==='payment_drafts'){
      section.value=handoffRoute.section;
      void paymentHandoff.openSection(handoffRoute.section,{route:handoffRoute});
    } else if(section.value==='treasury'||section.value==='payment_drafts'){
      paymentHandoff.reset(false);
    }
  }
  if(active.value?.navSections?.includes('consolidation')){
    const hRoute=readHoldingRoute(typeof window==='undefined'?'':window.location.search);
    if(hRoute.period||hRoute.direction||hRoute.snapshotId||hRoute.lineId||hRoute.pairId){
      section.value='consolidation';
      holdingCtrl.setScope(buildHoldingScope());
      holdingCtrl.restoreFromRoute(hRoute);
      void holdingCtrl.openComposition({
        ...(hRoute.snapshotId?{snapshotId:hRoute.snapshotId}:{}),
      });
    } else if(section.value==='consolidation'){
      holdingCtrl.setScope({...buildHoldingScope(),canRead:true});
    }
  }
  if(active.value?.navSections?.includes('what_if')){
    const currentSec=typeof window!=='undefined'?new URLSearchParams(window.location.search).get('section'):null;
    if(currentSec==='what_if'){
      section.value='what_if';
      planFactCtrl.setScope({...buildPlanFactScope(),canRead:true,canPublish:false});
      whatIfCtrl.setScope(buildWhatIfScope());
      void planFactCtrl.load(planFactCtrl.activePeriod.value||undefined);
    } else if(section.value==='what_if'){
      const pRoute=readPlanFactRoute();
      if(active.value?.navSections?.includes('bdds') && (pRoute.period||pRoute.articleId||pRoute.revisionId||pRoute.attemptKey)){
        section.value='bdds';
        planFactCtrl.setScope(buildPlanFactScope());
        void planFactCtrl.load(pRoute.period||undefined);
      }
    }
  }
  if(active.value?.navSections?.includes('edo')){
    const ehRoute=readEdoHistoryRoute(typeof window==='undefined'?'':window.location.search);
    if(ehRoute.documentId||ehRoute.deliveryKey||ehRoute.focusKey||(active.value?.role==='primary_accountant'&&ehRoute.section==='edo')){
      section.value='edo';
      edoHistoryOpen.value=true;
      edoHistoryCtrl.switchScope(buildEdoHistoryScope());
      if(ehRoute.documentId||ehRoute.deliveryKey||ehRoute.focusKey){
        void edoHistoryCtrl.restoreFromRoute(typeof window==='undefined'?'':window.location.search);
      } else {
        void edoHistoryCtrl.loadHistory();
      }
    } else if(section.value==='edo' && active.value?.role==='primary_accountant'){
      edoHistoryOpen.value=false;
      if(active.value?.navSections?.includes('primary_docs')){
        const oRoute=readOcrMatchRoute(typeof window==='undefined'?'':window.location.search);
        section.value='primary_docs';
        if(oRoute.docId||oRoute.attemptKey){
          primaryOcrOpen.value=true;
          ocrMatchCtrl.switchScope(buildOcrMatchScope());
          void ocrMatchCtrl.restoreFromRoute();
        } else {
          primaryOcrOpen.value=false;
        }
      }
    }
  }
  if(active.value?.role==='chief_accountant' && typeof window!=='undefined'){
    const sp=new URLSearchParams(window.location.search);
    const urlSec=sp.get('section')??'';
    const allowed=active.value.navSections??[];
    const hasTaxQuery=sp.has('taxView')||sp.has('taxReturnId')||sp.has('taxAttempt');
    if(urlSec==='taxes'){
      if(!allowed.includes('taxes')){
        revokeChiefTaxesRoute(allowed);
      } else {
        section.value='taxes';
        taxFilingOpen.value=true;
        taxFilingCtrl.switchScope(buildTaxFilingScope());
        if(hasTaxQuery){
          const tRoute=readTaxFilingRoute(window.location.search);
          void taxFilingCtrl.restoreFromRoute(tRoute);
        } else {
          void taxFilingCtrl.loadSnapshots();
        }
      }
    } else if(section.value==='taxes' && !hasTaxQuery){
      taxFilingOpen.value=false;
      section.value=urlSec && allowed.includes(urlSec)
        ? urlSec
        : (allowed.includes('primary_docs')?'primary_docs':(allowed[0]??''));
    }
  }
  if(active.value?.navSections?.some(s=>s==='reports'||s==='trial_balance') && typeof window!=='undefined'){
    const sp=new URLSearchParams(window.location.search);
    const isChiefTaxes=active.value?.role==='chief_accountant' && sp.get('section')==='taxes';
    if(!isChiefTaxes){
      if(sp.has('taxView')||sp.has('taxReturnId')||sp.has('taxAttempt')){
        const tRoute=readTaxFilingRoute(window.location.search);
        section.value=active.value.navSections.includes('reports')?'reports':'trial_balance';
        taxFilingOpen.value=true;
        taxFilingCtrl.switchScope(buildTaxFilingScope());
        void taxFilingCtrl.restoreFromRoute(tRoute);
      } else if(taxFilingOpen.value){
        taxFilingOpen.value=false;
      }
    }
  }
  if(typeof window!=='undefined'){
    if(isRuleUpdateRoutePresent(window.location.search)){
      const rRoute=readRuleUpdateRoute(window.location.search);
      openRuleUpdateSubView({
        tab:rRoute.tab,
        packId:rRoute.packId,
        period:rRoute.period,
        knowledgeAt:rRoute.knowledgeAt,
        push:false,
        refresh:false,
      });
    } else if(ruleUpdateOpen.value){
      ruleUpdateOpen.value=false;
    }
  }
  if(active.value?.role==='chief_accountant' || active.value?.navSections?.includes('finbridge_recon')){
    const fbRoute=readFinBridgeRoute();
    const wantFb=fbRoute.fbView==='billium_recon' || (fbRoute.section==='finbridge_recon' && Boolean(active.value?.navSections?.includes('finbridge_recon')));
    if(wantFb){
      section.value=fbRoute.section==='finbridge_recon'&&active.value?.navSections?.includes('finbridge_recon')?'finbridge_recon':'edo';
      if(fbRoute.streamId)fbStreamId.value=fbRoute.streamId;
      if(fbRoute.currency)fbCurrency.value=fbRoute.currency;
      fbCursor.value=fbRoute.cursor;
      fbEffectVersion.value=fbRoute.effectVersion;
      fbReasonFilter.value=fbRoute.reason||'all';
      fbSearchQuery.value=fbRoute.query;
      fbActiveTab.value=fbRoute.tab;
      fbViewOpen.value=true;
      if(fbRoute.factRef && fbSnapshot.value){
        const match=findFactInSnapshot(fbSnapshot.value,fbRoute.factRef);
        if(match){
          fbSelectedFact.value=match;
          fbMissingFactRef.value='';
        } else {
          fbSelectedFact.value=null;
          fbMissingFactRef.value=fbRoute.factRef;
        }
      } else if(!fbRoute.factRef){
        fbSelectedFact.value=null;
        fbMissingFactRef.value='';
        if(!fbSnapshot.value)void loadFinBridgeRecon();
      } else {
        void loadFinBridgeRecon({requestedFactRef:fbRoute.factRef});
      }
    } else if(fbViewOpen.value){
      resetFinBridgeState(false,false);
    }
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
  if(active.value?.role==='owner' && ownerActiveKey.value==='cash' && cashRoute.period){
    activePeriod.value=cashRoute.period;
  }
  const sameSnapLoaded=Boolean(
    cashSnapshot.value && (!cashRoute.snapshotId || cashSnapshot.value.id===cashRoute.snapshotId)
    && (!cashRoute.asOfDay || cashSnapshot.value.asOfDay===cashRoute.asOfDay),
  );
  const nextRouteDay=route.day && isDayCompatibleWithPeriod(route.day,activePeriod.value)
    && (!sameSnapLoaded || !cashSnapshot.value || cashSnapshot.value.dailySeries.some(p=>p.day===route.day))
    ? route.day
    : '';
  if(nextRouteDay)activeDay.value=nextRouteDay;
  if(active.value?.role==='owner' && ownerActiveKey.value==='cash' && (cashRoute.day || cashRoute.snapshotId || cashRoute.asOfDay)){
    const nextCashDay=cashRoute.day && isDayCompatibleWithPeriod(cashRoute.day,activePeriod.value)
      && (!sameSnapLoaded || !cashSnapshot.value || cashSnapshot.value.dailySeries.some(p=>p.day===cashRoute.day))
      ? cashRoute.day
      : '';
    if(cashRoute.snapshotId)cashExpectedSnapshotId.value=cashRoute.snapshotId;
    if(cashRoute.asOfDay)cashAsOfDay.value=cashRoute.asOfDay;
    if(cashRoute.horizonDays)cashHorizonDays.value=cashRoute.horizonDays;
    if(cashRoute.currency)cashCurrency.value=cashRoute.currency;
    void loadOwnerCashDay({
      day:nextCashDay||activeDay.value,
      dayKind:cashRoute.dayKind,
      ...(cashRoute.snapshotId?{snapshotId:cashRoute.snapshotId}:{}),
      ...(cashRoute.asOfDay?{asOfDay:cashRoute.asOfDay}:{}),
      ...(cashRoute.horizonDays?{horizonDays:cashRoute.horizonDays}:{}),
      ...(cashRoute.currency?{currency:cashRoute.currency}:{}),
      syncUrl:false,
    });
  } else if(active.value?.role==='owner' && ownerActiveKey.value==='cockpit' && cashOriginSignalId.value){
    focusOriginSignal();
  } else if(active.value?.role==='owner' && ownerActiveKey.value==='taxes'){
    const taxRoute=readTaxDeadlineRoute();
    if(ownerFilter.value==='calendar' || taxRoute.deadlineId){
      void loadOwnerTaxDeadline({
        ...(taxRoute.deadlineId?{deadlineId:taxRoute.deadlineId}:{}),
        syncUrl:false,
      });
    }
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
  if(active.value?.role==='external_auditor' && typeof window!=='undefined'){
    const allowed=active.value.navSections??[];
    if(allowed.includes(name)){
      const u=new URL(window.location.href);
      u.searchParams.set('section',name);
      const nextUrl=`${u.pathname}${u.search}${u.hash}`;
      const curUrl=`${window.location.pathname}${window.location.search}${window.location.hash}`;
      if(nextUrl!==curUrl)window.history.pushState(window.history.state,'',nextUrl);
    }
  }
  if(active.value?.role==='org_admin'){
    const adminRoute=readOrgAdminRoute();
    const rolesRoute=readOrgRolesRoute();
    const studioRoute=readOrgStudioRoute();
    const allowed=active.value.navSections??[];
    if(adminRoute.section && allowed.includes(adminRoute.section)){
      section.value=adminRoute.section;
      if(adminRoute.section==='roles'){
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
        void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      } else if(adminRoute.section==='plugins'){
        resetAdminRolesState(false);
        resetAdminStudioState(false);
        void loadOrgPlugins({requestedPluginId:adminRoute.pluginId});
      } else if(adminRoute.section==='studio'){
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        void loadOrgSandboxes({requestedSandboxId:studioRoute.sandboxId});
      } else {
        resetAdminRolesState(false);
        resetAdminPluginsState(false);
        resetAdminStudioState(false);
      }
    } else if(adminRoute.section){
      const fallback=allowed.includes('roles')?'roles':(allowed[0]??'');
      section.value=fallback;
      resetAdminPluginsState(false);
      resetAdminStudioState(false);
      if(fallback==='roles')void loadOrgRoles({requestedAssignmentId:rolesRoute.assignmentId});
      else resetAdminRolesState(false);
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
  const prevSection=section.value;
  if(active.value?.role==='chief_accountant' && name==='taxes' && !active.value.navSections?.includes('taxes')){
    revokeChiefTaxesRoute();
    return;
  }
  if(active.value?.role==='warehouse_marketplace' && name==='stocktakes' && !active.value.navSections?.includes('stocktakes')){
    resetWarehouseStocktakesState(true);
    const fallback=active.value.navSections?.includes('stock')?'stock':(active.value.navSections?.[0]??'');
    section.value=fallback;
    routeNotice.value=WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE;
    writeWarehouseStocktakesRoute({section:fallback,status:'',warehouseId:'',stocktakeId:''},'replace');
    return;
  }
  section.value=name;
  if(!wide.value)menuOpen.value=false;
  const curSec=typeof window!=='undefined'?new URLSearchParams(window.location.search).get('section'):null;
  const leavingParties=name!=='parties' && curSec==='parties';
  const leavingWhatIf=name!=='what_if' && curSec==='what_if';
  const leavingEdo=name!=='edo' && (Boolean(ukepCtrl.context.value)||edoHistoryOpen.value||curSec==='edo');
  if(leavingEdo)edoHistoryOpen.value=false;
  const pushCleanUrl=(mutate?:(u:URL)=>void)=>{
    if(typeof window==='undefined')return;
    const u=new URL(window.location.href);
    if(leavingParties && u.searchParams.get('section')==='parties'){
      u.searchParams.delete('section');
      u.searchParams.delete('partyId');
    }
    if(leavingWhatIf && u.searchParams.get('section')==='what_if')u.searchParams.delete('section');
    if(leavingEdo){
      if(u.searchParams.get('section')==='edo')u.searchParams.delete('section');
      u.searchParams.delete('edoDoc');
      u.searchParams.delete('edoDelivery');
      u.searchParams.delete('edoFocus');
      u.searchParams.delete('ukepEnv');
      u.searchParams.delete('ukepAttempt');
      u.searchParams.delete('ukepFocus');
    }
    if(name!=='bdds' && name!=='what_if' && planFactCtrl.activeRevision.value){
      u.searchParams.delete('pfPeriod');
      u.searchParams.delete('pfArticle');
      u.searchParams.delete('pfRev');
      u.searchParams.delete('pfAttempt');
    }
    mutate?.(u);
    const nextUrl=`${u.pathname}${u.search}${u.hash}`;
    const curUrl=`${window.location.pathname}${window.location.search}${window.location.hash}`;
    if(nextUrl!==curUrl)window.history.pushState(window.history.state,'',nextUrl);
  };
  if(active.value?.role==='org_admin'){
    writeOrgAdminRoute({section:name,pluginId:''},'push');
    if(name==='roles'){
      resetAdminPluginsState(false);
      resetAdminStudioState(true);
      void loadOrgRoles({resetSelected:true});
      return;
    }
    if(name==='plugins'){
      resetAdminRolesState(true);
      resetAdminStudioState(true);
      void loadOrgPlugins({resetSelected:true});
      return;
    }
    if(name==='studio'){
      resetAdminRolesState(true);
      resetAdminPluginsState(false);
      void loadOrgSandboxes({resetOpened:true});
      return;
    }
    resetAdminRolesState(true);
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
      resetInstanceLicensingState(true);
      resetInstanceSystemState(true);
      void loadInstancePlugins({resetSelected:true,requestedInstId:activeInstallationId.value});
      return;
    }
    if(name==='licensing'){
      resetInstancePluginsState(false);
      resetInstanceSystemState(true);
      void loadInstanceLicensing({resetSelected:true,requestedInstId:activeInstallationId.value});
      return;
    }
    if(name==='system'){
      resetInstancePluginsState(false);
      resetInstanceLicensingState(true);
      void loadInstanceSystem({resetSelected:true,requestedInstId:activeInstallationId.value});
      return;
    }
    resetInstancePluginsState(false);
    resetInstanceLicensingState(true);
    resetInstanceSystemState(true);
  }
  if(active.value?.role==='warehouse_marketplace'){
    writeWarehouseStockRoute({
      section:name,
      ...((name==='stock'||name==='movements') && wmsDirectionId.value?{directionId:wmsDirectionId.value}:{}),
      ...((name==='stock'||name==='movements') && wmsWarehouseId.value?{warehouseId:wmsWarehouseId.value}:{warehouseId:''}),
      lotId:'',
    },'push');
    if(name==='stock'||name==='movements'){
      resetWarehouseSellersState(false);
      writeWarehouseSellersRoute({cabinetId:'',reportId:'',view:''},'replace');
      void loadWarehouseStock({resetSelected:name==='stock'});
      return;
    }
    if(name==='sellers'){
      resetWarehouseStockState(false);
      resetWarehouseStocktakesState(false);
      writeWarehouseSellersRoute({section:'sellers',cabinetId:wmsCabinetId.value,reportId:'',view:'report'},'replace');
      void loadSellerReports({resetSelected:true});
      return;
    }
    if(name==='stocktakes'){
      resetWarehouseStockState(false);
      resetWarehouseSellersState(false);
      writeWarehouseStocktakesRoute({section:'stocktakes',status:wmsStkFilter.value,warehouseId:wmsStkWarehouseFilter.value,stocktakeId:''},'push');
      setWmsStkFocusTarget('heading');
      void loadWarehouseStocktakes({resetSelected:true});
      return;
    }
    resetWarehouseStockState(false);
    resetWarehouseSellersState(false);
    resetWarehouseStocktakesState(false);
  }
  if(active.value?.role==='hr_payroll'){
    if(name==='hr_orders'){
      if(!active.value.navSections?.includes('hr_orders')){
        routeNotice.value=HR_ORDERS_ROUTE_REVOKED_MESSAGE;
        return;
      }
      writeHrOrdersRoute({
        section:'hr_orders',
        period:hrOrdersPeriod.value,
        ...(hrSelectedEmployeeId.value?{employeeId:hrSelectedEmployeeId.value}:{}),
        ...(hrSelectedContractId.value?{contractId:hrSelectedContractId.value}:{}),
        orderId:'',
      },'push');
      setHrFocusTarget('heading');
      void loadHrOrders({preservePanel:hasPendingHrDraft()});
      return;
    }
    if(name==='timesheets'){
      if(!active.value.navSections?.includes('timesheets')){
        routeNotice.value=HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE;
        return;
      }
      writeHrTimesheetsRoute({
        section:'timesheets',
        period:hrTsPeriod.value,
        ...(hrTsSelectedDept.value?{departmentId:hrTsSelectedDept.value}:{}),
        rowId:'',
      },'push');
      setHrTsFocusTarget('heading');
      void loadHrTimesheets({preservePanel:hasPendingHrTsClarify()});
      return;
    }
    if(name==='payroll_runs'){
      if(!active.value.navSections?.includes('payroll_runs')){
        routeNotice.value=HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE;
        return;
      }
      resetHrPiiCardsState(false);
      writeHrPayrollRunsRoute({
        section:'payroll_runs',
        period:hrPrPeriod.value,
        rowId:'',
      },'push');
      setHrPrFocusTarget('heading');
      void loadHrPayrollRuns({preservePanel:hasPendingHrPrPreview()});
      return;
    }
    if(name==='pii_cards'){
      if(!active.value.navSections?.includes('pii_cards')){
        resetHrPiiCardsState(true);
        routeNotice.value=HR_PII_CARDS_ROUTE_REVOKED_MESSAGE;
        return;
      }
      writeHrPiiCardsRoute({
        section:'pii_cards',
        employeeId:'',
        filter:hrPiiFilter.value,
      },'push');
      setHrPiiFocusTarget('heading');
      void loadHrPiiCards();
      return;
    }
    resetHrPiiCardsState(false);
    writeHrOrdersRoute({section:name,orderId:''},'push');
    writeHrTimesheetsRoute({section:name,rowId:''},'replace');
    writeHrPayrollRunsRoute({section:name,rowId:''},'replace');
    if(!hasPendingHrDraft()){
      hrPanelMode.value='none';
      hrSelectedOrder.value=null;
    }
    if(!hasPendingHrTsClarify()){
      hrTsPanelMode.value='none';
      hrTsSelectedRow.value=null;
    }
    if(!hasPendingHrPrPreview()){
      hrPrPanelMode.value='none';
      hrPrSelectedRow.value=null;
    }
  }
  if(active.value?.role==='chief_accountant'){
    if(name==='taxes'){
      taxFilingOpen.value=true;
      taxFilingCtrl.switchScope(buildTaxFilingScope());
      pushCleanUrl(u=>{u.searchParams.set('section','taxes');});
      void taxFilingCtrl.loadSnapshots();
      void nextTick(()=>{
        const target=document.querySelector<HTMLElement>('[data-af-screen-id="aifina.chief_accountant.taxes"] [data-af-tax-refresh]') ?? contentEl.value;
        target?.focus();
      });
      return;
    }
    if(curSec==='taxes' || prevSection==='taxes'){
      taxFilingOpen.value=false;
      pushCleanUrl(u=>{
        if(u.searchParams.get('section')==='taxes')u.searchParams.delete('section');
        if(name && active.value?.navSections?.includes(name))u.searchParams.set('section',name);
        for(const k of ['taxView','taxReturnId','taxFilter','taxAttempt','taxSubId','taxFocus'])u.searchParams.delete(k);
      });
    }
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
  if((name==='statements'||name==='bank_statements') && active.value?.navSections?.includes(name)){
    void bankImport.openSection(name,{pushRoute:true});
    return;
  }
  if(name==='parties' && active.value?.navSections?.includes('parties')){
    partiesSection.openSection(true);
    return;
  }
  if(name!=='parties' && partiesSection.pickerOpen.value){
    partiesSection.reset(false);
    writePartiesRoute({section:'',partyId:''},'replace');
  }
  if(name==='recon' && active.value?.navSections?.includes('recon')){
    bankHistoryShell.openSettlement();
    return;
  }
  if(name!=='statements' && name!=='bank_statements' && (bankImport.attempt.value||bankImport.receipt.value||bankImport.authDenied.value)){
    bankImport.reset(false);
    writeBankImportRoute({section:'',accountId:'',intentKey:'',view:''},'replace');
  }
  if(name==='treasury' && active.value?.role==='cfo' && active.value?.navSections?.includes('treasury')){
    if(cfoPnlStatus.value!=='idle')resetCfoMgmtPnlState(false);
    writeCfoMgmtPnlRoute({section:'treasury',period:'',directionId:'',articleId:''},'push');
    return;
  }
  if((name==='treasury'||name==='payment_drafts') && active.value?.navSections?.includes(name)){
    void paymentHandoff.openSection(name,{pushRoute:true});
    return;
  }
  if(name!=='treasury' && name!=='payment_drafts' && (paymentHandoff.state.selectedOrder||paymentHandoff.state.authDenied)){
    paymentHandoff.reset(false);
    writePaymentOrderHandoffRoute({section:'',orderId:'',attemptKey:'',tab:'order'},'replace');
  }
  if(name==='consolidation' && active.value?.navSections?.includes('consolidation')){
    holdingCtrl.setScope(buildHoldingScope());
    if(activePeriod.value && !holdingCtrl.period.value)holdingCtrl.period.value=activePeriod.value;
    pushCleanUrl();
    writeBrowserHoldingRoute(holdingCtrl.snapshotRoute(),'replace');
    void nextTick(()=>{
      const openBtn=document.querySelector<HTMLElement>('[data-af-holding-open]');
      openBtn?.focus();
    });
    return;
  }
  if(name!=='consolidation' && holdingCtrl.viewState.value.kind!=='idle'){
    writeBrowserHoldingRoute({period:'',direction:'',snapshotId:'',lineId:'',pairId:''},'replace');
  }
  if(name==='bdds' && active.value?.navSections?.includes('bdds')){
    planFactCtrl.setScope(buildPlanFactScope());
    pushCleanUrl();
    writePlanFactRoute({period:planFactCtrl.activePeriod.value},'replace');
    void planFactCtrl.load(planFactCtrl.activePeriod.value||undefined);
    return;
  }
  if(name==='mgmt_pnl' && active.value?.role==='cfo'){
    if(!active.value.navSections?.includes('mgmt_pnl')){
      routeNotice.value=CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE;
      return;
    }
    writeCfoMgmtPnlRoute({
      section:'mgmt_pnl',
      period:cfoPnlPeriod.value,
      ...(cfoPnlSelectedDir.value?{directionId:cfoPnlSelectedDir.value}:{}),
      articleId:'',
    },'push');
    setCfoPnlFocusTarget('heading');
    void loadCfoMgmtPnl();
    return;
  }
  if(name==='what_if' && active.value?.navSections?.includes('what_if')){
    planFactCtrl.setScope({...buildPlanFactScope(),canRead:true,canPublish:false});
    whatIfCtrl.setScope(buildWhatIfScope());
    if(typeof window!=='undefined'){
      const u=new URL(window.location.href);
      u.searchParams.set('section','what_if');
      window.history.pushState(window.history.state,'',`${u.pathname}${u.search}${u.hash}`);
    }
    void planFactCtrl.load(planFactCtrl.activePeriod.value||undefined);
    return;
  }
  if(name==='primary_docs' && active.value?.role==='external_auditor' && active.value?.navSections?.includes('primary_docs')){
    auditorInitialDocId.value=auditorInitialDocId.value||lastOsvDocument.value?.documentId||readAuditorDocId();
    return;
  }
  if(name==='primary_docs' && active.value?.navSections?.includes('primary_docs')){
    if(leavingEdo || leavingWhatIf || leavingParties)pushCleanUrl();
    if(active.value?.role==='primary_accountant' && !primaryOcrOpen.value){
      void nextTick(()=>{
        const target=document.querySelector<HTMLElement>('[data-af-screen-id="aifina.primary_accountant.primary_docs"]') ?? contentEl.value;
        target?.focus();
      });
      return;
    }
    ocrMatchCtrl.switchScope(buildOcrMatchScope());
    void ocrMatchCtrl.restoreFromRoute();
    return;
  }
  if(name!=='primary_docs'){
    primaryOcrOpen.value=false;
  }
  if(name!=='primary_docs' && ocrMatchCtrl.draft.value){
    writeOcrMatchRoute({docId:'',pairId:'',attemptKey:'',focusKey:''},'replace');
  }
  if(name==='edo' && active.value?.navSections?.includes('edo')){
    if(active.value?.role==='primary_accountant'){
      edoHistoryOpen.value=true;
      edoHistoryCtrl.switchScope(buildEdoHistoryScope());
      writeEdoHistoryRoute({section:'edo'},'push');
      void edoHistoryCtrl.loadHistory();
      return;
    }
    ukepCtrl.switchScope(buildUkepScope());
    void ukepCtrl.restoreFromRoute();
    return;
  }
  if(name!=='approvals' && batchPostingOpen.value){
    batchPostingOpen.value=false;
    writeBatchPostingRoute({intentKey:'',groupId:'',focusKey:''},'replace');
  }
  if(name!=='approvals' && name!=='statements' && name!=='bank_statements' && bulkDecisionOpen.value){
    bulkDecisionOpen.value=false;
    if(bulkDecisionCtrl.pendingAttempt.value?.state!=='unknown_outcome'){
      writeBulkDecisionRoute({reviewIntentKey:'',acceptIntentKey:'',focusKey:''},'replace');
    }
  }
  if(name==='finbridge_recon' && active.value?.navSections?.includes('finbridge_recon')){
    openFinBridgeRecon({pushRoute:true});
    return;
  }
  if(name!=='edo' && name!=='finbridge_recon' && fbViewOpen.value){
    resetFinBridgeState(false,false);
    writeFinBridgeRoute({fbView:'',factRef:''},'replace');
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
  else if(e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && e.code==='KeyR' && page.value && !mismatch.value && entry.value)open('reverse');
  else if(e.altKey && !e.ctrlKey && !e.metaKey && /^Digit[1-8]$/.test(e.code) && !mismatch.value && plugins.value.length){
    const target=plugins.value[Number(e.code.slice(-1))-1];
    if(!target || !registry.value.active(target))return;
    const prev=shortcutBindings.get(e.code);
    if(prev && prev.moduleId===target.moduleId && prev.generation!==target.generation){
      extensionNotice.value='Версия модуля изменилась. Выберите новую команду вручную из меню или поиска.';
      return;
    }
    if(prev && prev.moduleId!==target.moduleId){
      extensionNotice.value='Команда на этом сочетании изменилась. Выберите нужную команду вручную из меню или поиска.';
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
window.addEventListener('popstate',onPopState,true);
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
  cashBasisAbort?.abort();
  cashBasisAbort=null;
  targets.dispose();
  window.removeEventListener('resize',onResize);
  window.removeEventListener('popstate',onPopState,true);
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
    const signer=props.signer;
    if(!signer){
      error.value='Средство подписи не подключено. Используйте раздел «Электронные документы → Подписать».';
      dialog.value?.close();
      return;
    }
    const certs=await signer.listCertificates();
    const cert=certs.length===1?certs[0]:undefined;
    if(!cert || !dialog.value?.open || envelope!==intent.value){
      if(certs.length>1)error.value='Найдено несколько сертификатов: выберите сертификат явно в разделе «Электронные документы → Подписать».';
      return;
    }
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
        <button type="button" data-af-switch-keep-draft :disabled="saveBeforeSwitchBusy" @click="confirmPendingRoleSwitch('keep')">Оставить локальный черновик и перейти</button>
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
      <article v-if="!error && canRetryJournalReadLastAction" data-af-pending-journal-read>
        <span>{{lastActionSummary}}</span>
        <button type="button" data-af-retry-journal-read @click="retryJournalReadLastAction">Повторить чтение журнала</button>
      </article>
    </section>
    <section v-if="helpOpen" class="af-local-help" data-af-local-help role="region" aria-label="Локальная помощь">
      <div class="af-local-help-head">
        <h2>Локальная помощь (работает без сети и ИИ)</h2>
        <button type="button" data-af-help-close @click="closeHelp(true)">Закрыть помощь</button>
      </div>
      <p data-af-help-mode>{{helpModeText}}</p>
      <p v-if="errorSupportRef" data-af-help-support-ref>Код обращения: {{errorSupportRef}}</p>
      <p v-if="lastAction && !mismatch && !errorIsAuth" data-af-help-last-action>{{lastActionSummary}}</p>
      <button v-if="canReconcileLastAction" type="button" :disabled="reconcilingLastAction" data-af-help-reconcile @click="reconcileLastAction">Сверить квитанцию</button>
      <article class="af-contextual-help" :data-af-contextual-help="contextualHelp.entryId">
        <h3>{{contextualHelp.title}}</h3>
        <p data-af-help-purpose>Цель: {{contextualHelp.purpose}}</p>
        <p data-af-help-consequence>Последствия: {{contextualHelp.consequence}}</p>
        <p v-if="contextualHelp.requiredRight" data-af-help-right>Право: {{contextualHelp.requiredRight}}</p>
        <p data-af-help-text>{{contextualHelp.text}}</p>
        <p v-if="contextualHelp.missingRouteReason" data-af-help-missing-route>{{contextualHelp.missingRouteReason}}</p>
        <p v-if="contextualHelp.contact" data-af-help-contact>{{contextualHelp.contact.label}}</p>
        <button v-if="contextualHelp.command && !errorIsAuth && !protectedViewLocked && !mismatch"
          type="button" data-af-help-command @click="runHelpCommand">{{contextualHelp.command.label}}</button>
      </article>
      <section class="af-support-code-panel" data-af-support-code-panel aria-label="Код обращения">
        <h3>Код обращения (предпросмотр до копирования)</h3>
        <pre data-af-support-preview>{{supportClipboardPreview}}</pre>
        <button type="button" data-af-support-copy @click="void copySupportCode()">Скопировать код обращения</button>
        <p v-if="supportCopyNotice" role="status" data-af-support-copy-status>{{supportCopyNotice}}</p>
      </section>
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
    <SavedTargetsBar
      v-if="page && !mismatch && !protectedViewLocked && (active?.role==='chief_accountant' || savedFavorites.length || savedRecents.length || savedTargetsNotice)"
      :current-doc-id="active?.role==='chief_accountant'?lastDraft:''"
      :is-current-favorite="isCurrentDocFavorite"
      :favorites="savedFavorites"
      :recents="savedRecents"
      :status="savedTargetsStatus"
      :notice="savedTargetsNotice"
      :support-ref="savedTargetsSupportRef"
      :display-label="savedTargetLabel"
      :on-toggle-favorite="toggleCurrentFavorite"
      :on-remove-favorite="removeSavedFavorite"
      :on-open-target="(item,via)=>void openSavedTarget(item,via)"
      :on-back-to-list="backToQueue"
      :on-open-help="toggleHelp"
    />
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
      :on-query-change="q=>{paletteQuery=q;paletteAbort?.abort();paletteRequestSeq++;paletteNextCursor=null;if(paletteStatus==='loading')paletteStatus='idle';}"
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
        <button v-if="entry" data-af-open-panel="reverse" @click="open('reverse')">Исправить документ</button>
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
        <div v-else-if="report" v-target="'studio.journal'">
          <nav class="workspace-nav" aria-label="Отчёты и отчётность" data-af-reports-subnav>
            <button
              type="button"
              data-af-reports-tab="osv"
              :aria-pressed="!taxFilingOpen && !ruleUpdateOpen"
              @click="closeTaxFilingSubView"
            >
              ОСВ
            </button>
            <button
              type="button"
              data-af-reports-tab="filing"
              :aria-pressed="taxFilingOpen && !ruleUpdateOpen"
              @click="closeRuleUpdateSubView(); openTaxFilingSubView()"
            >
              Отчётность
            </button>
            <button
              type="button"
              data-af-reports-tab="rules"
              data-af-rule-updates-open
              :aria-pressed="ruleUpdateOpen"
              @click="openRuleUpdateSubView({tab:'impact',refresh:true})"
            >
              Обновления правил → Влияние
            </button>
          </nav>
          <AfRuleUpdateImpactPanel
            v-if="ruleUpdateOpen"
            :controller="ruleUpdateCtrl"
            :attempt-key="props.ruleUpdateAttemptKey ?? 'regcontent-attempt-001'"
            @return-to-calc="onReturnFromRuleUpdates"
          />
          <AfTaxReturnFilingPanel
            v-else-if="taxFilingOpen"
            :controller="taxFilingCtrl"
            :human-proof-token="props.taxHumanProofToken ?? ''"
            :on-open-osv="closeTaxFilingSubView"
          />
          <TrialBalance
            v-else
            :key="`${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :role="active?.role??''"
            :valid-to-secs="activeValidToSecs"
            :permissions-version="activePermissionsVersion"
            :clock="props.clock"
            :server-offset-ms="serverOffsetMs"
            @open-document="onTrialBalanceOpenDocument"
            @access-revoked="onTrialBalanceAccessRevoked"
            @open-help="toggleHelp"
          />
        </div>
        <div v-else-if="page && chiefTaxesActive" data-af-chief-taxes-view>
          <nav class="workspace-nav" aria-label="Налоги и обновления правил" data-af-chief-taxes-subnav>
            <button
              type="button"
              data-af-chief-taxes-tab="calc"
              :aria-pressed="!ruleUpdateOpen"
              @click="closeRuleUpdateSubView"
            >
              Расчёт и отчётность
            </button>
            <button
              type="button"
              data-af-chief-taxes-tab="rules"
              data-af-rule-updates-open
              :aria-pressed="ruleUpdateOpen"
              @click="openRuleUpdateSubView({tab:'impact',refresh:true})"
            >
              Обновления правил → Влияние
            </button>
          </nav>
          <AfRuleUpdateImpactPanel
            v-if="ruleUpdateOpen"
            :controller="ruleUpdateCtrl"
            :attempt-key="props.ruleUpdateAttemptKey ?? 'regcontent-attempt-001'"
            @return-to-calc="onReturnFromRuleUpdates"
          />
          <AfTaxReturnFilingPanel
            v-else
            :controller="taxFilingCtrl"
            :heading="'Налоги'"
            :human-proof-token="props.taxHumanProofToken ?? ''"
          />
        </div>
        <AfBudgetRequestReviewPanel
          v-else-if="page && budgetReviewActive"
          :controller="budgetReviewController"
          :scope="budgetReviewScope"
          :show-approval-actions="props.showBudgetReviewApprovalActions ?? true"
        />
        <section v-else-if="page && partiesActive" class="af-parties-section" data-af-parties-section>
          <header>
            <h2>Контрагенты</h2>
            <p v-if="!partiesSection.selectedParty.value && !partiesSection.pickerOpen.value" role="status" data-af-parties-empty>
              Добавить первого контрагента
            </p>
            <button type="button" data-af-parties-new @click="partiesSection.openPicker()">
              Создать контрагента
            </button>
          </header>
          <p v-if="partiesSection.selectedParty.value" role="status" data-af-parties-selected>
            Выбран контрагент: {{partiesSection.selectedParty.value.name}} ({{partiesSection.selectedParty.value.partyId}})
          </p>
          <SupplierPickerPanel
            v-if="partiesSection.pickerOpen.value"
            :state="partiesSection.state.value"
            :on-name-change="partiesSection.setName"
            :on-fingerprint-change="partiesSection.setFingerprint"
            :on-match="()=>void partiesSection.match()"
            :on-create="()=>void partiesSection.create(false)"
            :on-confirm-create="()=>void partiesSection.create(true)"
            :on-reconcile="()=>void partiesSection.reconcile()"
            :on-retry-same-key="()=>partiesSection.state.value.attemptKey && void partiesSection.create(partiesSection.state.value.confirmCreate,partiesSection.state.value.attemptKey)"
            :on-select-candidate="partiesSection.selectCandidate"
            :on-cancel="partiesSection.cancel"
          />
        </section>
        <section v-else-if="page && reconActive" class="af-recon-section" data-af-recon-section>
          <header>
            <h2>Сверка</h2>
            <p v-if="!bankHistoryShell.settlementMovement.value && !bankHistoryShell.settlementRequest.value" role="status" data-af-recon-empty>
              Указать контрагента и период
            </p>
            <button type="button" data-af-recon-compare @click="void bankHistoryShell.syncFromRoute()">
              Сверить период
            </button>
          </header>
          <AfBankSettlementPanel
            :movement="bankHistoryShell.settlementMovement.value"
            :request="bankHistoryShell.settlementRequest.value"
            :attempt="bankHistoryShell.settlementAttempt.value"
            :can-settle="false"
            :allow-settlement-matching="false"
            :access-denied="bankHistoryShell.accessDenied.value"
            :scope-changed="bankHistoryShell.scopeChanged.value"
            :on-open-calendar="(reqId,day)=>bankHistoryShell.openCalendar(reqId,day)"
            :on-open-service-basis="refId=>bankHistoryShell.openServiceBasis(refId)"
          />
        </section>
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
          <template v-else>
            <AfBankStatementImportPanel
              :session="bankImport.session"
              :accounts="bankImport.accounts.value"
              :selected-account-id="bankImport.selectedAccountId.value"
              :manual-account20="bankImport.manualAccount20.value"
              :missing-account-notice="bankImport.missingAccountNotice.value"
              :attempt="bankImport.attempt.value"
              :receipt="bankImport.receipt.value"
              :unprocessed="bankImport.unprocessed.value"
              :error-message="bankImport.errorMessage.value"
              :error-code="bankImport.errorCode.value"
              :auth-denied="bankImport.authDenied.value"
              :access-requested="bankImport.accessRequested.value"
              :allow-new-submission="bankImport.allowNewSubmission.value"
              :busy="bankImport.busy.value"
              :on-select-account="bankImport.selectAccount"
              :on-update-manual-account20="bankImport.setManualAccount20"
              :on-file-picked="file=>void bankImport.stagePickedFile(file)"
              :on-request-sync="()=>void bankImport.requestSync()"
              :on-recover-by-intent="key=>void bankImport.recoverByIntent(key)"
              :on-toggle-line="bankImport.toggleLine"
              :on-accept-selected="()=>void bankImport.acceptSelected()"
              :on-cancel-preview="bankImport.cancelPreview"
              :on-open-unprocessed="()=>void bankImport.openUnprocessed()"
              :on-back-to-accounts="bankImport.backToAccounts"
              :on-request-access="bankImport.requestAccess"
            />
            <button
              v-if="buildBulkDecisionScope().canRead"
              type="button"
              data-af-bulk-open-btn
              @click="toggleBulkDecisionPanel()"
            >
              {{bulkDecisionOpen ? 'Скрыть предложения' : 'Предложения (массовое решение)'}}
            </button>
            <AfBulkDecisionPanel
              v-if="bulkDecisionOpen"
              :controller="bulkDecisionCtrl"
              :on-load-snapshot="loadBulkDecisionSnapshot"
              :on-open-queue="()=>{if(active?.navSections?.includes('approvals')){section='approvals';bulkDecisionOpen=false;batchPostingOpen=true;}}"
            />
            <AfBankHistoryPanel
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
          </template>
        </section>
        <div v-else-if="page && active?.role==='org_admin' && ruleUpdateOpen" data-af-org-admin-rules-view>
          <nav class="workspace-nav" aria-label="Обновления правил">
            <button
              type="button"
              data-af-org-admin-rules-back
              @click="closeRuleUpdateSubView"
            >
              Назад к разделу администратора
            </button>
          </nav>
          <AfRuleUpdateImpactPanel
            :controller="ruleUpdateCtrl"
            :attempt-key="props.ruleUpdateAttemptKey ?? 'regcontent-attempt-001'"
            @return-to-calc="onReturnFromRuleUpdates"
          />
        </div>
        <OrgAdminRolesPanel
          v-else-if="page && active?.role==='org_admin' && section==='roles'"
          :status="adminRolesStatus"
          :org-id="activeOrg"
          :roles="adminRolesDefs"
          :assignments="adminRolesAssignments"
          :revocations="adminRolesRevocations"
          :selected="adminRoleSelected"
          :can-read="adminRolesCanRead"
          :can-grant-role="adminRolesCanGrant"
          :complete="adminRolesComplete"
          :next-cursor="adminRolesNextCursor"
          :now-secs="effectiveNowSecs()"
          :error="adminRolesError"
          :support-ref="adminRolesSupportRef"
          :notice="adminRolesNotice"
          :focus-assignment-id="adminRolesFocusAssignmentId"
          :on-review="id=>reviewOrgRoleAssignment(id)"
          :on-invite-step="onOrgRolesInviteStep"
          :on-load-more="()=>adminRolesNextCursor && void loadOrgRoles({cursor:adminRolesNextCursor,resetSelected:false})"
          :on-reload="()=>void loadOrgRoles({resetSelected:false})"
          :on-close-detail="closeOrgRoleDetail"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <div v-else-if="page && active?.role==='org_admin' && section==='plugins'">
          <nav class="workspace-nav" aria-label="Расширения и обновления правил" data-af-org-admin-rules-nav>
            <button
              type="button"
              data-af-rule-updates-open
              @click="openRuleUpdateSubView({tab:'impact',refresh:true})"
            >
              Обновления правил → Влияние
            </button>
          </nav>
          <OrgAdminPluginsPanel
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
        </div>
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
        <template v-else-if="page && (active?.role==='org_admin' || active?.role==='owner') && section==='org_settings'">
          <div v-if="active?.role==='org_admin'">
            <nav class="workspace-nav" aria-label="Компания и обновления правил" data-af-org-admin-rules-nav>
              <button
                type="button"
                data-af-rule-updates-open
                @click="openRuleUpdateSubView({tab:'impact',refresh:true})"
              >
                Обновления правил → Влияние
              </button>
            </nav>
            <OrgAdminSettingsPanel
            :key="`${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :org-title="activeOrgTitle"
            :role="active?.role??''"
            :valid-to-secs="activeValidToSecs"
            :permissions-version="activePermissionsVersion"
            :clock="props.clock"
            :server-offset-ms="serverOffsetMs"
            :loader="props.orgProfileLoader"
            @access-revoked="onTrialBalanceAccessRevoked"
            @open-help="toggleHelp"
          />
          </div>
          <OrgArchivePanel
            :key="`archive:${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :org-title="activeOrgTitle"
            :role="active?.role??''"
            :actor-id="page?.actorId??chief?.actorId??''"
            :valid-to-secs="activeValidToSecs"
            :permissions-version="activePermissionsVersion"
            :clock="props.clock"
            :server-offset-ms="serverOffsetMs"
            :service-terminated="props.orgArchiveServiceTerminated"
            :support-channel="props.orgArchiveSupportChannel"
            :transport="props.orgArchiveTransport"
            @open-osv-report="navigate('trial_balance')"
            @open-help="toggleHelp"
          />
          <PartnerHandoverPanel
            :key="`handover:${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :org-title="activeOrgTitle"
            :role="active?.role??''"
            :support-channel="props.orgArchiveSupportChannel"
            :transport="props.partnerHandoverTransport"
            @open-archive="navigate('org_settings')"
            @open-help="toggleHelp"
          />
        </template>
        <InstanceAdminSystemPanel
          v-else-if="page && active?.role==='instance_admin' && section==='system'"
          :status="instanceSysStatus"
          :installation-id="activeInstallationId"
          :node-version="instanceSysVersion"
          :lag-secs="instanceSysLagSecs"
          :last-backup-utc="instanceSysLastBackup"
          :last-confirmed-backup-utc="instanceSysLastConfirmedBackup"
          :checked-at-utc="instanceSysCheckedAt"
          :services="instanceSysServices"
          :selected-service="instanceSysSelected"
          :can-read-node-status="instanceSysCanRead"
          :complete="instanceSysComplete"
          :next-cursor="instanceSysNextCursor"
          :error="instanceSysError"
          :support-ref="instanceSysSupportRef"
          :notice="instanceSysNotice"
          :focus-target="instanceSysFocusTarget"
          :on-show-status="id=>showInstanceSystemService(id)"
          :on-clarify-connection="clarifyInstanceConnection"
          :on-load-more="()=>instanceSysNextCursor && void loadInstanceSystem({cursor:instanceSysNextCursor,resetSelected:false,requestedInstId:activeInstallationId})"
          :on-reload="()=>void loadInstanceSystem({resetSelected:false,requestedInstId:activeInstallationId})"
          :on-close-detail="closeInstanceSystemDetail"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <InstanceAdminLicensingPanel
          v-else-if="page && active?.role==='instance_admin' && section==='licensing'"
          :status="instanceLicStatus"
          :installation-id="activeInstallationId"
          :edition="instanceLicEdition"
          :plane-a-state="instanceLicPlaneA"
          :max-seats="instanceLicMaxSeats"
          :pinned-count="instanceLicPinnedCount"
          :pinned-supported="instanceLicPinnedSupported"
          :active-leases="instanceLicLeases"
          :selected-lease="instanceLicSelected"
          :checked-at-secs="instanceLicCheckedAt"
          :can-read-envelope="instanceLicCanReadEnvelope"
          :can-read-seats="instanceLicCanReadSeats"
          :complete="instanceLicComplete"
          :next-cursor="instanceLicNextCursor"
          :error="instanceLicError"
          :support-ref="instanceLicSupportRef"
          :notice="instanceLicNotice"
          :focus-target="instanceLicFocusTarget"
          :on-show-seats="id=>showInstanceSeatLease(id)"
          :on-check-envelope="checkInstanceEnvelope"
          :on-load-more="()=>instanceLicNextCursor && void loadInstanceLicensing({cursor:instanceLicNextCursor,resetSelected:false,requestedInstId:activeInstallationId})"
          :on-reload="()=>void loadInstanceLicensing({resetSelected:false,requestedInstId:activeInstallationId})"
          :on-close-detail="closeInstanceSeatDetail"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <InstanceAdminRolesPanel
          v-else-if="page && active?.role==='instance_admin' && section==='roles'"
          :key="`${activeInstallationId}:${active?.role??''}`"
          :installation-id="activeInstallationId"
          :role="active?.role??''"
          :valid-to-secs="activeValidToSecs"
          :permissions-version="activePermissionsVersion"
          :clock="props.clock"
          :server-offset-ms="serverOffsetMs"
          @access-revoked="onTrialBalanceAccessRevoked"
          @open-help="toggleHelp"
        />
        <SeatSessionsPanel
          v-else-if="page && active?.role==='instance_admin' && section==='licensing'"
          :seats="props.api.seats"
          :scope-key="`${activeOrg}::${active?.role??''}::${activeInstallationId}`"
          :active-org-id="activeOrg"
          :active-role="active?.role??''"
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
        <WarehouseMovementsPanel
          v-else-if="page && active?.role==='warehouse_marketplace' && section==='movements'"
          :status="wmsStockStatus"
          :moves-status="wmsMovesStatus"
          :direction-id="wmsDirectionId"
          :period="wmsMovPeriod"
          :lots="wmsStockItems"
          :selected-lot="wmsSelectedLot"
          :moves="wmsMoves"
          :selected-move-id="wmsMovSelectedId"
          :moves-complete="wmsMovesComplete"
          :moves-next-cursor="wmsMovesNextCursor"
          :can-read-stock="wmsCanReadStock"
          :can-read-basis="wmsCanReadBasis"
          :error="wmsMovesError || wmsStockError"
          :support-ref="wmsMovesSupportRef || wmsStockSupportRef"
          :notice="wmsStockNotice"
          :focus-target="wmsMovFocusTarget"
          :on-select-period="selectWmsMovPeriod"
          :on-select-lot="(id:string)=>void openStockLotMoves(id)"
          :on-open-source="openWmsMovSource"
          :on-close-source="closeWmsMovSource"
          :on-load-more-moves="()=>wmsMovesNextCursor && wmsSelectedLot && void loadStockLotMovesPage(wmsSelectedLot.lotId,{cursor:wmsMovesNextCursor})"
          :on-reload="()=>{void loadWarehouseStock({resetSelected:false});if(wmsSelectedLot)void loadStockLotMovesPage(wmsSelectedLot.lotId);}"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <WarehouseStocktakesPanel
          v-else-if="page && active?.role==='warehouse_marketplace' && section==='stocktakes'"
          :status="wmsStkStatus"
          :status-filter="wmsStkFilter"
          :warehouse-filter="wmsStkWarehouseFilter"
          :items="wmsStkItems"
          :selected="wmsStkSelected"
          :complete="wmsStkComplete"
          :next-cursor="wmsStkNextCursor"
          :can-record="wmsStkCanRecord"
          :can-approve="wmsStkCanApprove"
          :pending-action="wmsStkPending"
          :error="wmsStkError"
          :support-ref="wmsStkSupportRef"
          :notice="wmsStkNotice"
          :focus-target="wmsStkFocusTarget"
          :on-select-status-filter="st=>{wmsStkFilter=st;writeWarehouseStocktakesRoute({section:'stocktakes',status:st,warehouseId:wmsStkWarehouseFilter,stocktakeId:''},'replace');void loadWarehouseStocktakes({resetSelected:true});}"
          :on-select-warehouse-filter="wh=>{wmsStkWarehouseFilter=wh;writeWarehouseStocktakesRoute({section:'stocktakes',status:wmsStkFilter,warehouseId:wh,stocktakeId:''},'replace');void loadWarehouseStocktakes({resetSelected:true});}"
          :on-start-count-from-empty="wh=>{wmsStkWarehouseFilter=wh;setWmsStkFocusTarget('warehouse_input');}"
          :on-select-sheet="id=>void selectWarehouseStocktake(id)"
          :on-close-sheet="closeWarehouseStocktake"
          :on-record-count="(id,raw)=>void recordWarehouseStocktake(id,raw)"
          :on-open-revision="id=>void openWarehouseStocktakeRevision(id)"
          :on-return-sheet="(id,reason)=>void returnWarehouseStocktake(id,reason)"
          :on-approve-sheet="id=>void approveWarehouseStocktake(id)"
          :on-check-pending="()=>void checkPendingWarehouseStocktake()"
          :on-retry-pending="()=>void retryPendingWarehouseStocktake()"
          :on-clear-pending="()=>{wmsStkPending=null;}"
          :on-load-more="()=>wmsStkNextCursor && void loadWarehouseStocktakes({cursor:wmsStkNextCursor,resetSelected:false})"
          :on-reload="()=>void loadWarehouseStocktakes({resetSelected:false})"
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
        <CfoMgmtPnlPanel
          v-else-if="page && active?.role==='cfo' && section==='mgmt_pnl'"
          :status="cfoPnlStatus"
          :period="cfoPnlPeriod"
          :selected-direction-id="cfoPnlSelectedDir"
          :allowed-direction-ids="cfoPnlAllowedDirs"
          :restricted-scope="cfoPnlRestrictedScope"
          :can-read-mgmt="cfoPnlCanReadMgmt"
          :revenue-rub-minor="cfoPnlRevenueMinor"
          :grand-total-rub-minor="cfoPnlGrandTotalMinor"
          :export-ref="cfoPnlExportRef"
          :export-status-message="cfoPnlExportMsg"
          :items="cfoPnlItems"
          :selected-article="cfoPnlSelectedArticle"
          :panel-mode="cfoPnlPanelMode"
          :responsible="cfoPnlResponsible"
          :complete="cfoPnlComplete"
          :next-cursor="cfoPnlNextCursor"
          :snapshot-label="cfoPnlSnapshotLabel"
          :error="cfoPnlError"
          :support-ref="cfoPnlSupportRef"
          :notice="cfoPnlNotice"
          :focus-target="cfoPnlFocusTarget"
          :on-select-period-and-direction="selectCfoPnlPeriodAndDir"
          :on-reset-filter-and-reload="resetCfoPnlFilterAndReload"
          :on-open-article="openCfoPnlArticle"
          :on-close-detail="closeCfoPnlDetail"
          :on-request-export="()=>void requestCfoPnlExport()"
          :on-select-empty-step="()=>setCfoPnlFocusTarget('period_picker')"
          :on-load-more="()=>cfoPnlNextCursor && void loadCfoMgmtPnl({cursor:cfoPnlNextCursor})"
          :on-reload="()=>void loadCfoMgmtPnl()"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <HrPayrollRunsPanel
          v-else-if="page && active?.role==='hr_payroll' && section==='payroll_runs'"
          :status="hrPrStatus"
          :period="hrPrPeriod"
          :items="hrPrItems"
          :selected-row="hrPrSelectedRow"
          :panel-mode="hrPrPanelMode"
          :preview="hrPrPreview"
          :can-read-summary="hrPrCanReadSummary"
          :can-read-sensitive="hrPrCanReadSensitive"
          :can-calculate="hrPrCanCalculate"
          :can-open-hr-orders="Boolean(active?.navSections?.includes('hr_orders'))"
          :can-open-timesheets="Boolean(active?.navSections?.includes('timesheets'))"
          :responsible="hrPrResponsible"
          :complete="hrPrComplete"
          :next-cursor="hrPrNextCursor"
          :snapshot-label="hrPrSnapshotLabel"
          :error="hrPrError"
          :support-ref="hrPrSupportRef"
          :notice="hrPrNotice"
          :focus-target="hrPrFocusTarget"
          :on-select-period="selectHrPrPeriod"
          :on-preview-payroll="()=>void loadHrPayrollRuns({preservePanel:hasPendingHrPrPreview()})"
          :on-open-row="openHrPrRow"
          :on-close-detail="closeHrPrDetail"
          :on-run-row-preview="(rowId:string)=>void runHrPrRowPreview(rowId)"
          :on-reread-pending="()=>void rereadHrPrPending()"
          :on-open-basis-order="openHrOrderFromPayrollBasis"
          :on-select-empty-step="()=>setHrPrFocusTarget('period_picker')"
          :on-load-more="()=>hrPrNextCursor && void loadHrPayrollRuns({cursor:hrPrNextCursor,preservePanel:true})"
          :on-reload="()=>void loadHrPayrollRuns({preservePanel:hasPendingHrPrPreview()})"
          :on-open-hr-orders="openHrOrdersFromPayrollRuns"
          :on-open-timesheets="openTimesheetsFromPayrollRuns"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <HrTimesheetsPanel
          v-else-if="page && active?.role==='hr_payroll' && section==='timesheets'"
          :status="hrTsStatus"
          :period="hrTsPeriod"
          :selected-department-id="hrTsSelectedDept"
          :available-departments="hrTsAvailableDepts"
          :allowed-department-ids="hrTsAllowedDeptIds"
          :items="hrTsItems"
          :selected-row="hrTsSelectedRow"
          :panel-mode="hrTsPanelMode"
          :clarify="hrTsClarify"
          :can-read-employee="hrTsCanReadEmp"
          :can-read-department-timesheet="hrTsCanReadDept"
          :responsible="hrTsResponsible"
          :complete="hrTsComplete"
          :next-cursor="hrTsNextCursor"
          :snapshot-label="hrTsSnapshotLabel"
          :error="hrTsError"
          :support-ref="hrTsSupportRef"
          :notice="hrTsNotice"
          :focus-target="hrTsFocusTarget"
          :on-select-period-and-dept="selectHrTsPeriodAndDept"
          :on-check-time="()=>void loadHrTimesheets({preservePanel:hasPendingHrTsClarify()})"
          :on-open-row="openHrTsRow"
          :on-close-detail="closeHrTsDetail"
          :on-request-clarification="(rowId:string)=>void requestHrTsClarification(rowId)"
          :on-reread-pending="()=>void rereadHrTsPending()"
          :on-select-empty-step="()=>setHrTsFocusTarget('period_picker')"
          :on-load-more="()=>hrTsNextCursor && void loadHrTimesheets({cursor:hrTsNextCursor,preservePanel:true})"
          :on-reload="()=>void loadHrTimesheets({preservePanel:hasPendingHrTsClarify()})"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <HrOrdersPanel
          v-else-if="page && active?.role==='hr_payroll' && section==='hr_orders'"
          :status="hrOrdersStatus"
          :period="hrOrdersPeriod"
          :selected-employee-id="hrSelectedEmployeeId"
          :selected-contract-id="hrSelectedContractId"
          :available-contracts="hrAvailableContracts"
          :items="hrOrderItems"
          :selected-order="hrSelectedOrder"
          :panel-mode="hrPanelMode"
          :draft="hrOrderDraft"
          :can-read-employee="hrCanReadEmployee"
          :can-manage-order="hrCanManageOrder"
          :can-access-date="hrCanAccessDate"
          :period-responsible="hrPeriodResponsible"
          :complete="hrOrdersComplete"
          :next-cursor="hrOrdersNextCursor"
          :snapshot-label="hrOrdersSnapshotLabel"
          :error="hrOrdersError"
          :support-ref="hrOrdersSupportRef"
          :notice="hrOrdersNotice"
          :focus-target="hrFocusTarget"
          :on-select-contract="selectHrContract"
          :on-open-order="openHrOrderDetail"
          :on-close-detail="closeHrOrderDetail"
          :on-return-to-date-and-contract="returnToHrOrderDateAndContract"
          :on-open-prepare="openHrOrderPrepare"
          :on-select-employee-step="handleHrSelectEmployeeStep"
          :on-update-draft="updateHrOrderDraft"
          :on-submit-prepare="()=>void submitHrOrderPrepare()"
          :on-reread-pending="()=>void rereadHrPendingOrder()"
          :on-close-prepare="closeHrOrderPrepare"
          :on-load-more="()=>hrOrdersNextCursor && void loadHrOrders({cursor:hrOrdersNextCursor,preservePanel:true})"
          :on-reload="()=>void loadHrOrders({preservePanel:hasPendingHrDraft()})"
          :on-open-help="()=>{helpOpen=true;}"
        />
        <HrPiiCardsPanel
          v-else-if="page && active?.role==='hr_payroll' && section==='pii_cards'"
          :status="hrPiiStatus"
          :filter="hrPiiFilter"
          :items="hrPiiItems"
          :selected="hrPiiSelected"
          :complete="hrPiiComplete"
          :next-cursor="hrPiiNextCursor"
          :permissions-version="hrPiiPermVersion"
          :can-read-employee="hrPiiCanReadEmployee"
          :can-read-pii="hrPiiCanReadPii"
          :can-reveal-sensitive="hrPiiCanRevealSensitive"
          :error="hrPiiError"
          :error-code="hrPiiErrorCode"
          :support-ref="hrPiiSupportRef"
          :notice="hrPiiNotice"
          :focus-target="hrPiiFocusTarget"
          :on-apply-filter="applyHrPiiFilter"
          :on-open-employee="id=>void openHrPiiEmployee(id)"
          :on-reveal-field="(id,purpose)=>void openHrPiiEmployee(id,{revealPurpose:purpose})"
          :on-close-employee="closeHrPiiEmployee"
          :on-load-more="()=>hrPiiNextCursor && void loadHrPiiCards({cursor:hrPiiNextCursor})"
          :on-reload="()=>void loadHrPiiCards()"
          :on-focus-filter="()=>setHrPiiFocusTarget('filter')"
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
          :draft-error="mcError"
          :active-actor-id="page.actorId??''"
          :has-blocking-finding="mcHasBlocking"
          :on-ack-warning="addMonthCloseWarningAck"
          :on-confirm-close="()=>void submitMonthClose()"
          :on-replay-same-key="()=>mcPendingAttempt && void submitMonthClose(mcPendingAttempt.intentKey)"
          :on-check-receipt="()=>void checkMonthCloseReceipt()"
          :on-load-history="()=>void loadMonthCloseHistory()"
          :on-select-run="id=>{writeMonthCloseRoute({section:'close',book:mcBookCode,period:mcPeriod||activePeriod,tab:'consent',runId:id},'push');void loadMonthCloseHistory(id);}"
          :on-open-decision="id=>void openMonthCloseDecision(id)"
          :on-back-to-readiness="()=>{mcTab='readiness';writeMonthCloseRoute({tab:'readiness',runId:''},'push');}"
        />
        <MonthCloseDecisionPanel
          v-else-if="page && monthCloseActive && mcTab==='decision'"
          :active-run-id="mcDecisionActiveRunId"
          :december-state="mcDecisionDecemberState"
          :part="mcDecisionPart"
          :selected-option="mcDecisionOption"
          :decision="mcDecisionReceipt"
          :posting="mcDecisionPosting"
          :comparison="mcDecisionComparison"
          :attempts="mcDecisionAttempts"
          :permissions="mcDecisionPerms"
          :source-revoked="mcDecisionSourceRevoked"
          :error-code="mcDecisionErrorCode"
          :error-message="mcDecisionErrorMessage"
          :reason="mcDecisionReason"
          :on-update-reason="val=>{mcDecisionReason=val;}"
          :on-select-option="opt=>{mcDecisionOption=opt;mcDecisionErrorCode='';mcDecisionErrorMessage='';}"
          :on-record-d1="()=>void submitDecisionD1()"
          :on-retry-d1="()=>void retryDecisionD1()"
          :on-post-by-d1="()=>void submitPostByD1()"
          :on-retry-post="()=>void retryPostByD1()"
          :on-recalculate-c2="()=>void submitRecloseC2()"
          :on-retry-c2="()=>void retryRecloseC2()"
          :on-reopen-period="approver=>void submitPeriodReopen(approver)"
          :on-reconcile-step="step=>void reconcileDecisionStep(step)"
          :on-back="()=>{mcTab='readiness';writeMonthCloseRoute({tab:'readiness',runId:'',partKey:''},'push');}"
        />
        <AfPaymentOrderHandoffPanel
          v-else-if="page && paymentHandoffActive"
          :state="paymentHandoff.state"
          :is-assistant-actor="props.isAssistantActor===true"
          :allow-draft-handoff="props.allowDraftHandoff!==false"
          :can-push="paymentHandoff.canPushDraft()"
          :can-cancel="paymentHandoff.canCancelHandoff()"
          :narrow="!wide"
          :on-select-order="id=>void paymentHandoff.selectOrder(id,true)"
          :on-switch-tab="tab=>paymentHandoff.setTab(tab,true)"
          :on-push-draft="(k,t)=>void paymentHandoff.pushDraft(k,t)"
          :on-reconcile="()=>void paymentHandoff.reconcileStatus({status:'NO_RESULT',eventId:'manual-poll-'+Date.now(),observedAtMs:nowEpochMs()})"
          :on-cancel-attempt="reason=>void paymentHandoff.cancelAttempt(reason)"
          :on-draft-note-change="paymentHandoff.setDraftNote"
          :on-narrow-back="paymentHandoff.clearSelectionForNarrowBack"
          :on-request-access="paymentHandoff.requestAccess"
          :on-retry-load="()=>void paymentHandoff.openSection(section||'payment_drafts')"
        />
        <AfHoldingConsolidationPanel
          v-else-if="page && holdingConsolidationActive"
          :controller="holdingCtrl"
          :allowed-directions="holdingAllowedDirections"
        />
        <AfBudgetPlanFactPanel
          v-else-if="page && budgetPlanFactActive"
          :controller="planFactCtrl"
          :scope="buildPlanFactScope()"
          :show-publish-button="props.budgetPlanFactShowPublish!==false"
          :on-publish-draft="props.budgetPlanFactPublishDraft"
        />
        <template v-else-if="page && whatIfActive">
          <AfBudgetWhatIfPanel
            :plan-fact="planFactCtrl"
            :what-if="whatIfCtrl"
            :limit-id="props.budgetWhatIfLimitId || ''"
          />
          <AfBudgetPlanFactPanel
            :controller="planFactCtrl"
            :scope="{...buildPlanFactScope(),canRead:true,canPublish:false}"
            :show-publish-button="false"
          />
        </template>
        <AuditorPrimaryDocsPanel
          v-else-if="page && auditorDocsActive"
          :key="`${activeOrg}:${active?.role??''}`"
          :org-id="activeOrg"
          :role="active?.role??''"
          :initial-doc-id="auditorInitialDocId"
          :valid-to-secs="activeValidToSecs"
          :permissions-version="activePermissionsVersion"
          :clock="props.clock"
          :server-offset-ms="serverOffsetMs"
          @access-revoked="onTrialBalanceAccessRevoked"
          @return-to-osv="navigate('trial_balance')"
          @open-help="toggleHelp"
        />
        <AuditorTaxRegistersPanel
          v-else-if="page && auditorTaxRegistersActive"
          :key="`${activeOrg}:${active?.role??''}`"
          :org-id="activeOrg"
          :role="active?.role??''"
          :valid-to-secs="activeValidToSecs"
          :permissions-version="activePermissionsVersion"
          :clock="props.clock"
          :server-offset-ms="serverOffsetMs"
          @open-document="onAuditorOpenDocument"
          @access-revoked="onTrialBalanceAccessRevoked"
          @open-help="toggleHelp"
        />
        <AuditorAuditTrailPanel
          v-else-if="page && auditorAuditTrailActive"
          :key="`${activeOrg}:${active?.role??''}`"
          :org-id="activeOrg"
          :role="active?.role??''"
          :valid-to-secs="activeValidToSecs"
          :permissions-version="activePermissionsVersion"
          :clock="props.clock"
          :server-offset-ms="serverOffsetMs"
          :loader="props.auditorAuditTrailLoader"
          @access-revoked="onTrialBalanceAccessRevoked"
          @open-help="toggleHelp"
        />
        <AfOcrMatchPanel
          v-else-if="page && ocrMatchActive"
          :controller="ocrMatchCtrl"
          :on-open-manual-doc="path=>{section='primary_docs';emit('action','open_manual_doc',path);}"
        />
        <FinBridgeReconPanel
          v-else-if="page && finbridgeReconActive"
          :status="fbStatus"
          :stream-id="fbStreamId"
          :currency="fbCurrency"
          :cursor="fbCursor"
          :effect-version="fbEffectVersion"
          :reason-filter="fbReasonFilter"
          :search-query="fbSearchQuery"
          :active-tab="fbActiveTab"
          :snapshot="fbSnapshot"
          :error="fbError"
          :support-ref="fbSupportRef"
          :notice="fbNotice"
          :can-manage="Boolean(fbSnapshot?.canManage)"
          :selected-fact="fbSelectedFact"
          :missing-fact-ref="fbMissingFactRef"
          :focus-fact-ref="fbFocusFactRef"
          :draft-assignee="fbCurrentDraft.assignee"
          :draft-note="fbCurrentDraft.note"
          :pending-attempt="fbCurrentPendingAttempt"
          :assign-busy="fbAssignBusy"
          :on-change-stream="s=>{fbStreamId=s;writeFinBridgeRoute({streamId:s},'replace');}"
          :on-change-currency="c=>{fbCurrency=c;writeFinBridgeRoute({currency:c},'replace');void loadFinBridgeRecon();}"
          :on-change-cursor="h=>{fbCursor=h;fbEffectVersion='';writeFinBridgeRoute({cursor:h,effectVersion:''},'replace');}"
          :on-change-tab="t=>{fbActiveTab=t;writeFinBridgeRoute({tab:t},'replace');}"
          :on-change-reason="r=>{fbReasonFilter=r;writeFinBridgeRoute({reason:r==='all'?'':r},'replace');}"
          :on-change-query="q=>{fbSearchQuery=q;writeFinBridgeRoute({query:q},'replace');}"
          :on-reset-filters="()=>{fbReasonFilter='all';fbSearchQuery='';writeFinBridgeRoute({reason:'',query:''},'replace');}"
          :on-reread-slice="()=>void loadFinBridgeRecon()"
          :on-select-receipt-version="selectFinBridgeReceiptVersion"
          :on-open-diff-fact="openFinBridgeDiffFact"
          :on-open-opening-fact="openFinBridgeOpeningFact"
          :on-close-fact="closeFinBridgeFact"
          :on-draft-change="updateFinBridgeDraft"
          :on-assign-case="()=>void assignFinBridgeCase()"
          :on-check-attempt-outcome="()=>void checkFinBridgeOutcome()"
          :on-back-to-exchange="()=>{resetFinBridgeState(false,false);writeFinBridgeRoute({fbView:'',factRef:''},'replace');}"
        />
        <template v-else-if="page && ukepActive">
          <AfUkepSigningPanel
            v-if="active?.role!=='primary_accountant'"
            :controller="ukepCtrl"
            :on-open-draft="path=>{section='primary_docs';emit('action','open_draft',path);}"
          />
          <button
            v-if="active?.role==='primary_accountant' && active?.navSections?.includes('primary_docs')"
            type="button"
            data-af-edo-open-match
            @click="primaryOcrOpen=true;navigate('primary_docs')"
          >
            Разобрать входящий
          </button>
          <button
            type="button"
            data-af-edo-history-toggle
            @click="edoHistoryOpen=!edoHistoryOpen; if (edoHistoryOpen) { writeEdoHistoryRoute({section:'edo'},'replace'); void edoHistoryCtrl.loadHistory(); } else { writeEdoHistoryRoute({documentId:'',deliveryKey:'',focusKey:''},'replace'); }"
          >
            {{edoHistoryOpen ? 'Скрыть историю обмена' : 'История обмена и титулы'}}
          </button>
          <AfEdoHistoryPanel
            v-if="edoHistoryOpen"
            :controller="edoHistoryCtrl"
          />
        </template>
        <AfBulkDecisionPanel
          v-else-if="page && bulkDecisionActive"
          :controller="bulkDecisionCtrl"
          :on-load-snapshot="loadBulkDecisionSnapshot"
          :on-open-queue="()=>{if(active?.navSections?.includes('approvals')){section='approvals';bulkDecisionOpen=false;batchPostingOpen=true;}}"
        />
        <AfBatchPostingPanel
          v-else-if="page && batchPostingActive"
          :controller="batchPostingCtrl"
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
          <OrgArchivePanel
            :key="`owner-archive:${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :org-title="activeOrgTitle"
            :role="active?.role??''"
            :actor-id="page?.actorId??chief?.actorId??''"
            :valid-to-secs="activeValidToSecs"
            :permissions-version="activePermissionsVersion"
            :clock="props.clock"
            :server-offset-ms="serverOffsetMs"
            :service-terminated="props.orgArchiveServiceTerminated"
            :support-channel="props.orgArchiveSupportChannel"
            :transport="props.orgArchiveTransport"
            @open-osv-report="navigate('trial_balance')"
            @open-help="toggleHelp"
          />
          <PartnerHandoverPanel
            :key="`owner-handover:${activeOrg}:${active?.role??''}`"
            :org-id="activeOrg"
            :org-title="activeOrgTitle"
            :role="active?.role??''"
            :support-channel="props.orgArchiveSupportChannel"
            :transport="props.partnerHandoverTransport"
            @open-archive="navigate('org_settings')"
            @open-help="toggleHelp"
          />
          <template v-if="ownerActiveKey==='cockpit'">
            <div v-if="logisticsAlert && ownerAllowedKeys.includes('pnl')" class="af-status-bar" data-af-logistics-alert-banner role="status">
              <span>{{logisticsAlert.title}}</span>
              <button type="button" data-af-logistics-alert-trigger @click="openLogisticsFromAlert">
                Проверить логистику (без ИИ)
              </button>
            </div>
            <AfOwnerCockpitView :screen="page.screen" :snapshot="cashSnapshot" :active-signal-id="cashOriginSignalId"
              :on-open-day="openOwnerDayDrilldown" :on-open-basis="openOwnerSignalBasis"/>
            <div v-if="ownerBasisDenied" role="alert" data-af-basis-denied="1">
              <p>{{ownerBasisDenied}}</p>
              <p v-if="ownerBasisSupportRef" data-af-support-ref>Код обращения: {{ownerBasisSupportRef}}</p>
              <button type="button" data-af-basis-close @click="closeOwnerSignalBasis">Вернуться к показателю</button>
            </div>
            <div v-else-if="ownerBasisMissingNotice" role="status" data-af-basis-missing="1">
              <p>{{ownerBasisMissingNotice}}</p>
              <button type="button" data-af-basis-close @click="closeOwnerSignalBasis">Вернуться к показателю</button>
            </div>
            <aside v-else-if="ownerBasisDoc" aria-label="Основание показателя" :data-af-basis-viewer="ownerBasisDoc.id" :data-af-basis-number="ownerBasisDoc.number" tabindex="-1">
              <h3>Документ-основание: {{ownerBasisDoc.docKind ? `${ownerBasisDoc.docKind} ` : ''}}{{ownerBasisDoc.number}}</h3>
              <p>Режим только для чтения. Дата: {{ownerBasisDoc.date}} · Редакция: r{{ownerBasisDoc.revision}}</p>
              <button type="button" data-af-basis-close @click="closeOwnerSignalBasis">Закрыть основание</button>
            </aside>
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
              :reconciliation-basis="cashReconciliationBasis??props.cashReconciliationBasis??null"
              :basis-state="cashBasisState"
              :show-breakdown="props.cashShowBreakdown!==false"
              :composition-state="dayCompState"
              :on-load-more-composition="loadMoreCashDayComposition"
              :on-open-basis="openCashDayBasis"
              :on-request-access="requestCashDayAccess"
              :on-close-basis="closeCashDayBasis"
              :on-switch-day="switchOwnerCashDay" :on-refresh="refreshOwnerCashDay"
              :on-refresh-all="refreshAllOwnerCashDay" :on-back-to-signal="backToOriginSignal"
              :on-request-deferral="requestCashDayDeferral"/>
            <p v-if="cashAccessRequestedMessage" role="status" data-af-cash-access-requested>{{cashAccessRequestedMessage}}</p>
            <AfCalendarDeferralPanel
              v-if="deferralVisible"
              :controller="deferralCtrl"
              :permissions="buildDeferralScope().permissions"
              :show-request-action="props.deferralShowRequest!==false"
              :on-close="closeDeferralPanel"
            />
            <article v-for="sig in ownerVisibleSignals" :key="sig.key" :data-af-signal="sig.key">
              <button type="button" :data-af-owner-row-select="sig.key" :aria-pressed="ownerSelectedRow===sig.key" @click="selectOwnerRow(sig.key)">
                {{sig.label}}
              </button>
              <strong>{{sig.value || '—'}}</strong>
              <p v-if="sig.comparison">База сравнения: {{sig.comparison}}</p>
            </article>
            <div v-if="!ownerSliceUnavailable && !ownerVisibleSignals.length && !(ownerFilter==='calendar' && cashSnapshot)" role="status" data-af-owner-empty="cash">
              <button type="button" data-af-owner-when-empty="connect_bank" @click="openOwnerBankGuide($event)">
                {{ownerItem.whenEmpty}}
              </button>
            </div>
            <section v-if="ownerBankGuideOpen" role="region" aria-label="Подключение данных банка и выписки" data-af-owner-bank-guide tabindex="-1">
              <h4>Выписки и подключение данных банка (только чтение)</h4>
              <p>Для новой компании банковские выписки ещё не подключены. Самовольный импорт и списание не выполняются.</p>
              <p>Чтобы просмотреть выписки без импорта или настроить обмен, передайте запрос казначею или администратору организации.</p>
              <button type="button" data-af-owner-bank-guide-close @click="closeOwnerBankGuide">
                Назад к разделу «Деньги»
              </button>
            </section>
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
            <AfTaxDeadlinePanel
              v-if="taxDeadlineState.kind!=='idle' && panel!=='inspector'"
              :state="taxDeadlineState"
              :basis-state="taxBasisState"
              surface="main"
              :when-empty-label="ownerItem.whenEmpty"
              :on-open-basis="()=>void loadOwnerTaxBasis(false)"
              :on-load-more-basis="()=>void loadOwnerTaxBasis(true)"
              :on-close-basis="closeOwnerTaxBasis"
              :on-check-calendar="openOwnerTaxCalendarGuide"
              :on-retry="()=>void loadOwnerTaxDeadline({syncUrl:false})"
              :on-back="backFromTaxDeadline"
            />
            <div v-if="!ownerSignals.length" role="status" data-af-owner-empty="taxes">
              <button type="button" data-af-owner-when-empty="check_calendar" @click="openOwnerTaxCalendarGuide($event)">
                {{ownerItem.whenEmpty}}
              </button>
            </div>
            <section v-if="taxCalendarGuideOpen" role="region" aria-label="Проверка настройки налогового календаря" data-af-owner-tax-calendar-guide tabindex="-1">
              <h4>Проверка настройки налогового календаря (только чтение)</h4>
              <p>Календарь обязательств компании не подтверждён. Обещание покрытия налогового срока не выдаётся.</p>
              <p>Передайте запрос главному бухгалтеру для подтверждения сроков ЕНС и источника расчёта. Самостоятельный расчёт и списание не выполняются.</p>
              <button type="button" data-af-owner-tax-calendar-guide-close @click="closeOwnerTaxCalendarGuide">
                Назад к разделу «Налоги»
              </button>
            </section>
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
        <AfFormRenderer v-else-if="page && schema && active?.role!=='chief_accountant' && !primaryWorkbenchActive" ref="form"
          :key="page.formSession??schema.schemaId" :schema="schema" :bindings="page.screen.bindings"
          :row-height-px="active?.rowHeightPx" :form-session="page.formSession??schema.revisionId??schema.schemaId"
          @action="handleFormAction" @change="(field,v)=>emit('change',field,v)"/>
        <div v-if="page && active?.role==='chief_accountant' && section==='edo' && !finbridgeReconActive" class="af-status-bar" data-af-exchange-entry>
          <span>Обмен с внешними источниками</span>
          <button type="button" data-af-open-finbridge-recon @click="openFinBridgeRecon()">Сверка с Billium</button>
        </div>
        <DetailSplitDocWorkbench v-if="chief" ref="workbenchRef" :page="chief" :api="workbenchApi" :org-id="activeOrg"
          :org-title="activeOrgTitle" :actor-scope="page?.actorId ?? chief?.actorId ?? props.actorId" :period="activePeriod"
          :initial-filter="queueFilter" :on-filter-change="updateFilter" :on-field-error="onWorkbenchFieldError"
          :suppress-auto-open="missingRequestedDoc"
          :active="(active?.role==='chief_accountant' || primaryWorkbenchActive) && !report && !chiefTaxesActive && !ruleUpdateOpen && !monthCloseActive && !bankStatementsActive && !paymentHandoffActive && !holdingConsolidationActive && !budgetPlanFactActive && !whatIfActive && !ocrMatchActive && !ukepActive && !bulkDecisionActive && !batchPostingActive && !finbridgeReconActive && !extension"
          :bookmark="bookmarkDoc"/>
        <section v-if="page && ((active?.role==='bank_treasury_operator' && !bankStatementsActive && !paymentHandoffActive && !budgetReviewActive && (deferralVisible || section==='calendar')) || (active?.role==='cfo' && (deferralVisible || section==='calendar' || section==='treasury')))" data-af-calendar-section>
          <div v-if="section==='calendar' && !deferralCtrl.baselineSeries.value" role="status" data-af-calendar-empty>
            <p>За выбранный диапазон нет строк календаря.</p>
            <button type="button" data-af-calendar-change-range @click="deferralPanelOpen=true">Изменить диапазон</button>
          </div>
          <AfCalendarDeferralPanel
            :controller="deferralCtrl"
            :permissions="buildDeferralScope().permissions"
            :show-request-action="props.deferralShowRequest!==false"
            :on-close="closeDeferralPanel"
          />
        </section>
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
              surface="inspector"
              :reconciliation-basis="cashReconciliationBasis??props.cashReconciliationBasis??null"
              :basis-state="cashBasisState"
              :show-breakdown="props.cashShowBreakdown!==false"
              :composition-state="dayCompState"
              :on-load-more-composition="loadMoreCashDayComposition"
              :on-open-basis="openCashDayBasis"
              :on-request-access="requestCashDayAccess"
              :on-close-basis="closeCashDayBasis"
              :on-refresh="refreshOwnerCashDay" :on-refresh-all="refreshAllOwnerCashDay"
              :on-back-to-signal="backToOriginSignal" :on-request-deferral="requestCashDayDeferral"/>
            <div v-else role="alert" data-af-owner-action-unavailable="open_due">
              <p v-if="!activeDay">Дата не выбрана. Выберите день, чтобы раскрыть платежи по снимку.</p>
              <p v-else>Источник детализации платежей на выбранную дату не подключён.</p>
              <p>{{OWNER_NAV_BY_KEY.cash.whenEmpty}}</p>
              <button type="button" data-af-owner-inspector-return @click="closePanel(true)">Вернуться к «{{OWNER_NAV_BY_KEY.cash.label}}»</button>
            </div>
            <p v-if="active?.role==='owner' && cashAccessRequestedMessage" role="status" data-af-cash-access-requested-inspector>{{cashAccessRequestedMessage}}</p>
            <AfCalendarDeferralPanel
              v-if="deferralVisible"
              :controller="deferralCtrl"
              :permissions="buildDeferralScope().permissions"
              :show-request-action="props.deferralShowRequest!==false"
              :on-close="closeDeferralPanel"
            />
          </template>
          <template v-else-if="active?.role==='owner' && ownerInspectorMode==='deadline'">
            <h2 data-af-owner-inspector-heading>Ближайший срок по налогам</h2>
            <AfTaxDeadlinePanel
              v-if="taxDeadlineState.kind!=='idle'"
              :state="taxDeadlineState"
              :basis-state="taxBasisState"
              surface="inspector"
              :when-empty-label="ownerItem.whenEmpty"
              :on-open-basis="()=>void loadOwnerTaxBasis(false)"
              :on-load-more-basis="()=>void loadOwnerTaxBasis(true)"
              :on-close-basis="closeOwnerTaxBasis"
              :on-check-calendar="openOwnerTaxCalendarGuide"
              :on-retry="()=>void loadOwnerTaxDeadline({syncUrl:false})"
              :on-back="backFromTaxDeadline"
            />
            <template v-if="taxDeadlineState.kind==='idle' || taxDeadlineState.kind==='empty' || (taxDeadlineState.kind==='ready' && taxDeadlineState.fromLegacyFallback)">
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
              surface="inspector"
              :reconciliation-basis="cashReconciliationBasis??props.cashReconciliationBasis??null"
              :basis-state="cashBasisState"
              :show-breakdown="props.cashShowBreakdown!==false"
              :composition-state="dayCompState"
              :on-load-more-composition="loadMoreCashDayComposition"
              :on-open-basis="openCashDayBasis"
              :on-request-access="requestCashDayAccess"
              :on-close-basis="closeCashDayBasis"
              :on-refresh="refreshOwnerCashDay" :on-refresh-all="refreshAllOwnerCashDay"
              :on-back-to-signal="backToOriginSignal" :on-request-deferral="requestCashDayDeferral"/>
            <p v-if="active?.role==='owner' && cashAccessRequestedMessage" role="status" data-af-cash-access-requested-inspector>{{cashAccessRequestedMessage}}</p>
            <AfCalendarDeferralPanel
              v-if="active?.role==='owner' && deferralVisible"
              :controller="deferralCtrl"
              :permissions="buildDeferralScope().permissions"
              :show-request-action="props.deferralShowRequest!==false"
              :on-close="closeDeferralPanel"
            />
            <AfTaxDeadlinePanel
              v-if="active?.role==='owner' && ownerActiveKey==='taxes' && taxDeadlineState.kind!=='idle'"
              :state="taxDeadlineState"
              :basis-state="taxBasisState"
              surface="inspector"
              :when-empty-label="ownerItem.whenEmpty"
              :on-open-basis="()=>void loadOwnerTaxBasis(false)"
              :on-load-more-basis="()=>void loadOwnerTaxBasis(true)"
              :on-close-basis="closeOwnerTaxBasis"
              :on-check-calendar="openOwnerTaxCalendarGuide"
              :on-retry="()=>void loadOwnerTaxDeadline({syncUrl:false})"
              :on-back="backFromTaxDeadline"
            />
          </template>
          <slot name="inspector"/>
          <AfFormRenderer v-for="item in extra" :key="item.extensionUlid + ':' + item.generation + ':' + item.schema.schemaId"
            :schema="item.schema" :form-session="item.extensionUlid" @action="(cmd,id)=>pluginAction(item,cmd,id)"/></template>
        <template v-else-if="panel==='review'">
          <AfHitlApprovalDrawer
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
          <button
            v-if="active?.role==='chief_accountant' || active?.navSections?.includes('approvals')"
            type="button"
            data-af-open-batch-posting
            @click="batchPostingOpen=true;batchPostingCtrl.switchScope(buildBatchPostingScope());void batchPostingCtrl.restoreFromRoute()"
          >
            Результат массового проведения
          </button>
        </template>
        <WormReversalWizard v-else-if="entry"
          :entry-id="entry"
          :source-version="resolvedReversalContext.sourceVersion"
          :source-currency="resolvedReversalContext.sourceCurrency"
          :original-total-minor="resolvedReversalContext.originalTotalMinor"
          :original-line-minor="resolvedReversalContext.originalLineMinor"
          :proposed-line-minor="resolvedReversalContext.proposedLineMinor"
          :period-closed="resolvedReversalContext.periodClosed"
          :period-label="resolvedReversalContext.periodLabel"
          :allowed-fallback-period="resolvedReversalContext.allowedFallbackPeriod"
          :can-reverse="resolvedReversalContext.canReverse"
          :partial-emissions="resolvedReversalContext.partialEmissions"
          :build-partial-payload="resolvedReversalContext.buildPartialPayload"
          :check-source-state="checkReversalSourceState"
          @refresh-source="onReversalRefreshSource"
          @escalate="onReversalEscalate"
          @close="closePanel(true)"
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
