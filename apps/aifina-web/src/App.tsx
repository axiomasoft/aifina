import type { JSX } from 'react';
import { applyBrandTokens, resetBrandTokens } from './theme/applyBrandTokens';
import {
  formatMoneyDto,
  parseMoneyDto,
  parsePrefixedUlid,
  type UiSchemaV2,
} from './transport/apiClient';

import schemaJson from '../../../crates/aifina-rs/crates/aifina-studio/src/adapters/account_card.json';
import {AfFormRenderer} from './ui-schema/AfFormRenderer';
import {apiTransport, type Filters,type FormTransport} from './grid/gridTransport';

const BOOTSTRAP_SCHEMA = {...schemaJson,revisionId:parsePrefixedUlid(schemaJson.revisionId)} as unknown as UiSchemaV2;

export interface AppBrandContext {
  readonly partnerFirmId: string | null;
  readonly orgId: string | null;
  readonly dtcgBrandTokensJcs: string | null;
  readonly mode?: 'light' | 'dark';
}

export function App(props?: { readonly brandContext?: AppBrandContext; schema?:UiSchemaV2; transport?:FormTransport; initialFilters?:Filters }): JSX.Element {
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
      <h1>{(props?.schema ?? BOOTSTRAP_SCHEMA).title}</h1>
      <p data-testid="money-preview">{formatMoneyDto(sampleAmount)}</p>
      <AfFormRenderer schema={props?.schema ?? BOOTSTRAP_SCHEMA} transport={props?.transport ?? apiTransport} initialFilters={props?.initialFilters}/>
    </main>
  );
}

export default App;
