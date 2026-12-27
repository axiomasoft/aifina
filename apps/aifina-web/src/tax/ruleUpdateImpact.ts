import {
  formatMoneyDto,
  parseMoneyDto,
  type MoneyDto,
} from '../transport/apiClient';
import { safeOpaqueRef } from '../shell/accessGuard';

export const REGCONTENT_APPLY_PATH = '/api/v1/tax/regcontent/apply-bundle';

export const RULE_IMPACT_MSG_FORBIDDEN =
  'Доступ к просмотру влияния обновлений правил отозван (403).';
export const RULE_IMPACT_MSG_INSTALL_DENIED =
  'Установка пакета недоступна: требуется отдельное право tax.regcontent.manage у администратора организации. Просмотр влияния не даёт права на установку или публикацию.';
export const RULE_IMPACT_MSG_INSTALLER_CANNOT_PUBLISH =
  'Установщик пакета не может одобрять публикацию, не продлевает лицензию и не подтверждает сдачу декларации.';
export const RULE_IMPACT_MSG_APPLY_DISABLED =
  'Применение пакетов обновлений временно закрыто (503). Журнал установок остаётся доступен для чтения.';
export const RULE_IMPACT_MSG_EXPIRED_RULE =
  'Срок действия правила истёк: новый расчёт заблокирован. Ранее сохранённый снимок доступен для чтения по праву.';
export const RULE_IMPACT_MSG_CHANNEL_EXPIRED =
  'Канал обновлений истёк: загрузка и применение нового пакета заблокированы. Действующая лицензия приложения не заменяет подписку на канал.';
export const RULE_IMPACT_MSG_WRONG_SCOPE =
  'Пакет относится к другой области/юрисдикции. Применение заблокировано.';
export const RULE_IMPACT_MSG_WRONG_PARENT =
  'Неверный родительский пакет (цепочка версий нарушена). Применение заблокировано.';
export const RULE_IMPACT_MSG_OFFLINE =
  'Нет сети: отображается последний подтверждённый снимок. Применение новых пакетов приостановлено.';
export const RULE_IMPACT_MSG_ORG_MISMATCH =
  'Получены данные другой организации. Просмотр и установка заблокированы.';
export const RULE_IMPACT_MSG_UNKNOWN_OUTCOME =
  'Ответ сервера при применении пакета потерян. Повторная отправка заблокирована — откройте журнал применения и сверьте результат по исходному ключу.';
export const RULE_IMPACT_MSG_MISSING_RATIONALE =
  'Укажите явное обоснование выбора поправки перед применением.';
export const RULE_IMPACT_MSG_TARGET_DISAPPEARED =
  'Выбранная редакция пакета больше недоступна. Автоподмена другой версией запрещена — обновите список.';

export const RULE_IMPACT_MSG_GOLDEN_REFUSED =
  'Контрольный расчёт (golden dry-run) пакета завершился отказом (422). Пакет не установлен.';
export const RULE_IMPACT_MSG_BUNDLE_REFUSED =
  'Пакет отклонён сервером (422). Проверьте подпись и состав пакета.';
export const RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED =
  'Для применения требуется подписанный пакет (InstallRequest или { bundle, evidence }).';
export const RULE_IMPACT_MSG_IDEMPOTENCY_CONFLICT =
  'Повторный запрос с тем же ключом содержит другие данные (422). Используйте исходный пакет или новый ключ.';

export type RuleUpdateTab = 'impact' | 'journal';

export type RuleRefusalKind =
  | ''
  | 'forbidden'
  | 'apply_disabled'
  | 'expired_rule'
  | 'update_channel_expired'
  | 'wrong_scope'
  | 'wrong_parent'
  | 'installer_cannot_publish'
  | 'offline'
  | 'org_mismatch'
  | 'missing_rationale'
  | 'target_disappeared'
  | 'golden_refused'
  | 'bundle_refused'
  | 'signed_bundle_required'
  | 'idempotency_conflict'
  | 'unknown_outcome';

export type RuleBoundaryRow = Readonly<{
  date: string;
  ruleId: string;
  rateLabel: string;
  sourceRef: string;
  effectiveFrom: string;
  effectiveToExclusive: string;
  knowledgeCutoff: string;
  side: 'before' | 'inside' | 'after';
}>;

export type RuleImpactSnapshot = Readonly<{
  orgId: string;
  packId: string;
  packVersion: string;
  baseRuleId: string;
  proposedRuleId: string;
  reportingPeriod: string;
  knowledgeBefore: string;
  knowledgeAfter: string;
  affectedDocumentCount: number;
  intervalFrom: string;
  intervalToExclusive: string;
  sourceRef: string;
  baseReturnId: string;
  baseReturnSent: boolean;
  baseTaxAmount: MoneyDto | null;
  proposedReturnId: string;
  proposedTaxAmount: MoneyDto | null;
  deltaTaxAmount: MoneyDto | null;
  rows: readonly RuleBoundaryRow[];
  applicable: boolean;
  licenseActive: boolean;
  channelExpired: boolean;
  offline: boolean;
  refusalKind: RuleRefusalKind;
  refusalDetail: string;
}>;

export type RuleInstallJournalEntry = Readonly<{
  idempotencyKey: string;
  packId: string;
  packVersion: string;
  orgId: string;
  outcome: 'Activated' | 'AlreadyInstalled' | 'Refused' | 'Unknown';
  recordedAt: string;
  sourceRef: string;
  rationale: string;
  extendsLicense: false;
  confirmsFiling: false;
  detail: string;
}>;

export type RuleUpdateRouteState = Readonly<{
  tab: RuleUpdateTab;
  packId: string;
  period: string;
  knowledgeAt: string;
}>;

export type RuleUpdateActor = Readonly<{
  orgId: string;
  roleId: string;
  abilities: readonly string[];
}>;

export type RuleApplyRequest = Readonly<{
  orgId: string;
  packId: string;
  idempotencyKey: string;
  rationale: string;
}>;

export type RuleUpdatePorts = Readonly<{
  loadImpact: (params: {
    orgId: string;
    packId: string;
    period: string;
    knowledgeAt: string;
  }) => Promise<RuleImpactSnapshot>;
  loadJournal: (params: {
    orgId: string;
    idempotencyKey?: string;
  }) => Promise<readonly RuleInstallJournalEntry[]>;
  applyBundle: (req: RuleApplyRequest) => Promise<RuleInstallJournalEntry>;
}>;

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;
const SAFE_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

export function describeRuleRefusal(kind: RuleRefusalKind, fallback = ''): string {
  switch (kind) {
    case 'forbidden':
      return RULE_IMPACT_MSG_FORBIDDEN;
    case 'apply_disabled':
      return RULE_IMPACT_MSG_APPLY_DISABLED;
    case 'expired_rule':
      return RULE_IMPACT_MSG_EXPIRED_RULE;
    case 'update_channel_expired':
      return RULE_IMPACT_MSG_CHANNEL_EXPIRED;
    case 'wrong_scope':
      return RULE_IMPACT_MSG_WRONG_SCOPE;
    case 'wrong_parent':
      return RULE_IMPACT_MSG_WRONG_PARENT;
    case 'installer_cannot_publish':
      return RULE_IMPACT_MSG_INSTALLER_CANNOT_PUBLISH;
    case 'offline':
      return RULE_IMPACT_MSG_OFFLINE;
    case 'org_mismatch':
      return RULE_IMPACT_MSG_ORG_MISMATCH;
    case 'missing_rationale':
      return RULE_IMPACT_MSG_MISSING_RATIONALE;
    case 'target_disappeared':
      return RULE_IMPACT_MSG_TARGET_DISAPPEARED;
    case 'golden_refused':
      return RULE_IMPACT_MSG_GOLDEN_REFUSED;
    case 'bundle_refused':
      return fallback || RULE_IMPACT_MSG_BUNDLE_REFUSED;
    case 'signed_bundle_required':
      return RULE_IMPACT_MSG_SIGNED_BUNDLE_REQUIRED;
    case 'idempotency_conflict':
      return RULE_IMPACT_MSG_IDEMPOTENCY_CONFLICT;
    case 'unknown_outcome':
      return RULE_IMPACT_MSG_UNKNOWN_OUTCOME;
    default:
      return fallback;
  }
}

export function isRuleUpdateRoutePresent(
  search = typeof window !== 'undefined' ? window.location.search : '',
): boolean {
  const params = new URLSearchParams(search);
  const rawPack = (params.get('packId') ?? '').trim();
  return params.get('ruleUpdates') === '1' || (rawPack.length > 0 && SAFE_ID_RE.test(rawPack));
}

export function readRuleUpdateRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): RuleUpdateRouteState {
  const params = new URLSearchParams(search);
  const rawTab = params.get('tab');
  const rawPack = (params.get('packId') ?? '').trim();
  const rawPeriod = (params.get('period') ?? '').trim();
  const rawKnowledge = (params.get('knowledgeAt') ?? '').trim();
  return {
    tab: rawTab === 'journal' ? 'journal' : 'impact',
    packId: SAFE_ID_RE.test(rawPack) ? rawPack : '',
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    knowledgeAt: SAFE_DATE_RE.test(rawKnowledge) ? rawKnowledge : '',
  };
}

export function writeRuleUpdateRoute(
  next: Partial<RuleUpdateRouteState> & { ruleUpdates?: '1' | '' },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const applyParam = (key: string, value: string | undefined, valid: boolean) => {
    if (value === undefined) return;
    const clean = valid ? value : '';
    const prev = url.searchParams.get(key) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };
  if ('ruleUpdates' in next) applyParam('ruleUpdates', next.ruleUpdates, next.ruleUpdates === '1');
  if ('tab' in next) applyParam('tab', next.tab, next.tab === 'impact' || next.tab === 'journal');
  if ('packId' in next) applyParam('packId', next.packId, SAFE_ID_RE.test(next.packId ?? ''));
  if ('period' in next) applyParam('period', next.period, SAFE_PERIOD_RE.test(next.period ?? ''));
  if ('knowledgeAt' in next) {
    applyParam('knowledgeAt', next.knowledgeAt, SAFE_DATE_RE.test(next.knowledgeAt ?? ''));
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') window.history.pushState(null, '', target);
    else window.history.replaceState(window.history.state, '', target);
  }
}

export function formatRuleMoney(money: MoneyDto | null | undefined): string {
  if (!money) return '—';
  const parsed = parseMoneyDto(money);
  return parsed ? formatMoneyDto(parsed) : '—';
}

export function classifyRuleHttpError(err: unknown): RuleRefusalKind {
  if (!err || typeof err !== 'object') return 'unknown_outcome';
  const rec = err as { status?: unknown; code?: unknown };
  const status = typeof rec.status === 'number' ? rec.status : 0;
  const code = typeof rec.code === 'string' ? rec.code : '';
  if (code === 'aifina.tax.regcontent_apply_disabled' || status === 503) return 'apply_disabled';
  if (code === 'aifina.authz.tenant_mismatch' || code.includes('tenant_mismatch')) return 'org_mismatch';
  if (status === 403) return 'forbidden';
  if (status === 404) return 'target_disappeared';
  if (code === 'aifina.tax.atcp_golden_dry_run_failed') return 'golden_refused';
  if (code === 'aifina.tax.signed_bundle_required') return 'signed_bundle_required';
  if (code === 'aifina.idempotency.fingerprint_mismatch') return 'idempotency_conflict';
  if (
    code === 'aifina.tax.subscription_expired' ||
    code === 'aifina.tax.channel_not_entitled' ||
    code === 'aifina.tax.subscription_missing' ||
    code.includes('channel_expired')
  ) {
    return 'update_channel_expired';
  }
  if (code.includes('expired_rule') || code.includes('inactive')) return 'expired_rule';
  if (
    code === 'aifina.tax.pack_scope_mismatch' ||
    code === 'aifina.tax.min_core_abi_unsupported' ||
    code === 'aifina.tax.invalid_pack_kind' ||
    code === 'aifina.tax.overlay_component_forbidden' ||
    code.includes('wrong_scope') ||
    code.includes('scope_mismatch')
  ) {
    return 'wrong_scope';
  }
  if (
    code === 'aifina.tax.overlay_parent_missing' ||
    code === 'aifina.tax.overlay_parent_invalid' ||
    code === 'aifina.tax.overlay_parent_incompatible' ||
    code === 'aifina.tax.overlay_slot_unauthorized' ||
    code === 'aifina.tax.tuf_rollback_detected' ||
    code === 'aifina.tax.manifest_digest_conflict' ||
    code.includes('wrong_parent') ||
    code.includes('parent_mismatch')
  ) {
    return 'wrong_parent';
  }
  if (code.includes('publish')) return 'installer_cannot_publish';
  if (status === 422) return 'bundle_refused';
  return 'unknown_outcome';
}

export interface RuleUpdateControllerState {
  tab: RuleUpdateTab;
  packId: string;
  period: string;
  knowledgeAt: string;
  rationale: string;
  snapshot: RuleImpactSnapshot | null;
  journal: readonly RuleInstallJournalEntry[];
  pendingAttemptKey: string;
  unknownOutcome: boolean;
  refusalKind: RuleRefusalKind;
  refusalMessage: string;
  loading: boolean;
  lastErrorStatus: number;
}

/**
 * Stateful controller kept outside destroyable Vue panels so `pending` / `unknown_outcome`
 * attempt keys and rationale drafts survive tab switches, resizes, and panel remounts.
 */
export class RuleUpdateImpactController {
  private actor: RuleUpdateActor;
  private readonly ports: RuleUpdatePorts;
  private readonly state: RuleUpdateControllerState;
  private readonly listeners = new Set<() => void>();

  constructor(
    actor: RuleUpdateActor,
    ports: RuleUpdatePorts,
    initialRoute: RuleUpdateRouteState = readRuleUpdateRoute(),
  ) {
    this.actor = actor;
    this.ports = ports;
    this.state = {
      tab: initialRoute.tab,
      packId: initialRoute.packId,
      period: initialRoute.period,
      knowledgeAt: initialRoute.knowledgeAt,
      rationale: '',
      snapshot: null,
      journal: [],
      pendingAttemptKey: '',
      unknownOutcome: false,
      refusalKind: '',
      refusalMessage: '',
      loading: false,
      lastErrorStatus: 0,
    };
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private notify(): void {
    for (const listener of this.listeners) {
      listener();
    }
  }

  getState(): Readonly<RuleUpdateControllerState> {
    return { ...this.state };
  }

  canViewImpact(): boolean {
    return (
      this.actor.abilities.includes('tax.register.read') ||
      this.actor.abilities.includes('tax.regcontent.manage')
    );
  }

  canInstall(): boolean {
    return this.actor.abilities.includes('tax.regcontent.manage');
  }

  canPublish(): boolean {
    // Installer role never approves publication or extends license.
    return false;
  }

  installDisabledReason(): string {
    if (this.state.unknownOutcome) return RULE_IMPACT_MSG_UNKNOWN_OUTCOME;
    if (!this.canInstall()) return RULE_IMPACT_MSG_INSTALL_DENIED;
    if (!this.state.snapshot) return RULE_IMPACT_MSG_TARGET_DISAPPEARED;
    if (this.state.snapshot.offline) return RULE_IMPACT_MSG_OFFLINE;
    if (this.state.snapshot.channelExpired) return RULE_IMPACT_MSG_CHANNEL_EXPIRED;
    if (!this.state.snapshot.applicable) {
      return describeRuleRefusal(
        this.state.snapshot.refusalKind || 'expired_rule',
        this.state.snapshot.refusalDetail,
      );
    }
    if (!this.state.rationale.trim()) return RULE_IMPACT_MSG_MISSING_RATIONALE;
    return '';
  }

  setActor(next: RuleUpdateActor): void {
    const orgChanged = next.orgId !== this.actor.orgId;
    this.actor = next;
    if (orgChanged) {
      this.state.snapshot = null;
      this.state.journal = [];
      this.state.pendingAttemptKey = '';
      this.state.unknownOutcome = false;
      this.state.refusalKind = 'org_mismatch';
      this.state.refusalMessage = RULE_IMPACT_MSG_ORG_MISMATCH;
      this.notify();
      return;
    }
    if (!this.canViewImpact()) {
      this.state.snapshot = null;
      this.state.refusalKind = 'forbidden';
      this.state.refusalMessage = RULE_IMPACT_MSG_FORBIDDEN;
    } else if (this.state.refusalKind === 'forbidden') {
      this.state.refusalKind = '';
      this.state.refusalMessage = '';
    }
    this.notify();
  }

  setRationale(value: string): void {
    this.state.rationale = value;
    this.notify();
  }

  setTab(tab: RuleUpdateTab): void {
    this.state.tab = tab;
    writeRuleUpdateRoute({ tab }, 'push');
    this.notify();
  }

  applyRoute(route: RuleUpdateRouteState): void {
    this.state.tab = route.tab;
    if (route.packId && route.packId !== this.state.packId) {
      this.state.packId = route.packId;
    }
    if (route.period) this.state.period = route.period;
    if (route.knowledgeAt) this.state.knowledgeAt = route.knowledgeAt;
    this.notify();
  }

  async refreshImpact(params?: {
    packId?: string;
    period?: string;
    knowledgeAt?: string;
  }): Promise<void> {
    if (!this.canViewImpact()) {
      this.state.snapshot = null;
      this.state.refusalKind = 'forbidden';
      this.state.refusalMessage = RULE_IMPACT_MSG_FORBIDDEN;
      this.state.lastErrorStatus = 403;
      this.notify();
      return;
    }
    const packId = params?.packId ?? this.state.packId;
    const period = params?.period ?? this.state.period;
    const knowledgeAt = params?.knowledgeAt ?? this.state.knowledgeAt;
    this.state.packId = packId;
    this.state.period = period;
    this.state.knowledgeAt = knowledgeAt;
    this.state.loading = true;
    this.notify();
    try {
      const snap = await this.ports.loadImpact({
        orgId: this.actor.orgId,
        packId,
        period,
        knowledgeAt,
      });
      if (snap.orgId !== this.actor.orgId) {
        this.state.snapshot = null;
        this.state.refusalKind = 'org_mismatch';
        this.state.refusalMessage = RULE_IMPACT_MSG_ORG_MISMATCH;
        this.state.lastErrorStatus = 403;
        return;
      }
      if (packId && snap.packId !== packId) {
        // Never auto-substitute a disappeared version with another package.
        this.state.snapshot = null;
        this.state.refusalKind = 'target_disappeared';
        this.state.refusalMessage = RULE_IMPACT_MSG_TARGET_DISAPPEARED;
        this.state.lastErrorStatus = 404;
        return;
      }
      this.state.snapshot = snap;
      if (this.state.unknownOutcome) {
        this.state.refusalKind = 'unknown_outcome';
        this.state.refusalMessage = RULE_IMPACT_MSG_UNKNOWN_OUTCOME;
      } else {
        this.state.refusalKind = snap.refusalKind;
        this.state.refusalMessage = snap.refusalKind
          ? describeRuleRefusal(snap.refusalKind, snap.refusalDetail)
          : '';
      }
      this.state.lastErrorStatus = 0;
      writeRuleUpdateRoute(
        {
          tab: this.state.tab,
          packId: safeOpaqueRef(snap.packId),
          period: snap.reportingPeriod,
          knowledgeAt,
        },
        'replace',
      );
    } catch (err) {
      const kind = classifyRuleHttpError(err);
      const fallback =
        err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string'
          ? (err as { message: string }).message
          : '';
      this.state.snapshot = null;
      this.state.refusalKind = kind;
      this.state.refusalMessage = describeRuleRefusal(kind, fallback);
      this.state.lastErrorStatus =
        err && typeof err === 'object' && typeof (err as { status?: unknown }).status === 'number'
          ? (err as { status: number }).status
          : 0;
    } finally {
      this.state.loading = false;
      this.notify();
    }
  }

  async applySelected(attemptKey: string): Promise<RuleInstallJournalEntry | null> {
    const reason = this.installDisabledReason();
    if (reason) {
      this.state.refusalMessage = reason;
      if (!this.canInstall()) this.state.refusalKind = 'forbidden';
      else if (this.state.snapshot?.channelExpired) this.state.refusalKind = 'update_channel_expired';
      else if (this.state.snapshot?.offline) this.state.refusalKind = 'offline';
      else if (!this.state.rationale.trim()) this.state.refusalKind = 'missing_rationale';
      this.notify();
      return null;
    }
    const snap = this.state.snapshot;
    if (!snap) return null;
    this.state.pendingAttemptKey = attemptKey;
    this.state.loading = true;
    this.notify();
    try {
      const entry = await this.ports.applyBundle({
        orgId: this.actor.orgId,
        packId: snap.packId,
        idempotencyKey: attemptKey,
        rationale: this.state.rationale.trim(),
      });
      if (entry.orgId !== this.actor.orgId) {
        this.state.refusalKind = 'org_mismatch';
        this.state.refusalMessage = RULE_IMPACT_MSG_ORG_MISMATCH;
        this.state.unknownOutcome = false;
        return null;
      }
      this.state.unknownOutcome = false;
      this.state.refusalKind = '';
      this.state.refusalMessage = '';
      this.state.journal = [
        entry,
        ...this.state.journal.filter((row) => row.idempotencyKey !== entry.idempotencyKey),
      ];
      return entry;
    } catch (err) {
      const kind = classifyRuleHttpError(err);
      const fallback =
        err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string'
          ? (err as { message: string }).message
          : '';
      this.state.refusalKind = kind;
      this.state.refusalMessage = describeRuleRefusal(kind, fallback);
      if (kind === 'unknown_outcome') {
        this.state.unknownOutcome = true;
      }
      this.state.lastErrorStatus =
        err && typeof err === 'object' && typeof (err as { status?: unknown }).status === 'number'
          ? (err as { status: number }).status
          : 0;
      return null;
    } finally {
      this.state.loading = false;
      this.notify();
    }
  }

  async openJournal(idempotencyKey?: string): Promise<void> {
    this.setTab('journal');
    if (!this.canViewImpact()) {
      this.state.journal = [];
      this.state.refusalKind = 'forbidden';
      this.state.refusalMessage = RULE_IMPACT_MSG_FORBIDDEN;
      this.notify();
      return;
    }
    const lookupKey = idempotencyKey ?? (this.state.pendingAttemptKey || undefined);
    this.state.loading = true;
    this.notify();
    try {
      const rows = await this.ports.loadJournal({
        orgId: this.actor.orgId,
        ...(lookupKey ? { idempotencyKey: lookupKey } : {}),
      });
      if (rows.some((r) => r.orgId !== this.actor.orgId)) {
        this.state.journal = [];
        this.state.refusalKind = 'org_mismatch';
        this.state.refusalMessage = RULE_IMPACT_MSG_ORG_MISMATCH;
        return;
      }
      this.state.journal = rows;
      if (lookupKey && rows.some((r) => r.idempotencyKey === lookupKey)) {
        this.state.unknownOutcome = false;
        this.state.refusalKind = '';
        this.state.refusalMessage = '';
      }
    } catch (err) {
      const kind = classifyRuleHttpError(err);
      const fallback =
        err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string'
          ? (err as { message: string }).message
          : '';
      this.state.refusalKind = kind;
      this.state.refusalMessage = describeRuleRefusal(kind, fallback);
    } finally {
      this.state.loading = false;
      this.notify();
    }
  }
}
