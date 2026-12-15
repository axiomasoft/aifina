import {defineComponent, shallowRef, onUnmounted} from 'vue';
import {state} from '../state';
import { request } from '../shell/personaTransport';
import { validateUiSchemaCatalog, type UiSchemaV2 } from '../transport/apiClient';

type Operation = { key: string; path: string; write: boolean; example: object };
type Wizard = UiSchemaV2 & { operations: Record<string, Operation> };

export const MigrationWizardSlot = defineComponent(() => {
  const [schemaRef, setSchema] = state<Wizard|undefined>(undefined);
  const [stepRef, select] = state('');
  const [inputRef, edit] = state('');
  const [resultRef, show] = state('');
  const [busyRef, setBusy] = state(false);
  const retryKey = shallowRef('');


  {
    let active = true;
    request<Wizard>('ui/screens/migration.wizard').then(s => {
      validateUiSchemaCatalog(s);
      if (active) setSchema(s);
    }).catch(error => {
      if (active) show(String(error));
    });
    onUnmounted(() => { active = false; });
  }

  return () => {
    const schema = schemaRef.value;
    const step = stepRef.value;
    const input = inputRef.value;
    const result = resultRef.value;
    const busy = busyRef.value;
  const operation = schema?.operations[step];
  function selectStep(id: string) {
    select(id);
    edit(JSON.stringify(schema?.operations[id]?.example, null, 2));
    show('');
    retryKey.value = '';
  }

  async function submit() {
    if (!operation || busy) return;
    setBusy(true);
    try {
      const data: unknown = JSON.parse(input);
      if (!data || typeof data !== 'object' || Array.isArray(data)) {
        throw new Error('Expected a JSON object');
      }
      if (operation.write) retryKey.value ||= crypto.randomUUID();
      const response = await request<unknown>(operation.path, data, operation.write ? retryKey.value : undefined);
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
        <textarea rows={10} value={input} disabled={busy} onInput={event => {
          edit((event.target as HTMLTextAreaElement).value);
          retryKey.value = '';
        }}/>
      </label>
      <button disabled={busy}>{operation.write ? 'Submit' : 'Read'}</button>
    </form>}
    <pre aria-live="polite">{result}</pre>
  </section>;
  };
}, {props:[]});
