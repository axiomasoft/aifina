import type { JSX } from 'react';
import { applyBrandTokens, resetBrandTokens } from './theme/applyBrandTokens';
import {
  formatMoneyDto,
  parseMoneyDto,
  parsePrefixedUlid,
  validateUiSchemaCatalog,
  type UiNodeBase,
  type UiSchemaV2,
} from './transport/apiClient';

const BOOTSTRAP_SCHEMA: UiSchemaV2 = {
  schemaVersion: 'aifina.ui/v2',
  schemaId: 'ledger.manual_memo',
  revisionId: parsePrefixedUlid('cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0'),
  title: 'AiFina 2.0 Managed Forms Web Shell',
  entityRef: 'ledger.manual_memo',
  brandOklch: ['0.62', '0.14', '245'],
  root: {
    id: 'page_root',
    component: 'AfPage',
    children: [
      {
        id: 'main_form',
        component: 'AfForm',
        children: [
          {
            id: 'amount_field',
            component: 'AfField',
            label: 'Amount',
          },
        ],
      },
    ],
  },
};

validateUiSchemaCatalog(BOOTSTRAP_SCHEMA);

function renderUiNode(node: UiNodeBase): JSX.Element {
  return (
    <div key={node.id} data-af-component={node.component} data-af-node-id={node.id}>
      {node.title !== undefined ? <h2>{node.title}</h2> : null}
      {node.label !== undefined ? <span>{node.label}</span> : null}
      {(node.children ?? []).map(renderUiNode)}
    </div>
  );
}

export interface AppBrandContext {
  readonly partnerFirmId: string | null;
  readonly orgId: string | null;
  readonly dtcgBrandTokensJcs: string | null;
  readonly mode?: 'light' | 'dark';
}

export function App(props?: { readonly brandContext?: AppBrandContext }): JSX.Element {
  const sampleAmount = parseMoneyDto({ minor: '1250050', currency: 'RUB' });
  const ctx = props?.brandContext;
  const brand =
    ctx !== undefined && ctx.dtcgBrandTokensJcs !== null
      ? applyBrandTokens({
          dtcgBrandTokensJcs: ctx.dtcgBrandTokensJcs,
          activePartnerFirmId: ctx.partnerFirmId,
          activeOrgId: ctx.orgId,
          mode: ctx.mode ?? 'light',
        })
      : resetBrandTokens('light');
  return (
    <main data-af-red-storno={brand.redStorno} data-af-brand-accent={brand.accent}>
      <h1>{BOOTSTRAP_SCHEMA.title}</h1>
      <p data-testid="money-preview">{formatMoneyDto(sampleAmount)}</p>
      {renderUiNode(BOOTSTRAP_SCHEMA.root)}
    </main>
  );
}

export default App;
