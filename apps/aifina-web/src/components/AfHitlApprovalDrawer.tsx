import {useEffect, useRef, useState} from 'react';
import {ordered} from '../grid/gridTransport';
import {parseMoneyDto} from '../transport/apiClient';
import {fetchWithTimeout} from '../transport/http';

const tool = 'aifina_edo_post_primary_doc';
type Handoff = {
  requestState: string;
  arguments: Record<string, unknown>;
  proposal: {targetId: string; preview: {before: unknown; after: unknown}};
  journal: unknown;
};

export function AfHitlApprovalDrawer() {
  const [handoff, setHandoff] = useState<Handoff>();
  const [account, setAccount] = useState('');
  const [proof, setProof] = useState('');
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<{action: string; challenge: string}>();
  const pending = useRef<AbortController | null>(null);
  const prepared = useRef<HTMLTextAreaElement>(null);
  useEffect(() => () => pending.current?.abort(), []);

  function open(raw: string) {
    if (pending.current) return;
    setHandoff(undefined);
    setReview(undefined);
    setProof('');
    try {
      const value = JSON.parse(raw) as Handoff;
      parseMoneyDto(value.proposal.preview.before);
      parseMoneyDto(value.proposal.preview.after);
      if (typeof value.requestState !== 'string' || !value.requestState ||
          typeof value.proposal.targetId !== 'string' ||
          typeof value.arguments.cost_account !== 'string') throw Error();
      setHandoff(value);
      setAccount(value.arguments.cost_account);
      setMessage('');
    } catch {
      setMessage('A prepared result is required.');
    }
  }

  async function send(action: string) {
    if (!handoff || pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setMessage('');
    setProof('');
    try {
      const confirmation = {
        requestState: handoff.requestState, action,
        ...(action === 'edit_and_commit' ? {costAccount: account} : {}),
        ...(review?.action === action && proof ? {proofToken: proof} : {}),
      };
      const token = sessionStorage.getItem('aifina.bearer');
      const response = await fetchWithTimeout('/mcp/v1', {
        method: 'POST', credentials: 'same-origin', signal: controller.signal,
        headers: {
          'Content-Type': 'application/json', 'MCP-Protocol-Version': '2026-07-28',
          'MCP-Method': 'tools/call', 'MCP-Name': tool,
          ...(token ? {Authorization: 'Bearer ' + token} : {}),
        },
        body: JSON.stringify(ordered({
          jsonrpc: '2.0', id: crypto.randomUUID(), method: 'tools/call',
          params: {name: tool, arguments: handoff.arguments, _meta: {confirmation}},
        })),
      });
      const {result} = await response.json() as {
        result: {resultType: string; challenge?: unknown; journal?: unknown};
      };
      if (controller.signal.aborted) return;
      if (result.resultType === 'completed') {
        setMessage(action === 'reject' ? 'Rejected' : 'Committed');
        setHandoff(undefined);
        setReview(undefined);
        if (prepared.current) prepared.current.value = '';
      } else if (result.resultType === 'input_required' &&
                 typeof result.challenge === 'string' && result.challenge) {
        setReview({action, challenge: result.challenge});
        setHandoff({...handoff, journal: result.journal});
      } else {
        throw Error();
      }
    } catch {
      if (!controller.signal.aborted) setMessage('Confirmation failed.');
    } finally {
      pending.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  const amount = (raw: unknown) => {
    const m = parseMoneyDto(raw);
    return m.minor + ' ' + m.currency;
  };
  return <section aria-label="Review proposed change">
    <label>Prepared result<textarea ref={prepared} disabled={busy} onChange={e => open(e.target.value)}/></label>
    {handoff && <fieldset disabled={busy}><legend>{handoff.proposal.targetId}</legend>
      <p>Current amount, minor units {amount(handoff.proposal.preview.before)}</p>
      <p>Proposed amount, minor units {amount(handoff.proposal.preview.after)}</p>
      <pre>{JSON.stringify(handoff.journal, null, 2)}</pre>
      <label>Expense account<input value={account} onChange={e => {
        setAccount(e.target.value); setReview(undefined); setProof('');
      }}/></label>
      {review && <><p>Step-up challenge <code>{review.challenge}</code></p>
        <label>Verified proof token<input type="password" value={proof} onChange={e => setProof(e.target.value)}/></label></>}
      {(['approve', 'edit_and_commit', 'reject'] as const).map(action =>
        <button key={action} onClick={() => void send(action)}>
          {action === 'edit_and_commit' ? 'Approve edited account' : action === 'reject' ? 'Reject' : 'Approve'}
        </button>)}
    </fieldset>}<p role="status">{message}</p></section>;
}
