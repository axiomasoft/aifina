import { useState, type JSX } from 'react';
import { fetchWithTimeout } from '../transport/http';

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
 * Thin React 19 persona switcher (`0%` business/authz logic; renders server descriptors only).
 */
export function AfPersonaSwitcher(props: AfPersonaSwitcherProps): JSX.Element {
  const [busy, setBusy] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const visibleSections = props.active.navSections.slice(0, props.active.navRailLimit);

  async function handleSelect(targetPersona: string): Promise<void> {
    if (targetPersona === props.active.personaId || busy) {
      return;
    }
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
      const res = await fetchWithTimeout(`${base}/api/v1/personas/activate`, {
        method: 'POST',
        headers,
        body: JSON.stringify({ targetPersona }),
      });
      if (!res.ok) {
        setErrorMsg(`Switch rejected (${res.status})`);
        return;
      }
      const body = (await res.json()) as { readonly data?: ActivatePersonaResponse };
      if (body.data !== undefined) {
        props.onActivated(body.data);
      }
    } catch {
      setErrorMsg('Network error switching persona');
    } finally {
      setBusy(false);
    }
  }

  return (
    <section
      data-testid="af-persona-switcher"
      data-af-density={props.active.density}
      data-af-row-height-px={String(props.active.rowHeightPx)}
      style={{ ['--af-row-height' as string]: `${props.active.rowHeightPx}px` }}
    >
      <label htmlFor="af-persona-select">Active Persona</label>
      <select
        id="af-persona-select"
        disabled={busy}
        value={props.active.personaId}
        onChange={(ev) => {
          void handleSelect(ev.currentTarget.value);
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
}
