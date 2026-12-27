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

import 'src/shell/af_dual_persona_shell.dart';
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

    final String? inviteId = readFlag('invite-id');
    final String? targetDocId = readFlag('target-doc');

    return AifinaLaunchConfig(
      cloudServerUri: serverUrl != null && serverUrl.isNotEmpty ? Uri.parse(serverUrl) : null,
      appDataDir: dataDir,
      authoritySealDir: sealDir,
      orgId: orgId,
      osVaultMode: vaultMode,
      nativeLibraryPath: nativeLib,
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
    final HttpWsTransport transport = HttpWsTransport(
      baseUri: config.cloudServerUri!,
      httpExecutor: httpExecutor,
    );
    final AifinaLifecycleCoordinator lifecycle = AifinaLifecycleCoordinator(transport);
    await lifecycle.attach();
    final String origin = (config.cloudServerUri!.scheme == 'https' || config.cloudServerUri!.scheme == 'http')
      ? config.cloudServerUri!.origin
      : '';
    final String? normalizedOrg = config.orgId.isEmpty ? null : config.orgId;
    if (deferInitialSchema) {
      return BootstrappedAifinaClient(
        transport: transport,
        orgId: normalizedOrg,
        lifecycle: lifecycle,
        formTransport: transport,
        writeMode: 'CLOUD',
        personaTransport: HttpPersonaTransport(transport),
        serverOrigin: origin,
      );
    }
    try {
      final UiSchemaV2 schema = await transport.fetchUiSchemaV2(config.initialSchemaId);
      return BootstrappedAifinaClient(
        transport: transport,
        orgId: config.orgId,
        lifecycle: lifecycle,
        initialSchema: schema,
        formTransport: transport,
        writeMode: 'CLOUD',
        personaTransport: HttpPersonaTransport(transport),
        serverOrigin: origin,
      );
    } on ProblemDetails catch (problem) {
      return BootstrappedAifinaClient(
        transport: transport,
        orgId: config.orgId,
        lifecycle: lifecycle,
        writeMode: 'CLOUD',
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

  @override
  State<AifinaApp> createState() => _AifinaAppState();
}

final class _AifinaAppState extends State<AifinaApp> {
  final FormActionSessionController _actionController = FormActionSessionController();

  @override
  void dispose() {
    _actionController.dispose();
    widget.session.lifecycle?.dispose();
    super.dispose();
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
    final UiSchemaV2? schema = widget.session.initialSchema;
    if (schema != null) {
      final forms = widget.session.formTransport;
      final transport = widget.session.transport;
      final rawOrgId = widget.session.orgId;
      final orgId = rawOrgId ?? '';
      _actionController.bindScope('$orgId|${schema.schemaId}');
      final FormActionHandler? hostFormHandler = widget.actionHandler ??
          buildHostFormActionHandler(
            orgId: orgId,
            schemaId: schema.schemaId,
            transport: transport,
            formTransport: forms,
            personaTransport: widget.session.personaTransport,
            initialFilters: widget.session.initialFilters,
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
          preview: widget.previewAmount, initialFilters: resolvedFilters,
          window: forms==null?null:(q)=>forms.formRequest(false,q),
          edit: forms==null?null:(q)=>forms.formRequest(true,q),
          onFormAction: composedActionHandler,
          actionController: _actionController,
        );
      final api=widget.session.personaTransport;
      return AfWhitelabelThemeScope(
        theme: brandTheme,
        child: AfBrand(brandTheme.partnerFirmId == null ? null : brandTheme.colors, child: api == null
            ? account
            : AfDualPersonaShell(
                key: ValueKey((api, rawOrgId)),
                api: api,
                account: account,
                orgId: rawOrgId,
                initialSection: widget.initialSection,
              )),
      );
    }
    final ProblemDetails? err = widget.session.unlockProblem;
    return Directionality(
      textDirection: TextDirection.ltr,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          const Text('AiFina 2.0 Standalone Shell'),
          Text(err?.title ?? 'Unlock Required'),
          if (err?.hint != null) Text(err!.hint!),
        ],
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
      : AifinaApp(session: await bootstrapAifinaClient(config))));
}
