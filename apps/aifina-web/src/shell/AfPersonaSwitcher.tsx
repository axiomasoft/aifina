import {defineComponent, shallowRef, watch} from 'vue';
import {state} from '../state';
import {bff} from '../transport/bffClient';
import { HttpProblem } from '../transport/http';

export type UiDensity = 'comfortable' | 'compact';

export type ServerPersonaDescriptor = Readonly<{
  personaId: string;
  displayTitle: string;
  density: UiDensity;
  rowHeightPx: number;
  navRailLimit: number;
  navSections: ReadonlyArray<string>;
  keyboardFirst: boolean;
  hideGlDebitCredit: boolean;
  readSensitive: boolean;
  catalogMerkleRoot?: string;
}>;

export type ActivatePersonaResponse = Readonly<{
  activePersona: string;
  readSensitive: boolean;
  catalogMerkleRoot: string;
  descriptor: ServerPersonaDescriptor;
}>;

export type AfPersonaSwitcherProps = Readonly<{
  active: ServerPersonaDescriptor;
  available: ReadonlyArray<ServerPersonaDescriptor>;
  onActivated: (next: ActivatePersonaResponse) => void;
  apiBaseUrl?: string;
  authHeader?: string;
}>;

/**
 * Thin Vue persona switcher (`0%` business/authz logic; renders server descriptors only).
 */
export const AfPersonaSwitcher = defineComponent((props: AfPersonaSwitcherProps) => {
  const [busyRef, setBusy] = state<boolean>(false);
  const [errorMsgRef, setErrorMsg] = state<string | null>(null);

  const pending = shallowRef<AbortController | null>(null);
  watch(() => [props.apiBaseUrl, props.authHeader, props.active.personaId], (_,__,cleanup) => {
    setBusy(false);
    setErrorMsg(null);
    cleanup(() => {
      pending.value?.abort();
      pending.value = null;
    });
  });

  return () => {
    const busy = busyRef.value;
    const errorMsg = errorMsgRef.value;
  const visibleSections = props.active.navSections.slice(0, props.active.navRailLimit);

  async function handleSelect(targetPersona: string): Promise<void> {
    if (targetPersona === props.active.personaId || pending.value || busy) {
      return;
    }
    const controller = new AbortController();
    pending.value = controller;
    setBusy(true);
    setErrorMsg(null);
    try {
      const base = props.apiBaseUrl ?? '';
      const headers: Record<string, string> = {
        'Content-Type': 'application/json',
        'Idempotency-Key': `persona-switch-${targetPersona}-${Date.now()}`,
      };
      if (props.authHeader !== undefined && props.authHeader.length > 0) {
        headers['Authorization'] = props.authHeader;
      }
      const res = await bff.request(`${base}/api/v1/personas/activate`, {
        method: 'POST', signal: controller.signal,
        headers,
        body: JSON.stringify({ targetPersona }),
      });
      const body = (await res.json()) as { readonly data?: ActivatePersonaResponse };
      if (!controller.signal.aborted && body.data !== undefined) {
        props.onActivated(body.data);
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        setErrorMsg(error instanceof HttpProblem ? error.message : 'Network error switching persona');
      }
    } finally {
      if (pending.value === controller) {
        pending.value = null;
        setBusy(false);
      }
    }
  }

  return (
    <section
      data-testid="af-persona-switcher"
      data-af-density={props.active.density}
      data-af-row-height-px={String(props.active.rowHeightPx)}
      style={{ ['--af-row-height' as string]: `${props.active.rowHeightPx}px` }}
    >
      <label for="af-persona-select">Active Persona</label>
      <select
        id="af-persona-select"
        disabled={busy}
        value={props.active.personaId}
        onChange={(ev) => {
          void handleSelect((ev.currentTarget as HTMLSelectElement).value);
        }}
      >
        {props.available.map((item) => (
          <option key={item.personaId} value={item.personaId}>
            {item.displayTitle}
          </option>
        ))}
      </select>
      <nav aria-label="Persona Navigation">
        {visibleSections.map((sec) => (
          <span key={sec} data-af-nav-item={sec}>
            {sec}
          </span>
        ))}
      </nav>
      {errorMsg !== null ? <p role="alert">{errorMsg}</p> : null}
    </section>
  );
  };
}, {props:['active','available','onActivated','apiBaseUrl','authHeader']});
