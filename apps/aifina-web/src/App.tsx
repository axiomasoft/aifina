import {AfHitlApprovalDrawer} from "./components/AfHitlApprovalDrawer";
import {defineComponent, ref} from 'vue';
import {MigrationWizardSlot} from './routes/MigrationWizardSlot';
import AfPersonaShell from './shell/AfPersonaShell.vue';
import {personaTransport,type PersonaTransport} from './shell/personaTransport';
import { applyBrandTokens, resetBrandTokens } from './theme/applyBrandTokens';
import {
  parsePrefixedUlid,
  type UiSchemaV2,
} from './transport/apiClient';

import schemaJson from './generated/schemas/account_card.json';
import ManagedForm from './ui-schema/AfFormRenderer.vue';
import {AfFormRenderer} from './ui-schema/AfFormRenderer';
import {apiTransport, type Filters,type FormTransport} from './grid/gridTransport';

const BOOTSTRAP_SCHEMA = {...schemaJson,revisionId:parsePrefixedUlid(schemaJson.revisionId)} as unknown as UiSchemaV2;

export interface AppBrandContext {
  readonly partnerFirmId: string | null;
  readonly orgId: string | null;
  readonly dtcgBrandTokensJcs: string | null;
  readonly mode?: 'light' | 'dark';
}

export const App = defineComponent((props: { personaApi?:PersonaTransport; readonly brandContext?: AppBrandContext; schema?:UiSchemaV2; transport?:FormTransport; initialFilters?:Filters }) => {
  const migration=ref(false), approval=ref(false);
  const workspace=ref(!props.schema && !props.transport);
  return () => {

  const ctx = props.brandContext;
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
      {props.transport && <button onClick={()=>approval.value=!approval.value}>{approval.value?"Close approval":"Review proposal"}</button>}
      {approval.value && <AfHitlApprovalDrawer key={ctx?.orgId ?? ''}/>}
      <button onClick={()=>migration.value=!migration.value}>{migration.value?'Close migration':'Migration'}</button>
      {migration.value?<MigrationWizardSlot/>:<><button onClick={()=>workspace.value=!workspace.value}>{workspace.value?'Account card':'Workspace'}</button>
      {workspace.value?<AfPersonaShell key={ctx?.orgId ?? ''} api={props.personaApi??personaTransport}/>:<>
      {!props.transport && !props.schema && !props.initialFilters
        ? <ManagedForm schema={BOOTSTRAP_SCHEMA} formSession={BOOTSTRAP_SCHEMA.revisionId}/>
        : <AfFormRenderer schema={props.schema ?? BOOTSTRAP_SCHEMA} transport={props.transport ?? apiTransport} initialFilters={props.initialFilters}/>}
      </>}</>}
    </main>
  );
};
}, {props:['personaApi','brandContext','schema','transport','initialFilters']});
