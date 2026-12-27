import { parseMoneyDto, type MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { isJsonContentType, readRequestId } from '../transport/http';
import {
  REGCONTENT_APPLY_PATH,
  RULE_IMPACT_MSG_APPLY_DISABLED,
  RULE_IMPACT_MSG_FORBIDDEN,
  RULE_IMPACT_MSG_GOLDEN_REFUSED,
  RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED,
  type RuleApplyRequest,
  type RuleBoundaryRow,
  type RuleImpactSnapshot,
  type RuleInstallJournalEntry,
  type RuleRefusalKind,
  type RuleUpdatePorts,
} from './ruleUpdateImpact';

export const RULE_UPDATE_PREVIEW_VIEW_KEY = 'tax.preview_pack_impact';
const DEFAULT_CLIENT_VERSION = '1.0';
const DEFAULT_TIMEOUT_MS = 10_000;

export interface RuleUpdateHttpError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly supportRef: string;
}

export interface HttpRuleUpdatePortsOptions {
  readonly baseUrl?: string;
  readonly clientVersion?: string;
  readonly timeoutMs?: number;
  readonly fetchImpl?: typeof fetch;
  readonly previewFilters?: Readonly<Record<string, unknown>>;
  readonly signedBundlePayload?: Readonly<Record<string, unknown>>;
  readonly getSignedBundle?: (req: RuleApplyRequest) => Readonly<Record<string, unknown>> | null;
}

interface TrackedAttempt {
  readonly orgId: string;
  readonly packId: string;
  readonly packVersion: string;
  readonly idempotencyKey: string;
  readonly rationale: string;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function str(rec: Record<string, unknown> | null, ...keys: readonly string[]): string {
  if (!rec) return '';
  for (const key of keys) {
    const val = rec[key];
    if (typeof val === 'string' && val.trim()) return val.trim();
  }
  return '';
}

function unwrapEnvelope(raw: unknown): { data: unknown; meta: Record<string, unknown> | null } {
  const rec = asRecord(raw);
  if (!rec) return { data: raw, meta: null };
  if ('data' in rec) {
    return { data: rec['data'], meta: asRecord(rec['meta']) };
  }
  return { data: raw, meta: null };
}

function parseOptionalMoney(raw: unknown): MoneyDto | null {
  if (!raw || typeof raw !== 'object') return null;
  return parseMoneyDto(raw);
}

function makeHttpError(
  status: number,
  code: string,
  message: string,
  supportRef = '',
): RuleUpdateHttpError {
  const retryable = status === 0 || status === 408 || status === 429 || status >= 500;
  return { status, code, message, retryable, supportRef };
}

async function readJsonOrThrow(
  res: Response,
  fallbackMessage: string,
): Promise<{ json: unknown; requestId: string }> {
  const requestId = readRequestId(res);
  if (!isJsonContentType(res.headers.get('content-type'))) {
    if (res.status === 401 || res.status === 403) {
      throw makeHttpError(res.status, 'aifina.auth.permission_denied', RULE_IMPACT_MSG_FORBIDDEN, requestId);
    }
    throw makeHttpError(
      res.status || 502,
      'aifina.transport.unexpected_content_type',
      fallbackMessage,
      requestId,
    );
  }
  let json: unknown;
  try {
    json = await res.json();
  } catch {
    throw makeHttpError(res.status || 502, 'aifina.client.invalid_response', fallbackMessage, requestId);
  }
  if (!res.ok) {
    const rec = asRecord(json);
    const code = str(rec, 'code') || (res.status === 403 ? 'aifina.auth.permission_denied' : `http_${res.status}`);
    const detail = str(rec, 'detail', 'title') || fallbackMessage;
    const message =
      code === 'aifina.tax.regcontent_apply_disabled'
        ? RULE_IMPACT_MSG_APPLY_DISABLED
        : code === 'aifina.tax.atcp_golden_dry_run_failed'
          ? RULE_IMPACT_MSG_GOLDEN_REFUSED
          : detail;
    throw makeHttpError(res.status, code, message, requestId || str(rec, 'correlationId'));
  }
  return { json, requestId };
}

function mapApplicabilityRefusal(applicability: Record<string, unknown> | null): {
  applicable: boolean;
  refusalKind: RuleRefusalKind;
  refusalDetail: string;
} {
  const status = str(applicability, 'status');
  switch (status) {
    case '':
    case 'APPLICABLE':
    case 'ALREADY_INSTALLED_NOOP':
    case 'Applicable':
    case 'AlreadyInstalledNoop':
      return { applicable: true, refusalKind: '', refusalDetail: '' };
    case 'SCOPE_MISMATCH':
    case 'ScopeMismatch':
      return {
        applicable: false,
        refusalKind: 'wrong_scope',
        refusalDetail: `Несовпадение области: ожидалось ${str(applicability, 'expectedJurisdiction') || '—'}, получено ${str(applicability, 'actualJurisdiction') || '—'}`,
      };
    case 'MIN_CORE_ABI_UNSUPPORTED':
    case 'MinCoreAbiUnsupported':
    case 'INVALID_PACK_KIND':
    case 'InvalidPackKind':
    case 'OVERLAY_COMPONENT_FORBIDDEN':
    case 'OverlayComponentForbidden':
      return { applicable: false, refusalKind: 'wrong_scope', refusalDetail: status };
    case 'PARENT_MISSING':
    case 'ParentMissing':
    case 'PARENT_KIND_INVALID':
    case 'ParentKindInvalid':
    case 'PARENT_INCOMPATIBLE':
    case 'ParentIncompatible':
    case 'SLOT_UNAUTHORIZED':
    case 'SlotUnauthorized':
    case 'ROLLBACK_DETECTED':
    case 'RollbackDetected':
    case 'DIGEST_CONFLICT':
    case 'DigestConflict':
      return { applicable: false, refusalKind: 'wrong_parent', refusalDetail: status };
    default:
      return { applicable: false, refusalKind: 'expired_rule', refusalDetail: status };
  }
}

function mapEntitlementStatus(entitlement: Record<string, unknown> | null): {
  channelExpired: boolean;
  refusalKind: RuleRefusalKind;
  refusalDetail: string;
} {
  const status = str(entitlement, 'status');
  switch (status) {
    case '':
    case 'ENTITLED':
    case 'Entitled':
      return { channelExpired: false, refusalKind: '', refusalDetail: '' };
    case 'EXPIRED':
    case 'Expired':
    case 'CHANNEL_NOT_ALLOWED':
    case 'ChannelNotAllowed':
    case 'MISSING_SUBSCRIPTION':
    case 'MissingSubscription':
      return { channelExpired: true, refusalKind: 'update_channel_expired', refusalDetail: status };
    default:
      return { channelExpired: true, refusalKind: 'update_channel_expired', refusalDetail: status };
  }
}

function buildRowsFromRuleImpacts(
  rawImpacts: unknown,
  packCode: string,
  knowledgeAt: string,
): RuleBoundaryRow[] {
  if (!Array.isArray(rawImpacts)) return [];
  const rows: RuleBoundaryRow[] = [];
  for (const item of rawImpacts) {
    const rec = asRecord(item);
    if (!rec) continue;
    const ruleKey = str(rec, 'ruleKey') || packCode;
    const existingRuleId = str(rec, 'existingRuleId') || ruleKey;
    const split = asRecord(rec['split']);
    const before = asRecord(split?.['retainedBefore']);
    const replaced = asRecord(split?.['replaced']);
    const after = asRecord(split?.['retainedAfter']);
    const sourceRef = str(rec, 'sourceRef') || `atcp://${ruleKey}`;
    if (before) {
      const from = str(before, 'validFrom');
      const to = str(before, 'validTo');
      rows.push({
        date: from,
        ruleId: existingRuleId,
        rateLabel: str(before, 'rateLabel') || 'base',
        sourceRef: str(before, 'sourceRef') || sourceRef,
        effectiveFrom: from,
        effectiveToExclusive: to || '∞',
        knowledgeCutoff: knowledgeAt,
        side: 'before',
      });
    }
    if (replaced) {
      const from = str(replaced, 'validFrom');
      const to = str(replaced, 'validTo');
      rows.push({
        date: from,
        ruleId: str(replaced, 'ruleId') || ruleKey,
        rateLabel: str(replaced, 'rateLabel') || 'incoming',
        sourceRef: str(replaced, 'sourceRef') || sourceRef,
        effectiveFrom: from,
        effectiveToExclusive: to || '∞',
        knowledgeCutoff: knowledgeAt,
        side: 'inside',
      });
    }
    if (after) {
      const from = str(after, 'validFrom');
      const to = str(after, 'validTo');
      rows.push({
        date: from,
        ruleId: existingRuleId,
        rateLabel: str(after, 'rateLabel') || 'base',
        sourceRef: str(after, 'sourceRef') || sourceRef,
        effectiveFrom: from,
        effectiveToExclusive: to || '∞',
        knowledgeCutoff: knowledgeAt,
        side: 'after',
      });
    }
  }
  return rows;
}

function parseDirectBoundaryRows(rawRows: unknown): RuleBoundaryRow[] {
  if (!Array.isArray(rawRows)) return [];
  const rows: RuleBoundaryRow[] = [];
  for (const item of rawRows) {
    const rec = asRecord(item);
    if (!rec) continue;
    const date = str(rec, 'date');
    const ruleId = str(rec, 'ruleId');
    if (!date || !ruleId) continue;
    const sideRaw = str(rec, 'side');
    const side: RuleBoundaryRow['side'] =
      sideRaw === 'before' || sideRaw === 'inside' || sideRaw === 'after' ? sideRaw : 'inside';
    rows.push({
      date,
      ruleId,
      rateLabel: str(rec, 'rateLabel'),
      sourceRef: str(rec, 'sourceRef'),
      effectiveFrom: str(rec, 'effectiveFrom'),
      effectiveToExclusive: str(rec, 'effectiveToExclusive'),
      knowledgeCutoff: str(rec, 'knowledgeCutoff'),
      side,
    });
  }
  return rows;
}

/**
 * Parses live `PackImpactPreview` JSON (`crates/aifina-tax/src/domain/pack_impact.rs`).
 */
export function parsePackImpactPreviewResponse(
  raw: unknown,
  expectedOrgId: string,
  fallbackPeriod: string,
  fallbackKnowledgeAt: string,
  supportRef = '',
): RuleImpactSnapshot {
  const { data } = unwrapEnvelope(raw);
  const rec = asRecord(data);
  if (!rec) {
    throw makeHttpError(502, 'aifina.client.invalid_response', 'Ответ предпросмотра влияния не содержит объект.', supportRef);
  }
  const orgId = str(rec, 'orgId');
  if (expectedOrgId && orgId && orgId !== expectedOrgId) {
    throw makeHttpError(403, 'aifina.authz.tenant_mismatch', 'Данные влияния относятся к другой организации.', supportRef);
  }
  const packId = str(rec, 'packId', 'packCode');
  const packVersion = str(rec, 'packVersion', 'incomingSemver');
  const applicabilityRec = asRecord(rec['applicability']);
  const entitlementRec = asRecord(rec['updateEntitlement']);
  const appVerdict = mapApplicabilityRefusal(applicabilityRec);
  const entVerdict = mapEntitlementStatus(entitlementRec);

  const affectedRaw = rec['affectedDocuments'];
  const affectedList = Array.isArray(affectedRaw) ? affectedRaw : [];
  const firstDoc = affectedList.length > 0 ? asRecord(affectedList[0]) : null;
  const reportingPeriod = str(rec, 'reportingPeriod') || str(firstDoc, 'reportingPeriod') || fallbackPeriod;
  const baseReturnSent =
    rec['baseReturnSent'] === true ||
    affectedList.some((doc) => asRecord(doc)?.['filedLocked'] === true);

  const directRows = parseDirectBoundaryRows(rec['rows']);
  const rows = directRows.length > 0
    ? directRows
    : buildRowsFromRuleImpacts(rec['ruleImpacts'], packId, fallbackKnowledgeAt);

  const firstInside = rows.find((r) => r.side === 'inside') ?? rows[0];
  const intervalFrom = str(rec, 'intervalFrom') || firstInside?.effectiveFrom || '';
  const intervalToExclusive = str(rec, 'intervalToExclusive') || firstInside?.effectiveToExclusive || '';
  const rawRefusalKind = str(rec, 'refusalKind') as RuleRefusalKind;
  const refusalKind: RuleRefusalKind =
    rawRefusalKind || appVerdict.refusalKind || entVerdict.refusalKind;
  const refusalDetail =
    str(rec, 'refusalDetail') || appVerdict.refusalDetail || entVerdict.refusalDetail;

  const canInstallFlag = rec['canInstallNew'];
  const applicable =
    typeof rec['applicable'] === 'boolean'
      ? rec['applicable']
      : appVerdict.applicable && (canInstallFlag === undefined || canInstallFlag === true || entVerdict.channelExpired);

  return {
    orgId: orgId || expectedOrgId,
    packId,
    packVersion,
    baseRuleId: str(rec, 'baseRuleId') || rows.find((r) => r.side === 'before')?.ruleId || 'r1',
    proposedRuleId: str(rec, 'proposedRuleId') || rows.find((r) => r.side === 'inside')?.ruleId || packId,
    reportingPeriod,
    knowledgeBefore: str(rec, 'knowledgeBefore') || fallbackKnowledgeAt,
    knowledgeAfter: str(rec, 'knowledgeAfter') || fallbackKnowledgeAt,
    affectedDocumentCount:
      typeof rec['affectedDocumentCount'] === 'number' && Number.isInteger(rec['affectedDocumentCount'])
        ? rec['affectedDocumentCount']
        : affectedList.length,
    intervalFrom,
    intervalToExclusive,
    sourceRef: str(rec, 'sourceRef') || str(rec, 'reconciliationKey') || firstInside?.sourceRef || `atcp://${packId}`,
    baseReturnId: str(rec, 'baseReturnId') || str(firstDoc, 'snapshotId') || '—',
    baseReturnSent,
    baseTaxAmount: parseOptionalMoney(rec['baseTaxAmount']),
    proposedReturnId: str(rec, 'proposedReturnId') || '—',
    proposedTaxAmount: parseOptionalMoney(rec['proposedTaxAmount']),
    deltaTaxAmount: parseOptionalMoney(rec['deltaTaxAmount']),
    rows,
    applicable,
    licenseActive: rec['licenseActive'] !== false,
    channelExpired: rec['channelExpired'] === true || entVerdict.channelExpired,
    offline: rec['offline'] === true,
    refusalKind,
    refusalDetail,
  };
}

function mapOutcome(raw: string): RuleInstallJournalEntry['outcome'] {
  const lower = raw.trim().toLowerCase();
  if (lower === 'alreadyinstalled' || lower === 'already_installed' || lower === 'noop') {
    return 'AlreadyInstalled';
  }
  if (lower === 'refused' || lower === 'goldenrefused' || lower === 'rejected_no_effect') {
    return 'Refused';
  }
  if (lower === 'unknown' || lower === 'unknown_outcome') {
    return 'Unknown';
  }
  return 'Activated';
}

/**
 * Real HTTP adapter implementing `RuleUpdatePorts` over `aifina-api`:
 * - `GET /api/v1/metadata/views/tax.preview_pack_impact?filters=...`
 * - `POST /api/v1/tax/regcontent/apply-bundle` (`Idempotency-Key`, `tax.regcontent.manage`)
 * - `GET /api/v1/actions/{attemptKey}/result` (works even when `regcontent_apply_enabled == false`)
 *
 * Zero local mock/simulation fallbacks.
 */
export function createHttpRuleUpdatePorts(
  opts: HttpRuleUpdatePortsOptions = {},
): RuleUpdatePorts {
  const base = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const clientVersion = opts.clientVersion ?? DEFAULT_CLIENT_VERSION;
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const trackedAttempts = new Map<string, TrackedAttempt>();

  const send = async (path: string, init: RequestInit): Promise<Response> => {
    const deadline = AbortSignal.timeout(timeoutMs);
    const signal = init.signal ? AbortSignal.any([init.signal, deadline]) : deadline;
    const url = `${base}${path}`;
    if (opts.fetchImpl) {
      return opts.fetchImpl(url, { ...init, signal });
    }
    return bff.request(url, { ...init, signal });
  };

  const baseHeaders = (orgId: string, extra: Record<string, string> = {}): Record<string, string> => ({
    Accept: 'application/json',
    'X-Aifina-Client-Version': clientVersion,
    ...(orgId ? { 'X-Aifina-Org-Id': orgId } : {}),
    ...extra,
  });

  return {
    async loadImpact({ orgId, packId, period, knowledgeAt }) {
      const filters: Record<string, unknown> = {
        ...(opts.previewFilters ?? {}),
        ...(packId ? { packCode: packId } : {}),
      };
      if (!filters['packCode']) {
        throw makeHttpError(
          422,
          'aifina.tax.pack_code_required',
          'Не указан код пакета для предпросмотра влияния (tax.preview_pack_impact).',
        );
      }
      const query = encodeURIComponent(JSON.stringify(filters));
      const res = await send(
        `/api/v1/metadata/views/${RULE_UPDATE_PREVIEW_VIEW_KEY}?filters=${query}`,
        { method: 'GET', headers: baseHeaders(orgId) },
      );
      const { json, requestId } = await readJsonOrThrow(res, 'Не удалось загрузить влияние пакета правил.');
      return parsePackImpactPreviewResponse(json, orgId, period, knowledgeAt, requestId);
    },

    async applyBundle(req: RuleApplyRequest): Promise<RuleInstallJournalEntry> {
      const body = opts.getSignedBundle ? opts.getSignedBundle(req) : opts.signedBundlePayload ?? null;
      if (!body) {
        throw makeHttpError(
          422,
          'aifina.tax.signed_bundle_required',
          RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED,
        );
      }
      trackedAttempts.set(req.idempotencyKey, {
        orgId: req.orgId,
        packId: req.packId,
        packVersion: str(asRecord(body['metadata']) ?? asRecord(asRecord(body['bundle'])?.['metadata']), 'semver') || '—',
        idempotencyKey: req.idempotencyKey,
        rationale: req.rationale,
      });
      const res = await send(REGCONTENT_APPLY_PATH, {
        method: 'POST',
        headers: baseHeaders(req.orgId, {
          'Content-Type': 'application/json',
          'Idempotency-Key': req.idempotencyKey,
        }),
        body: JSON.stringify(body),
      });
      const { json, requestId } = await readJsonOrThrow(res, 'Ответ сервера при применении пакета не получен.');
      const { data, meta } = unwrapEnvelope(json);
      const rec = asRecord(data);
      const respOrg = str(rec, 'orgId');
      if (req.orgId && respOrg && respOrg !== req.orgId) {
        throw makeHttpError(403, 'aifina.authz.tenant_mismatch', 'Квитанция применения относится к другой организации.', requestId);
      }
      const rawOutcome = str(rec, 'outcome') || 'Activated';
      if (rawOutcome === 'GoldenRefused') {
        throw makeHttpError(422, 'aifina.tax.atcp_golden_dry_run_failed', RULE_IMPACT_MSG_GOLDEN_REFUSED, requestId);
      }
      const packVersion = str(rec, 'packVersion', 'semver') || trackedAttempts.get(req.idempotencyKey)?.packVersion || '—';
      const packId = str(rec, 'packId', 'packCode') || req.packId;
      return {
        idempotencyKey: req.idempotencyKey,
        packId,
        packVersion,
        orgId: respOrg || req.orgId,
        outcome: mapOutcome(rawOutcome),
        recordedAt: str(rec, 'recordedAt', 'installedAt') || new Date().toISOString(),
        sourceRef: str(rec, 'sourceRef', 'contentSha256') || `cmd:${str(meta, 'cmdReceiptId') || requestId || req.idempotencyKey}`,
        rationale: req.rationale,
        extendsLicense: false,
        confirmsFiling: false,
        detail: str(rec, 'detail') || rawOutcome,
      };
    },

    async loadJournal({ orgId, idempotencyKey }): Promise<readonly RuleInstallJournalEntry[]> {
      const keys = idempotencyKey
        ? [idempotencyKey]
        : [...trackedAttempts.values()].filter((t) => !orgId || t.orgId === orgId).map((t) => t.idempotencyKey);
      const entries: RuleInstallJournalEntry[] = [];
      for (const key of keys) {
        const tracked = trackedAttempts.get(key);
        const res = await send(`/api/v1/actions/${encodeURIComponent(key)}/result`, {
          method: 'GET',
          headers: baseHeaders(orgId),
        });
        if (res.status === 404) {
          // Unrecorded attempt stays absent from journal (never falsely confirmed).
          continue;
        }
        const { json, requestId } = await readJsonOrThrow(res, 'Не удалось проверить журнал применения по ключу.');
        const { data } = unwrapEnvelope(json);
        const rec = asRecord(data);
        if (!rec) continue;
        const respOrg = str(rec, 'orgId');
        if (orgId && respOrg && respOrg !== orgId) {
          throw makeHttpError(403, 'aifina.authz.tenant_mismatch', 'Квитанция применения относится к другой организации.', requestId);
        }
        const receiptId = str(rec, 'receiptId', 'cmdReceiptId');
        const resultRaw = str(rec, 'result', 'outcome');
        if (!receiptId && !resultRaw) continue;
        entries.push({
          idempotencyKey: str(rec, 'attemptKey', 'idempotencyKey') || key,
          packId: str(rec, 'packId', 'packCode') || tracked?.packId || '—',
          packVersion: str(rec, 'packVersion', 'semver') || tracked?.packVersion || '—',
          orgId: respOrg || orgId,
          outcome: mapOutcome(resultRaw || 'Activated'),
          recordedAt: str(rec, 'recordedAt', 'committedAt') || '—',
          sourceRef: str(rec, 'sourceRef', 'contentSha256') || receiptId || key,
          rationale: str(rec, 'rationale') || tracked?.rationale || '',
          extendsLicense: false,
          confirmsFiling: false,
          detail: receiptId ? `receiptId=${receiptId}` : resultRaw,
        });
      }
      return entries;
    },
  };
}
