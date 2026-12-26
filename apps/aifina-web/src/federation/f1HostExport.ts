export {
  F1_ALLOWED_READ_KINDS,
  F1_ALL_V2_PLACEMENT_CODES,
  F1_ENABLED_READ_PLACEMENTS,
  F1_HOST_ADAPTER_VERSION,
  F1_LEGACY_SLOT_ID,
  F1_MAIN_NAV_I18N_KEY,
  F1_MANIFEST_SCHEMA_VERSION,
  F1_SUPPORTED_VERSIONS,
  F1_SURFACE_POLICIES,
  F1HostContractError,
  assertF1VersionActivation,
  classifyF1Surface,
  dispatchF1ReadThroughSingleReceiver,
  validateF1BindingsSnapshot,
  validateF1PlacementCode,
  validateF1ReadRequest,
  validateF1ReadResponse,
  type F1CompletionOutcome,
  type F1ContractRejectCode,
  type F1DensityMode,
  type F1FallbackAction,
  type F1HostComponentBindingsV1,
  type F1HostComponentEventsV1,
  type F1HostNavigatorPort,
  type F1HostVersionTuple,
  type F1PlacementCode,
  type F1ReadMessageKind,
  type F1ReadRequestV1,
  type F1ReadResponseV1,
  type F1SurfaceClassification,
  type F1SurfaceKind,
  type F1ThemeMode,
} from './f1HostComponentContract';

export { F1_STANDALONE_ENTRY_PATH, F1AccountingReadView } from './F1AccountingReadView';

/**
 * Lazy loader for host shells (FlexCRM Vue host).
 * Loads only the pure Vue read component without creating a second root, Router, Pinia, or global CSS.
 */
export async function loadF1AccountingReadView() {
  const mod = await import('./F1AccountingReadView');
  return mod.F1AccountingReadView;
}
