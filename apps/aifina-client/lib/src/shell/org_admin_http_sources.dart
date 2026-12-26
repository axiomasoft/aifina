/// Live HTTP data sources for `org_admin` plugins (`L66a` / `Z232`),
/// isolated Studio sandboxes (`L67a` / `Z233`), and extension slot / command
/// bindings (`L79a` / `Z245`).
///
/// Field names strictly mirror `crates/aifina-api/src/routes/{reghub,studio}.rs`
/// and `crates/aifina-reghub/src/persistence.rs`.
library;

import '../extensions/af_webview_sep1865_slot.dart';
import '../transport/aifina_transport.dart';
import 'extension_command_registry.dart';
import 'org_admin_plugins_view.dart';
import 'org_admin_studio_view.dart';

ProblemDetails _orgMismatchError(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.auth.permission_denied',
  status: 403,
  title: 'Forbidden',
  detail: detail,
  retryable: false,
);

ProblemDetails _invalidPayloadError(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_response',
  code: 'aifina.client.invalid_response',
  status: 502,
  title: 'Invalid server response',
  detail: detail,
  retryable: false,
);

OrgPluginMode _parsePluginMode(Object? raw) => switch (raw) {
  'ACTIVE' => OrgPluginMode.active,
  'READ_ONLY' => OrgPluginMode.readOnly,
  _ => OrgPluginMode.disabled,
};

OrgPluginItem _parsePluginItem(Map<Object?, Object?> map, String fallbackOrgId) {
  final moduleId = (map['moduleId'] as String?)?.trim() ?? '';
  final version = (map['version'] as String?)?.trim() ?? '';
  final rawGen = map['generation'];
  final generation = rawGen is int ? rawGen : (rawGen is num ? rawGen.toInt() : 0);
  if (moduleId.isEmpty || version.isEmpty) {
    throw _invalidPayloadError('Plugin item is missing moduleId or version.');
  }
  final rawAbilities = map['requiredAbilities'];
  final abilities = rawAbilities is List<Object?>
      ? rawAbilities.whereType<String>().toList(growable: false)
      : const <String>[];
  return OrgPluginItem(
    moduleId: moduleId,
    version: version,
    generation: generation,
    title: (map['title'] as String?)?.trim() ?? moduleId,
    origin: (map['origin'] as String?)?.trim() ?? '',
    mode: _parsePluginMode(map['mode']),
    requiredAbilities: abilities,
    compatible: map['compatible'] == true,
    compatibilityNote: (map['compatibilityNote'] as String?) ?? '',
    unavailableReason: (map['unavailableReason'] as String?) ?? '',
    orgId: (map['orgId'] as String?) ?? fallbackOrgId,
    sourceConfirmed: map['sourceConfirmed'] == true,
  );
}

OrgStudioSandboxMode _parseSandboxMode(Object? raw) => switch (raw) {
  'ACTIVE' => OrgStudioSandboxMode.active,
  'READ_ONLY' => OrgStudioSandboxMode.readOnly,
  _ => OrgStudioSandboxMode.revoked,
};

OrgStudioSandboxItem _parseSandboxItem(
  Map<Object?, Object?> map,
  String fallbackOrgId,
) {
  final projectId = (map['projectId'] as String?)?.trim() ?? '';
  final version = (map['version'] as String?)?.trim() ?? '';
  if (projectId.isEmpty || version.isEmpty) {
    throw _invalidPayloadError('Sandbox item is missing projectId or version.');
  }
  return OrgStudioSandboxItem(
    projectId: projectId,
    title: (map['title'] as String?)?.trim() ?? projectId,
    version: version,
    sandboxOrgId: (map['sandboxOrgId'] as String?)?.trim() ?? '',
    isSandbox: map['isSandbox'] == true,
    mode: _parseSandboxMode(map['mode']),
    published: map['published'] == true,
    unavailableReason: (map['unavailableReason'] as String?) ?? '',
    orgId: (map['orgId'] as String?) ?? fallbackOrgId,
    sourceConfirmed: map['sourceConfirmed'] == true,
  );
}

int parseModuleMajorVersion(String rawVersion, int fallbackGeneration) {
  final match = RegExp(r'^v?(\d+)').firstMatch(rawVersion.trim());
  if (match != null) {
    final parsed = int.tryParse(match.group(1)!);
    if (parsed != null && parsed > 0) return parsed;
  }
  return fallbackGeneration > 0 ? fallbackGeneration : 1;
}

/// Live HTTP implementation of [OrgAdminPluginsDataSource] backed by
/// `GET /api/v1/plugins?scope=org` and `GET /api/v1/plugins/{moduleId}`.
final class HttpOrgAdminPluginsDataSource implements OrgAdminPluginsDataSource {
  const HttpOrgAdminPluginsDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<OrgPluginListResponse> listPlugins({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'scope=org',
      'limit=$clamped',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('plugins?$query');
    final respOrg = (body['orgId'] as String?) ?? '';
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Plugin catalog response belongs to a different organization.');
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw _invalidPayloadError('Plugin catalog response is missing items array.');
    }
    final items = <OrgPluginItem>[
      for (final raw in rawItems)
        if (raw is Map<Object?, Object?>) _parsePluginItem(raw, respOrg),
    ];
    final nextCursor = body['nextCursor'];
    return OrgPluginListResponse(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadCatalog: body['canReadCatalog'] == true,
      canEnableOrg: body['canEnableOrg'] == true,
      complete: body['complete'] == true,
      nextCursor: nextCursor is String && nextCursor.isNotEmpty ? nextCursor : null,
      items: items,
    );
  }

  @override
  Future<OrgPluginReviewResult> reviewModule({
    required String orgId,
    required String moduleId,
    required int generation,
  }) async {
    final body = await _api.request('plugins/${Uri.encodeComponent(moduleId)}');
    final respOrg = (body['orgId'] as String?) ?? '';
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Plugin review response belongs to a different organization.');
    }
    final rawModule = body['module'];
    if (rawModule is! Map<Object?, Object?>) {
      throw _invalidPayloadError('Plugin review response is missing module object.');
    }
    final item = _parsePluginItem(rawModule, respOrg);
    if (orgId.isNotEmpty && item.orgId != orgId) {
      throw _orgMismatchError('Plugin module belongs to a different organization.');
    }
    return OrgPluginReviewResult(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      module: item,
    );
  }
}

/// Live HTTP implementation of [OrgAdminStudioDataSource] backed by
/// `GET /api/v1/studio/sandboxes` and `GET /api/v1/studio/sandboxes/{projectId}`.
final class HttpOrgAdminStudioDataSource implements OrgAdminStudioDataSource {
  const HttpOrgAdminStudioDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<OrgStudioListResponse> listSandboxes({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) async {
    final clamped = limit.clamp(1, 100);
    final query = <String>[
      'limit=$clamped',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('studio/sandboxes?$query');
    final respOrg = (body['orgId'] as String?) ?? '';
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Studio sandbox list belongs to a different organization.');
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw _invalidPayloadError('Studio sandbox list is missing items array.');
    }
    final items = <OrgStudioSandboxItem>[
      for (final raw in rawItems)
        if (raw is Map<Object?, Object?>) _parseSandboxItem(raw, respOrg),
    ];
    final nextCursor = body['nextCursor'];
    return OrgStudioListResponse(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadStudio: body['canReadStudio'] == true,
      canEditSandbox: body['canEditSandbox'] == true,
      canPublishProd: body['canPublishProd'] == true,
      canChooseSample: body['canChooseSample'] == true,
      complete: body['complete'] == true,
      nextCursor: nextCursor is String && nextCursor.isNotEmpty ? nextCursor : null,
      items: items,
    );
  }

  @override
  Future<OrgStudioOpenResult> openSandbox({
    required String orgId,
    required String projectId,
    required String version,
    required String sandboxOrgId,
  }) async {
    final body = await _api.request('studio/sandboxes/${Uri.encodeComponent(projectId)}');
    final respOrg = (body['orgId'] as String?) ?? '';
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw _orgMismatchError('Studio sandbox belongs to a different organization.');
    }
    final rawSandbox = body['sandbox'];
    if (rawSandbox is! Map<Object?, Object?>) {
      throw _invalidPayloadError('Studio sandbox response is missing sandbox object.');
    }
    final item = _parseSandboxItem(rawSandbox, respOrg);
    if (orgId.isNotEmpty && item.orgId != orgId) {
      throw _orgMismatchError('Studio sandbox item belongs to a different organization.');
    }
    final rawFallback = body['sampleFallbackAllowed'];
    return OrgStudioOpenResult(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      sandbox: item,
      sampleFallbackAllowed: rawFallback is bool ? rawFallback : null,
    );
  }
}

/// Builds a host-owned [AfWebViewSlotController] wired to the live backend
/// `POST /api/v1/reghub/capability/mint` endpoint. Tool calls stay fail-closed
/// unless an explicit host handler is provided.
AfWebViewSlotController buildHttpExtensionSlotController(
  HttpPersonaTransport api, {
  String expectedOrigin = 'aifina-ext://host',
  String activeModuleId = '',
  void Function(double clampedHeight)? onResizeApplied,
  void Function(String direction)? onFocusExit,
  Future<Object?> Function(String name, Map<String, Object?> arguments)? onToolCall,
}) => AfWebViewSlotController(
  expectedOrigin: expectedOrigin,
  onResizeApplied: onResizeApplied ?? (_) {},
  onFocusExit: onFocusExit ?? (_) {},
  onCapabilityMint: (scopes, ttlSeconds) async {
    if (activeModuleId.trim().isEmpty) {
      throw StateError('Extension module is not bound for capability minting');
    }
    return api.request(
      'reghub/capability/mint',
      body: <String, Object?>{
        'moduleId': activeModuleId,
        'scopes': scopes,
        'ttlSeconds': ttlSeconds,
      },
    );
  },
  onToolCall: onToolCall ??
      (name, _) async {
        throw StateError('Extension tool handler is not configured for $name');
      },
);

/// Maps live `GET /api/v1/plugins` items to version-bound [ExtensionCommandEntry]
/// entries. Invoking an entry re-checks the live module state through
/// `GET /api/v1/plugins/{moduleId}` without executing mutating writes.
List<ExtensionCommandEntry> buildExtensionCommandsFromPlugins({
  required HttpPersonaTransport api,
  required String orgId,
  required OrgPluginListResponse catalog,
  required String role,
  required String routeKey,
  required String commandId,
  required String extensionIdPrefix,
  ExtensionShortcut? shortcut,
}) {
  final source = HttpOrgAdminPluginsDataSource(api);
  return <ExtensionCommandEntry>[
    for (final item in catalog.items)
      if (item.orgId == orgId && item.sourceConfirmed)
        ExtensionCommandEntry(
          moduleId: item.moduleId,
          moduleVersion: parseModuleMajorVersion(item.version, item.generation),
          extensionId: '$extensionIdPrefix${item.moduleId}_g${item.generation}',
          commandId: commandId,
          label: item.title,
          routeKey: routeKey,
          role: role,
          tooltip: item.origin,
          enabled: item.canReview,
          assigned: catalog.canReadCatalog && item.canReview,
          shortcut: shortcut,
          onInvoke: (invocation) async {
            final res = await source.reviewModule(
              orgId: orgId,
              moduleId: invocation.moduleId,
              generation: item.generation,
            );
            if (!res.module.canReview) {
              throw ProblemDetails(
                type: 'urn:aifina:problem:client:module_revoked',
                code: 'aifina.reghub.module_revoked',
                status: 403,
                title: 'Module revoked',
                detail: res.module.unavailableReason.isNotEmpty
                    ? res.module.unavailableReason
                    : 'Модуль отключён или отозван.',
                retryable: false,
              );
            }
            return '${res.module.title} (${res.module.version}, g${res.module.generation})';
          },
        ),
  ];
}
