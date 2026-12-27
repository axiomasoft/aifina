import {safeOpaqueRef} from './accessGuard';
import {
  LEDGER_PRECHECK_CATALOG,
  MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
  MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
  MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE,
  findingRowKey,
  normalizeFindingItem,
  parsePreflightPayload,
  type McCandidateItem,
  type McDrilldownDetail,
  type McFindingItem,
  type McReadinessSnapshot,
  type McSourceError,
  type MonthCloseDrilldownRequest,
  type MonthCloseExportRequest,
} from './monthCloseReadiness';
import type {WireMoney} from './warehouseStock';

const SAFE_INT_RE = /^-?\d+$/;
const PERIOD_RE = /^(\d{4})-(\d{2})$/;
const PREFIXED_DOC_RE = /^doc_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;

export type A1SourceOutcome =
  | {readonly kind: 'ok'; readonly raw: unknown; readonly orgHeader?: string}
  | {
      readonly kind: 'error';
      readonly status: number;
      readonly code: string;
      readonly message: string;
      readonly requestId?: string;
    };

export type SourceMergeResult =
  | {readonly ok: true; readonly snapshot: McReadinessSnapshot}
  | {readonly ok: false; readonly status: number; readonly code: string; readonly message: string};

export type DrilldownParseResult =
  | {readonly ok: true; readonly detail: McDrilldownDetail}
  | {readonly ok: false; readonly status: number; readonly code: string; readonly message: string};

function asRecord(v: unknown): Record<string, unknown> | null {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function unwrapEnvelopeData(raw: unknown): Record<string, unknown> | null {
  const root = asRecord(raw);
  if (!root) return null;
  return asRecord(root['data']) ?? root;
}

function readWireMoney(v: unknown): WireMoney | undefined {
  const rec = asRecord(v);
  if (!rec) return undefined;
  const minor = rec['minor'];
  const currency = rec['currency'];
  if (typeof minor !== 'string' || !SAFE_INT_RE.test(minor)) return undefined;
  if (typeof currency !== 'string' || !/^[A-Z]{3}$/.test(currency)) return undefined;
  return {minor, currency};
}

function readPositiveRowCount(v: unknown): number | null {
  if (typeof v === 'bigint') {
    if (v < 0n || v > BigInt(Number.MAX_SAFE_INTEGER)) return null;
    return Number(v);
  }
  if (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0) {
    return v;
  }
  if (typeof v === 'string' && /^\d+$/.test(v)) {
    const n = BigInt(v);
    if (n > BigInt(Number.MAX_SAFE_INTEGER)) return null;
    return Number(n);
  }
  return null;
}

export function periodDateRange(postingPeriod: string): {readonly start: string; readonly end: string} {
  const match = PERIOD_RE.exec(postingPeriod.trim());
  if (!match) {
    return {start: `${postingPeriod}-01`, end: `${postingPeriod}-28`};
  }
  const year = Number.parseInt(match[1]!, 10);
  const month = Number.parseInt(match[2]!, 10);
  const lastDay = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const dd = String(lastDay).padStart(2, '0');
  const mm = String(month).padStart(2, '0');
  return {start: `${year}-${mm}-01`, end: `${year}-${mm}-${dd}`};
}

export function buildMonthCloseOsvExportQuery(
  req: Pick<MonthCloseExportRequest, 'bookCode' | 'postingPeriod' | 'currency'>,
  pinnedWatermark?: string,
  limit = 200,
): Record<string, unknown> {
  const period = periodDateRange(req.postingPeriod);
  const filters: Record<string, unknown> = {
    bookCode: req.bookCode,
    currency: req.currency ?? 'RUB',
    layer: 'BU',
    period,
    pageVersion: 'v2',
  };
  if (pinnedWatermark) {
    filters['pinnedWatermark'] = pinnedWatermark;
  }
  return {
    viewKey: 'reports.osv',
    limit,
    filters,
  };
}

export function readOsvPageMeta(
  raw: unknown,
  expectedOrg: string,
  responseOrgHeader?: string,
):
  | {readonly ok: true; readonly pinnedWatermark: string; readonly rowCount: number}
  | {readonly ok: false; readonly status: number; readonly code: string; readonly message: string} {
  const headerOrg = (responseOrgHeader ?? '').trim();
  if (expectedOrg && headerOrg && headerOrg !== expectedOrg) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const data = unwrapEnvelopeData(raw);
  if (!data) {
    return {
      ok: false,
      status: 502,
      code: 'aifina.reports.invalid_payload',
      message: 'Некорректный ответ ОСВ при подготовке выгрузки.',
    };
  }
  const bodyOrg = typeof data['orgId'] === 'string' ? data['orgId'] : '';
  if (expectedOrg && bodyOrg && bodyOrg !== expectedOrg) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const watermark =
    typeof data['pinnedWatermark'] === 'string' ? data['pinnedWatermark'].trim() : '';
  if (!watermark) {
    return {
      ok: false,
      status: 502,
      code: 'aifina.reports.missing_watermark',
      message: 'Сервер не вернул снимок (pinnedWatermark) для выгрузки ОСВ.',
    };
  }
  const totalFromField = readPositiveRowCount(data['totalRows']);
  const rowsCount = Array.isArray(data['rows']) ? data['rows'].length : 0;
  return {
    ok: true,
    pinnedWatermark: watermark,
    rowCount: totalFromField ?? rowsCount,
  };
}

function findingIdentityKey(item: McFindingItem): string {
  const o = item.findingRef?.origin;
  if (o) {
    return `${o.catalog}|${o.revision}|${o.sourceCode}|${o.objectKind}|${o.objectId}`;
  }
  return findingRowKey(item);
}

function removeMatchingLegacyV1(
  map: Map<string, McFindingItem>,
  confirmed: McFindingItem,
): void {
  const origin = confirmed.findingRef?.origin;
  if (!confirmed.originConfirmed || !origin || origin.catalog !== LEDGER_PRECHECK_CATALOG) {
    return;
  }
  for (const [k, existing] of map.entries()) {
    if (
      !existing.originConfirmed &&
      !existing.findingRef &&
      existing.ruleCode === origin.sourceCode &&
      existing.objectRef === origin.objectId
    ) {
      map.delete(k);
    }
  }
}

export function mergeMonthCloseSources(
  l1Raw: unknown,
  a1Outcome: A1SourceOutcome,
  ctx: {readonly orgId: string; readonly bookCode: string; readonly postingPeriod: string},
  l1OrgHeader?: string,
): SourceMergeResult {
  const trimmedL1Org = (l1OrgHeader ?? '').trim();
  if (ctx.orgId && trimmedL1Org && trimmedL1Org !== ctx.orgId) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const l1Parsed = parsePreflightPayload(l1Raw, ctx);
  if (!l1Parsed.ok) {
    return {
      ok: false,
      status: l1Parsed.status,
      code:
        l1Parsed.status === 403
          ? 'aifina.auth.permission_denied'
          : 'aifina.ledger.preflight_invalid',
      message: l1Parsed.message,
    };
  }

  const base = l1Parsed.snapshot;
  const findingsById = new Map<string, McFindingItem>();
  for (const item of base.findings) {
    findingsById.set(findingIdentityKey(item), item);
  }
  const unmappedById = new Map<string, McFindingItem>();
  for (const item of base.unmappedLedgerBlockers) {
    unmappedById.set(findingIdentityKey(item), item);
  }
  const sourceErrors: McSourceError[] = [...base.sourceErrors];
  let reconciliationDigest = base.reconciliationDigest;
  let a1Passed = true;

  if (a1Outcome.kind === 'error') {
    if (a1Outcome.message === MONTH_CLOSE_FOREIGN_ORG_MESSAGE) {
      return {
        ok: false,
        status: 403,
        code: 'aifina.auth.permission_denied',
        message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
      };
    }
    const reqId = a1Outcome.requestId ? safeOpaqueRef(a1Outcome.requestId) : '';
    sourceErrors.push({
      sourceKey: 'analytics.month_close_findings',
      label: 'Помощник закрытия (A1)',
      ownerRole: 'Аналитика / налоговый пакет',
      status: a1Outcome.status,
      code: a1Outcome.code,
      message: a1Outcome.message,
      blocksClose: true,
      ...(reqId ? {requestId: reqId} : {}),
    });
    a1Passed = false;
  } else {
    const a1HeaderOrg = (a1Outcome.orgHeader ?? '').trim();
    if (ctx.orgId && a1HeaderOrg && a1HeaderOrg !== ctx.orgId) {
      return {
        ok: false,
        status: 403,
        code: 'aifina.auth.permission_denied',
        message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
      };
    }
    const data = unwrapEnvelopeData(a1Outcome.raw);
    if (!data) {
      sourceErrors.push({
        sourceKey: 'analytics.month_close_findings',
        label: 'Помощник закрытия (A1)',
        ownerRole: 'Аналитика / налоговый пакет',
        status: 502,
        code: 'aifina.copilot.invalid_payload',
        message: 'Некорректный ответ помощника закрытия (A1). Блокировка книги сохранена.',
        blocksClose: true,
      });
      a1Passed = false;
    } else {
      const a1Org = typeof data['orgId'] === 'string' ? data['orgId'] : '';
      if (ctx.orgId && a1Org && a1Org !== ctx.orgId) {
        return {
          ok: false,
          status: 403,
          code: 'aifina.auth.permission_denied',
          message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
        };
      }
      const a1Period =
        typeof data['postingPeriod'] === 'string' ? data['postingPeriod'] : ctx.postingPeriod;
      if (ctx.postingPeriod && a1Period !== ctx.postingPeriod) {
        return {
          ok: false,
          status: 409,
          code: 'aifina.ledger.finding_context_mismatch',
          message: MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE,
        };
      }
      if (!reconciliationDigest && typeof data['scheduleSha256'] === 'string') {
        reconciliationDigest = data['scheduleSha256'];
      }
      a1Passed = data['passed'] !== false;
      const rawRows = Array.isArray(data['rows']) ? data['rows'] : [];
      for (const row of rawRows) {
        const res = normalizeFindingItem(row, ctx, false);
        if (res.rejectedStatus === 403 || res.rejectedStatus === 409) {
          return {
            ok: false,
            status: res.rejectedStatus,
            code:
              res.rejectedStatus === 403
                ? 'aifina.auth.permission_denied'
                : 'aifina.ledger.finding_context_mismatch',
            message: res.rejectedMessage ?? MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
          };
        }
        if (!res.item) continue;
        removeMatchingLegacyV1(findingsById, res.item);
        const idKey = findingIdentityKey(res.item);
        const existing = findingsById.get(idKey);
        if (!existing || (!existing.findingRef?.translation && res.item.findingRef?.translation)) {
          findingsById.set(idKey, res.item);
        }
      }
      const rawUnmapped = Array.isArray(data['unmappedLedgerBlockers'])
        ? data['unmappedLedgerBlockers']
        : [];
      for (const row of rawUnmapped) {
        const res = normalizeFindingItem(row, ctx, true);
        if (res.rejectedStatus === 403 || res.rejectedStatus === 409) {
          return {
            ok: false,
            status: res.rejectedStatus,
            code:
              res.rejectedStatus === 403
                ? 'aifina.auth.permission_denied'
                : 'aifina.ledger.finding_context_mismatch',
            message: res.rejectedMessage ?? MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
          };
        }
        if (!res.item) continue;
        removeMatchingLegacyV1(findingsById, res.item);
        removeMatchingLegacyV1(unmappedById, res.item);
        unmappedById.set(findingIdentityKey(res.item), res.item);
      }
    }
  }

  const mergedFindings = Array.from(findingsById.values());
  const mergedUnmapped = Array.from(unmappedById.values());
  const l1ExplicitLegacy = unwrapEnvelopeData(l1Raw)?.['legacyV1'] === true;
  const legacyV1 =
    l1ExplicitLegacy ||
    mergedFindings.some(f => !f.originConfirmed) ||
    mergedUnmapped.some(f => !f.originConfirmed);
  const effectivePassed =
    base.effectivePassed &&
    a1Passed &&
    mergedUnmapped.length === 0 &&
    !sourceErrors.some(e => e.blocksClose);

  return {
    ok: true,
    snapshot: {
      ...base,
      ...(reconciliationDigest ? {reconciliationDigest} : {}),
      passed: base.passed && a1Passed,
      effectivePassed,
      legacyV1,
      findings: mergedFindings,
      unmappedLedgerBlockers: mergedUnmapped,
      sourceErrors,
    },
  };
}

export function isPrimaryDocTarget(req: MonthCloseDrilldownRequest): string | null {
  if (req.candidateId && PREFIXED_DOC_RE.test(req.candidateId)) return req.candidateId;
  if (req.objectKind === 'document' && req.objectId) return req.objectId;
  if (PREFIXED_DOC_RE.test(req.objectId)) return req.objectId;
  return null;
}

export function parsePrimaryDocDrilldownDetail(
  raw: unknown,
  req: MonthCloseDrilldownRequest,
  docId: string,
  responseOrgHeader?: string,
): DrilldownParseResult {
  const headerOrg = (responseOrgHeader ?? '').trim();
  if (req.orgId && headerOrg && headerOrg !== req.orgId) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const data = unwrapEnvelopeData(raw);
  if (!data) {
    return {
      ok: false,
      status: 404,
      code: 'aifina.docs.not_found',
      message: MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
    };
  }
  const header = asRecord(data['header']);
  const respOrg =
    typeof data['orgId'] === 'string'
      ? data['orgId']
      : typeof header?.['orgId'] === 'string'
        ? header['orgId']
        : '';
  if (req.orgId && respOrg && respOrg !== req.orgId) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const respDocId =
    typeof data['id'] === 'string'
      ? data['id']
      : typeof header?.['id'] === 'string'
        ? header['id']
        : '';
  if (!respDocId || respDocId !== docId) {
    return {
      ok: false,
      status: 404,
      code: 'aifina.docs.not_found',
      message: MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
    };
  }
  const totals = asRecord(header?.['totals'] ?? data['totals']);
  const gross = readWireMoney(totals?.['gross'] ?? data['amount']);
  const number =
    typeof asRecord(asRecord(data['ext'])?.['sellerTitle'])?.['number'] === 'string'
      ? (asRecord(asRecord(data['ext'])?.['sellerTitle'])?.['number'] as string)
      : respDocId;
  const confirmed = req.originConfirmed !== false;
  return {
    ok: true,
    detail: {
      findingKey: req.findingKey,
      originConfirmed: confirmed,
      sourceCode: req.sourceCode ?? '',
      displayCode: req.displayCode ?? req.sourceCode ?? '',
      objectKind: req.objectKind,
      objectId: req.objectId,
      actionRoute: req.actionRoute,
      title: `Первичный документ ${number}`,
      subtitle: `Основание ${respDocId} · только чтение из проверки готовности.`,
      selectedCandidateId: respDocId,
      primaryDocId: respDocId,
      primaryDocLabel: `Открыть документ ${number}`,
      ...(req.position !== undefined ? {listPosition: req.position} : {}),
      candidates: [
        {
          id: respDocId,
          label: number,
          kind: 'document',
          docId: respDocId,
          ...(gross ? {value: gross} : {}),
          ...(req.position !== undefined ? {position: req.position} : {}),
        },
      ],
      readonlyOnly: !confirmed || req.actionRoute === 'readonly.unconfirmed',
      ...(gross ? {value: gross} : {}),
    },
  };
}

export function parseOsvDrilldownDetail(
  raw: unknown,
  req: MonthCloseDrilldownRequest,
  responseOrgHeader?: string,
): DrilldownParseResult {
  const headerOrg = (responseOrgHeader ?? '').trim();
  if (req.orgId && headerOrg && headerOrg !== req.orgId) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const data = unwrapEnvelopeData(raw);
  if (!data) {
    return {
      ok: false,
      status: 502,
      code: 'aifina.reports.invalid_payload',
      message: 'Некорректный ответ ОСВ при переходе к основанию.',
    };
  }
  const respOrg = typeof data['orgId'] === 'string' ? data['orgId'] : '';
  if (req.orgId && respOrg && respOrg !== req.orgId) {
    return {
      ok: false,
      status: 403,
      code: 'aifina.auth.permission_denied',
      message: MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
    };
  }
  const respBook = typeof data['bookCode'] === 'string' ? data['bookCode'] : req.bookCode;
  if (req.bookCode && respBook !== req.bookCode) {
    return {
      ok: false,
      status: 409,
      code: 'aifina.ledger.finding_context_mismatch',
      message: MONTH_CLOSE_SCOPE_MISMATCH_MESSAGE,
    };
  }
  const rawRows = Array.isArray(data['rows']) ? data['rows'] : [];
  const totalCount = readPositiveRowCount(data['totalRows']) ?? rawRows.length;
  const rows = rawRows.map(asRecord).filter((r): r is Record<string, unknown> => r !== null);
  const candidates: McCandidateItem[] = rows.map((row, idx) => {
    const accountId = typeof row['accountId'] === 'string' ? row['accountId'] : `row-${idx + 1}`;
    const closingDr = readWireMoney(row['closingDr']);
    const closingCr = readWireMoney(row['closingCr']);
    const turnoverDr = readWireMoney(row['turnoverDr']);
    const val = closingDr && closingDr.minor !== '0' ? closingDr : (closingCr ?? turnoverDr);
    const label = typeof row['accountCode'] === 'string' ? row['accountCode'] : accountId;
    return {
      id: accountId,
      label,
      kind: 'account',
      position: idx + 1,
      ...(val ? {value: val} : {}),
      ...(typeof row['warning'] === 'string' ? {summary: row['warning']} : {}),
    };
  });

  const isAccountTarget =
    req.objectKind === 'account' || req.actionRoute === 'ledger.account.entries';
  const matchedIdx = isAccountTarget
    ? rows.findIndex(
        r =>
          r['accountId'] === req.objectId ||
          r['accountCode'] === req.objectId ||
          r['code'] === req.objectId,
      )
    : -1;
  if (isAccountTarget && rows.length > 0 && matchedIdx === -1) {
    return {
      ok: false,
      status: 404,
      code: 'aifina.ledger.object_not_found',
      message: MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
    };
  }
  if (req.candidateId && !candidates.some(c => c.id === req.candidateId)) {
    return {
      ok: false,
      status: 404,
      code: 'aifina.ledger.candidate_not_found',
      message: MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
    };
  }
  const selected =
    (req.candidateId ? candidates.find(c => c.id === req.candidateId) : undefined) ??
    (matchedIdx >= 0 ? candidates[matchedIdx] : undefined);
  const confirmed = req.originConfirmed !== false;
  const watermark =
    typeof data['pinnedWatermark'] === 'string' ? data['pinnedWatermark'] : undefined;
  const pos = selected?.position ?? req.position;
  return {
    ok: true,
    detail: {
      findingKey: req.findingKey,
      originConfirmed: confirmed,
      sourceCode: req.sourceCode ?? '',
      displayCode: req.displayCode ?? req.sourceCode ?? '',
      objectKind: req.objectKind,
      objectId: req.objectId,
      actionRoute: req.actionRoute,
      title: selected ? `ОСВ · ${selected.label}` : `Сверка периода ${req.postingPeriod}`,
      subtitle: watermark
        ? `Снимок ОСВ ${watermark} (${totalCount} строк).`
        : `ОСВ за ${req.postingPeriod} (${totalCount} строк).`,
      ...(selected ? {selectedCandidateId: selected.id} : {}),
      ...(pos !== undefined ? {listPosition: pos} : {}),
      listLength: totalCount,
      candidates,
      readonlyOnly: !confirmed || req.actionRoute === 'readonly.unconfirmed',
      ...(selected?.value ? {value: selected.value} : {}),
    },
  };
}
