/**
 * Single re-resolution guard for Favorites, Recents, and saved deep links (`L78b` / `Z244`).
 *
 * - One rule (`resolveTarget` / `openTarget`) governs Favorites, Recents, and saved links
 *   identically before any target label is rendered.
 * - References are partitioned by `(actorId, orgId, role)` and never show cached labels
 *   prior to live resolution returning `allowed: true` in the current scope & epoch.
 * - Zero substitution by document number across organizations or after revocation.
 * - Does not mutate server preference storage.
 */
import { readPermissionsVersion } from './accessGuard';
import { safeSupportRef } from './localHelp';
import { PersonaProblem, type Page, type PersonaTransport } from './personaTransport';

export type SavedTargetKind = 'favorite' | 'recent' | 'deep_link';

export type SavedTargetStatus =
  | 'idle'
  | 'resolving'
  | 'resolved'
  | 'denied'
  | 'unconfigured'
  | 'error';

export type SavedTargetScope = {
  readonly actorId: string;
  readonly orgId: string;
  readonly role: string;
  readonly permissionsVersion: string;
};

export type SavedTargetRef = {
  readonly targetId: string;
  readonly routeKey: string;
  readonly scope: SavedTargetScope;
  readonly docNumber?: string;
  readonly version?: number;
  /** Held internally for identification only; never rendered before live resolution. */
  readonly cachedLabel?: string;
};

export type SavedTargetResolution = {
  readonly allowed: boolean;
  readonly orgId: string;
  readonly targetId: string;
  readonly permissionsVersion: string;
  readonly resolvedLabel: string;
  readonly resolvedVersion: number;
  readonly routeKey: string;
  readonly reason: string;
  readonly supportRef?: string;
  readonly page?: Page;
};

export type SavedTargetResolverFn = (params: {
  readonly scope: SavedTargetScope;
  readonly targetId: string;
  readonly routeKey: string;
  readonly via: SavedTargetKind;
  readonly signal: AbortSignal;
}) => Promise<SavedTargetResolution>;

export const SAVED_TARGET_UNCONFIGURED_MSG =
  'Источник проверки сохранённых целей не подключён. Переход закрыт без подстановки.';
export const SAVED_TARGET_DENIED_MSG =
  'Сохранённая цель недоступна или отозвана. Подпись скрыта; подмена по номеру запрещена.';
export const SAVED_TARGET_ERROR_MSG =
  'Не удалось проверить доступ к сохранённой цели. Закрытые данные скрыты.';
export const SAVED_TARGET_DIRTY_LEAVE_MSG =
  'Есть незавершённый ввод. Отмените смену, чтобы сохранить черновик, или подтвердите переход.';
export const SAVED_TARGET_UNVERIFIED_LABEL = 'Требуется проверка доступа';
export const SAVED_TARGET_FOREIGN_LABEL = 'Недоступно';

export function savedTargetPartitionKey(scope: SavedTargetScope): string {
  return `${scope.actorId}|${scope.orgId}|${scope.role}`;
}

export function formatDraftLabel(number: string | undefined, targetId: string): string {
  const num = (number ?? '').trim();
  return num ? `Документ №${num}` : targetId;
}

/**
 * Resolves a document target through the real `GET /api/v1/ui/screens/{screenKey}?after=={id}`
 * endpoint. Strictly requires exact `d.id === targetId` and matching org/permissionsVersion.
 * Never substitutes by document number.
 */
export async function resolveDraftTargetViaScreen(
  api: Pick<PersonaTransport, 'screen'>,
  screenKey: string,
  scope: SavedTargetScope,
  targetId: string,
  signal: AbortSignal,
): Promise<SavedTargetResolution> {
  if (!screenKey || !targetId || !scope.orgId) {
    return {
      allowed: false,
      orgId: scope.orgId,
      targetId,
      permissionsVersion: scope.permissionsVersion,
      resolvedLabel: '',
      resolvedVersion: 0,
      routeKey: screenKey,
      reason: 'invalid_target',
    };
  }
  try {
    const res = await api.screen(screenKey, `=${targetId}`, signal);
    const resOrg = (res.orgId ?? '').trim();
    if (resOrg && resOrg !== scope.orgId) {
      return {
        allowed: false,
        orgId: resOrg,
        targetId,
        permissionsVersion: readPermissionsVersion(res),
        resolvedLabel: '',
        resolvedVersion: 0,
        routeKey: screenKey,
        reason: 'org_mismatch',
      };
    }
    const resPerms = readPermissionsVersion(res);
    if (scope.permissionsVersion && resPerms && resPerms !== scope.permissionsVersion) {
      return {
        allowed: false,
        orgId: scope.orgId,
        targetId,
        permissionsVersion: resPerms,
        resolvedLabel: '',
        resolvedVersion: 0,
        routeKey: screenKey,
        reason: 'permissions_version_changed',
      };
    }
    // Exact ID match only — never fall back to positional drafts[0] or matching docNumber.
    const matched = res.drafts?.find((d) => d.id === targetId);
    if (!matched) {
      return {
        allowed: false,
        orgId: scope.orgId,
        targetId,
        permissionsVersion: resPerms || scope.permissionsVersion,
        resolvedLabel: '',
        resolvedVersion: 0,
        routeKey: screenKey,
        reason: 'not_found_no_substitution',
      };
    }
    if (matched.orgId && matched.orgId !== scope.orgId) {
      return {
        allowed: false,
        orgId: matched.orgId,
        targetId,
        permissionsVersion: resPerms || scope.permissionsVersion,
        resolvedLabel: '',
        resolvedVersion: 0,
        routeKey: screenKey,
        reason: 'org_mismatch',
      };
    }
    return {
      allowed: true,
      orgId: scope.orgId,
      targetId: matched.id,
      permissionsVersion: resPerms || scope.permissionsVersion,
      resolvedLabel: formatDraftLabel(matched.number, matched.id),
      resolvedVersion: matched.revision,
      routeKey: screenKey,
      reason: 'ok',
      page: res,
    };
  } catch (e) {
    if (signal.aborted || (e instanceof DOMException && e.name === 'AbortError')) {
      throw e;
    }
    if (e instanceof PersonaProblem) {
      const support = safeSupportRef(e.requestId);
      if (e.status === 401 || e.status === 403 || e.status === 404 || e.code.includes('auth.')) {
        return {
          allowed: false,
          orgId: scope.orgId,
          targetId,
          permissionsVersion: scope.permissionsVersion,
          resolvedLabel: '',
          resolvedVersion: 0,
          routeKey: screenKey,
          reason: e.code || `http_${e.status}`,
          ...(support ? { supportRef: support } : {}),
        };
      }
      return {
        allowed: false,
        orgId: scope.orgId,
        targetId,
        permissionsVersion: scope.permissionsVersion,
        resolvedLabel: '',
        resolvedVersion: 0,
        routeKey: screenKey,
        reason: e.code || 'transport_error',
        ...(support ? { supportRef: support } : {}),
      };
    }
    return {
      allowed: false,
      orgId: scope.orgId,
      targetId,
      permissionsVersion: scope.permissionsVersion,
      resolvedLabel: '',
      resolvedVersion: 0,
      routeKey: screenKey,
      reason: 'transport_error',
    };
  }
}

export class SavedTargetController {
  private epoch = 0;
  private reqSeq = 0;
  private activeAbort: AbortController | null = null;
  private scope: SavedTargetScope = {
    actorId: '',
    orgId: '',
    role: '',
    permissionsVersion: '',
  };
  private readonly favoritesByPartition = new Map<string, SavedTargetRef[]>();
  private readonly recentsByPartition = new Map<string, SavedTargetRef[]>();
  private readonly resolvedByKey = new Map<string, SavedTargetResolution>();

  status: SavedTargetStatus = 'idle';
  lastVia: SavedTargetKind | null = null;
  activeTarget: SavedTargetResolution | null = null;
  notice = '';
  supportRef = '';
  dirtyInputPendingLeave = false;
  revision = 0;

  private bump(): void {
    this.revision++;
  }

  private itemKey(partition: string, targetId: string): string {
    return `${partition}|${targetId}`;
  }

  get currentScope(): SavedTargetScope {
    return this.scope;
  }

  get currentFavorites(): readonly SavedTargetRef[] {
    const key = savedTargetPartitionKey(this.scope);
    return key === '||' ? [] : (this.favoritesByPartition.get(key) ?? []);
  }

  get currentRecents(): readonly SavedTargetRef[] {
    const key = savedTargetPartitionKey(this.scope);
    return key === '||' ? [] : (this.recentsByPartition.get(key) ?? []);
  }

  /** Never leaks `cachedLabel` prior to live resolution in the current scope & epoch. */
  safeDisplayLabel(ref: SavedTargetRef): string {
    const curPartition = savedTargetPartitionKey(this.scope);
    if (savedTargetPartitionKey(ref.scope) !== curPartition) {
      return SAVED_TARGET_FOREIGN_LABEL;
    }
    const res = this.resolvedByKey.get(this.itemKey(curPartition, ref.targetId));
    if (
      !res ||
      !res.allowed ||
      res.orgId !== this.scope.orgId ||
      res.targetId !== ref.targetId ||
      (res.permissionsVersion &&
        this.scope.permissionsVersion &&
        res.permissionsVersion !== this.scope.permissionsVersion)
    ) {
      return SAVED_TARGET_UNVERIFIED_LABEL;
    }
    return res.resolvedLabel || ref.targetId;
  }

  isFavorite(targetId: string): boolean {
    const key = savedTargetPartitionKey(this.scope);
    const list = this.favoritesByPartition.get(key);
    return Boolean(list?.some((r) => r.targetId === targetId));
  }

  syncScope(next: SavedTargetScope, clearResolvedLabels = true): void {
    const prevPartition = savedTargetPartitionKey(this.scope);
    const nextPartition = savedTargetPartitionKey(next);
    const permsChanged =
      Boolean(this.scope.permissionsVersion) &&
      Boolean(next.permissionsVersion) &&
      this.scope.permissionsVersion !== next.permissionsVersion;
    const changed = prevPartition !== nextPartition || permsChanged;
    if (changed) {
      this.epoch++;
      this.reqSeq++;
      this.activeAbort?.abort();
      this.activeAbort = null;
      this.activeTarget = null;
      this.status = 'idle';
      this.lastVia = null;
      this.notice = '';
      this.supportRef = '';
      this.dirtyInputPendingLeave = false;
      if (clearResolvedLabels) {
        this.resolvedByKey.clear();
      }
      this.bump();
    }
    this.scope = { ...next };
  }

  clearResolved(clearNotice = false): void {
    this.epoch++;
    this.reqSeq++;
    this.activeAbort?.abort();
    this.activeAbort = null;
    this.resolvedByKey.clear();
    this.activeTarget = null;
    this.status = 'idle';
    this.lastVia = null;
    this.dirtyInputPendingLeave = false;
    if (clearNotice) {
      this.notice = '';
      this.supportRef = '';
    }
    this.bump();
  }

  /** Marks an active target as verified in the current scope (e.g. when already opened live). */
  markVerifiedFromLivePage(ref: {
    targetId: string;
    routeKey: string;
    number?: string;
    version?: number;
  }): void {
    if (!this.scope.orgId || !ref.targetId) return;
    const curPartition = savedTargetPartitionKey(this.scope);
    this.resolvedByKey.set(this.itemKey(curPartition, ref.targetId), {
      allowed: true,
      orgId: this.scope.orgId,
      targetId: ref.targetId,
      permissionsVersion: this.scope.permissionsVersion,
      resolvedLabel: formatDraftLabel(ref.number, ref.targetId),
      resolvedVersion: ref.version ?? 0,
      routeKey: ref.routeKey,
      reason: 'ok',
    });
    this.bump();
  }

  addFavorite(target: {
    targetId: string;
    routeKey: string;
    docNumber?: string;
    version?: number;
    cachedLabel?: string;
  }): void {
    if (!this.scope.orgId || !target.targetId) return;
    const key = savedTargetPartitionKey(this.scope);
    const list = [...(this.favoritesByPartition.get(key) ?? [])].filter(
      (r) => r.targetId !== target.targetId,
    );
    list.unshift({
      targetId: target.targetId,
      routeKey: target.routeKey,
      scope: { ...this.scope },
      ...(target.docNumber ? { docNumber: target.docNumber } : {}),
      ...(target.version !== undefined ? { version: target.version } : {}),
      ...(target.cachedLabel ? { cachedLabel: target.cachedLabel } : {}),
    });
    this.favoritesByPartition.set(key, list);
    this.bump();
  }

  removeFavorite(targetId: string): void {
    const key = savedTargetPartitionKey(this.scope);
    const prev = this.favoritesByPartition.get(key);
    if (!prev) return;
    this.favoritesByPartition.set(
      key,
      prev.filter((r) => r.targetId !== targetId),
    );
    this.resolvedByKey.delete(this.itemKey(key, targetId));
    if (this.activeTarget?.targetId === targetId) {
      this.activeTarget = null;
      this.status = 'idle';
    }
    this.bump();
  }

  recordRecent(target: {
    targetId: string;
    routeKey: string;
    docNumber?: string;
    version?: number;
    cachedLabel?: string;
  }): void {
    if (!this.scope.orgId || !target.targetId) return;
    const key = savedTargetPartitionKey(this.scope);
    const list = [...(this.recentsByPartition.get(key) ?? [])].filter(
      (r) => r.targetId !== target.targetId,
    );
    list.unshift({
      targetId: target.targetId,
      routeKey: target.routeKey,
      scope: { ...this.scope },
      ...(target.docNumber ? { docNumber: target.docNumber } : {}),
      ...(target.version !== undefined ? { version: target.version } : {}),
      ...(target.cachedLabel ? { cachedLabel: target.cachedLabel } : {}),
    });
    this.recentsByPartition.set(key, list.slice(0, 12));
    this.bump();
  }

  /** Cancels navigation when unsaved input is present, keeping the current draft intact. */
  requestLeaveWithGuard(hasDirtyInput: boolean): boolean {
    if (hasDirtyInput) {
      this.dirtyInputPendingLeave = true;
      this.notice = SAVED_TARGET_DIRTY_LEAVE_MSG;
      this.bump();
      return false;
    }
    this.dirtyInputPendingLeave = false;
    return true;
  }

  cancelPendingLeave(): void {
    this.dirtyInputPendingLeave = false;
    if (this.notice === SAVED_TARGET_DIRTY_LEAVE_MSG) {
      this.notice = '';
    }
    this.bump();
  }

  /**
   * Single re-resolution entry point for Favorites, Recents, and saved deep links.
   * Rejects cross-partition references, unconfigured resolvers, org/perms mismatches,
   * and stale late responses without ever substituting by document number.
   */
  async openTarget(
    targetId: string,
    routeKey: string,
    via: SavedTargetKind,
    resolver: SavedTargetResolverFn | null,
    opts?: { readonly refScope?: SavedTargetScope; readonly outerSignal?: AbortSignal },
  ): Promise<SavedTargetResolution | null> {
    this.lastVia = via;
    this.supportRef = '';

    // Reject cross-partition favorite/recent references immediately without calling backend.
    if (
      opts?.refScope &&
      savedTargetPartitionKey(opts.refScope) !== savedTargetPartitionKey(this.scope)
    ) {
      this.activeTarget = null;
      this.status = 'denied';
      this.notice = SAVED_TARGET_DENIED_MSG;
      this.bump();
      return null;
    }

    if (!resolver) {
      this.activeTarget = null;
      this.status = 'unconfigured';
      this.notice = SAVED_TARGET_UNCONFIGURED_MSG;
      this.bump();
      return null;
    }

    this.activeAbort?.abort();
    const ctrl = new AbortController();
    this.activeAbort = ctrl;
    const signal = opts?.outerSignal
      ? AbortSignal.any([opts.outerSignal, ctrl.signal])
      : ctrl.signal;

    const myEpoch = this.epoch;
    const mySeq = ++this.reqSeq;
    const myScope: SavedTargetScope = { ...this.scope };
    const myPartition = savedTargetPartitionKey(myScope);
    const key = this.itemKey(myPartition, targetId);

    this.status = 'resolving';
    this.activeTarget = null;
    this.notice = '';
    this.bump();

    try {
      const res = await resolver({
        scope: myScope,
        targetId,
        routeKey,
        via,
        signal,
      });
      if (
        signal.aborted ||
        myEpoch !== this.epoch ||
        mySeq !== this.reqSeq ||
        myPartition !== savedTargetPartitionKey(this.scope)
      ) {
        return null;
      }

      const validMatch =
        res.allowed &&
        res.orgId === myScope.orgId &&
        res.targetId === targetId &&
        (!myScope.permissionsVersion ||
          !res.permissionsVersion ||
          res.permissionsVersion === myScope.permissionsVersion);

      if (!validMatch) {
        this.resolvedByKey.delete(key);
        this.activeTarget = null;
        this.status = res.reason === 'transport_error' ? 'error' : 'denied';
        this.supportRef = safeSupportRef(res.supportRef);
        this.notice =
          this.status === 'error' ? SAVED_TARGET_ERROR_MSG : SAVED_TARGET_DENIED_MSG;
        this.bump();
        return null;
      }

      this.resolvedByKey.set(key, res);
      this.activeTarget = res;
      this.status = 'resolved';
      this.notice = '';
      this.supportRef = '';
      this.dirtyInputPendingLeave = false;
      this.bump();
      return res;
    } catch (e) {
      if (
        signal.aborted ||
        (e instanceof DOMException && e.name === 'AbortError') ||
        myEpoch !== this.epoch ||
        mySeq !== this.reqSeq ||
        myPartition !== savedTargetPartitionKey(this.scope)
      ) {
        return null;
      }
      this.resolvedByKey.delete(key);
      this.activeTarget = null;
      this.status = 'error';
      this.notice = SAVED_TARGET_ERROR_MSG;
      this.bump();
      return null;
    } finally {
      if (this.activeAbort === ctrl) {
        this.activeAbort = null;
      }
    }
  }
}
