import { useEffect, useRef, useState } from 'react';
import { request } from '../shell/personaTransport';
import { validateUiSchemaCatalog, type UiSchemaV2 } from '../transport/apiClient';

type Operation = { key: string; path: string; write: boolean; example: object };
type Wizard = UiSchemaV2 & { operations: Record<string, Operation> };

export function MigrationWizardSlot() {
  const [schema, setSchema] = useState<Wizard>();
  const [step, select] = useState('');
  const [input, edit] = useState('');
  const [result, show] = useState('');
  const [busy, setBusy] = useState(false);
  const retryKey = useRef('');
  const operation = schema?.operations[step];

  useEffect(() => {
    let active = true;
    request<Wizard>('ui/screens/migration.wizard').then(s => {
      validateUiSchemaCatalog(s);
      if (active) setSchema(s);
    }).catch(error => {
      if (active) show(String(error));
    });
    return () => { active = false; };
  }, []);

  function selectStep(id: string) {
    select(id);
    edit(JSON.stringify(schema?.operations[id]?.example, null, 2));
    show('');
    retryKey.current = '';
  }

  async function submit() {
    if (!operation || busy) return;
    setBusy(true);
    try {
      const data: unknown = JSON.parse(input);
      if (!data || typeof data !== 'object' || Array.isArray(data)) {
        throw new Error('Expected a JSON object');
      }
      if (operation.write) retryKey.current ||= crypto.randomUUID();
      const response = await request<unknown>(operation.path, data, operation.write ? retryKey.current : undefined);
      show(JSON.stringify(response, null, 2));
    } catch (error) {
      show(String(error));
    } finally {
      setBusy(false);
    }
  }

  return <section>
    <h1>{schema?.title}</h1>
    <nav>{schema?.root.children?.map(node =>
      <button key={node.id} disabled={busy} onClick={() => selectStep(node.id)}>
        {node.title}
      </button>
    )}</nav>
    {operation && <form onSubmit={event => { event.preventDefault(); void submit(); }}>
      <label>Request JSON
        <textarea rows={10} value={input} disabled={busy} onChange={event => {
          edit(event.target.value);
          retryKey.current = '';
        }}/>
      </label>
      <button disabled={busy}>{operation.write ? 'Submit' : 'Read'}</button>
    </form>}
    <pre aria-live="polite">{result}</pre>
  </section>;
}
