/// Production Flutter Native Desktop & Mobile entrypoint (`apps/aifina-client/lib/main.dart`).
///
/// Strictly thin UI shell (`0%` business logic, `0%` direct SQLite/PG, `0%` Flutter Web,
/// `0` hardcoded passwords): initializes `AifinaRustLib` (`flutter_rust_bridge` v2 C-ABI) in
/// offline mode or `HttpWsTransport` in cloud mode, attaches `AifinaLifecycleCoordinator` for
/// deterministic WAL `TRUNCATE` shutdown and Mobile `0xdead10cc` guards, and mounts `AifinaApp`.
library;

import 'dart:async';
import 'dart:convert';
import 'package:ulid/ulid.dart';
import 'src/routes/migration_wizard_slot.dart';
import 'dart:io';

import 'src/bank/bank_draft_action_controller.dart';
import 'src/bank/bank_file_picker.dart';
import 'src/bank/bank_history_controller.dart';
import 'src/bank/bank_history_http_source.dart';
import 'src/bank/bank_settlement_controller.dart';
import 'src/bank/bank_statement_import_controller.dart';
import 'src/bank/budget_plan_fact_controller.dart';
import 'src/bank/budget_plan_fact_http_source.dart';
import 'src/bank/payment_order_handoff_controller.dart';
import 'src/docs/edo_history_controller.dart';
import 'src/docs/edo_history_http_source.dart';
import 'src/docs/ukep_signing_controller.dart';
import 'src/docs/ukep_signing_http_source.dart';
import 'src/extensions/af_webview_sep1865_slot.dart';
import 'src/shell/af_dual_persona_shell.dart';
import 'src/shell/extension_command_registry.dart';
import 'src/shell/month_close_consent_controller.dart';
import 'src/shell/month_close_consent_http_source.dart';
import 'src/shell/month_close_http_source.dart';
import 'src/shell/month_close_readiness_controller.dart';
import 'src/shell/org_admin_http_sources.dart';
import 'src/shell/org_admin_plugins_view.dart';
import 'src/shell/org_admin_studio_view.dart';
import 'src/shell/role_views_http_sources.dart';
import 'src/shell/warehouse_sellers_view.dart';
import 'src/shell/warehouse_stock_view.dart';
import 'src/shell/warehouse_stocktake_view.dart';
import 'src/shell/hr_pii_cards_view.dart';
import 'src/shell/owner_navigation_registry.dart';
import 'src/shell/offline_help_catalog.dart';
import 'src/shell/support_code_recovery_view.dart';
import 'src/ui_schema/af_form_renderer.dart';
import 'src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_ui/aifina_ui.dart';

import 'main_desktop.dart';
import 'src/theme/af_whitelabel_theme_consumer.dart';
import 'src/transport/aifina_transport.dart';

part 'src/routes/app_launch_gate.dart';

/// Runtime launch configuration parsed from CLI args or environment variables.
final class AifinaLaunchConfig {
  const AifinaLaunchConfig({
    this.cloudServerUri,
    this.appDataDir,
    this.authoritySealDir,
    this.orgId = '',
    this.osVaultMode = 'native',
    this.nativeLibraryPath,
    this.initialSchemaId = 'ledger.manual_memo',
    this.initialOwnerRoute,
    this.inviteId,
    this.targetDocId,
  });

  final Uri? cloudServerUri;
  final String? appDataDir;
  final String? authoritySealDir;
  final String orgId;
  final String osVaultMode;
  final String? nativeLibraryPath;
  final String initialSchemaId;
  final String? initialOwnerRoute;
  final String? inviteId;
  final String? targetDocId;

  bool get isCloudMode => cloudServerUri != null;

  factory AifinaLaunchConfig.fromArgsAndEnv(List<String> args) {
    String? readFlag(String name) {
      final String prefix = '--$name=';
      for (int i = 0; i < args.length; i++) {
        if (args[i].startsWith(prefix)) {
          return args[i].substring(prefix.length);
        }
        if (args[i] == '--$name' && i + 1 < args.length) {
          return args[i + 1];
        }
      }
      return null;
    }

    String? readDeepLinkArg() {
      for (final arg in args) {
        if (arg.startsWith('aifina://') ||
            arg.startsWith('?section=') ||
            arg.startsWith('?route=') ||
            arg.startsWith('section=') ||
            arg.startsWith('route=')) {
          return arg;
        }
      }
      return null;
    }

    final String? serverUrl =
        readFlag('server-url') ?? Platform.environment['AIFINA_SERVER_URL'];
    final String? dataDir = readFlag('data-dir') ?? Platform.environment['AIFINA_DATA_DIR'];
    final String? sealDir = readFlag('seal-dir') ?? Platform.environment['AIFINA_SEAL_DIR'];
    final String orgId = readFlag('org-id') ??
        Platform.environment['AIFINA_ORG_ID'] ??
        '';
    final String? nativeLib =
        readFlag('native-lib') ?? Platform.environment['AIFINA_NATIVE_BRIDGE_LIB'];
    final String vaultMode =
        readFlag('os-vault-mode') ?? Platform.environment['AIFINA_OS_VAULT_MODE'] ?? 'native';
    final String? rawRoute = readFlag('initial-route') ??
        readFlag('owner-route') ??
        readFlag('route') ??
        readDeepLinkArg() ??
        Platform.environment['AIFINA_INITIAL_ROUTE'] ??
        Platform.environment['AIFINA_OWNER_ROUTE'];

    final String? inviteId = readFlag('invite-id');
    final String? targetDocId = readFlag('target-doc');

    return AifinaLaunchConfig(
      cloudServerUri: serverUrl != null && serverUrl.isNotEmpty ? Uri.parse(serverUrl) : null,
      appDataDir: dataDir,
      authoritySealDir: sealDir,
      orgId: orgId,
      osVaultMode: vaultMode,
      nativeLibraryPath: nativeLib,
      initialOwnerRoute: extractOwnerRouteFromLaunchArg(rawRoute),
      inviteId: inviteId != null && inviteId.isNotEmpty ? inviteId : null,
      targetDocId: targetDocId != null && targetDocId.isNotEmpty ? targetDocId : null,
    );
  }

  String resolveAppDataDir() {
    if (appDataDir != null && appDataDir!.isNotEmpty) return appDataDir!;
    final String home = Platform.environment['LOCALAPPDATA'] ??
        Platform.environment['XDG_DATA_HOME'] ??
        Platform.environment['HOME'] ??
        Directory.systemTemp.path;
    return '$home${Platform.pathSeparator}aifina${Platform.pathSeparator}data';
  }

  String resolveAuthoritySealDir() {
    if (authoritySealDir != null && authoritySealDir!.isNotEmpty) return authoritySealDir!;
    final String home = Platform.environment['LOCALAPPDATA'] ??
        Platform.environment['XDG_STATE_HOME'] ??
        Platform.environment['HOME'] ??
        Directory.systemTemp.path;
    return '$home${Platform.pathSeparator}aifina${Platform.pathSeparator}authority_anchor';
  }
}

/// Bootstrapped client session returned by [`bootstrapAifinaClient`].
final class BootstrappedAifinaClient {
  const BootstrappedAifinaClient({
    this.orgId,
    this.transport,
    this.lifecycle,
    this.initialSchema,
    this.formTransport,
    this.initialFilters,
    this.personaTransport,
    this.bankStatementsSource,
    this.bankFilePicker,
    this.bankHistorySource,
    this.bankHistorySnapshotStore,
    this.bankDraftSource,
    this.bankSettlementSource,
    this.budgetPlanFactSource,
    this.ukepSigningSource,
    this.edoHistorySource,
    this.orgPluginsSource,
    this.orgStudioSource,
    this.warehouseStockSource,
    this.warehouseSellersSource,
    this.warehouseStocktakeSource,
    this.hrPiiSource,
    this.assetsStockSource,
    this.monthCloseSource,
    this.monthCloseConsentSource,
    this.extensionCommands = const <ExtensionCommandEntry>[],
    this.extensionSlotController,
    this.writeMode,
    this.unlockProblem,
    this.serverOrigin,
    this.activeRole,
    this.targetDocId,
    this.targetDoc,
  });

  final String? orgId;
  final AifinaTransport? transport;
  final AifinaLifecycleCoordinator? lifecycle;
  final UiSchemaV2? initialSchema;
  final ManagedFormTransport? formTransport;
  final Json? initialFilters;
  final PersonaTransport? personaTransport;
  final BankStatementImportDataSource? bankStatementsSource;
  final BankFilePicker? bankFilePicker;
  final BankHistoryDataSource? bankHistorySource;
  final PrimaryDocHandoffStore? bankHistorySnapshotStore;
  final BankDraftActionDataSource? bankDraftSource;
  final BankSettlementDataSource? bankSettlementSource;
  final BudgetPlanFactDataSource? budgetPlanFactSource;
  final UkepSigningDataSource? ukepSigningSource;
  final EdoHistoryDataSource? edoHistorySource;
  final OrgAdminPluginsDataSource? orgPluginsSource;
  final OrgAdminStudioDataSource? orgStudioSource;
  final WarehouseStockDataSource? warehouseStockSource;
  final WarehouseSellersDataSource? warehouseSellersSource;
  final WarehouseStocktakeDataSource? warehouseStocktakeSource;
  final HrPiiCardsDataSource? hrPiiSource;
  final AssetsStockExplainDataSource? assetsStockSource;
  final MonthCloseReadinessDataSource? monthCloseSource;
  final MonthCloseConsentDataSource? monthCloseConsentSource;
  final List<ExtensionCommandEntry> extensionCommands;
  final AfWebViewSlotController? extensionSlotController;
  final String? writeMode;
  final ProblemDetails? unlockProblem;
  final String? serverOrigin;
  final String? activeRole;
  final String? targetDocId;
  final Json? targetDoc;
}

/// Initializes native `AifinaRustLib` (offline) or `HttpWsTransport` (cloud), opens an existing
/// standalone encrypted database via `credential` (never creating a keystore with a hardcoded
/// password), attaches `AifinaLifecycleCoordinator`, and loads the initial `UiSchemaV2`.
///
/// When [deferInitialSchema] is `true` in cloud mode, the transport is returned without fetching
/// [AifinaLaunchConfig.initialSchemaId] so the caller can first confirm invitation, membership,
/// active role, and target document access explicitly.
Future<BootstrappedAifinaClient> bootstrapAifinaClient(
  AifinaLaunchConfig config, {
  KeystoreUnlockCredential credential = const OsVaultUnlockCredential(),
  HttpJsonExecutor? httpExecutor,
  bool deferInitialSchema = false,
}) async {
  if (config.isCloudMode) {
    final String origin = config.cloudServerUri!.origin;
    final HttpWsTransport transport = HttpWsTransport(
      baseUri: config.cloudServerUri!,
      httpExecutor: httpExecutor,
    );
    final AifinaLifecycleCoordinator lifecycle = AifinaLifecycleCoordinator(transport);
    await lifecycle.attach();
    final HttpPersonaTransport persona = HttpPersonaTransport(transport);
    final BankStatementImportDataSource bankSource =
        HttpBankStatementImportDataSource.fromPersonaTransport(persona);
    final BankHistoryDataSource bankHistorySource =
        HttpBankHistoryDataSource.fromPersonaTransport(persona);
    final PrimaryDocHandoffStore bankHistorySnapshotStore = FilePrimaryDocHandoffStore(
      File('${config.resolveAppDataDir()}${Platform.pathSeparator}bank_history_snapshot.json'),
    );
    final BankDraftActionDataSource bankDraftSource =
        HttpBankDraftActionDataSource.fromPersonaTransport(persona);
    final BankSettlementDataSource bankSettlementSource =
        HttpBankSettlementDataSource.fromPersonaTransport(persona);
    final BudgetPlanFactDataSource budgetPlanFactSource =
        HttpBudgetPlanFactDataSource(persona);
    final UkepSigningDataSource ukepSigningSource =
        HttpUkepSigningDataSource(persona);
    final EdoHistoryDataSource edoHistorySource =
        HttpEdoHistoryDataSource(persona);
    final OrgAdminPluginsDataSource orgPluginsSource =
        HttpOrgAdminPluginsDataSource(persona);
    final OrgAdminStudioDataSource orgStudioSource =
        HttpOrgAdminStudioDataSource(persona);
    final WarehouseStockDataSource warehouseStockSource =
        HttpWarehouseStockDataSource(persona);
    final WarehouseSellersDataSource warehouseSellersSource =
        HttpWarehouseSellersDataSource(persona);
    final WarehouseStocktakeDataSource warehouseStocktakeSource =
        HttpWarehouseStocktakeDataSource(persona);
    final HrPiiCardsDataSource hrPiiSource =
        HttpHrPiiCardsDataSource(persona);
    final AssetsStockExplainDataSource assetsStockSource =
        HttpAssetsStockExplainDataSource(persona);
    final MonthCloseReadinessDataSource monthCloseSource =
        HttpMonthCloseReadinessDataSource(persona);
    final MonthCloseConsentDataSource monthCloseConsentSource =
        HttpMonthCloseConsentDataSource(persona);
    final AfWebViewSlotController slotController =
        buildHttpExtensionSlotController(persona);
    try {
      final UiSchemaV2 schema = await transport.fetchUiSchemaV2(config.initialSchemaId);
      return BootstrappedAifinaClient(
        transport: transport,
        orgId: config.orgId,
        lifecycle: lifecycle,
        initialSchema: schema,
        formTransport: transport,
        writeMode: 'CLOUD',
        personaTransport: persona,
        bankStatementsSource: bankSource,
        bankFilePicker: defaultSystemBankFilePicker,
        bankHistorySource: bankHistorySource,
        bankHistorySnapshotStore: bankHistorySnapshotStore,
        bankDraftSource: bankDraftSource,
        bankSettlementSource: bankSettlementSource,
        budgetPlanFactSource: budgetPlanFactSource,
        ukepSigningSource: ukepSigningSource,
        edoHistorySource: edoHistorySource,
        orgPluginsSource: orgPluginsSource,
        orgStudioSource: orgStudioSource,
        warehouseStockSource: warehouseStockSource,
        warehouseSellersSource: warehouseSellersSource,
        warehouseStocktakeSource: warehouseStocktakeSource,
        hrPiiSource: hrPiiSource,
        assetsStockSource: assetsStockSource,
        monthCloseSource: monthCloseSource,
        monthCloseConsentSource: monthCloseConsentSource,
        extensionSlotController: slotController,
      );
    } on ProblemDetails catch (problem) {
      return BootstrappedAifinaClient(
        transport: transport,
        orgId: config.orgId,
        lifecycle: lifecycle,
        writeMode: 'CLOUD',
        personaTransport: persona,
        bankStatementsSource: bankSource,
        bankFilePicker: defaultSystemBankFilePicker,
        bankHistorySource: bankHistorySource,
        bankHistorySnapshotStore: bankHistorySnapshotStore,
        bankDraftSource: bankDraftSource,
        bankSettlementSource: bankSettlementSource,
        budgetPlanFactSource: budgetPlanFactSource,
        ukepSigningSource: ukepSigningSource,
        edoHistorySource: edoHistorySource,
        orgPluginsSource: orgPluginsSource,
        orgStudioSource: orgStudioSource,
        warehouseStockSource: warehouseStockSource,
        warehouseSellersSource: warehouseSellersSource,
        warehouseStocktakeSource: warehouseStocktakeSource,
        hrPiiSource: hrPiiSource,
        assetsStockSource: assetsStockSource,
        monthCloseSource: monthCloseSource,
        monthCloseConsentSource: monthCloseConsentSource,
        extensionSlotController: slotController,
        unlockProblem: problem,
        serverOrigin: origin,
      );
    }
  }

  await initAifinaRustLib(libraryPath: config.nativeLibraryPath);
  try {
    final ({FrbNativeRustBridgeInvoker invoker, String writeMode}) opened =
        await FrbNativeRustBridgeInvoker.openLocalCore(
      appDataDir: config.resolveAppDataDir(),
      orgId: config.orgId,
      credential: credential,
      authoritySealDir: config.resolveAuthoritySealDir(),
      osVaultMode: config.osVaultMode,
    );
    final FrbNativeTransport transport = FrbNativeTransport(opened.invoker);
    final AifinaLifecycleCoordinator lifecycle = AifinaLifecycleCoordinator(transport);
    await lifecycle.attach();
    final UiSchemaV2 schema = await transport.fetchUiSchemaV2(config.initialSchemaId);
    return BootstrappedAifinaClient(
      transport: transport,
        orgId: config.orgId,
      lifecycle: lifecycle,
      initialSchema: schema,
        formTransport: transport,
      writeMode: opened.writeMode,
      personaTransport: NativePersonaTransport(transport),
    );
  } on ProblemDetails catch (problem) {
    // Keystore not initialized (404) or OS vault unavailable (503) -> surface explicit setup/unlock
    // prompt in the UI without ever falling back to a hardcoded password.
    return BootstrappedAifinaClient(unlockProblem: problem);
  }
}

/// Thin Flutter Native root widget mounting [`ManagedFormShellView`] or unlock/setup prompt.
final class AifinaApp extends StatefulWidget {
  const AifinaApp({
    required this.session,
    this.previewAmount,
    this.activePartnerFirmId,
    this.activeOrgId,
    this.dtcgBrandTokensJcs,
    this.actionHandler,
    this.extensionActionHandler,
    this.initialSection,
    this.initialOwnerRoute,
    this.bankStatementsSource,
    this.bankFilePicker,
    this.bankHistorySource,
    this.bankHistorySnapshotStore,
    this.bankDraftSource,
    this.bankSettlementSource,
    this.onBankRequestAccess,
    this.paymentOrderHandoffSource,
    this.budgetPlanFactSource,
    this.allowBudgetPublish = true,
    this.budgetClientVersion = '1.0',
    this.allowedBudgetPeriods = const <String>[],
    this.canPublishBudget = true,
    this.ukepSigningSource,
    this.ukepDevice,
    this.allowUkepSigning = true,
    this.ukepClientVersion = '1.0',
    this.canSignUkep = true,
    this.edoHistorySource,
    this.allowEdoSend = true,
    this.edoClientVersion = '1.0',
    this.orgPluginsSource,
    this.orgStudioSource,
    this.warehouseStockSource,
    this.warehouseSellersSource,
    this.warehouseStocktakeSource,
    this.hrPiiSource,
    this.assetsStockSource,
    this.monthCloseSource,
    this.monthCloseConsentSource,
    this.correctionSource,
    this.extensionCommands,
    this.extensionSlotController,
    this.linuxBwrapSandboxAvailable = false,
    this.allowDraftHandoff = true,
    this.isAssistantActor = false,
    this.onRetryBootstrap,
    this.attemptOutcomePort,
    this.supportActorId = '',
    this.supportClientVersion = '2.0.0',
    this.onBackToSignIn,
    super.key,
  });

  final BootstrappedAifinaClient session;
  final MoneyDto? previewAmount;
  final String? activePartnerFirmId;
  final String? activeOrgId;
  final String? dtcgBrandTokensJcs;
  final FormActionHandler? actionHandler;
  final FormActionHandler? extensionActionHandler;
  final String? initialSection;
  final String? initialOwnerRoute;
  final BankStatementImportDataSource? bankStatementsSource;
  final BankFilePicker? bankFilePicker;
  final BankHistoryDataSource? bankHistorySource;
  final PrimaryDocHandoffStore? bankHistorySnapshotStore;
  final BankDraftActionDataSource? bankDraftSource;
  final BankSettlementDataSource? bankSettlementSource;
  final VoidCallback? onBankRequestAccess;
  final PaymentOrderHandoffDataSource? paymentOrderHandoffSource;
  final BudgetPlanFactDataSource? budgetPlanFactSource;
  final bool allowBudgetPublish;
  final String budgetClientVersion;
  final List<String> allowedBudgetPeriods;
  final bool canPublishBudget;
  final UkepSigningDataSource? ukepSigningSource;
  final UkepDevicePort? ukepDevice;
  final bool allowUkepSigning;
  final String ukepClientVersion;
  final bool canSignUkep;
  final EdoHistoryDataSource? edoHistorySource;
  final bool allowEdoSend;
  final String edoClientVersion;
  final OrgAdminPluginsDataSource? orgPluginsSource;
  final OrgAdminStudioDataSource? orgStudioSource;
  final WarehouseStockDataSource? warehouseStockSource;
  final WarehouseSellersDataSource? warehouseSellersSource;
  final WarehouseStocktakeDataSource? warehouseStocktakeSource;
  final HrPiiCardsDataSource? hrPiiSource;
  final AssetsStockExplainDataSource? assetsStockSource;
  final MonthCloseReadinessDataSource? monthCloseSource;
  final MonthCloseConsentDataSource? monthCloseConsentSource;
  final CorrectionSourceContext? correctionSource;
  final List<ExtensionCommandEntry>? extensionCommands;
  final AfWebViewSlotController? extensionSlotController;
  final bool linuxBwrapSandboxAvailable;
  final bool allowDraftHandoff;
  final bool isAssistantActor;
  final Future<BootstrappedAifinaClient> Function()? onRetryBootstrap;
  final AttemptOutcomeLookupPort? attemptOutcomePort;
  final String supportActorId;
  final String supportClientVersion;
  final VoidCallback? onBackToSignIn;

  @override
  State<AifinaApp> createState() => _AifinaAppState();
}

final class _AifinaAppState extends State<AifinaApp> {
  final FormActionSessionController _actionController = FormActionSessionController();
  final SupportCodeRecoveryController _preMenuSupportController =
      SupportCodeRecoveryController();
  BootstrappedAifinaClient? _retriedSession;
  AfWebViewSlotController? _ownedExtensionSlotController;
  HttpPersonaTransport? _ownedExtensionSlotApi;
  bool _showPreMenuHelp = false;
  bool _showPreMenuSupportCode = false;
  bool _retryingBootstrap = false;

  BootstrappedAifinaClient get _activeSession => _retriedSession ?? widget.session;

  void _disposeOwnedSlotController() {
    _ownedExtensionSlotController?.dispose();
    _ownedExtensionSlotController = null;
    _ownedExtensionSlotApi = null;
  }

  AfWebViewSlotController? _resolveExtensionSlotController(PersonaTransport? api) {
    final explicit = widget.extensionSlotController ?? _activeSession.extensionSlotController;
    if (explicit != null) return explicit;
    if (api is! HttpPersonaTransport) return null;
    if (!identical(_ownedExtensionSlotApi, api) || _ownedExtensionSlotController == null) {
      _disposeOwnedSlotController();
      _ownedExtensionSlotApi = api;
      _ownedExtensionSlotController = buildHttpExtensionSlotController(api);
    }
    return _ownedExtensionSlotController;
  }

  @override
  void didUpdateWidget(AifinaApp oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.session != oldWidget.session) {
      _retriedSession?.extensionSlotController?.dispose();
      _retriedSession?.lifecycle?.dispose();
      _retriedSession = null;
      _disposeOwnedSlotController();
      _showPreMenuHelp = false;
      _showPreMenuSupportCode = false;
      _preMenuSupportController.clearOnCollapseOrRevocation();
    }
  }

  @override
  void dispose() {
    _actionController.dispose();
    _preMenuSupportController.clearOnCollapseOrRevocation();
    _disposeOwnedSlotController();
    _retriedSession?.extensionSlotController?.dispose();
    _retriedSession?.lifecycle?.dispose();
    widget.session.extensionSlotController?.dispose();
    widget.session.lifecycle?.dispose();
    super.dispose();
  }

  Future<void> _retryBootstrap() async {
    final retry = widget.onRetryBootstrap;
    if (retry == null || _retryingBootstrap) return;
    setState(() => _retryingBootstrap = true);
    try {
      final next = await retry();
      if (!mounted) {
        next.lifecycle?.dispose();
        return;
      }
      final prev = _retriedSession;
      setState(() {
        _retriedSession = next;
        if (next.initialSchema != null) {
          _showPreMenuHelp = false;
          _showPreMenuSupportCode = false;
          _preMenuSupportController.clearOnCollapseOrRevocation();
        }
      });
      prev?.lifecycle?.dispose();
    } on ProblemDetails catch (p) {
      if (!mounted) return;
      setState(() {
        _retriedSession = BootstrappedAifinaClient(
          orgId: _activeSession.orgId,
          writeMode: _activeSession.writeMode,
          personaTransport: _activeSession.personaTransport,
          unlockProblem: p,
        );
      });
    } catch (_) {
      // Keep current error screen and local help available without leaking internals.
    } finally {
      if (mounted) setState(() => _retryingBootstrap = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final Brightness brightness =
        MediaQuery.maybePlatformBrightnessOf(context) ?? Brightness.light;
    final AfWhitelabelThemeExtension brandTheme = widget.dtcgBrandTokensJcs != null
        ? AfWhitelabelThemeConsumer.consumeDtcgTokens(
            dtcgBrandTokensJcs: widget.dtcgBrandTokensJcs!,
            activePartnerFirmId: widget.activePartnerFirmId,
            activeOrgId: widget.activeOrgId,
            brightness: brightness,
          )
        : AfWhitelabelThemeConsumer.reset(brightness: brightness);
    final BootstrappedAifinaClient activeSession = _activeSession;
    final UiSchemaV2? schema = activeSession.initialSchema;
    if (schema != null) {
      final forms = activeSession.formTransport;
      final transport = activeSession.transport;
      final rawOrgId = activeSession.orgId;
      final orgId = rawOrgId ?? '';
      _actionController.bindScope('$orgId|${schema.schemaId}');
      final FormActionHandler? hostFormHandler = widget.actionHandler ??
          buildHostFormActionHandler(
            orgId: orgId,
            schemaId: schema.schemaId,
            transport: transport,
            formTransport: forms,
            personaTransport: activeSession.personaTransport,
            initialFilters: activeSession.initialFilters,
          );
      final FormActionHandler? composedActionHandler =
          (hostFormHandler == null && widget.extensionActionHandler == null)
              ? null
              : buildComposedFormActionHandler(
                  formHandler: hostFormHandler,
                  extensionHandler: widget.extensionActionHandler,
                );
      final Json? resolvedFilters = widget.session.initialFilters ??
          (widget.session.targetDocId != null && widget.session.targetDocId!.isNotEmpty
              ? <String, Object?>{'id': widget.session.targetDocId}
              : null);
      final account = AfFormRenderer(
          key: ValueKey((forms, transport, orgId, widget.session.targetDocId)),
          schema: schema,
          orgId: orgId,
          confirmation: forms is ConfirmationTransport ? forms as ConfirmationTransport : null,
          preview: widget.previewAmount, initialFilters:activeSession.initialFilters,
          window: forms==null?null:(q)=>forms.formRequest(false,q),
          edit: forms==null?null:(q)=>forms.formRequest(true,q),
          onFormAction: composedActionHandler,
          actionController: _actionController,
        );
      final api=activeSession.personaTransport;
      final BankStatementImportDataSource? bankSource =
          widget.bankStatementsSource ??
              activeSession.bankStatementsSource ??
              (api is BankStatementsV2Api
                  ? HttpBankStatementImportDataSource.fromPersonaTransport(api as BankStatementsV2Api)
                  : null);
      final BankFilePicker? bankPicker = widget.bankFilePicker ??
          activeSession.bankFilePicker ??
          (bankSource != null ? defaultSystemBankFilePicker : null);
      final BankHistoryDataSource? bankHistorySource =
          widget.bankHistorySource ??
              activeSession.bankHistorySource ??
              (api is BankStatementsV2Api
                  ? HttpBankHistoryDataSource.fromPersonaTransport(api as BankStatementsV2Api)
                  : null);
      final BankDraftActionDataSource? bankDraftSource =
          widget.bankDraftSource ??
              activeSession.bankDraftSource ??
              (api is BankStatementsV2Api
                  ? HttpBankDraftActionDataSource.fromPersonaTransport(api as BankStatementsV2Api)
                  : null);
      final BankSettlementDataSource? bankSettlementSource =
          widget.bankSettlementSource ??
              activeSession.bankSettlementSource ??
              (api is BankStatementsV2Api
                  ? HttpBankSettlementDataSource.fromPersonaTransport(api as BankStatementsV2Api)
                  : null);
      final PrimaryDocHandoffStore? bankHistorySnapshotStore =
          widget.bankHistorySnapshotStore ?? activeSession.bankHistorySnapshotStore;
      final BudgetPlanFactDataSource? budgetPlanFactSource =
          widget.budgetPlanFactSource ??
              (api is BudgetPlanFactApi
                  ? HttpBudgetPlanFactDataSource(
                      api as BudgetPlanFactApi,
                      clientVersionProvider: () => widget.budgetClientVersion,
                    )
                  : activeSession.budgetPlanFactSource);
      final UkepSigningDataSource? ukepSigningSource =
          widget.ukepSigningSource ??
              (api is UkepSigningApi
                  ? HttpUkepSigningDataSource(
                      api as UkepSigningApi,
                      clientVersionProvider: () => widget.ukepClientVersion,
                    )
                  : activeSession.ukepSigningSource);
      final EdoHistoryDataSource? edoHistorySource =
          widget.edoHistorySource ??
              (api is EdoHistoryApi
                  ? HttpEdoHistoryDataSource(
                      api as EdoHistoryApi,
                      clientVersionProvider: () => widget.edoClientVersion,
                    )
                  : activeSession.edoHistorySource);
      final OrgAdminPluginsDataSource? orgPluginsSource =
          widget.orgPluginsSource ??
              activeSession.orgPluginsSource ??
              (api is HttpPersonaTransport ? HttpOrgAdminPluginsDataSource(api) : null);
      final OrgAdminStudioDataSource? orgStudioSource =
          widget.orgStudioSource ??
              activeSession.orgStudioSource ??
              (api is HttpPersonaTransport ? HttpOrgAdminStudioDataSource(api) : null);
      final WarehouseStockDataSource? warehouseStockSource =
          widget.warehouseStockSource ??
              activeSession.warehouseStockSource ??
              (api is HttpPersonaTransport ? HttpWarehouseStockDataSource(api) : null);
      final WarehouseSellersDataSource? warehouseSellersSource =
          widget.warehouseSellersSource ??
              activeSession.warehouseSellersSource ??
              (api is HttpPersonaTransport ? HttpWarehouseSellersDataSource(api) : null);
      final WarehouseStocktakeDataSource? warehouseStocktakeSource =
          widget.warehouseStocktakeSource ??
              activeSession.warehouseStocktakeSource ??
              (api is HttpPersonaTransport ? HttpWarehouseStocktakeDataSource(api) : null);
      final HrPiiCardsDataSource? hrPiiSource =
          widget.hrPiiSource ??
              activeSession.hrPiiSource ??
              (api is HttpPersonaTransport ? HttpHrPiiCardsDataSource(api) : null);
      final AssetsStockExplainDataSource? assetsStockSource =
          widget.assetsStockSource ??
              activeSession.assetsStockSource ??
              (api is HttpPersonaTransport ? HttpAssetsStockExplainDataSource(api) : null);
      final MonthCloseReadinessDataSource? monthCloseSource =
          widget.monthCloseSource ??
              activeSession.monthCloseSource ??
              (api is HttpPersonaTransport ? HttpMonthCloseReadinessDataSource(api) : null);
      final MonthCloseConsentDataSource? monthCloseConsentSource =
          widget.monthCloseConsentSource ??
              activeSession.monthCloseConsentSource ??
              (api is HttpPersonaTransport ? HttpMonthCloseConsentDataSource(api) : null);
      final List<ExtensionCommandEntry> extensionCommands =
          widget.extensionCommands ?? activeSession.extensionCommands;
      final AfWebViewSlotController? extensionSlotController =
          _resolveExtensionSlotController(api);
      return AfWhitelabelThemeScope(
        theme: brandTheme,
        child: AfBrand(brandTheme.partnerFirmId == null ? null : brandTheme.colors, child: api == null
            ? account
            : AfDualPersonaShell(
                key: ValueKey((api, rawOrgId)),
                api: api,
                account: account,
                orgId: rawOrgId,
                bankStatementsSource: bankSource,
                bankFilePicker: bankPicker,
                bankHistorySource: bankHistorySource,
                bankHistorySnapshotStore: bankHistorySnapshotStore,
                bankDraftSource: bankDraftSource,
                bankSettlementSource: bankSettlementSource,
                onBankRequestAccess: widget.onBankRequestAccess,
                paymentOrderHandoffSource: widget.paymentOrderHandoffSource,
                budgetPlanFactSource: budgetPlanFactSource,
                allowBudgetPublish: widget.allowBudgetPublish,
                budgetClientVersion: widget.budgetClientVersion,
                allowedBudgetPeriods: widget.allowedBudgetPeriods,
                canPublishBudget: widget.canPublishBudget,
                ukepSigningSource: ukepSigningSource,
                ukepDevice: widget.ukepDevice,
                allowUkepSigning: widget.allowUkepSigning,
                ukepClientVersion: widget.ukepClientVersion,
                canSignUkep: widget.canSignUkep,
                edoHistorySource: edoHistorySource,
                allowEdoSend: widget.allowEdoSend,
                edoClientVersion: widget.edoClientVersion,
                orgPluginsSource: orgPluginsSource,
                orgStudioSource: orgStudioSource,
                warehouseStockSource: warehouseStockSource,
                warehouseSellersSource: warehouseSellersSource,
                warehouseStocktakeSource: warehouseStocktakeSource,
                hrPiiSource: hrPiiSource,
                assetsStockSource: assetsStockSource,
                monthCloseSource: monthCloseSource,
                monthCloseConsentSource: monthCloseConsentSource,
                correctionSource: widget.correctionSource,
                extensionCommands: extensionCommands,
                extensionSlotController: extensionSlotController,
                linuxBwrapSandboxAvailable: widget.linuxBwrapSandboxAvailable,
                allowDraftHandoff: widget.allowDraftHandoff,
                isAssistantActor: widget.isAssistantActor,
                initialSection: widget.initialSection,
                initialOwnerRoute: widget.initialOwnerRoute,
                attemptOutcomePort: widget.attemptOutcomePort,
                supportActorId: widget.supportActorId,
                supportClientVersion: widget.supportClientVersion,
                onBackToSignIn: widget.onBackToSignIn,
              )),
      );
    }
    final ProblemDetails? err = activeSession.unlockProblem;
    final bool isLocalMode = activeSession.personaTransport is NativePersonaTransport ||
        activeSession.writeMode != 'CLOUD';
    final String safeCode = err != null ? safeProblemCode(err) : '';
    final String supportRef = err != null ? safeSupportRef(err) : '';
    final String statusText = safeCode.isNotEmpty
        ? safeCode
        : (err == null ? 'Unlock Required' : 'Не удалось загрузить рабочее место');
    return AfWhitelabelThemeScope(
      theme: brandTheme,
      child: AfBrand(
        brandTheme.partnerFirmId == null ? null : brandTheme.colors,
        child: AfAppRoot(
          home: AfPage(
            body: SingleChildScrollView(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  const Text('AiFina 2.0 Standalone Shell'),
                  AfCard(
                    key: const ValueKey('app_pre_menu_error'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(statusText, softWrap: true),
                        if (supportRef.isNotEmpty)
                          Text(
                            'Код обращения · $supportRef',
                            key: const ValueKey('app_pre_menu_support_ref'),
                            softWrap: true,
                          ),
                        Text(
                          isLocalMode
                              ? 'Режим · Локальная база. Своя база доступна без сети.'
                              : 'Режим · Сеть. Разрешённый снимок отсутствует — повторите после восстановления связи.',
                          key: const ValueKey('app_pre_menu_mode'),
                          softWrap: true,
                        ),
                        const Text(
                          'Не передавайте в обращение содержимое документов, текст переписки и реквизиты.',
                          softWrap: true,
                        ),
                        Wrap(
                          spacing: 8,
                          runSpacing: 6,
                          children: <Widget>[
                            if (widget.onRetryBootstrap != null)
                              AfButton(
                                key: const ValueKey('app_pre_menu_retry_btn'),
                                onPressed: _retryingBootstrap ? null : _retryBootstrap,
                                child: const Text('Повторить'),
                              ),
                            AfButton(
                              key: const ValueKey('app_pre_menu_help_btn'),
                              onPressed: () => setState(() => _showPreMenuHelp = !_showPreMenuHelp),
                              child: const Text('Локальная помощь'),
                            ),
                            AfButton(
                              key: const ValueKey('app_pre_menu_support_code_btn'),
                              onPressed: () => setState(() {
                                _showPreMenuSupportCode = !_showPreMenuSupportCode;
                                if (_showPreMenuSupportCode) {
                                  _preMenuSupportController.bindContext(
                                    orgId: activeSession.orgId ?? '',
                                    actorId: widget.supportActorId,
                                  );
                                  _preMenuSupportController.prepareReport(
                                    code: supportRef.isNotEmpty ? supportRef : 'unavailable',
                                    phase: 'pre_menu',
                                    version: widget.supportClientVersion,
                                    errorClass: safeCode.isNotEmpty
                                        ? 'problem_details'
                                        : 'network_unavailable',
                                  );
                                }
                              }),
                              child: const Text('Код обращения'),
                            ),
                          ],
                        ),
                      ],
                    ),
                  ),
                  if (_showPreMenuHelp)
                    Padding(
                      padding: const EdgeInsets.only(top: 12),
                      child: ContextualHelpCard(
                        const <String>[],
                        isLocalMode: isLocalMode,
                        supportRef: supportRef,
                        entry: OfflineHelpCatalog.builtIn.resolve(
                          role: '*',
                          state: 'pre_menu',
                        ),
                        onOpenSupportCode: () => setState(() {
                          _showPreMenuSupportCode = true;
                          _preMenuSupportController.bindContext(
                            orgId: activeSession.orgId ?? '',
                            actorId: widget.supportActorId,
                          );
                          _preMenuSupportController.prepareReport(
                            code: supportRef.isNotEmpty ? supportRef : 'unavailable',
                            phase: 'pre_menu',
                            version: widget.supportClientVersion,
                            errorClass: safeCode.isNotEmpty
                                ? 'problem_details'
                                : 'network_unavailable',
                          );
                        }),
                      ),
                    ),
                  if (_showPreMenuSupportCode)
                    Padding(
                      padding: const EdgeInsets.only(top: 12),
                      child: SupportCodeRecoveryView(
                        controller: _preMenuSupportController,
                        onCopyCode: () => unawaited(
                          _preMenuSupportController.copyPreview().then((_) {
                            if (mounted) setState(() {});
                          }),
                        ),
                        onCheckOutcome: () => unawaited(
                          _preMenuSupportController.checkOutcome(
                            widget.attemptOutcomePort,
                            orgId: activeSession.orgId ?? '',
                            actorId: widget.supportActorId,
                            attemptKey: '',
                            onChanged: () {
                              if (mounted) setState(() {});
                            },
                          ),
                        ),
                        onBackToSignIn: () => setState(() {
                          _showPreMenuSupportCode = false;
                          _preMenuSupportController.clearOnCollapseOrRevocation();
                          widget.onBackToSignIn?.call();
                        }),
                      ),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Flutter Native Desktop & Mobile entrypoint.
Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  final AifinaLaunchConfig config = AifinaLaunchConfig.fromArgsAndEnv(args);

  if (args.contains('--aifina-effect-tier=flat')) AfAppRoot.effects = AfEffectTier.flat;
  runApp(AfAppRoot(home: config.orgId.isEmpty ? AppLaunchGate(config: config)
      : AifinaApp(
          session: await bootstrapAifinaClient(config),
          initialOwnerRoute: config.initialOwnerRoute,
          onRetryBootstrap: () => bootstrapAifinaClient(config),
        )));
}
