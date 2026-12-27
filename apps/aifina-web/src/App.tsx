import {AfHitlApprovalDrawer} from "./components/AfHitlApprovalDrawer";
import {defineComponent, ref} from 'vue';
import {MigrationWizardSlot} from './routes/MigrationWizardSlot';
import AfPersonaShell from './shell/AfPersonaShell.vue';
import {personaTransport,type PersonaTransport} from './shell/personaTransport';
import {
  MISSING_FORM_HANDLER_MESSAGE,
  classifyActionError,
  type FormActionHandler,
  type FormActionRequest,
} from './shell/formActionRouter';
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

export const App = defineComponent((props: {
  personaApi?:PersonaTransport|undefined;
  readonly brandContext?: AppBrandContext|undefined;
  schema?:UiSchemaV2|undefined;
  transport?:FormTransport|undefined;
  initialFilters?:Filters|undefined;
  orgId?:string|undefined;
  actorId?:string|undefined;
  orgTitle?:string|undefined;
  onScopeChange?:((scope:{orgId:string;orgTitle:string;role:string})=>void)|undefined;
  onReturnToCompanies?:(()=>void)|undefined;
  onFormAction?:FormActionHandler|undefined;
}) => {
  const migration=ref(false), approval=ref(false);
  const workspace=ref(!props.schema && !props.transport);
  const activePersonaApi = () => props.personaApi ?? personaTransport;
  const hostFormAction: FormActionHandler = async (req: FormActionRequest, signal?: AbortSignal) => {
    if (req.receiver !== 'form') {
      return { status: 'missing_handler', receiver: req.receiver, message: MISSING_FORM_HANDLER_MESSAGE };
    }
    if (props.onFormAction) {
      return props.onFormAction(req, signal);
    }
    // Default host path executes read-only screen refreshes separately from extensions.
    if (req.command.startsWith('reports.') || req.command === 'screen.refresh') {
      try {
        await activePersonaApi().screen(req.screenKey, '', signal);
        return {
          status: 'ok',
          receiver: 'form',
          message: `Чтение «${req.command}» выполнено основной формой.`,
          rereadVerified: true,
        };
      } catch (err) {
        return classifyActionError(err, 'form');
      }
    }
    return {
      status: 'missing_handler',
      receiver: 'form',
      message: MISSING_FORM_HANDLER_MESSAGE,
    };
  };
  return () => {

  const ctx = props.brandContext;
  const effectiveOrgId = props.orgId ?? ctx?.orgId ?? '';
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
    <main data-af-red-storno={brand.redStorno} data-af-brand-accent={brand.accent} data-af-org-id={effectiveOrgId}>
      {props.transport && <button onClick={()=>approval.value=!approval.value}>{approval.value?"Close approval":"Review proposal"}</button>}
      {approval.value && <AfHitlApprovalDrawer key={effectiveOrgId}/>}
      <button onClick={()=>migration.value=!migration.value}>{migration.value?'Close migration':'Migration'}</button>
      {migration.value?<MigrationWizardSlot key={effectiveOrgId} orgId={effectiveOrgId}/>:<><button onClick={()=>workspace.value=!workspace.value}>{workspace.value?'Account card':'Workspace'}</button>
      {workspace.value?<AfPersonaShell key={effectiveOrgId+':'+(props.actorId??'')} api={props.personaApi??personaTransport}
        orgId={effectiveOrgId} actorId={props.actorId} orgTitle={props.orgTitle}
        formAction={hostFormAction}
        {...(props.onScopeChange ? {onScopeChange: props.onScopeChange} : {})}
        {...(props.onReturnToCompanies ? {onReturnToCompanies: props.onReturnToCompanies} : {})}/>:<>
      {!props.transport && !props.schema && !props.initialFilters
        ? <ManagedForm key={effectiveOrgId} schema={BOOTSTRAP_SCHEMA} formSession={BOOTSTRAP_SCHEMA.revisionId}/>
        : <AfFormRenderer key={effectiveOrgId} schema={props.schema ?? BOOTSTRAP_SCHEMA} transport={props.transport ?? apiTransport} initialFilters={props.initialFilters}/>}
      </>}</>}
    </main>
  );
};
}, {props:['personaApi','brandContext','schema','transport','initialFilters','orgId','actorId','orgTitle','onScopeChange','onReturnToCompanies','onFormAction']});
