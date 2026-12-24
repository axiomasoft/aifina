import { ref, shallowRef, type InjectionKey } from 'vue';

export type LookupOption = {
  readonly value: string;
  readonly label: string;
  readonly basis?: string;
};

export type LookupRequest = {
  readonly fieldId: string;
  readonly basisValue: string;
  readonly query: string;
  readonly version: number;
  readonly signal: AbortSignal;
};

export type LookupProvider = (req: LookupRequest) => Promise<readonly LookupOption[]>;

export type FormErrorItem = {
  readonly fieldId: string;
  readonly message: string;
  readonly rowId?: string;
};

export type LookupSessionState = {
  readonly fieldId: string;
  readonly basisValue: string;
  readonly query: string;
  readonly version: number;
  readonly loading: boolean;
  readonly options: readonly LookupOption[];
  readonly error: string;
  readonly triggerEl: HTMLElement | null;
};

export type BasisResetNotice = {
  readonly fieldId: string;
  readonly previousValue: string;
  readonly reason: string;
};

export type DisclosureOpener = () => void;

export const formContextKey: InjectionKey<FormInteractionController> = Symbol('af-form-interaction');

/**
 * Holds form draft values, lookup request versioning, cancellation, and
 * disclosure openers outside ephemeral child controls/panels so late replies
 * and layout changes never corrupt active selections.
 */
export class FormInteractionController {
  readonly values = ref<Record<string, string | boolean>>({});
  readonly activeLookup = shallowRef<LookupSessionState | null>(null);
  readonly resetNotices = ref<Record<string, BasisResetNotice>>({});
  private readonly versions = new Map<string, number>();
  private readonly basisCheckVersions = new Map<string, number>();
  private readonly pending = new Map<string, AbortController>();
  private readonly basisChecks = new Map<string, AbortController>();
  private readonly dependentMap = new Map<string, Set<string>>();
  private readonly fieldMeta = new Map<string, { bind: string; label: string }>();
  private readonly revealers = new Map<string, Set<DisclosureOpener>>();
  private readonly fieldElements = new Map<string, HTMLElement>();
  private readonly fieldEmitChange: (field: string, value: string | boolean) => void;
  private getLookup: () => LookupProvider | undefined;
  private disposed = false;

  constructor(
    getLookup: () => LookupProvider | undefined,
    emitChange: (field: string, value: string | boolean) => void,
  ) {
    this.getLookup = getLookup;
    this.fieldEmitChange = emitChange;
  }

  registerField(id: string, bind: string, label: string, dependsOn?: string): void {
    this.fieldMeta.set(id, { bind, label });
    if (dependsOn) {
      let deps = this.dependentMap.get(dependsOn);
      if (!deps) {
        deps = new Set();
        this.dependentMap.set(dependsOn, deps);
      }
      deps.add(id);
    }
  }

  unregisterField(id: string, dependsOn?: string): void {
    this.fieldMeta.delete(id);
    this.fieldElements.delete(id);
    if (dependsOn) {
      const deps = this.dependentMap.get(dependsOn);
      if (deps) {
        deps.delete(id);
        if (deps.size === 0) this.dependentMap.delete(dependsOn);
      }
    }
  }

  registerElement(id: string, el: HTMLElement | null): void {
    if (el) this.fieldElements.set(id, el);
    else this.fieldElements.delete(id);
  }

  registerRevealer(id: string, opener: DisclosureOpener): () => void {
    let set = this.revealers.get(id);
    if (!set) {
      set = new Set();
      this.revealers.set(id, set);
    }
    set.add(opener);
    return () => {
      set?.delete(opener);
      if (set && set.size === 0) this.revealers.delete(id);
    };
  }

  reveal(fieldId: string): void {
    this.revealers.get(fieldId)?.forEach((fn) => fn());
  }

  getElement(fieldId: string): HTMLElement | undefined {
    return this.fieldElements.get(fieldId);
  }

  seedValue(fieldId: string, value: string | boolean | undefined): void {
    if (value !== undefined && !(fieldId in this.values.value)) {
      this.values.value = { ...this.values.value, [fieldId]: value };
    }
  }

  valueOf(fieldId: string, fallback: string | boolean = ''): string | boolean {
    const val = this.values.value[fieldId];
    return val !== undefined ? val : fallback;
  }

  basisValueOf(dependsOn: string | undefined): string {
    if (!dependsOn) return '';
    const v = this.values.value[dependsOn];
    return typeof v === 'string' ? v : v === true ? 'true' : v === false ? 'false' : '';
  }

  private nextVersion(key: string): number {
    const next = (this.versions.get(key) ?? 0) + 1;
    this.versions.set(key, next);
    return next;
  }

  private nextBasisCheckVersion(fieldId: string): number {
    const next = (this.basisCheckVersions.get(fieldId) ?? 0) + 1;
    this.basisCheckVersions.set(fieldId, next);
    return next;
  }

  private versionKey(fieldId: string, basisValue: string): string {
    return `${fieldId}\u0000${basisValue}`;
  }

  private abortPending(fieldId: string): void {
    this.pending.get(fieldId)?.abort();
    this.pending.delete(fieldId);
  }

  private abortBasisCheck(fieldId: string): void {
    this.basisChecks.get(fieldId)?.abort();
    this.basisChecks.delete(fieldId);
  }

  setFieldValue(fieldId: string, bind: string, value: string | boolean, basisField?: string): void {
    const prev = this.values.value[fieldId];
    this.values.value = { ...this.values.value, [fieldId]: value };
    if (fieldId in this.resetNotices.value && value !== '') {
      const nextNotices = { ...this.resetNotices.value };
      delete nextNotices[fieldId];
      this.resetNotices.value = nextNotices;
    }
    this.fieldEmitChange(bind, value);
    // Notify any field depending on this fieldId or its bind name.
    if (prev !== value) {
      const deps = new Set<string>();
      this.dependentMap.get(fieldId)?.forEach((d) => deps.add(d));
      if (bind !== fieldId) {
        this.dependentMap.get(bind)?.forEach((d) => deps.add(d));
      }
      if (deps.size > 0) {
        const nextBasis = typeof value === 'string' ? value : String(value);
        for (const depId of deps) {
          this.handleBasisChanged(depId, nextBasis, basisField);
        }
      }
    }
  }

  private handleBasisChanged(depId: string, nextBasis: string, _unused?: string): void {
    // Fence any open lookup for the dependent field against the old basis.
    this.abortPending(depId);
    const active = this.activeLookup.value;
    if (active && active.fieldId === depId) {
      const newVersion = this.nextVersion(this.versionKey(depId, nextBasis));
      this.activeLookup.value = {
        ...active,
        basisValue: nextBasis,
        version: newVersion,
        loading: false,
        options: [],
        error: '',
      };
    }

    const currentDepVal = this.values.value[depId];
    if (typeof currentDepVal !== 'string' || !currentDepVal) return;

    const provider = this.getLookup();
    if (!provider) return;

    this.abortBasisCheck(depId);
    const checkVersion = this.nextBasisCheckVersion(depId);
    const controller = new AbortController();
    this.basisChecks.set(depId, controller);
    const requestVersion = this.nextVersion(this.versionKey(depId, nextBasis));

    void provider({
      fieldId: depId,
      basisValue: nextBasis,
      query: currentDepVal,
      version: requestVersion,
      signal: controller.signal,
    })
      .then((options) => {
        if (this.disposed || controller.signal.aborted) return;
        if (this.basisCheckVersions.get(depId) !== checkVersion) return;
        const stillSameVal = this.values.value[depId] === currentDepVal;
        if (!stillSameVal) return;
        const exists = options.some(
          (o) => o.value === currentDepVal && (o.basis === undefined || o.basis === nextBasis),
        );
        if (!exists) {
          const meta = this.fieldMeta.get(depId);
          const bind = meta?.bind ?? depId;
          const label = meta?.label ?? depId;
          this.values.value = { ...this.values.value, [depId]: '' };
          this.resetNotices.value = {
            ...this.resetNotices.value,
            [depId]: {
              fieldId: depId,
              previousValue: currentDepVal,
              reason: `Поле «${label}» сброшено: вариант «${currentDepVal}» недоступен для нового основания «${nextBasis || 'пусто'}».`,
            },
          };
          this.fieldEmitChange(bind, '');
        }
      })
      .catch(() => {
        if (this.disposed || controller.signal.aborted) return;
        if (this.basisCheckVersions.get(depId) !== checkVersion) return;
        // Network failure during validation must NOT wipe user fields.
        const meta = this.fieldMeta.get(depId);
        const label = meta?.label ?? depId;
        this.resetNotices.value = {
          ...this.resetNotices.value,
          [depId]: {
            fieldId: depId,
            previousValue: currentDepVal,
            reason: `Не удалось проверить доступность «${currentDepVal}» для поля «${label}». Значение сохранено, повторите выбор.`,
          },
        };
      })
      .finally(() => {
        if (this.basisChecks.get(depId) === controller) {
          this.basisChecks.delete(depId);
        }
      });
  }

  openLookup(
    fieldId: string,
    basisValue: string,
    initialQuery: string,
    triggerEl: HTMLElement | null,
  ): void {
    this.abortPending(fieldId);
    const active = this.activeLookup.value;
    if (active && active.fieldId !== fieldId) {
      this.abortPending(active.fieldId);
    }
    const version = this.nextVersion(this.versionKey(fieldId, basisValue));
    this.activeLookup.value = {
      fieldId,
      basisValue,
      query: initialQuery,
      version,
      loading: false,
      options: [],
      error: '',
      triggerEl,
    };
    if (this.getLookup()) {
      void this.runSearch(fieldId, basisValue, initialQuery);
    }
  }

  async runSearch(fieldId: string, basisValue: string, query: string): Promise<void> {
    const provider = this.getLookup();
    if (!provider) return;
    this.abortPending(fieldId);
    const vKey = this.versionKey(fieldId, basisValue);
    const version = this.nextVersion(vKey);
    const controller = new AbortController();
    this.pending.set(fieldId, controller);
    const current = this.activeLookup.value;
    if (current && current.fieldId === fieldId) {
      this.activeLookup.value = {
        ...current,
        basisValue,
        query,
        version,
        loading: true,
        error: '',
      };
    }
    try {
      const options = await provider({
        fieldId,
        basisValue,
        query,
        version,
        signal: controller.signal,
      });
      if (this.disposed || controller.signal.aborted) return;
      const latest = this.activeLookup.value;
      if (
        !latest ||
        latest.fieldId !== fieldId ||
        latest.basisValue !== basisValue ||
        latest.version !== version ||
        this.versions.get(vKey) !== version
      ) {
        return;
      }
      const filtered = options.filter((o) => o.basis === undefined || o.basis === basisValue);
      this.activeLookup.value = {
        ...latest,
        loading: false,
        options: filtered,
        error: '',
      };
    } catch {
      if (this.disposed || controller.signal.aborted) return;
      const latest = this.activeLookup.value;
      if (
        !latest ||
        latest.fieldId !== fieldId ||
        latest.basisValue !== basisValue ||
        latest.version !== version
      ) {
        return;
      }
      this.activeLookup.value = {
        ...latest,
        loading: false,
        options: [],
        error: 'Не удалось выполнить поиск. Повторите запрос; остальные поля сохранены.',
      };
    } finally {
      if (this.pending.get(fieldId) === controller) {
        this.pending.delete(fieldId);
      }
    }
  }

  selectLookupOption(fieldId: string, option: LookupOption): HTMLElement | null {
    const active = this.activeLookup.value;
    if (!active || active.fieldId !== fieldId) return null;
    if (option.basis !== undefined && option.basis !== active.basisValue) return null;
    const triggerEl = active.triggerEl;
    const meta = this.fieldMeta.get(fieldId);
    const bind = meta?.bind ?? fieldId;
    this.abortPending(fieldId);
    this.nextVersion(this.versionKey(fieldId, active.basisValue));
    this.activeLookup.value = null;
    this.setFieldValue(fieldId, bind, option.value);
    return triggerEl;
  }

  cancelLookup(fieldId?: string): HTMLElement | null {
    const active = this.activeLookup.value;
    if (!active) return null;
    if (fieldId && active.fieldId !== fieldId) return null;
    const triggerEl = active.triggerEl;
    this.abortPending(active.fieldId);
    this.nextVersion(this.versionKey(active.fieldId, active.basisValue));
    this.activeLookup.value = null;
    return triggerEl;
  }

  clearResetNotice(fieldId: string): void {
    if (!(fieldId in this.resetNotices.value)) return;
    const copy = { ...this.resetNotices.value };
    delete copy[fieldId];
    this.resetNotices.value = copy;
  }

  dispose(): void {
    this.disposed = true;
    this.pending.forEach((c) => c.abort());
    this.pending.clear();
    this.basisChecks.forEach((c) => c.abort());
    this.basisChecks.clear();
    this.activeLookup.value = null;
    this.revealers.clear();
    this.fieldElements.clear();
    this.dependentMap.clear();
    this.fieldMeta.clear();
  }
}
