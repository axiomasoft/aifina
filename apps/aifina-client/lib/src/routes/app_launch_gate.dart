part of '../../main.dart';

/// Server-returned invitation preview shown for explicit user confirmation before acceptance.
final class TeamInvitationInfo {
  const TeamInvitationInfo({
    required this.inviteId,
    required this.serverOrigin,
    required this.orgId,
    required this.orgLabel,
    this.taxId = '',
    this.roleHint = '',
    this.targetDocId = '',
    this.targetDocLabel = '',
    this.expiresAt = '',
    this.expired = false,
    this.status = 'pending',
  });

  final String inviteId;
  final String serverOrigin;
  final String orgId;
  final String orgLabel;
  final String taxId;
  final String roleHint;
  final String targetDocId;
  final String targetDocLabel;
  final String expiresAt;
  final bool expired;
  final String status;

  bool get isUsable => !expired && status == 'pending';
}

/// Server-confirmed membership option with distinguishing identifiers and allowed roles.
final class TeamMembershipOption {
  const TeamMembershipOption({
    required this.orgId,
    required this.orgLabel,
    this.taxId = '',
    this.roles = const <String>[],
  });

  final String orgId;
  final String orgLabel;
  final String taxId;
  final List<String> roles;
}

/// Non-secret team binding persisted separately from local `active-org`.
final class TeamTargetRef {
  const TeamTargetRef({
    required this.serverOrigin,
    required this.orgId,
    required this.orgLabel,
    this.taxId = '',
    required this.role,
    required this.screenKey,
    this.targetDocId = '',
    this.targetDocLabel = '',
  });

  static const int currentSchemaVersion = 1;
  static const Set<String> _forbiddenKeys = <String>{
    'token',
    'bearer',
    'bearertoken',
    'accesstoken',
    'refreshtoken',
    'password',
    'secret',
    'invitetoken',
    'invitecode',
    'sessionid',
    'authorization',
  };

  final String serverOrigin;
  final String orgId;
  final String orgLabel;
  final String taxId;
  final String role;
  final String screenKey;
  final String targetDocId;
  final String targetDocLabel;

  Map<String, Object?> toJson() => <String, Object?>{
        'schemaVersion': currentSchemaVersion,
        'serverOrigin': serverOrigin,
        'orgId': orgId,
        'orgLabel': orgLabel,
        'taxId': taxId,
        'role': role,
        'screenKey': screenKey,
        'targetDocId': targetDocId,
        'targetDocLabel': targetDocLabel,
      };

  static TeamTargetRef? tryParse(String raw) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<String, Object?>) return null;
    if (decoded['schemaVersion'] != currentSchemaVersion) return null;
    for (final key in decoded.keys) {
      if (_forbiddenKeys.contains(key.toLowerCase())) return null;
    }
    final origin = decoded['serverOrigin'];
    final orgId = decoded['orgId'];
    final role = decoded['role'];
    final screenKey = decoded['screenKey'];
    if (origin is! String || orgId is! String || role is! String || screenKey is! String) {
      return null;
    }
    final uri = _parseStrictTeamUri(origin);
    if (uri == null || uri.origin != origin || orgId.trim().isEmpty || role.trim().isEmpty || screenKey.trim().isEmpty) {
      return null;
    }
    final rawOrgLabel = decoded['orgLabel'];
    final rawTaxId = decoded['taxId'];
    final rawDocId = decoded['targetDocId'];
    final rawDocLabel = decoded['targetDocLabel'];
    return TeamTargetRef(
      serverOrigin: uri.origin,
      orgId: orgId.trim(),
      orgLabel: rawOrgLabel is String && rawOrgLabel.trim().isNotEmpty ? rawOrgLabel.trim() : orgId.trim(),
      taxId: rawTaxId is String ? rawTaxId.trim() : '',
      role: role.trim(),
      screenKey: screenKey.trim(),
      targetDocId: rawDocId is String ? rawDocId.trim() : '',
      targetDocLabel: rawDocLabel is String ? rawDocLabel.trim() : '',
    );
  }
}

/// Strict team server URI check: HTTPS only, non-empty host, no userInfo/query/fragment.
Uri? _parseStrictTeamUri(String raw) {
  final trimmed = raw.trim();
  final uri = Uri.tryParse(trimmed);
  if (uri == null) return null;
  if (uri.scheme != 'https' || uri.host.isEmpty || uri.userInfo.isNotEmpty) return null;
  if (uri.hasQuery || uri.hasFragment) return null;
  return uri;
}

/// Server boundary for team invitation review, membership lookup, role activation,
/// and target document access re-verification.
abstract interface class TeamInviteGateway {
  Future<TeamInvitationInfo> inspectInvite({required Uri serverUri, required String inviteCode});
  Future<List<TeamMembershipOption>> acceptInvite({required Uri serverUri, required String inviteCode});
  Future<List<TeamMembershipOption>> listMemberships({required HttpWsTransport transport, required Uri serverUri});
  Future<void> requestInvite({required Uri serverUri, required String contactNote});
  Future<void> activateContext({required HttpWsTransport transport, required String orgId, required String role});
  Future<Json> verifyTargetDoc({required HttpWsTransport transport, required String orgId, required String targetDocId});
}

/// Default gateway wired directly to live `aifina-api` endpoints (`ui/shell`, `org/current`,
/// `personas/activate`, `org/switch`, `docs/primary/{docId}`). Invitation lifecycle routes are
/// not yet exposed on `aifina-api` at `HEAD` and fail closed with HTTP 501.
final class DefaultHttpTeamInviteGateway implements TeamInviteGateway {
  const DefaultHttpTeamInviteGateway();

  static ProblemDetails _inviteEndpointUnavailable(String operation) => ProblemDetails(
        type: 'urn:aifina:problem:onboarding:invite_endpoint_unavailable',
        code: 'aifina.onboarding.invite_endpoint_unavailable',
        status: 501,
        title: 'Invitation service not configured',
        detail: 'Server does not expose $operation endpoint.',
        hint: 'Обратитесь к администратору сервера команды для выдачи приглашения.',
      );

  @override
  Future<TeamInvitationInfo> inspectInvite({required Uri serverUri, required String inviteCode}) async =>
      throw _inviteEndpointUnavailable('invite inspection');

  @override
  Future<List<TeamMembershipOption>> acceptInvite({required Uri serverUri, required String inviteCode}) async =>
      throw _inviteEndpointUnavailable('invite acceptance');

  @override
  Future<void> requestInvite({required Uri serverUri, required String contactNote}) async =>
      throw _inviteEndpointUnavailable('invite request');

  @override
  Future<List<TeamMembershipOption>> listMemberships({required HttpWsTransport transport, required Uri serverUri}) async {
    final http = HttpPersonaTransport(transport);
    final shell = await http.request('ui/shell');
    final rawMemberships = shell['memberships'];
    if (rawMemberships is List<Object?>) {
      return [
        for (final item in rawMemberships)
          if (item is Map<String, Object?> && item['orgId'] is String && (item['orgId']! as String).isNotEmpty)
            TeamMembershipOption(
              orgId: item['orgId']! as String,
              orgLabel: (item['orgTitle'] ?? item['orgLabel'] ?? item['orgId'])! as String,
              taxId: item['taxId'] is String ? item['taxId']! as String : '',
              roles: [
                if (item['roles'] is List<Object?>)
                  for (final r in item['roles']! as List<Object?>)
                    if (r is String && r.isNotEmpty) r,
              ],
            ),
      ];
    }
    // Compatibility path for legacy `GET /api/v1/ui/shell` (`{ active, destinations }`).
    final orgReply = await http.request('org/current');
    final orgData = orgReply['data'] is Map<String, Object?> ? orgReply['data']! as Map<String, Object?> : orgReply;
    final orgId = (orgData['orgId'] ?? orgData['id'] ?? shell['orgId']) is String
        ? (orgData['orgId'] ?? orgData['id'] ?? shell['orgId'])! as String
        : '';
    if (orgId.isEmpty) return const <TeamMembershipOption>[];
    final orgLabel = (orgData['name'] ?? orgData['orgTitle'] ?? shell['orgTitle'] ?? orgId) as String;
    final taxId = orgData['taxId'] is String ? orgData['taxId']! as String : '';
    final roles = <String>[];
    if (shell['destinations'] is List<Object?>) {
      for (final d in shell['destinations']! as List<Object?>) {
        if (d is Map<String, Object?> && d['role'] is String && (d['role']! as String).isNotEmpty) {
          roles.add(d['role']! as String);
        }
      }
    }
    return <TeamMembershipOption>[
      TeamMembershipOption(orgId: orgId, orgLabel: orgLabel, taxId: taxId, roles: roles),
    ];
  }

  @override
  Future<void> activateContext({required HttpWsTransport transport, required String orgId, required String role}) async {
    final http = HttpPersonaTransport(transport);
    await http.request(
      'org/switch',
      body: <String, Object?>{'orgId': orgId},
      key: 'cmd_${Ulid().toString().toUpperCase()}',
    );
    await http.request(
      'personas/activate',
      body: <String, Object?>{'targetPersona': role},
      key: 'cmd_${Ulid().toString().toUpperCase()}',
    );
  }

  @override
  Future<Json> verifyTargetDoc({required HttpWsTransport transport, required String orgId, required String targetDocId}) =>
      transport.readPrimaryDoc(targetDocId);
}

final RegExp _kOrgUlidRe = RegExp(r'^org_[0-9A-HJKMNP-TV-Z]{26}$');

bool _isValidOrgId(String raw) => _kOrgUlidRe.hasMatch(raw.trim());

/// Integrity classification for the local database directory on startup.
enum LocalStoreStatus {
  empty,
  readyToUnlock,
  missingPointer,
  corruptPointer,
  missingStoreFiles,
}

/// Snapshot of local pointer and encrypted store files before any unlock or init.
final class LocalStoreInspection {
  const LocalStoreInspection({
    required this.dataDir,
    required this.status,
    this.pointerOrgId = '',
    this.hasDbFile = false,
    this.hasKeystoreFile = false,
    this.draft,
    this.reason = '',
  });

  final String dataDir;
  final LocalStoreStatus status;
  final String pointerOrgId;
  final bool hasDbFile;
  final bool hasKeystoreFile;
  final LocalOnboardingDraft? draft;
  final String reason;

  bool get hasExistingStore => hasDbFile || hasKeystoreFile;

  static LocalStoreInspection inspect(String dataDir) {
    final pointerFile = File('$dataDir/active-org');
    final hasDb = File('$dataDir/standalone.aifina').existsSync();
    final hasKs = File('$dataDir/standalone.aifina.keystore').existsSync();
    final draftFile = File('$dataDir/onboarding-draft.json');
    LocalOnboardingDraft? draft;
    if (draftFile.existsSync()) {
      try {
        draft = LocalOnboardingDraft.tryParse(draftFile.readAsStringSync());
      } on FileSystemException {
        draft = null;
      }
    }
    if (pointerFile.existsSync()) {
      String raw = '';
      try {
        raw = pointerFile.readAsStringSync().trim();
      } on FileSystemException {
        return LocalStoreInspection(
          dataDir: dataDir,
          status: LocalStoreStatus.corruptPointer,
          hasDbFile: hasDb,
          hasKeystoreFile: hasKs,
          draft: draft,
          reason: 'Не удалось прочитать указатель active-org.',
        );
      }
      if (!_isValidOrgId(raw)) {
        return LocalStoreInspection(
          dataDir: dataDir,
          status: LocalStoreStatus.corruptPointer,
          hasDbFile: hasDb,
          hasKeystoreFile: hasKs,
          draft: draft,
          reason: 'Указатель active-org повреждён или имеет неверный формат.',
        );
      }
      if (!hasDb || !hasKs) {
        return LocalStoreInspection(
          dataDir: dataDir,
          status: LocalStoreStatus.missingStoreFiles,
          pointerOrgId: raw,
          hasDbFile: hasDb,
          hasKeystoreFile: hasKs,
          draft: draft,
          reason: 'Отсутствуют файлы базы или хранилища ключей для указанной организации.',
        );
      }
      return LocalStoreInspection(
        dataDir: dataDir,
        status: LocalStoreStatus.readyToUnlock,
        pointerOrgId: raw,
        hasDbFile: true,
        hasKeystoreFile: true,
        draft: draft,
      );
    }
    if (hasDb || hasKs) {
      return LocalStoreInspection(
        dataDir: dataDir,
        status: LocalStoreStatus.missingPointer,
        pointerOrgId: draft != null && _isValidOrgId(draft.orgId) ? draft.orgId : '',
        hasDbFile: hasDb,
        hasKeystoreFile: hasKs,
        draft: draft,
        reason: 'Обнаружены файлы локальной базы без указателя active-org.',
      );
    }
    return LocalStoreInspection(
      dataDir: dataDir,
      status: LocalStoreStatus.empty,
      draft: draft,
    );
  }
}

/// Non-secret snapshot of a committed company onboarding record read from `onboarding.state`.
final class _CompanySnapshot {
  const _CompanySnapshot({
    required this.orgId,
    required this.persona,
    required this.name,
    required this.nameSource,
    required this.taxId,
    required this.regime,
    required this.regimeVersion,
    required this.currentRegimeVersion,
    required this.confirmed,
    required this.confirmedRegime,
    required this.confirmedAt,
    required this.confirmedBy,
    required this.creationKey,
    required this.pending,
    required this.hasFinancialData,
    required this.entryCount,
    required this.nextTask,
  });

  final String orgId;
  final String persona;
  final String name;
  final String nameSource;
  final String taxId;
  final String regime;
  final String regimeVersion;
  final String currentRegimeVersion;
  final bool confirmed;
  final String confirmedRegime;
  final int? confirmedAt;
  final String confirmedBy;
  final String creationKey;
  final bool pending;
  final bool hasFinancialData;
  final int entryCount;
  final String nextTask;

  static bool looksCommitted(Json state) =>
      state['branch'] == 'company' &&
      ((state['orgId'] is String && (state['orgId']! as String).isNotEmpty) ||
          (state['regime'] is String && (state['regime']! as String).isNotEmpty) ||
          state['confirmed'] == true ||
          (state['persona'] is String && (state['persona']! as String).isNotEmpty));

  factory _CompanySnapshot.fromState(Json state, {required String fallbackOrgId}) {
    String str(String k, [String fb = '']) {
      final v = state[k];
      return v is String ? v : fb;
    }

    final rawEntries = state['entryCount'];
    final entryCount = rawEntries is int
        ? rawEntries
        : rawEntries is num
            ? rawEntries.toInt()
            : 0;
    final rawConfirmedAt = state['confirmedAt'];
    final confirmedAt = rawConfirmedAt is int
        ? rawConfirmedAt
        : rawConfirmedAt is num
            ? rawConfirmedAt.toInt()
            : null;
    final regime = str('regime');
    final confirmedRegime = str('confirmedRegime');
    return _CompanySnapshot(
      orgId: str('orgId', fallbackOrgId),
      persona: str('persona'),
      name: str('name'),
      nameSource: str('nameSource', 'legacy_unknown'),
      taxId: str('taxId'),
      regime: regime,
      regimeVersion: str('regimeVersion'),
      currentRegimeVersion: str('currentRegimeVersion'),
      confirmed: state['confirmed'] == true || confirmedAt != null,
      confirmedRegime: confirmedRegime.isNotEmpty ? confirmedRegime : (confirmedAt != null ? regime : ''),
      confirmedAt: confirmedAt,
      confirmedBy: str('confirmedBy'),
      creationKey: str('creationKey'),
      pending: state['pending'] == true,
      hasFinancialData: state['hasFinancialData'] == true || entryCount > 0,
      entryCount: entryCount,
      nextTask: str('nextTask'),
    );
  }
}

/// Non-secret setup draft persisted separately from passwords and recovery words.
final class LocalOnboardingDraft {
  const LocalOnboardingDraft({
    required this.orgId,
    required this.branch,
    this.persona = 'owner',
    this.taxId = '',
    this.name = '',
    this.nameSource = '',
    this.regime = '',
    this.previousRegime = '',
    this.regimeVersion = '',
    this.confirmedRegime = '',
    this.confirmedRegimeVersion = '',
    this.regimeChanged = false,
    this.enriched = false,
    this.pendingCmdId = '',
    this.pendingOutcomeUnknown = false,
  });

  static const int currentSchemaVersion = 1;
  static const Set<String> _forbiddenKeys = <String>{
    'password',
    'masterpassword',
    'recovery',
    'recoverymnemonic',
    'recoverymnemonic24words',
    'token',
    'bearertoken',
    'secret',
    'invitecode',
  };

  final String orgId;
  final String branch;
  final String persona;
  final String taxId;
  final String name;
  final String nameSource;
  final String regime;
  final String previousRegime;
  final String regimeVersion;
  final String confirmedRegime;
  final String confirmedRegimeVersion;
  final bool regimeChanged;
  final bool enriched;
  final String pendingCmdId;
  final bool pendingOutcomeUnknown;

  List<String> get missingCompanyFields => <String>[
        if (taxId.trim().isEmpty) 'ИНН',
        if (name.trim().isEmpty) 'Название',
        if (regime.trim().isEmpty) 'Налоговый режим',
      ];

  Map<String, Object?> toJson() => <String, Object?>{
        'schemaVersion': currentSchemaVersion,
        'orgId': orgId,
        'branch': branch,
        'persona': persona,
        'taxId': taxId,
        'name': name,
        if (nameSource.isNotEmpty) 'nameSource': nameSource,
        'regime': regime,
        if (previousRegime.isNotEmpty) 'previousRegime': previousRegime,
        if (regimeVersion.isNotEmpty) 'regimeVersion': regimeVersion,
        if (confirmedRegime.isNotEmpty) 'confirmedRegime': confirmedRegime,
        if (confirmedRegimeVersion.isNotEmpty) 'confirmedRegimeVersion': confirmedRegimeVersion,
        if (regimeChanged) 'regimeChanged': true,
        'enriched': enriched,
        'pendingCmdId': pendingCmdId,
        if (pendingOutcomeUnknown) 'pendingOutcomeUnknown': true,
      };

  static LocalOnboardingDraft? tryParse(String raw) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<String, Object?>) return null;
    if (decoded['schemaVersion'] != currentSchemaVersion) return null;
    for (final key in decoded.keys) {
      if (_forbiddenKeys.contains(key.toLowerCase())) return null;
    }
    final orgId = decoded['orgId'];
    final branch = decoded['branch'];
    if (orgId is! String || !_isValidOrgId(orgId) || branch is! String || branch.trim().isEmpty) {
      return null;
    }
    return LocalOnboardingDraft(
      orgId: orgId.trim(),
      branch: branch.trim(),
      persona: decoded['persona'] is String && (decoded['persona']! as String).isNotEmpty
          ? decoded['persona']! as String
          : 'owner',
      taxId: decoded['taxId'] is String ? decoded['taxId']! as String : '',
      name: decoded['name'] is String ? decoded['name']! as String : '',
      nameSource: decoded['nameSource'] is String ? decoded['nameSource']! as String : '',
      regime: decoded['regime'] is String ? decoded['regime']! as String : '',
      previousRegime: decoded['previousRegime'] is String ? decoded['previousRegime']! as String : '',
      regimeVersion: decoded['regimeVersion'] is String ? decoded['regimeVersion']! as String : '',
      confirmedRegime: decoded['confirmedRegime'] is String ? decoded['confirmedRegime']! as String : '',
      confirmedRegimeVersion:
          decoded['confirmedRegimeVersion'] is String ? decoded['confirmedRegimeVersion']! as String : '',
      regimeChanged: decoded['regimeChanged'] == true,
      enriched: decoded['enriched'] == true,
      pendingCmdId: decoded['pendingCmdId'] is String ? decoded['pendingCmdId']! as String : '',
      pendingOutcomeUnknown: decoded['pendingOutcomeUnknown'] == true,
    );
  }
}

/// Adapter seam for local store lifecycle and onboarding state queries.
abstract interface class LocalStoreAdapter {
  Future<BootstrappedAifinaClient> openExisting({
    required AifinaLaunchConfig config,
    required String orgId,
    required KeystoreUnlockCredential credential,
  });

  Future<({BootstrappedAifinaClient session, String recoveryMnemonic24Words, Json profile})> createNew({
    required AifinaLaunchConfig config,
    required String orgId,
    required String branch,
    required String masterPassword,
  });

  Future<Json> readOnboardingState(BootstrappedAifinaClient session, String orgId);
  Future<Json> loadOnboardingProfile(BootstrappedAifinaClient session);
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    Json payload,
    String cmdId,
  );
}

final class _DefaultLocalStoreAdapter implements LocalStoreAdapter {
  const _DefaultLocalStoreAdapter();

  @override
  Future<BootstrappedAifinaClient> openExisting({
    required AifinaLaunchConfig config,
    required String orgId,
    required KeystoreUnlockCredential credential,
  }) =>
      bootstrapAifinaClient(
        AifinaLaunchConfig(
          orgId: orgId,
          appDataDir: config.appDataDir,
          authoritySealDir: config.authoritySealDir,
          nativeLibraryPath: config.nativeLibraryPath,
          osVaultMode: config.osVaultMode,
          initialSchemaId: config.initialSchemaId,
        ),
        credential: credential,
      );

  @override
  Future<({BootstrappedAifinaClient session, String recoveryMnemonic24Words, Json profile})> createNew({
    required AifinaLaunchConfig config,
    required String orgId,
    required String branch,
    required String masterPassword,
  }) async {
    await initAifinaRustLib(libraryPath: config.nativeLibraryPath);
    final demo = branch == 'demo';
    final suffix = demo ? '/sandbox/demo_gorizont/$orgId' : '';
    final init = await FrbNativeRustBridgeInvoker.initializeLocalCore(
      appDataDir: '${config.resolveAppDataDir()}$suffix',
      orgId: orgId,
      masterPassword: masterPassword,
      authoritySealDir: '${config.resolveAuthoritySealDir()}$suffix',
      osVaultMode: config.osVaultMode,
    );
    final host = FrbNativeTransport(init.invoker);
    final lifecycle = AifinaLifecycleCoordinator(host);
    await lifecycle.attach();
    final persona = NativePersonaTransport(host);
    final opened = BootstrappedAifinaClient(
      orgId: orgId,
      transport: host,
      lifecycle: lifecycle,
      formTransport: host,
      initialSchema: await host.fetchUiSchemaV2(config.initialSchemaId),
      personaTransport: persona,
    );
    final profile = await persona.load('onboarding.profile');
    return (
      session: opened,
      recoveryMnemonic24Words: demo ? '' : init.recoveryMnemonic24Words,
      profile: profile,
    );
  }

  @override
  Future<Json> readOnboardingState(BootstrappedAifinaClient session, String orgId) =>
      (session.personaTransport! as NativePersonaTransport)
          .migrationOperation(<String, Object?>{'key': 'onboarding.state'}, const <String, Object?>{}, orgId, '');

  @override
  Future<Json> loadOnboardingProfile(BootstrappedAifinaClient session) =>
      (session.personaTransport! as NativePersonaTransport).load('onboarding.profile');

  @override
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    Json payload,
    String cmdId,
  ) =>
      (session.personaTransport! as NativePersonaTransport).migrationOperation(
        const <String, Object?>{'write': true, 'key': 'onboarding.start'},
        payload,
        orgId,
        cmdId,
      );
}

/// Available bank account option exposed for first statement selection (A13/F14).
final class StatementAccountOption {
  const StatementAccountOption({required this.id, required this.label});

  final String id;
  final String label;
}

/// Statement import access policy resolved by the provider (`bank.statement.import_match`).
final class StatementAccessState {
  const StatementAccessState({
    required this.canImport,
    this.responsibleLabel = '',
    this.accounts = const <StatementAccountOption>[],
  });

  final bool canImport;
  final String responsibleLabel;
  final List<StatementAccountOption> accounts;
}

/// Non-secret org-scoped state for the first bank statement step (A13/F14).
final class StatementStepState {
  const StatementStepState({
    required this.orgId,
    this.status = 'open', // open | deferred | account_selected | uploaded
    this.selectedAccountId = '',
    this.selectedAccountLabel = '',
    this.responsibleLabel = '',
    this.lastNotice = '',
  });

  static const int currentSchemaVersion = 1;
  static const Set<String> _forbiddenKeys = <String>{
    'token',
    'bearer',
    'bearertoken',
    'accesstoken',
    'refreshtoken',
    'password',
    'secret',
    'authorization',
    'sessionid',
    'cookie',
    'filebytes',
    'statementcontent',
  };

  final String orgId;
  final String status;
  final String selectedAccountId;
  final String selectedAccountLabel;
  final String responsibleLabel;
  final String lastNotice;

  bool get isUploaded => status == 'uploaded';

  Map<String, Object?> toJson() => <String, Object?>{
        'schemaVersion': currentSchemaVersion,
        'orgId': orgId.trim(),
        'status': status,
        'selectedAccountId': selectedAccountId,
        'selectedAccountLabel': selectedAccountLabel,
        'responsibleLabel': responsibleLabel,
        'lastNotice': lastNotice,
      };

  static StatementStepState? tryParse(String raw, {required String expectedOrgId}) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<Object?, Object?>) return null;
    for (final key in decoded.keys) {
      if (key is String && _forbiddenKeys.contains(key.toLowerCase())) return null;
    }
    final version = decoded['schemaVersion'];
    if (version != null && version != currentSchemaVersion) return null;
    final storedOrg = decoded['orgId'];
    final expected = expectedOrgId.trim();
    if (storedOrg is String && storedOrg.trim().isNotEmpty && expected.isNotEmpty) {
      if (storedOrg.trim() != expected) return null;
    }
    final rawStatus = decoded['status'];
    final status = rawStatus == 'deferred' || rawStatus == 'account_selected' || rawStatus == 'uploaded'
        ? rawStatus as String
        : 'open';
    final map = decoded;
    String str(String k) {
      final v = map[k];
      return v is String ? v : '';
    }
    return StatementStepState(
      orgId: storedOrg is String && storedOrg.trim().isNotEmpty ? storedOrg.trim() : expected,
      status: status,
      selectedAccountId: str('selectedAccountId'),
      selectedAccountLabel: str('selectedAccountLabel'),
      responsibleLabel: str('responsibleLabel'),
      lastNotice: str('lastNotice'),
    );
  }
}

/// Non-secret snapshot of the isolated demo onboarding state returned by `onboarding.state`
/// or `onboarding.demo_reset`. Missing extended fields (legacy bridge replies) fail closed
/// to demo marking with external actions disabled.
final class DemoStateSnapshot {
  const DemoStateSnapshot({
    this.onboardingId = '',
    this.demoLabel = 'ДЕМО-РЕЖИМ',
    this.isDemo = true,
    this.externalActionsAllowed = false,
    this.demoOps = 0,
    this.demoEntryCount = 0,
    this.demoArchived = false,
    this.demoArchivedAt,
    this.isLegacyResponse = false,
  });

  final String onboardingId;
  final String demoLabel;
  final bool isDemo;
  final bool externalActionsAllowed;
  final int demoOps;
  final int demoEntryCount;
  final bool demoArchived;
  final int? demoArchivedAt;
  final bool isLegacyResponse;

  static bool hasScopeCollision(Json state) {
    if (state['isDemo'] == false) return true;
    if (state['externalActionsAllowed'] == true) return true;
    final rawBranch = state['branch'];
    if (rawBranch is String && rawBranch.trim().isNotEmpty && rawBranch.trim() != 'demo') {
      return true;
    }
    return false;
  }

  static int _readInt(Object? raw) {
    if (raw is int) return raw;
    if (raw is num) return raw.toInt();
    return 0;
  }

  static DemoStateSnapshot fromState(Json state, {DemoStateSnapshot? fallback}) {
    final rawLabel = state['demoLabel'];
    final hasLabel = rawLabel is String && rawLabel.trim().isNotEmpty;
    final hasExternalFlag = state['externalActionsAllowed'] is bool;
    final rawArchivedAt = state['demoArchivedAt'];
    final archivedAt = rawArchivedAt is int
        ? rawArchivedAt
        : rawArchivedAt is num
            ? rawArchivedAt.toInt()
            : fallback?.demoArchivedAt;
    return DemoStateSnapshot(
      onboardingId: state['onboardingId'] is String && (state['onboardingId']! as String).isNotEmpty
          ? state['onboardingId']! as String
          : (fallback?.onboardingId ?? ''),
      demoLabel: hasLabel ? rawLabel.trim() : (fallback?.demoLabel ?? 'ДЕМО-РЕЖИМ'),
      isDemo: state['isDemo'] != false,
      externalActionsAllowed: state['externalActionsAllowed'] == true,
      demoOps: state.containsKey('demoOps') ? _readInt(state['demoOps']) : (fallback?.demoOps ?? 0),
      demoEntryCount:
          state.containsKey('demoEntryCount') ? _readInt(state['demoEntryCount']) : (fallback?.demoEntryCount ?? 0),
      demoArchived: state.containsKey('demoArchived') ? state['demoArchived'] == true : (fallback?.demoArchived ?? false),
      demoArchivedAt: archivedAt,
      isLegacyResponse: !hasLabel || !hasExternalFlag,
    );
  }
}

/// Optional boundary for isolated demo bridge operations (defaults to `NativePersonaTransport`).
abstract interface class DemoGateway {
  Future<Json> readDemoState(BootstrappedAifinaClient session, String orgId);
  Future<Json> createDemoInvoice(BootstrappedAifinaClient session, String orgId, String cmdId);
  Future<Json> resetDemo(BootstrappedAifinaClient session, String orgId, String cmdId);
  Future<Json> attemptExternalAction(BootstrappedAifinaClient session, String orgId, String cmdId);
  Future<Json> exportOsv(BootstrappedAifinaClient session, String orgId, String kind);
}

final class _DefaultDemoGateway implements DemoGateway {
  const _DefaultDemoGateway();

  PersonaTransport _api(BootstrappedAifinaClient session) => session.personaTransport!;

  @override
  Future<Json> readDemoState(BootstrappedAifinaClient session, String orgId) =>
      _api(session).migrationOperation(const <String, Object?>{'key': 'onboarding.state'}, const <String, Object?>{}, orgId, '');

  @override
  Future<Json> createDemoInvoice(BootstrappedAifinaClient session, String orgId, String cmdId) =>
      _api(session).migrationOperation(
        const <String, Object?>{'write': true, 'key': 'onboarding.demo_invoice'},
        const <String, Object?>{},
        orgId,
        cmdId,
      );

  @override
  Future<Json> resetDemo(BootstrappedAifinaClient session, String orgId, String cmdId) =>
      _api(session).migrationOperation(
        const <String, Object?>{'write': true, 'key': 'onboarding.demo_reset'},
        const <String, Object?>{},
        orgId,
        cmdId,
      );

  @override
  Future<Json> attemptExternalAction(BootstrappedAifinaClient session, String orgId, String cmdId) =>
      _api(session).migrationOperation(
        const <String, Object?>{'write': true, 'key': 'bank.push_payment_order_draft'},
        const <String, Object?>{},
        orgId,
        cmdId,
      );

  @override
  Future<Json> exportOsv(BootstrappedAifinaClient session, String orgId, String kind) async {
    final currency = (await _api(session).load('onboarding.profile'))['currency'];
    return _api(session).migrationOperation(
      <String, Object?>{'key': 'reports.osv.$kind'},
      <String, Object?>{
        'currency': currency,
        'bookCode': 'MGMT',
        'period': const <String, Object?>{'start': '2026-03-01', 'end': '2026-03-31'},
      },
      orgId,
      '',
    );
  }
}

/// Snapshot of the user's working base and form state captured before entering demo.
final class _WorkingBaseReturnSnapshot {
  const _WorkingBaseReturnSnapshot({
    required this.branch,
    required this.session,
    required this.ready,
    required this.accepted,
    required this.role,
    required this.openStatements,
    required this.recovery,
    required this.createdCompany,
    required this.pointerOrgId,
    required this.returnActionLabel,
    required this.taxId,
    required this.name,
    required this.nameSource,
    required this.regime,
    required this.previousRegime,
    required this.regimeVersion,
    required this.confirmed,
    required this.confirmedRegime,
    required this.confirmedRegimeVersion,
    required this.enriched,
    required this.draftNotice,
    required this.pendingCmdId,
    required this.pendingOutcomeUnknown,
  });

  final String branch;
  final BootstrappedAifinaClient? session;
  final bool ready;
  final bool accepted;
  final String role;
  final bool openStatements;
  final String recovery;
  final _CompanySnapshot? createdCompany;
  final String pointerOrgId;
  final String returnActionLabel;
  final String taxId;
  final String name;
  final String nameSource;
  final String regime;
  final String previousRegime;
  final String regimeVersion;
  final bool confirmed;
  final String confirmedRegime;
  final String confirmedRegimeVersion;
  final bool enriched;
  final String draftNotice;
  final String pendingCmdId;
  final bool pendingOutcomeUnknown;
}

class AppLaunchGate extends StatefulWidget {
  const AppLaunchGate({
    super.key,
    required this.config,
    this.lookup,
    this.teamGateway,
    this.httpExecutor,
    this.localStore,
    this.demoGateway,
    this.statementAccessLoader,
    this.statementFilePicker,
    this.onStatementSelected,
  });

  final AifinaLaunchConfig config;
  final Future<String?> Function(String)? lookup;
  final TeamInviteGateway? teamGateway;
  final HttpJsonExecutor? httpExecutor;
  final LocalStoreAdapter? localStore;
  final DemoGateway? demoGateway;
  final Future<StatementAccessState> Function(BootstrappedAifinaClient session, String orgId, String role)?
      statementAccessLoader;
  final Future<String?> Function(StatementAccountOption account)? statementFilePicker;
  final Future<void> Function(StatementAccountOption account, String filePath)? onStatementSelected;

  @override
  State<AppLaunchGate> createState() => _Launch();
}

class _Launch extends State<AppLaunchGate> {
  String branch = '', message = '', supportRef = '', role = 'owner', regime = '', taxId = '', name = '', server = '', recovery = '';
  bool showHelp = false, errorIsLocal = false, showSupportCode = false;
  final SupportCodeRecoveryController _supportCodeController = SupportCodeRecoveryController();
  String _teamStep = 'server'; // server | invite_review | membership_select | request_invite | team_resume
  String _selectedOrgId = '';
  String _selectedTeamRole = '';
  String _requestContact = '';
  String _targetDocLabel = '';
  String _verifiedTargetDocId = '';
  bool _teamRequestSent = false;
  bool _teamInviteExpired = false;
  bool _teamNoMembership = false;
  String _activeDataDir = '';
  String _activeSealDir = '';
  String _recoveryOrgId = '';
  String _pendingCmdId = '';
  String _draftNotice = '';
  String _nameSource = '';
  String _lookupStatus = '';
  bool _lookupInFlight = false;
  bool _lookupSuggestedPendingConfirm = false;
  int _taxIdVersion = 0;
  int _nameEditVersion = 0;
  int _lookupSeq = 0;
  String _activeRegimeVersion = '';
  String _previousRegime = '';
  String _confirmedRegime = '';
  String _confirmedRegimeVersion = '';
  bool _regimeChanged = false;
  bool _regimeVersionStale = false;
  bool _pendingOutcomeUnknown = false;
  bool _unknownOutcomeCheckedEmpty = false;
  bool _companyRecovered = false;
  bool _companySnapshotUnverified = false;
  String _companyMismatchNotice = '';
  Map<String, String> _companyFieldErrors = const <String, String>{};
  _CompanySnapshot? _createdCompany;
  bool _resumeRequiresSetup = false;
  bool _migrationWorkspaceAllowed = false;
  int _statementEpoch = 0;
  bool _statementPanelOpen = false;
  bool _statementLoading = false;
  bool _statementUnavailable = false;
  String _statementStatus = 'open'; // open | deferred | account_selected | uploaded
  String _statementNotice = '';
  String _statementResponsible = '';
  bool _statementCanImport = false;
  bool _statementAccessLoaded = false;
  List<StatementAccountOption> _statementAccounts = const <StatementAccountOption>[];
  String _selectedStatementAccountId = '';
  String _selectedStatementAccountLabel = '';
  int _teamEpoch = 0;
  int _activeRunId = 0;
  int _demoEpoch = 0;
  _WorkingBaseReturnSnapshot? _workingReturn;
  DemoStateSnapshot? _demoState;
  String _demoStatus = '';
  String _demoLastEntryId = '';
  String _demoPendingInvoiceKey = '';
  bool _demoInvoiceOutcomeUnknown = false;
  bool _demoInvoiceCheckedMissing = false;
  bool _demoBusy = false;
  bool _demoWithdrawn = false;
  String _demoWithdrawReason = '';
  int _demoExternalAttemptCount = 0;
  int _demoExternalEffectCount = 0;
  String _demoExternalStatus = '';
  bool _demoResetCompleted = false;
  String _demoResetKey = '';
  bool _demoActionPendingReturnFocus = false;
  final _demoReturnFocusNode = FocusNode(debugLabel: 'demo_return_focus');
  bool confirmed = false, busy = false, enriched = false, ready = false, accepted = false, openStatements = false;
  final password = TextEditingController();
  final _serverController = TextEditingController();
  final _inviteCodeController = TextEditingController();
  final _targetDocController = TextEditingController();
  final _altDataDirController = TextEditingController();
  final _recoveryOrgController = TextEditingController();
  final _taxIdController = TextEditingController();
  final _nameController = TextEditingController();
  BootstrappedAifinaClient? session;
  Json? profile;
  TeamInvitationInfo? _pendingInvite;
  List<TeamMembershipOption> _memberships = const <TeamMembershipOption>[];
  TeamTargetRef? _savedTeamBinding;
  LocalStoreInspection? _localInspection;

  String get org => session!.orgId!;
  NativePersonaTransport get api => session!.personaTransport! as NativePersonaTransport;
  AifinaLaunchConfig get config => widget.config;
  TeamInviteGateway get _gateway => widget.teamGateway ?? const DefaultHttpTeamInviteGateway();
  LocalStoreAdapter get _localStore => widget.localStore ?? const _DefaultLocalStoreAdapter();
  DemoGateway get _demoGateway => widget.demoGateway ?? const _DefaultDemoGateway();
  AifinaLaunchConfig get _effectiveLocalConfig => AifinaLaunchConfig(
        appDataDir: _activeDataDir,
        authoritySealDir: _activeSealDir,
        nativeLibraryPath: config.nativeLibraryPath,
        osVaultMode: config.osVaultMode,
        initialSchemaId: config.initialSchemaId,
      );
  File get pointer => File('$_activeDataDir/active-org');
  File get _draftFile => File('$_activeDataDir/onboarding-draft.json');
  File get _teamBindingFile => File('${config.resolveAppDataDir()}/team-binding.json');

  void _refreshLocalInspection() {
    _localInspection = LocalStoreInspection.inspect(_activeDataDir);
    if (_localInspection!.pointerOrgId.isNotEmpty) {
      _recoveryOrgId = _localInspection!.pointerOrgId;
      _recoveryOrgController.text = _recoveryOrgId;
    }
    _resumeRequiresSetup = _localInspection!.draft != null;
  }

  void _writeFileAtomic(File target, String content) {
    if (!target.parent.existsSync()) target.parent.createSync(recursive: true);
    final tmp = File('${target.path}.tmp');
    tmp.writeAsStringSync(content, flush: true);
    tmp.renameSync(target.path);
  }

  void _syncController(TextEditingController ctrl, String value) {
    if (ctrl.text != value) {
      ctrl.value = TextEditingValue(
        text: value,
        selection: TextSelection.collapsed(offset: value.length),
      );
    }
  }

  void _setTaxIdValue(String value) {
    taxId = value;
    _syncController(_taxIdController, value);
  }

  void _setNameValue(String value) {
    name = value;
    _syncController(_nameController, value);
  }

  void _clearCompanyConfirmation() {
    confirmed = false;
    _confirmedRegime = '';
    _confirmedRegimeVersion = '';
  }

  void _clearCompanyFieldError(String fieldPointer) {
    if (!_companyFieldErrors.containsKey(fieldPointer)) return;
    final next = Map<String, String>.from(_companyFieldErrors)..remove(fieldPointer);
    _companyFieldErrors = next;
  }

  String _profileRegimeVersion(Json? loadedProfile) {
    final raw = loadedProfile?['regimeVersion'];
    return raw is String ? raw.trim() : '';
  }

  void _applyProfile(Json? loadedProfile) {
    profile = loadedProfile;
    _activeRegimeVersion = _profileRegimeVersion(loadedProfile);
  }

  Json? _tryDecodeHintJson(String? raw) {
    if (raw == null || raw.trim().isEmpty) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    return decoded is Map<String, Object?> ? decoded : null;
  }

  void _saveLocalDraft(String orgId, {String? activeBranch}) {
    if (!_isValidOrgId(orgId)) return;
    final draft = LocalOnboardingDraft(
      orgId: orgId,
      branch: activeBranch ?? (branch == 'unlock' ? 'company' : branch),
      persona: role,
      taxId: taxId,
      name: name,
      nameSource: _nameSource,
      regime: regime,
      previousRegime: _previousRegime,
      regimeVersion: _activeRegimeVersion,
      confirmedRegime: _confirmedRegime,
      confirmedRegimeVersion: _confirmedRegimeVersion,
      regimeChanged: _regimeChanged,
      enriched: enriched,
      pendingCmdId: _pendingCmdId,
      pendingOutcomeUnknown: _pendingOutcomeUnknown,
    );
    _writeFileAtomic(_draftFile, jsonEncode(draft.toJson()));
  }

  void _deleteLocalDraft() {
    if (_draftFile.existsSync()) _draftFile.deleteSync();
    _draftNotice = '';
    _pendingCmdId = '';
    _pendingOutcomeUnknown = false;
    _unknownOutcomeCheckedEmpty = false;
    _resumeRequiresSetup = false;
  }

  void _applyDraft(LocalOnboardingDraft? draft) {
    if (draft == null) {
      _draftNotice = 'Черновик настройки не найден. Несохранённые поля нужно заполнить заново: ИНН, название, налоговый режим.';
      _clearCompanyConfirmation();
      return;
    }
    role = draft.persona;
    _setTaxIdValue(draft.taxId);
    _setNameValue(draft.name);
    enriched = draft.enriched;
    if (draft.nameSource.isNotEmpty) {
      _nameSource = draft.nameSource;
      _lookupSuggestedPendingConfirm = draft.nameSource == 'lookup_suggested';
    } else if (draft.name.trim().isNotEmpty) {
      _nameSource = draft.enriched ? 'lookup_suggested' : 'manual';
      _lookupSuggestedPendingConfirm = draft.enriched;
    } else {
      _nameSource = '';
      _lookupSuggestedPendingConfirm = false;
    }
    regime = draft.regime;
    _previousRegime = draft.previousRegime;
    _regimeChanged = draft.regimeChanged;
    _pendingCmdId = draft.pendingCmdId;
    _pendingOutcomeUnknown = draft.pendingOutcomeUnknown;
    _regimeVersionStale = draft.regimeVersion.isNotEmpty &&
        _activeRegimeVersion.isNotEmpty &&
        draft.regimeVersion != _activeRegimeVersion;
    _clearCompanyConfirmation();
    final missing = draft.missingCompanyFields;
    if (_pendingOutcomeUnknown && _pendingCmdId.isNotEmpty) {
      _draftNotice = 'Ответ на создание компании не получен. Сначала проверьте статус записи по ключу $_pendingCmdId.';
    } else if (_regimeVersionStale) {
      _draftNotice = 'Черновик восстановлен. Условия налоговых режимов изменились — подтвердите режим заново.';
    } else {
      _draftNotice = missing.isEmpty
          ? 'Черновик восстановлен. Подтвердите налоговый режим перед сохранением.'
          : 'Черновик восстановлен. Несохранённые поля: ${missing.join(', ')}.';
    }
  }

  @override
  void initState() {
    super.initState();
    _activeDataDir = config.resolveAppDataDir();
    _activeSealDir = config.resolveAuthoritySealDir();
    _altDataDirController.text = _activeDataDir;
    _refreshLocalInspection();
    final initialServer = config.cloudServerUri;
    server = initialServer != null &&
            initialServer.scheme == 'https' &&
            initialServer.host.isNotEmpty &&
            initialServer.userInfo.isEmpty
        ? initialServer.origin
        : '';
    _serverController.text = server;
    if (config.inviteId != null) _inviteCodeController.text = config.inviteId!;
    if (config.targetDocId != null) _targetDocController.text = config.targetDocId!;
    if (_teamBindingFile.existsSync()) {
      try {
        _savedTeamBinding = TeamTargetRef.tryParse(_teamBindingFile.readAsStringSync());
      } on FileSystemException {
        _savedTeamBinding = null;
      }
    }
    switch (_localInspection!.status) {
      case LocalStoreStatus.readyToUnlock:
        branch = 'unlock';
      case LocalStoreStatus.corruptPointer:
      case LocalStoreStatus.missingPointer:
      case LocalStoreStatus.missingStoreFiles:
        branch = 'local_recovery';
      case LocalStoreStatus.empty:
        if (_savedTeamBinding != null) {
          branch = 'team';
          _teamStep = 'team_resume';
          server = _savedTeamBinding!.serverOrigin;
          _serverController.text = server;
          _selectedOrgId = _savedTeamBinding!.orgId;
          _selectedTeamRole = _savedTeamBinding!.role;
          _targetDocController.text = _savedTeamBinding!.targetDocId;
          _targetDocLabel = _savedTeamBinding!.targetDocLabel;
        }
    }
  }

  @override
  void dispose() {
    ++_teamEpoch;
    ++_lookupSeq;
    ++_demoEpoch;
    _demoReturnFocusNode.dispose();
    password.dispose();
    _supportCodeController.clearOnCollapseOrRevocation();
    _serverController.dispose();
    _inviteCodeController.dispose();
    _targetDocController.dispose();
    _altDataDirController.dispose();
    _recoveryOrgController.dispose();
    _taxIdController.dispose();
    _nameController.dispose();
    super.dispose();
  }

  void _disposeSession() {
    final current = session;
    session = null;
    current?.lifecycle?.dispose();
  }

  Uri? _validatedTeamUri() {
    final uri = _parseStrictTeamUri(server);
    if (uri == null) {
      message = 'Укажите корректный адрес сервера команды (HTTPS, без логина и параметров).';
      return null;
    }
    if (Platform.environment.containsKey('AIFINA_BEARER_TOKEN') &&
        config.cloudServerUri != null &&
        uri.origin != config.cloudServerUri!.origin) {
      message = 'Используйте адрес настроенного сервера команды.';
      return null;
    }
    return uri;
  }

  void _saveTeamBinding(TeamTargetRef binding) {
    final dir = _teamBindingFile.parent;
    if (!dir.existsSync()) dir.createSync(recursive: true);
    final tmp = File('${_teamBindingFile.path}.tmp');
    tmp.writeAsStringSync(jsonEncode(binding.toJson()), flush: true);
    tmp.renameSync(_teamBindingFile.path);
    _savedTeamBinding = binding;
  }

  void _deleteTeamBinding() {
    if (_teamBindingFile.existsSync()) {
      _teamBindingFile.deleteSync();
    }
    _savedTeamBinding = null;
  }

  void _resetTeamSelection({bool clearInviteInput = false}) {
    ++_teamEpoch;
    _disposeSession();
    _pendingInvite = null;
    _memberships = const <TeamMembershipOption>[];
    _selectedOrgId = '';
    _selectedTeamRole = '';
    _targetDocLabel = '';
    _verifiedTargetDocId = '';
    _teamRequestSent = false;
    _teamInviteExpired = false;
    _teamNoMembership = false;
    if (clearInviteInput) _inviteCodeController.clear();
  }

  Future<void> run(Future<void> Function() action) async {
    if (busy) return;
    final runId = ++_activeRunId;
    setState(() {
      busy = true;
      message = '';
      supportRef = '';
    });
    try {
      await action();
    } catch (e) {
      const retry = 'Проверьте данные и повторите.';
      errorIsLocal = branch != 'team';
      if (e is ProblemDetails) {
        final code = safeProblemCode(e);
        supportRef = safeSupportRef(e);
        message = code.isNotEmpty ? 'Ошибка $code. $retry' : retry;
      } else {
        message = retry;
      }
    } finally {
      if (mounted && runId == _activeRunId) setState(() => busy = false);
    }
  }

  Widget cancelAction(String label, VoidCallback fn, {Key? key}) => AfButton(
        key: key,
        onPressed: () {
          ++_activeRunId;
          setState(() {
            busy = false;
            message = '';
            fn();
          });
        },
        child: Text(label),
      );

  Future<BootstrappedAifinaClient> _openDeferredCloud(Uri uri, {String orgId = ''}) async {
    final opened = await bootstrapAifinaClient(
      AifinaLaunchConfig(
        cloudServerUri: uri,
        orgId: orgId,
        appDataDir: config.appDataDir,
        authoritySealDir: config.authoritySealDir,
        nativeLibraryPath: config.nativeLibraryPath,
        osVaultMode: config.osVaultMode,
        initialSchemaId: config.initialSchemaId,
      ),
      httpExecutor: widget.httpExecutor,
      deferInitialSchema: true,
    );
    if (opened.unlockProblem case final ProblemDetails p) {
      opened.lifecycle?.dispose();
      throw p;
    }
    return opened;
  }

  Future<void> _inspectInvite() async {
    final uri = _validatedTeamUri();
    if (uri == null) return;
    final code = _inviteCodeController.text.trim();
    if (code.isEmpty) {
      message = 'Введите код приглашения или войдите по членству.';
      return;
    }
    final epoch = ++_teamEpoch;
    _teamInviteExpired = false;
    _teamNoMembership = false;
    try {
      final info = await _gateway.inspectInvite(serverUri: uri, inviteCode: code);
      if (epoch != _teamEpoch) return;
      if (info.serverOrigin != uri.origin) {
        message = 'Адрес приглашения не совпадает с выбранным сервером.';
        return;
      }
      if (!info.isUsable) {
        _inviteCodeController.clear();
        _pendingInvite = null;
        _teamInviteExpired = true;
        message = 'Приглашение истекло или отозвано. Запросите новое приглашение.';
        return;
      }
      server = uri.origin;
      _serverController.text = server;
      _pendingInvite = info;
      _targetDocController.text = info.targetDocId;
      _targetDocLabel = info.targetDocLabel;
      _teamStep = 'invite_review';
    } on ProblemDetails catch (p) {
      if (epoch != _teamEpoch) return;
      if (p.status == 410 || p.code.contains('expired')) {
        _inviteCodeController.clear();
        _pendingInvite = null;
        _teamInviteExpired = true;
      }
      rethrow;
    }
  }

  Future<void> _acceptInvite() async {
    final info = _pendingInvite;
    final uri = _validatedTeamUri();
    if (info == null || uri == null) return;
    if (info.serverOrigin != uri.origin) {
      message = 'Адрес сервера изменился. Проверьте приглашение заново.';
      return;
    }
    final epoch = ++_teamEpoch;
    try {
      final list = await _gateway.acceptInvite(serverUri: uri, inviteCode: _inviteCodeController.text.trim());
      if (epoch != _teamEpoch) return;
      _inviteCodeController.clear();
      _pendingInvite = null;
      _memberships = list;
      _selectedOrgId = '';
      _selectedTeamRole = '';
      if (list.isEmpty) {
        _teamNoMembership = true;
        message = 'После принятия приглашения нет подтверждённого членства. Запросите приглашение у администратора.';
        return;
      }
      _teamStep = 'membership_select';
    } on ProblemDetails catch (p) {
      if (epoch != _teamEpoch) return;
      if (p.status == 410 || p.code.contains('expired')) {
        _inviteCodeController.clear();
        _pendingInvite = null;
        _teamInviteExpired = true;
        _teamStep = 'server';
      }
      rethrow;
    }
  }

  Future<void> _loadMemberships({bool resumeMode = false}) async {
    final uri = _validatedTeamUri();
    if (uri == null) return;
    final epoch = ++_teamEpoch;
    _disposeSession();
    final opened = await _openDeferredCloud(uri);
    if (epoch != _teamEpoch) {
      opened.lifecycle?.dispose();
      return;
    }
    session = opened;
    final transport = opened.transport! as HttpWsTransport;
    final list = await _gateway.listMemberships(transport: transport, serverUri: uri);
    if (epoch != _teamEpoch) return;
    _memberships = list;
    if (list.isEmpty) {
      _teamNoMembership = true;
      _selectedOrgId = '';
      _selectedTeamRole = '';
      message = 'Нет доступного членства на этом сервере. Запросите приглашение.';
      if (!resumeMode) _teamStep = 'server';
      return;
    }
    if (resumeMode && _savedTeamBinding != null) {
      final saved = _savedTeamBinding!;
      final match = list.where((m) => m.orgId == saved.orgId).firstOrNull;
      if (match == null) {
        _selectedOrgId = '';
        _selectedTeamRole = '';
        _teamNoMembership = true;
        _teamStep = 'membership_select';
        message = 'Доступ к сохранённой компании не подтверждён. Выберите доступную компанию или запросите приглашение.';
        return;
      }
      _selectedOrgId = match.orgId;
      if (!match.roles.contains(saved.role)) {
        _selectedTeamRole = '';
        _teamStep = 'membership_select';
        message = 'Прежняя роль больше не доступна. Выберите разрешённую роль.';
        return;
      }
      _selectedTeamRole = saved.role;
      await _confirmTeamSelection(uri: uri, transport: transport, opened: opened, epoch: epoch);
      return;
    }
    _selectedOrgId = '';
    _selectedTeamRole = '';
    _teamStep = 'membership_select';
  }

  Future<void> _confirmTeamSelection({Uri? uri, HttpWsTransport? transport, BootstrappedAifinaClient? opened, int? epoch}) async {
    final targetUri = uri ?? _validatedTeamUri();
    if (targetUri == null) return;
    final membership = _memberships.where((m) => m.orgId == _selectedOrgId).firstOrNull;
    if (membership == null || !membership.roles.contains(_selectedTeamRole)) {
      message = 'Явно выберите компанию и разрешённую роль.';
      return;
    }
    final activeEpoch = epoch ?? ++_teamEpoch;
    final BootstrappedAifinaClient activeSession;
    if (opened != null) {
      activeSession = opened;
    } else if (session != null && session!.serverOrigin == targetUri.origin && session!.transport is HttpWsTransport) {
      activeSession = session!;
    } else {
      _disposeSession();
      activeSession = await _openDeferredCloud(targetUri, orgId: membership.orgId);
      if (activeEpoch != _teamEpoch) {
        activeSession.lifecycle?.dispose();
        return;
      }
      session = activeSession;
    }
    final httpTransport = transport ?? (activeSession.transport! as HttpWsTransport);
    await _gateway.activateContext(transport: httpTransport, orgId: membership.orgId, role: _selectedTeamRole);
    if (activeEpoch != _teamEpoch) return;

    final docId = _targetDocController.text.trim();
    Json? verifiedDoc;
    if (docId.isNotEmpty) {
      verifiedDoc = await _gateway.verifyTargetDoc(transport: httpTransport, orgId: membership.orgId, targetDocId: docId);
      if (activeEpoch != _teamEpoch) return;
    }

    final schema = await httpTransport.fetchUiSchemaV2(config.initialSchemaId);
    if (activeEpoch != _teamEpoch) return;

    final binding = TeamTargetRef(
      serverOrigin: targetUri.origin,
      orgId: membership.orgId,
      orgLabel: membership.orgLabel,
      taxId: membership.taxId,
      role: _selectedTeamRole,
      screenKey: config.initialSchemaId,
      targetDocId: docId,
      targetDocLabel: _targetDocLabel,
    );
    _saveTeamBinding(binding);
    _verifiedTargetDocId = docId;
    session = BootstrappedAifinaClient(
      orgId: membership.orgId,
      transport: httpTransport,
      lifecycle: activeSession.lifecycle,
      initialSchema: schema,
      formTransport: httpTransport,
      personaTransport: activeSession.personaTransport,
      writeMode: 'CLOUD',
      serverOrigin: targetUri.origin,
      activeRole: _selectedTeamRole,
      targetDocId: docId.isEmpty ? null : docId,
      targetDoc: verifiedDoc,
    );
    ready = true;
  }

  Future<void> _submitInviteRequest() async {
    final uri = _validatedTeamUri();
    if (uri == null) return;
    final epoch = ++_teamEpoch;
    await _gateway.requestInvite(serverUri: uri, contactNote: _requestContact.trim());
    if (epoch != _teamEpoch) return;
    _teamRequestSent = true;
    message = 'Запрос приглашения отправлен администратору сервера.';
  }

  Future<void> _selectAndInspectLocalDir() async {
    final nextDir = _altDataDirController.text.trim();
    if (nextDir.isEmpty) {
      message = 'Укажите путь к каталогу локальной базы.';
      return;
    }
    _disposeSession();
    _activeDataDir = nextDir;
    _activeSealDir = nextDir == config.resolveAppDataDir() ? config.resolveAuthoritySealDir() : '$nextDir/authority_anchor';
    _recoveryOrgId = '';
    _recoveryOrgController.clear();
    _refreshLocalInspection();
    if (_localInspection!.status == LocalStoreStatus.readyToUnlock) {
      branch = 'unlock';
      message = 'Выбрана база: $_activeDataDir (${_localInspection!.pointerOrgId}).';
    } else if (_localInspection!.status == LocalStoreStatus.empty) {
      message = 'В указанной папке нет локальной базы.';
    } else {
      message = _localInspection!.reason;
    }
  }

  Future<void> _recoverAndOpenLocal({bool repairPointer = false}) async {
    final targetOrg = _recoveryOrgController.text.trim();
    if (!_isValidOrgId(targetOrg)) {
      message = 'Укажите корректный идентификатор организации (org_...).';
      return;
    }
    _refreshLocalInspection();
    if (!_localInspection!.hasDbFile || !_localInspection!.hasKeystoreFile) {
      message = 'Файлы локальной базы не найдены. Выберите проверенное хранилище.';
      return;
    }
    final opened = await _localStore.openExisting(
      config: _effectiveLocalConfig,
      orgId: targetOrg,
      credential: password.text.isEmpty
          ? const OsVaultUnlockCredential()
          : MasterPasswordUnlockCredential(password: password.text),
    );
    if (opened.unlockProblem case final ProblemDetails p) {
      opened.lifecycle?.dispose();
      throw p;
    }
    password.clear();
    session = opened;
    if (repairPointer) {
      _writeFileAtomic(pointer, targetOrg);
      _refreshLocalInspection();
    }
    await _resumeAfterLocalOpen(opened, targetOrg);
  }

  void _onTaxIdChanged(String value) {
    setState(() {
      final changed = value != taxId;
      taxId = value;
      if (changed) {
        ++_taxIdVersion;
        ++_lookupSeq;
        _lookupInFlight = false;
        _lookupStatus = '';
        _clearCompanyConfirmation();
        enriched = false;
        if (_nameSource == 'lookup_suggested') {
          _setNameValue('');
          _nameSource = '';
          _lookupSuggestedPendingConfirm = false;
        }
        _clearCompanyFieldError('/taxId');
        _saveLocalDraft(org, activeBranch: branch);
      }
    });
  }

  void _onNameChanged(String value) {
    setState(() {
      final changed = value != name;
      name = value;
      if (changed) {
        ++_nameEditVersion;
        ++_lookupSeq;
        _lookupInFlight = false;
        enriched = false;
        _lookupSuggestedPendingConfirm = false;
        _nameSource = value.trim().isEmpty ? '' : 'manual';
        if (_lookupStatus == 'suggested') _lookupStatus = '';
        _clearCompanyFieldError('/name');
        _saveLocalDraft(org, activeBranch: branch);
      }
    });
  }

  void _cancelLookup() {
    ++_lookupSeq;
    setState(() {
      _lookupInFlight = false;
      _lookupStatus = 'cancelled';
      message = 'Поиск отменён. Введённые реквизиты сохранены.';
    });
  }

  Future<void> _lookupCompany() async {
    final lookupFn = widget.lookup;
    if (lookupFn == null) {
      setState(() {
        _lookupInFlight = false;
        _lookupStatus = 'not_configured';
        message = 'Автозаполнение не подключено. Введите название вручную. Администратор может подключить справочник в настройках.';
      });
      return;
    }
    final requested = taxId;
    final reqSeq = ++_lookupSeq;
    final reqTaxIdVer = _taxIdVersion;
    final reqNameEditVer = _nameEditVersion;
    setState(() {
      _lookupInFlight = true;
      _lookupStatus = 'searching';
      message = '';
    });
    String? value;
    String? errorStatus;
    String? errorMessage;
    try {
      value = await lookupFn(requested).timeout(const Duration(milliseconds: 2500));
    } on TimeoutException {
      errorStatus = 'timeout';
      errorMessage = 'Время ожидания поиска истекло. Это не подтверждает отсутствие сети — введите название вручную или повторите позже.';
    } on SocketException {
      errorStatus = 'offline';
      errorMessage = 'Нет связи со справочником. Введите название вручную и выполните сверку позже.';
    } on ProblemDetails catch (p) {
      final hint = (p.hint ?? '').trim();
      final ref = p.traceId.isNotEmpty ? ' Обращение: ${p.traceId}.' : '';
      if (p.status == 429 || p.code.contains('rate_limit')) {
        errorStatus = 'rate_limited';
        errorMessage = 'Превышен лимит запросов к справочнику. ${hint.isNotEmpty ? hint : 'Повторите позже.'} Введённый текст сохранён.';
      } else if (p.status == 503 && p.code.contains('not_configured')) {
        errorStatus = 'not_configured';
        errorMessage = 'Автозаполнение не подключено (${p.code}). Введите название вручную. Администратор может подключить справочник в настройках.';
      } else if (p.code.contains('offline') || p.code.contains('network')) {
        errorStatus = 'offline';
        errorMessage = 'Нет связи со справочником (${p.code}). Введите название вручную и выполните сверку позже.';
      } else {
        errorStatus = 'provider_error';
        errorMessage = 'Ошибка справочника (${p.code}).${hint.isNotEmpty ? ' $hint' : ''}$ref Введённый текст сохранён — введите название вручную или обратитесь в поддержку.';
      }
    } on Exception {
      errorStatus = 'provider_error';
      errorMessage = 'Ошибка справочника. Введённый текст сохранён — введите название вручную или повторите позже.';
    }
    // Discard stale responses if lookup was superseded, INN changed, or name was edited manually.
    if (!mounted ||
        branch != 'company' ||
        reqSeq != _lookupSeq ||
        requested != taxId ||
        reqTaxIdVer != _taxIdVersion ||
        reqNameEditVer != _nameEditVersion) {
      return;
    }
    setState(() {
      _lookupInFlight = false;
      if (errorStatus != null) {
        _lookupStatus = errorStatus;
        message = errorMessage!;
        return;
      }
      final suggested = value?.trim() ?? '';
      if (suggested.isEmpty) {
        _lookupStatus = 'not_found';
        message = 'Компания по этому ИНН не найдена. Введите название вручную.';
        return;
      }
      if (_nameSource == 'manual' && name.trim().isNotEmpty) {
        _lookupStatus = 'manual_preserved';
        message = 'Ручное название сохранено. Предложение справочника («$suggested») не подставлено.';
        return;
      }
      _setNameValue(suggested);
      enriched = true;
      _nameSource = 'lookup_suggested';
      _lookupSuggestedPendingConfirm = true;
      _clearCompanyConfirmation();
      _lookupStatus = 'suggested';
      _clearCompanyFieldError('/name');
      message = 'Предложено справочником — проверьте и подтвердите название и налоговый режим.';
      _saveLocalDraft(org, activeBranch: branch);
    });
  }

  String _nameSourceLabel() => switch (_nameSource) {
        'manual' => 'Источник названия: введено вручную',
        'lookup_suggested' => 'Источник названия: предложено справочником (требуется подтверждение)',
        'lookup_confirmed' => 'Источник названия: справочник (подтверждено)',
        'tax_id_fallback' => 'Источник названия: не указано (будет подставлен ИНН)',
        'legacy_unknown' => 'Источник названия: прежняя запись',
        _ => 'Источник названия: не задано',
      };

  String _snapshotSourceLabel(String source) => switch (source) {
        'manual' => 'введено вручную',
        'tax_id_fallback' => 'подставлен ИНН',
        'legacy_unknown' => 'прежняя запись',
        _ => source,
      };

  bool get _canSubmitCompany =>
      confirmed &&
      regime.isNotEmpty &&
      !_lookupSuggestedPendingConfirm &&
      !_pendingOutcomeUnknown &&
      _confirmedRegime == regime &&
      _confirmedRegimeVersion == _activeRegimeVersion;

  void _applyCompanySnapshot(_CompanySnapshot snap, {required bool recovered}) {
    _createdCompany = snap;
    _companyRecovered = recovered;
    _companySnapshotUnverified = false;
    final mismatches = <String>[];
    if (name.trim().isNotEmpty && snap.name.isNotEmpty && snap.name != name.trim()) {
      mismatches.add('название («${snap.name}» вместо «${name.trim()}»)');
    }
    if (regime.isNotEmpty && snap.regime.isNotEmpty && snap.regime != regime) {
      mismatches.add('режим («${snap.regime}» вместо «$regime»)');
    }
    _companyMismatchNotice = mismatches.isEmpty
        ? ''
        : 'Фактически принятые реквизиты отличаются от черновика: ${mismatches.join(', ')}.';
    if (snap.persona.isNotEmpty) {
      role = snap.persona;
      if (session?.personaTransport case final NativePersonaTransport nativeApi) {
        nativeApi.activeRole = snap.persona;
      }
    }
    _companyFieldErrors = const <String, String>{};
    _deleteLocalDraft();
    _loadStatementStateForOrg(snap.orgId);
    accepted = true;
    ready = false;
  }

  File _statementStateFile(String orgId) {
    final bytes = utf8.encode(orgId.trim().isEmpty ? 'default' : orgId.trim());
    final hex = bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
    return File('$_activeDataDir/statement-step-$hex.json');
  }

  void _loadStatementStateForOrg(String orgId) {
    if (orgId.trim().isEmpty || _activeDataDir.isEmpty) return;
    try {
      final file = _statementStateFile(orgId);
      if (!file.existsSync()) return;
      final parsed = StatementStepState.tryParse(file.readAsStringSync(), expectedOrgId: orgId);
      if (parsed == null) return;
      _statementStatus = parsed.status;
      _selectedStatementAccountId = parsed.selectedAccountId;
      _selectedStatementAccountLabel = parsed.selectedAccountLabel;
      _statementResponsible = parsed.responsibleLabel;
      _statementNotice = parsed.lastNotice;
    } on FileSystemException {
      // Keep UI responsive when storage is unreadable.
    }
  }

  void _saveStatementStateForOrg(String orgId) {
    if (orgId.trim().isEmpty || _activeDataDir.isEmpty) return;
    try {
      final file = _statementStateFile(orgId);
      file.parent.createSync(recursive: true);
      final state = StatementStepState(
        orgId: orgId,
        status: _statementStatus,
        selectedAccountId: _selectedStatementAccountId,
        selectedAccountLabel: _selectedStatementAccountLabel,
        responsibleLabel: _statementResponsible,
        lastNotice: _statementNotice,
      );
      final tmp = File('${file.path}.tmp.$pid');
      tmp.writeAsStringSync(jsonEncode(state.toJson()), flush: true);
      tmp.renameSync(file.path);
    } on FileSystemException {
      // Ignore storage write errors without forging uploaded status.
    }
  }

  StatementAccessState? _statementAccessFromProfile() {
    final raw = profile;
    if (raw == null) return null;
    final hasExplicit = raw.containsKey('canImportStatements') ||
        raw.containsKey('statementResponsible') ||
        raw.containsKey('bankAccounts');
    if (!hasExplicit) return null;
    final rawAccounts = raw['bankAccounts'];
    final accounts = <StatementAccountOption>[
      if (rawAccounts is List<Object?>)
        for (final item in rawAccounts)
          if (item is Map<Object?, Object?> && item['id'] is String)
            StatementAccountOption(
              id: (item['id']! as String).trim(),
              label: item['label'] is String && (item['label']! as String).trim().isNotEmpty
                  ? (item['label']! as String).trim()
                  : (item['id']! as String).trim(),
            ),
    ];
    final responsible = raw['statementResponsible'] is String ? (raw['statementResponsible']! as String).trim() : '';
    return StatementAccessState(
      canImport: raw['canImportStatements'] == true,
      responsibleLabel: responsible,
      accounts: accounts,
    );
  }

  Future<void> _openStatementsStep() async {
    final currentRole = session?.personaTransport is NativePersonaTransport ? api.activeRole : role;
    role = currentRole;
    final loader = widget.statementAccessLoader;
    final profilePolicy = loader == null ? _statementAccessFromProfile() : null;
    if (loader == null && profilePolicy == null) {
      // Preserve legacy behavior when provider does not supply explicit statement policy.
      if (session?.personaTransport case final NativePersonaTransport nativeApi) {
        nativeApi.activeRole = role;
      }
      openStatements = true;
      ready = true;
      return;
    }
    _statementPanelOpen = true;
    accepted = true;
    ready = false;
    await _loadStatementAccess(profileFallback: profilePolicy);
  }

  Future<void> _loadStatementAccess({StatementAccessState? profileFallback}) async {
    final currentSession = session;
    if (currentSession == null) return;
    final currentOrg = org;
    final currentRole = currentSession.personaTransport is NativePersonaTransport ? api.activeRole : role;
    role = currentRole;
    final epoch = ++_statementEpoch;
    setState(() {
      _statementLoading = true;
      _statementUnavailable = false;
    });
    try {
      final access = widget.statementAccessLoader != null
          ? await widget.statementAccessLoader!(currentSession, currentOrg, currentRole)
          : profileFallback!;
      if (!mounted || epoch != _statementEpoch) return;
      _statementAccessLoaded = true;
      _statementCanImport = access.canImport;
      _statementAccounts = access.accounts;
      _statementResponsible = access.responsibleLabel.trim().isNotEmpty
          ? access.responsibleLabel.trim()
          : 'Уполномоченный бухгалтер / оператор банка';
      if (!_statementCanImport) {
        // Never overwrite actor role on 403 / missing capability.
        _statementNotice =
            'Нет права импорта банковских выписок (bank.statement.import_match). Роль сохранена: $currentRole.';
        if (_statementStatus == 'uploaded') _statementStatus = 'open';
      } else {
        final stillValid = _statementAccounts.any((a) => a.id == _selectedStatementAccountId);
        if (!stillValid) {
          _selectedStatementAccountId = '';
          _selectedStatementAccountLabel = '';
        }
        if (_statementStatus == 'open' || _statementStatus == 'deferred') {
          _statementNotice = _selectedStatementAccountId.isNotEmpty
              ? 'Возврат к выбранному счёту: $_selectedStatementAccountLabel.'
              : 'Выберите счёт и файл выписки либо отложите шаг.';
        }
      }
      _saveStatementStateForOrg(currentOrg);
    } on ProblemDetails catch (p) {
      if (!mounted || epoch != _statementEpoch) return;
      _statementAccessLoaded = true;
      if (p.status == 403) {
        _statementCanImport = false;
        _statementAccounts = const <StatementAccountOption>[];
        if (_statementResponsible.isEmpty) {
          _statementResponsible = p.hint?.trim().isNotEmpty == true
              ? p.hint!.trim()
              : 'Уполномоченный бухгалтер / оператор банка';
        }
        _statementNotice =
            'Доступ к импорту выписок запрещён (403). Роль сохранена: $currentRole.';
      } else {
        _statementUnavailable = true;
        _statementCanImport = false;
        _statementNotice =
            'Сервис выписок временно недоступен (${p.status}). Шаг остаётся открытым, загрузка не выполнялась.';
      }
      _saveStatementStateForOrg(currentOrg);
    } catch (_) {
      if (!mounted || epoch != _statementEpoch) return;
      _statementAccessLoaded = true;
      _statementUnavailable = true;
      _statementCanImport = false;
      _statementNotice =
          'Не удалось проверить права и список счетов. Шаг остаётся открытым, загрузка не выполнялась.';
      _saveStatementStateForOrg(currentOrg);
    } finally {
      if (mounted && epoch == _statementEpoch) {
        setState(() => _statementLoading = false);
      }
    }
  }

  Future<void> _pickStatementFile() async {
    if (!_statementCanImport || _selectedStatementAccountId.isEmpty) return;
    final account = _statementAccounts.firstWhere(
      (a) => a.id == _selectedStatementAccountId,
      orElse: () => StatementAccountOption(id: _selectedStatementAccountId, label: _selectedStatementAccountLabel),
    );
    final picker = widget.statementFilePicker;
    final epoch = _statementEpoch;
    final selectedPath = picker != null ? await picker(account) : null;
    if (!mounted || epoch != _statementEpoch) return;
    if (selectedPath == null || selectedPath.trim().isEmpty) {
      // Cancelled file selection leaves step open with zero uploads and no false completion mark.
      _statementStatus = 'account_selected';
      _statementNotice = 'Выбор файла отменён. Шаг остаётся открытым, загрузка не выполнялась.';
      _saveStatementStateForOrg(org);
      setState(() {});
      return;
    }
    final uploader = widget.onStatementSelected;
    if (uploader == null) {
      _statementStatus = 'account_selected';
      _statementNotice = 'Файл выбран для счёта ${account.label}. Отправка не выполнялась.';
      _saveStatementStateForOrg(org);
      setState(() {});
      return;
    }
    try {
      await uploader(account, selectedPath.trim());
      if (!mounted || epoch != _statementEpoch) return;
      _statementStatus = 'uploaded';
      _statementNotice = 'Выписка загружена для счёта ${account.label}.';
      _saveStatementStateForOrg(org);
      setState(() {});
    } on ProblemDetails catch (p) {
      if (!mounted || epoch != _statementEpoch) return;
      if (p.status == 403) {
        _statementCanImport = false;
        _statementNotice = 'Импорт выписки отклонён (403). Роль сохранена: $role.';
      } else {
        _statementNotice = 'Импорт выписки не выполнен (${p.status}). Шаг остаётся открытым.';
      }
      _saveStatementStateForOrg(org);
      setState(() {});
    } catch (_) {
      if (!mounted || epoch != _statementEpoch) return;
      _statementNotice = 'Импорт выписки не завершён. Шаг остаётся открытым.';
      _saveStatementStateForOrg(org);
      setState(() {});
    }
  }

  Future<void> _deferStatements() async {
    if (session?.personaTransport case final NativePersonaTransport nativeApi) {
      nativeApi.activeRole = role;
    }
    openStatements = false;
    _statementPanelOpen = false;
    if (!_statementStatus.contains('uploaded')) {
      _statementStatus = 'deferred';
    }
    if (_statementNotice.isEmpty) {
      _statementNotice = _statementResponsible.isNotEmpty
          ? 'Шаг выписки отложен. Ответственный: $_statementResponsible.'
          : 'Шаг выписки отложен. Загрузка не выполнялась.';
    }
    _saveStatementStateForOrg(org);
    ready = true;
  }

  Future<void> _returnToStatementsFromMenu() async {
    // Re-check role/access on every return from menu without losing saved account choice.
    _statementPanelOpen = true;
    accepted = true;
    ready = false;
    await _openStatementsStep();
    if (mounted) setState(() {});
  }

  void _applyServerErrorToDraft(ProblemDetails p) {
    final errors = <String, String>{};
    for (final fe in p.fieldErrors) {
      if (fe.fieldPointer.isNotEmpty) {
        errors[fe.fieldPointer] = fe.message.isNotEmpty ? fe.message : fe.code;
      }
    }
    _companyFieldErrors = errors;
    final hint = _tryDecodeHintJson(p.hint);
    final rawDraft = hint?['draft'];
    if (rawDraft is Map<String, Object?>) {
      if (taxId.isEmpty && rawDraft['taxId'] is String) _setTaxIdValue(rawDraft['taxId']! as String);
      if (name.isEmpty && rawDraft['name'] is String) {
        _setNameValue(rawDraft['name']! as String);
        if (name.isNotEmpty && _nameSource.isEmpty) _nameSource = 'manual';
      }
      if (regime.isEmpty && rawDraft['regime'] is String) regime = rawDraft['regime']! as String;
      if (_previousRegime.isEmpty && rawDraft['previousRegime'] is String) {
        _previousRegime = rawDraft['previousRegime']! as String;
      }
      if (_pendingCmdId.isEmpty && rawDraft['creationKey'] is String) {
        _pendingCmdId = rawDraft['creationKey']! as String;
      }
    }
    final expectedVer = hint?['expectedRegimeVersion'];
    if (expectedVer is String && expectedVer.isNotEmpty) {
      _activeRegimeVersion = expectedVer;
    }
    final action = hint?['action'];
    if (p.code == 'aifina.onboarding.regime_version_mismatch' || action == 'reconfirm_regime') {
      _regimeVersionStale = p.code == 'aifina.onboarding.regime_version_mismatch';
      _clearCompanyConfirmation();
    }
    _pendingOutcomeUnknown = false;
    _saveLocalDraft(org, activeBranch: branch);
  }

  Future<void> _rereadCompanyState({bool fromUnknownOutcome = false}) async {
    final current = session;
    if (current == null) return;
    final state = await _localStore.readOnboardingState(current, org);
    if (_CompanySnapshot.looksCommitted(state)) {
      _applyCompanySnapshot(
        _CompanySnapshot.fromState(state, fallbackOrgId: org),
        recovered: fromUnknownOutcome || _pendingOutcomeUnknown,
      );
      message = fromUnknownOutcome
          ? 'Найдена ранее созданная компания. Повторное создание не выполнялось.'
          : 'Реквизиты компании обновлены.';
      return;
    }
    if (fromUnknownOutcome || _pendingOutcomeUnknown) {
      _unknownOutcomeCheckedEmpty = true;
      message = 'Запись компании пока не подтверждена в базе. Можно повторить отправку с тем же ключом попытки.';
    } else {
      _companySnapshotUnverified = true;
      message = 'Не удалось получить карточку компании при повторном чтении.';
    }
  }

  Future<void> _retrySameCompanyKey() async {
    _pendingOutcomeUnknown = false;
    _unknownOutcomeCheckedEmpty = false;
    _saveLocalDraft(org, activeBranch: branch);
    await finish();
  }

  bool _isUncertainWriteError(Object error) {
    if (error is TimeoutException || error is SocketException) return true;
    if (error is ProblemDetails) {
      if (error.code == 'aifina.onboarding.already_exists' ||
          error.code == 'aifina.onboarding.invalid' ||
          error.code == 'aifina.onboarding.regime_version_mismatch' ||
          error.code == 'aifina.idempotency.payload_mismatch') {
        return false;
      }
      if (error.retryable || error.status == 0 || error.status >= 500) return true;
      return false;
    }
    return true;
  }

  Future<void> _resumeAfterLocalOpen(BootstrappedAifinaClient opened, String targetOrg) async {
    final state = await _localStore.readOnboardingState(opened, targetOrg);
    final rawPersona = state['persona'];
    final rawBranch = state['branch'];
    final draft = _localInspection?.draft;
    final sameOrgDraft = draft != null && draft.orgId == targetOrg ? draft : null;
    if (state.isEmpty || rawPersona is! String || rawPersona.isEmpty) {
      _applyProfile(await _localStore.loadOnboardingProfile(opened));
      _applyDraft(sameOrgDraft);
      branch = sameOrgDraft?.branch == 'migration' || rawBranch == 'migration' ? 'migration' : 'company';
      return;
    }
    if (rawBranch == 'company' &&
        sameOrgDraft != null &&
        (sameOrgDraft.pendingOutcomeUnknown || sameOrgDraft.pendingCmdId.isNotEmpty) &&
        _CompanySnapshot.looksCommitted(state)) {
      _applyDraft(sameOrgDraft);
      branch = 'company';
      _applyCompanySnapshot(
        _CompanySnapshot.fromState(state, fallbackOrgId: targetOrg),
        recovered: true,
      );
      return;
    }
    _deleteLocalDraft();
    if (opened.personaTransport case final NativePersonaTransport nativeApi) {
      nativeApi.activeRole = rawPersona;
    }
    role = rawPersona;
    if (rawBranch == 'migration') {
      branch = 'migration';
    } else if (rawBranch == 'company') {
      branch = 'company';
      _loadStatementStateForOrg(targetOrg);
    }
    ready = true;
  }

  bool _isDemoCollisionError(Object error) {
    if (error is! ProblemDetails) return false;
    if (error.code == 'aifina.onboarding.demo_scope_collision') return true;
    final detail = '${error.detail} ${error.hint ?? ''}'.toLowerCase();
    return error.status == 409 &&
        (detail.contains('collision') ||
            detail.contains('real organization') ||
            detail.contains('another organization') ||
            detail.contains('shares database'));
  }

  String _describeWorkingReturnLabel() {
    if (ready && (branch == 'company' || branch == 'workspace')) return 'Рабочее пространство';
    if (branch == 'unlock') return 'Разблокировка рабочей базы';
    if (branch == 'company') return 'Настройка компании';
    if (branch == 'migration') return 'Перенос базы из 1С';
    return 'Выбор способа входа';
  }

  void _captureWorkingReturnSnapshot() {
    final pointerOnDisk = pointer.existsSync() ? pointer.readAsStringSync().trim() : '';
    _workingReturn = _WorkingBaseReturnSnapshot(
      branch: branch,
      session: session,
      ready: ready,
      accepted: accepted,
      role: role,
      openStatements: openStatements,
      recovery: recovery,
      createdCompany: _createdCompany,
      pointerOrgId: pointerOnDisk,
      returnActionLabel: _describeWorkingReturnLabel(),
      taxId: taxId,
      name: name,
      nameSource: _nameSource,
      regime: regime,
      previousRegime: _previousRegime,
      regimeVersion: _activeRegimeVersion,
      confirmed: confirmed,
      confirmedRegime: _confirmedRegime,
      confirmedRegimeVersion: _confirmedRegimeVersion,
      enriched: enriched,
      draftNotice: _draftNotice,
      pendingCmdId: _pendingCmdId,
      pendingOutcomeUnknown: _pendingOutcomeUnknown,
    );
  }

  void _clearDemoRuntimeState() {
    _demoState = null;
    _demoStatus = '';
    _demoLastEntryId = '';
    _demoPendingInvoiceKey = '';
    _demoInvoiceOutcomeUnknown = false;
    _demoInvoiceCheckedMissing = false;
    _demoBusy = false;
    _demoExternalAttemptCount = 0;
    _demoExternalEffectCount = 0;
    _demoExternalStatus = '';
    _demoResetCompleted = false;
    _demoResetKey = '';
  }

  void _restoreWorkingReturnSnapshot({required String notice, bool withdrawn = false, String reason = ''}) {
    ++_demoEpoch;
    final demoSession = session;
    final saved = _workingReturn;
    _workingReturn = null;
    if (demoSession != null && demoSession != saved?.session) {
      demoSession.lifecycle?.dispose();
    }
    _clearDemoRuntimeState();
    _refreshLocalInspection();
    if (saved != null) {
      branch = saved.branch;
      session = saved.session;
      ready = saved.ready;
      accepted = saved.accepted;
      role = saved.role;
      openStatements = saved.openStatements;
      recovery = saved.recovery;
      _createdCompany = saved.createdCompany;
      _setTaxIdValue(saved.taxId);
      _setNameValue(saved.name);
      _nameSource = saved.nameSource;
      regime = saved.regime;
      _previousRegime = saved.previousRegime;
      _activeRegimeVersion = saved.regimeVersion;
      confirmed = saved.confirmed;
      _confirmedRegime = saved.confirmedRegime;
      _confirmedRegimeVersion = saved.confirmedRegimeVersion;
      enriched = saved.enriched;
      _draftNotice = saved.draftNotice;
      _pendingCmdId = saved.pendingCmdId;
      _pendingOutcomeUnknown = saved.pendingOutcomeUnknown;
    } else {
      session = null;
      ready = false;
      accepted = false;
      openStatements = false;
      recovery = '';
      branch = _localInspection?.status == LocalStoreStatus.readyToUnlock ? 'unlock' : '';
    }
    if (withdrawn) {
      _demoWithdrawn = true;
      _demoWithdrawReason = reason;
    }
    message = notice;
    _demoActionPendingReturnFocus = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _demoActionPendingReturnFocus) {
        _demoActionPendingReturnFocus = false;
        _demoReturnFocusNode.requestFocus();
      }
    });
  }

  void _withdrawDemoForCollision(String reason) {
    final safeReason = reason.trim().isNotEmpty ? reason.trim() : 'конфликт области данных';
    _restoreWorkingReturnSnapshot(
      notice:
          'Демо снято с выдачи: обнаружено пересечение с реальными данными ($safeReason). Вы возвращены в прежнюю базу.',
      withdrawn: true,
      reason: safeReason,
    );
  }

  Future<void> _enterDemoFromCurrent() async {
    if (_demoWithdrawn) {
      message = 'Демо снято с выдачи из-за пересечения с реальными данными.';
      return;
    }
    _captureWorkingReturnSnapshot();
    _clearDemoRuntimeState();
    _demoState = const DemoStateSnapshot();
    branch = 'demo';
    ready = false;
    accepted = false;
    openStatements = false;
    recovery = '';
    session = null;
    await start();
  }

  void _returnFromDemo() {
    final wasReset = _demoResetCompleted;
    setState(() {
      busy = false;
      _restoreWorkingReturnSnapshot(
        notice: wasReset
            ? 'Учебный пример сброшен и архивирован. Возврат в рабочую базу выполнен — данные не изменены.'
            : 'Возврат в рабочую базу выполнен. Указатель и данные рабочей базы не изменены.',
      );
    });
  }

  Future<bool> _refreshDemoState(BootstrappedAifinaClient activeSession, String demoOrg, {int? expectedEpoch}) async {
    final epoch = expectedEpoch ?? _demoEpoch;
    final raw = await _demoGateway.readDemoState(activeSession, demoOrg);
    if (!mounted || epoch != _demoEpoch) return false;
    if (DemoStateSnapshot.hasScopeCollision(raw)) {
      setState(() => _withdrawDemoForCollision('получено состояние не-демо организации'));
      return false;
    }
    final next = DemoStateSnapshot.fromState(raw, fallback: _demoState);
    final prevEntries = _demoState?.demoEntryCount ?? 0;
    setState(() {
      _demoState = next;
      if (next.demoArchived) _demoResetCompleted = true;
      if (_demoInvoiceOutcomeUnknown) {
        if (next.demoEntryCount > prevEntries || next.demoEntryCount > 0) {
          _demoInvoiceOutcomeUnknown = false;
          _demoInvoiceCheckedMissing = false;
          _demoPendingInvoiceKey = '';
          _demoStatus = 'Учебный счёт подтверждён при повторном чтении (записей: ${next.demoEntryCount}).';
        } else {
          _demoInvoiceCheckedMissing = true;
          _demoStatus = 'Учебная запись пока не найдена. Можно повторить отправку с тем же ключом.';
        }
      }
    });
    return true;
  }

  Future<void> _performDemoAction(String kind) async {
    final activeSession = session;
    if (_demoBusy || activeSession == null || branch != 'demo') return;
    final demoOrg = org;
    final epoch = _demoEpoch;
    setState(() => _demoBusy = true);
    try {
      if (kind == 'reread') {
        final ok = await _refreshDemoState(activeSession, demoOrg, expectedEpoch: epoch);
        if (ok && mounted && epoch == _demoEpoch && !_demoInvoiceOutcomeUnknown && !_demoInvoiceCheckedMissing) {
          final count = _demoState?.demoEntryCount ?? 0;
          setState(() => _demoStatus = 'Состояние перечитано · учебных записей: $count.');
        }
      } else if (kind == 'invoice') {
        if (_demoState?.demoArchived == true || _demoResetCompleted) {
          setState(() => _demoStatus = 'Демо архивировано после сброса. Вернитесь в рабочую базу или откройте новое демо.');
          return;
        }
        if (_demoPendingInvoiceKey.isEmpty) {
          _demoPendingInvoiceKey = 'cmd_${Ulid().toString().toUpperCase()}';
        }
        final key = _demoPendingInvoiceKey;
        final receipt = await _demoGateway.createDemoInvoice(activeSession, demoOrg, key);
        if (!mounted || epoch != _demoEpoch) return;
        _demoLastEntryId = receipt['aggregateId'] is String ? receipt['aggregateId']! as String : '';
        _demoPendingInvoiceKey = '';
        _demoInvoiceOutcomeUnknown = false;
        _demoInvoiceCheckedMissing = false;
        final ok = await _refreshDemoState(activeSession, demoOrg, expectedEpoch: epoch);
        if (ok && mounted && epoch == _demoEpoch) {
          setState(() => _demoStatus =
              'Учебный счёт проведён · ${_demoLastEntryId.isNotEmpty ? _demoLastEntryId : "ок"} · записей: ${_demoState?.demoEntryCount ?? 0}.');
        }
      } else if (kind == 'external') {
        _demoExternalAttemptCount += 1;
        final cmdKey = 'cmd_${Ulid().toString().toUpperCase()}';
        try {
          await _demoGateway.attemptExternalAction(activeSession, demoOrg, cmdKey);
          if (!mounted || epoch != _demoEpoch) return;
          // External action must never succeed in demo; treat unexpected success as a scope collision!
          setState(() => _withdrawDemoForCollision('внешняя отправка не была отклонена в демо-области'));
          return;
        } catch (e) {
          if (!mounted || epoch != _demoEpoch) return;
          if (_isDemoCollisionError(e)) {
            setState(() => _withdrawDemoForCollision(e is ProblemDetails ? e.detail : 'конфликт'));
            return;
          }
          if (e is ProblemDetails &&
              (e.status == 403 ||
                  e.code == 'aifina.onboarding.demo_restricted' ||
                  e.code == 'aifina.auth.ai_execution_forbidden')) {
            setState(() {
              _demoExternalStatus =
                  'Внешняя отправка отклонена (${e.status} ${e.code}). Внешних эффектов: $_demoExternalEffectCount.';
            });
            return;
          }
          setState(() {
            _demoExternalStatus =
                'Внешняя отправка недоступна. Внешних эффектов: $_demoExternalEffectCount.';
          });
        }
      } else if (kind == 'reset') {
        if (_demoResetKey.isEmpty) {
          _demoResetKey = 'cmd_${Ulid().toString().toUpperCase()}';
        }
        final resetResult = await _demoGateway.resetDemo(activeSession, demoOrg, _demoResetKey);
        if (!mounted || epoch != _demoEpoch) return;
        _demoResetKey = '';
        _demoResetCompleted = true;
        _demoPendingInvoiceKey = '';
        _demoInvoiceOutcomeUnknown = false;
        _demoInvoiceCheckedMissing = false;
        if (DemoStateSnapshot.hasScopeCollision(resetResult)) {
          setState(() => _withdrawDemoForCollision('ответ сброса не подтверждает демо-область'));
          return;
        }
        final ok = await _refreshDemoState(activeSession, demoOrg, expectedEpoch: epoch);
        if (ok && mounted && epoch == _demoEpoch) {
          setState(() {
            _demoState = DemoStateSnapshot(
              onboardingId: _demoState?.onboardingId ?? '',
              demoLabel: _demoState?.demoLabel ?? 'ДЕМО-РЕЖИМ',
              isDemo: true,
              externalActionsAllowed: false,
              demoOps: 0,
              demoEntryCount: _demoState?.demoEntryCount ?? 0,
              demoArchived: true,
              demoArchivedAt: _demoState?.demoArchivedAt,
              isLegacyResponse: _demoState?.isLegacyResponse ?? false,
            );
            _demoStatus =
                'Учебный пример сброшен и архивирован. Внешних эффектов: $_demoExternalEffectCount. Можно вернуться в рабочую базу.';
          });
        }
      } else {
        final r = await _demoGateway.exportOsv(activeSession, demoOrg, kind);
        if (!mounted || epoch != _demoEpoch) return;
        final file = File('${config.resolveAppDataDir()}/sandbox/ОСВ-${Ulid()}.$kind');
        if (!file.parent.existsSync()) file.parent.createSync(recursive: true);
        await file.writeAsBytes(base64Decode(r['content'] as String), flush: true);
        if (mounted && epoch == _demoEpoch) setState(() => _demoStatus = file.path);
      }
    } catch (e) {
      if (!mounted || epoch != _demoEpoch) return;
      if (_isDemoCollisionError(e)) {
        setState(() => _withdrawDemoForCollision(e is ProblemDetails ? e.detail : 'конфликт'));
        return;
      }
      if (e is ProblemDetails && e.code == 'aifina.onboarding.demo_archived') {
        _demoPendingInvoiceKey = '';
        _demoInvoiceOutcomeUnknown = false;
        _demoInvoiceCheckedMissing = false;
        setState(() {
          _demoResetCompleted = true;
          _demoStatus = 'Демо уже сброшено и архивировано (${e.code}). Вернитесь в рабочую базу.';
        });
        return;
      }
      if (kind == 'invoice' && _isUncertainWriteError(e)) {
        setState(() {
          _demoInvoiceOutcomeUnknown = true;
          _demoInvoiceCheckedMissing = false;
          _demoStatus =
              'Результат создания учебного счёта неизвестен (ключ: $_demoPendingInvoiceKey). Перечитайте состояние.';
        });
        return;
      }
      if (kind == 'invoice' && e is ProblemDetails && !e.retryable && e.status < 500) {
        _demoPendingInvoiceKey = '';
        setState(() => _demoStatus = 'Операция отклонена (${e.status} ${e.code}).');
        return;
      }
      if (kind == 'reset' && e is ProblemDetails && !e.retryable && e.status < 500) {
        _demoResetKey = '';
        setState(() => _demoStatus = 'Сброс отклонён (${e.status} ${e.code}).');
        return;
      }
      final suffix = e is ProblemDetails ? ' (${e.status} ${e.code})' : '';
      setState(() => _demoStatus = 'Операция не выполнена$suffix. Повторите.');
    } finally {
      if (mounted && epoch == _demoEpoch) setState(() => _demoBusy = false);
    }
  }

  Widget _buildDemoStepBanner({bool showActions = false}) {
    final snap = _demoState ?? const DemoStateSnapshot();
    final workingPointer = _workingReturn?.pointerOrgId ?? '';
    final workingLabel = _workingReturn?.returnActionLabel ?? 'Выбор способа входа';
    return ColoredBox(
      key: const ValueKey('demo_mode_banner'),
      color: const Color(0xffffce72),
      child: Padding(
        padding: const EdgeInsets.all(8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  '${snap.demoLabel} · Учебная область · Горизонт',
                  key: const ValueKey('demo_mode_label'),
                  style: const TextStyle(color: Color(0xff35220a), fontWeight: FontWeight.w600),
                ),
                Text(
                  'Внешняя отправка недоступна (попыток: $_demoExternalAttemptCount, эффектов: $_demoExternalEffectCount)',
                  key: const ValueKey('demo_external_unavailable_badge'),
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
                Text(
                  'Учебных записей: ${snap.demoEntryCount}',
                  key: const ValueKey('demo_entry_count'),
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
                if (snap.demoArchived || _demoResetCompleted)
                  const Text(
                    'Архивировано после сброса',
                    key: ValueKey('demo_archived_badge'),
                    style: TextStyle(color: Color(0xff35220a), fontWeight: FontWeight.w600),
                  ),
                if (snap.isLegacyResponse)
                  const Text(
                    'Ответ без расширенных полей демо: применена безопасная маркировка.',
                    key: ValueKey('demo_legacy_notice'),
                    style: TextStyle(color: Color(0xff35220a)),
                  ),
                if (workingPointer.isNotEmpty)
                  Text(
                    'Рабочая база сохранена: $workingPointer',
                    key: const ValueKey('demo_working_pointer_hint'),
                    style: const TextStyle(color: Color(0xff35220a)),
                  ),
                Text(
                  'Возврат: $workingLabel',
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
                const Text(
                  'Одноразовое демо: после сброса или выхода пример не влияет на рабочую базу.',
                  key: ValueKey('demo_disposable_warning'),
                  style: TextStyle(color: Color(0xff35220a)),
                ),
              ],
            ),
            if (showActions) ...[
              const SizedBox(height: 6),
              Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  AfButton(
                    key: const ValueKey('demo_create_invoice_btn'),
                    onPressed: (_demoBusy || snap.demoArchived || _demoResetCompleted || _demoInvoiceOutcomeUnknown)
                        ? null
                        : () => _performDemoAction('invoice'),
                    child: const Text('Провести счёт'),
                  ),
                  if (_demoInvoiceOutcomeUnknown && _demoInvoiceCheckedMissing)
                    AfButton(
                      key: const ValueKey('demo_retry_invoice_btn'),
                      onPressed: _demoBusy ? null : () => _performDemoAction('invoice'),
                      child: const Text('Повторить с тем же ключом'),
                    ),
                  AfButton(
                    key: const ValueKey('demo_reread_state_btn'),
                    onPressed: _demoBusy ? null : () => _performDemoAction('reread'),
                    child: const Text('Перечитать состояние'),
                  ),
                  AfButton(
                    key: const ValueKey('demo_external_action_btn'),
                    onPressed: _demoBusy ? null : () => _performDemoAction('external'),
                    child: const Text('Проверить внешнюю отправку'),
                  ),
                  AfButton(
                    key: const ValueKey('demo_osv_pdf_btn'),
                    onPressed: _demoBusy ? null : () => _performDemoAction('pdf'),
                    child: const Text('ОСВ PDF'),
                  ),
                  AfButton(
                    key: const ValueKey('demo_osv_xlsx_btn'),
                    onPressed: _demoBusy ? null : () => _performDemoAction('xlsx'),
                    child: const Text('ОСВ XLSX'),
                  ),
                  AfButton(
                    key: const ValueKey('demo_reset_btn'),
                    onPressed: _demoBusy ? null : () => _performDemoAction('reset'),
                    child: const Text('Сбросить учебный пример'),
                  ),
                  AfButton(
                    key: const ValueKey('demo_exit_to_work_btn'),
                    onPressed: _returnFromDemo,
                    child: const Text('Вернуться в рабочую базу'),
                  ),
                ],
              ),
              if (_demoInvoiceOutcomeUnknown)
                Text(
                  'Статус счёта неизвестен (ключ: $_demoPendingInvoiceKey). Перечитайте состояние.',
                  key: const ValueKey('demo_invoice_unknown_notice'),
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
              if (_demoExternalStatus.isNotEmpty)
                Text(
                  _demoExternalStatus,
                  key: const ValueKey('demo_external_status'),
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
              if (_demoStatus.isNotEmpty)
                Text(
                  _demoStatus,
                  key: const ValueKey('demo_status_text'),
                  style: const TextStyle(color: Color(0xff35220a)),
                ),
            ] else
              AfButton(
                key: const ValueKey('demo_exit_to_work_btn'),
                onPressed: _returnFromDemo,
                child: const Text('Вернуться в рабочую базу'),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildDemoWithdrawnNotice() => Focus(
        focusNode: _demoReturnFocusNode,
        child: ColoredBox(
          key: const ValueKey('demo_withdrawn_notice'),
          color: const Color(0xffffeaea),
          child: Padding(
            padding: const EdgeInsets.all(8),
            child: Text(
              'Демо снято с выдачи: пересечение с реальными данными${_demoWithdrawReason.isNotEmpty ? " ($_demoWithdrawReason)" : ""}. Вы в прежней рабочей базе.',
            ),
          ),
        ),
      );

  Future<void> start() async {
    if (branch == 'unlock') {
      _refreshLocalInspection();
      final status = _localInspection!.status;
      if (status != LocalStoreStatus.readyToUnlock) {
        branch = 'local_recovery';
        message = _localInspection!.reason.isNotEmpty
            ? _localInspection!.reason
            : 'Указатель локальной базы повреждён или файлы отсутствуют.';
        return;
      }
      final targetOrg = _localInspection!.pointerOrgId;
      final opened = await _localStore.openExisting(
        config: _effectiveLocalConfig,
        orgId: targetOrg,
        credential: password.text.isEmpty
            ? const OsVaultUnlockCredential()
            : MasterPasswordUnlockCredential(password: password.text),
      );
      if (opened.unlockProblem case final ProblemDetails p) {
        opened.lifecycle?.dispose();
        throw p;
      }
      password.clear();
      session = opened;
      await _resumeAfterLocalOpen(opened, targetOrg);
      return;
    }
    final demo = branch == 'demo';
    if (demo && _workingReturn == null) {
      _captureWorkingReturnSnapshot();
    }
    if (demo) {
      if (_demoWithdrawn) {
        _restoreWorkingReturnSnapshot(
          notice: 'Демо снято с выдачи из-за пересечения с реальными данными.',
        );
        return;
      }
      _demoState ??= const DemoStateSnapshot();
    }
    if (!demo) {
      _refreshLocalInspection();
      if (_localInspection!.status != LocalStoreStatus.empty) {
        branch = _localInspection!.status == LocalStoreStatus.readyToUnlock ? 'unlock' : 'local_recovery';
        message = 'В этой папке уже есть локальная база. Пересоздание поверх неё запрещено.';
        return;
      }
    }
    final id = 'org_${Ulid().toString().toUpperCase()}';
    final epoch = _demoEpoch;
    final ({BootstrappedAifinaClient session, String recoveryMnemonic24Words, Json profile}) created;
    try {
      created = await _localStore.createNew(
        config: _effectiveLocalConfig,
        orgId: id,
        branch: branch,
        masterPassword: demo ? '${Ulid()}${Ulid()}' : password.text,
      );
    } catch (e) {
      if (demo) {
        if (!mounted || epoch != _demoEpoch) return;
        if (_isDemoCollisionError(e)) {
          _withdrawDemoForCollision(e is ProblemDetails ? e.detail : 'конфликт при создании демо');
          return;
        }
        final suffix = e is ProblemDetails ? ' (${e.status} ${e.code})' : '';
        _restoreWorkingReturnSnapshot(
          notice: 'Демо недоступно$suffix. Вы возвращены в прежнюю рабочую базу.',
        );
        return;
      }
      rethrow;
    }
    if (demo && (!mounted || epoch != _demoEpoch)) {
      if (created.session != _workingReturn?.session) {
        created.session.lifecycle?.dispose();
      }
      return;
    }
    password.clear();
    session = created.session;
    _applyProfile(created.profile);
    if (!demo) {
      recovery = created.recoveryMnemonic24Words;
      _pendingCmdId = '';
      _pendingOutcomeUnknown = false;
      // Save non-secret draft BEFORE writing active-org so crash before pointer keeps orgId/branch.
      _saveLocalDraft(id, activeBranch: branch);
      _writeFileAtomic(pointer, id);
      _refreshLocalInspection();
    }
    if (branch != 'company') await finish();
  }

  Future<void> finish() async {
    if (branch == 'company') {
      if (_lookupSuggestedPendingConfirm) {
        message = 'Подтвердите предложенное справочником название или введите своё вручную.';
        return;
      }
      if (!confirmed ||
          regime.isEmpty ||
          _confirmedRegime != regime ||
          _confirmedRegimeVersion != _activeRegimeVersion) {
        _clearCompanyConfirmation();
        message = 'Подтвердите действующий налоговый режим перед созданием компании.';
        return;
      }
    }
    if (_pendingCmdId.isEmpty) {
      _pendingCmdId = 'cmd_${Ulid().toString().toUpperCase()}';
      if (branch != 'demo') _saveLocalDraft(org, activeBranch: branch);
    }
    final payload = <String, Object?>{
      'branch': branch,
      'persona': role,
      'taxId': taxId,
      'name': name,
      'regime': regime,
      'confirmed': confirmed,
      'enriched': enriched,
      if (branch == 'company') ...<String, Object?>{
        'creationKey': _pendingCmdId,
        if (_activeRegimeVersion.isNotEmpty) 'regimeVersion': _activeRegimeVersion,
        if (_confirmedRegime.isNotEmpty) 'confirmedRegime': _confirmedRegime,
        if (_confirmedRegimeVersion.isNotEmpty) 'confirmedRegimeVersion': _confirmedRegimeVersion,
        if (_previousRegime.isNotEmpty) 'previousRegime': _previousRegime,
        if (_regimeChanged) 'regimeChanged': true,
      },
    };
    final epoch = _demoEpoch;
    try {
      await _localStore.submitOnboardingStart(
        session!,
        org,
        payload,
        _pendingCmdId,
      );
    } catch (e) {
      if (branch == 'demo') {
        if (!mounted || epoch != _demoEpoch) return;
        if (_isDemoCollisionError(e)) {
          _withdrawDemoForCollision(e is ProblemDetails ? e.detail : 'конфликт при запуске демо');
          return;
        }
        final suffix = e is ProblemDetails ? ' (${e.status} ${e.code})' : '';
        _demoStatus = 'Не удалось открыть учебную базу$suffix. Внешняя отправка недоступна.';
        rethrow;
      }
      if (branch != 'company') rethrow;
      if (e is ProblemDetails && e.code == 'aifina.onboarding.already_exists') {
        final state = await _localStore.readOnboardingState(session!, org);
        if (_CompanySnapshot.looksCommitted(state)) {
          _applyCompanySnapshot(_CompanySnapshot.fromState(state, fallbackOrgId: org), recovered: true);
          message = 'Компания уже была создана ранее. Открыта существующая карточка.';
          return;
        }
        final hint = _tryDecodeHintJson(e.hint);
        final existing = hint?['existing'];
        if (existing is Map<String, Object?>) {
          _applyCompanySnapshot(_CompanySnapshot.fromState(existing, fallbackOrgId: org), recovered: true);
          message = 'Компания уже была создана ранее. Открыта существующая карточка.';
          return;
        }
        rethrow;
      }
      if (e is ProblemDetails && e.code == 'aifina.idempotency.payload_mismatch') {
        _applyServerErrorToDraft(e);
        final state = await _localStore.readOnboardingState(session!, org);
        if (_CompanySnapshot.looksCommitted(state)) {
          _applyCompanySnapshot(_CompanySnapshot.fromState(state, fallbackOrgId: org), recovered: true);
          message = 'Сохранённая компания отличается от изменённого черновика. Новое создание не выполнялось.';
          return;
        }
        rethrow;
      }
      if (_isUncertainWriteError(e)) {
        _pendingOutcomeUnknown = true;
        _unknownOutcomeCheckedEmpty = false;
        _saveLocalDraft(org, activeBranch: branch);
        message = 'Ответ на создание компании потерян. Статус записи неизвестен — проверьте статус без повторного создания.';
        return;
      }
      if (e is ProblemDetails) {
        _applyServerErrorToDraft(e);
        if (e.code == 'aifina.onboarding.regime_version_mismatch') {
          try {
            final freshProfile = await _localStore.loadOnboardingProfile(session!);
            if (_profileRegimeVersion(freshProfile).isNotEmpty) {
              _applyProfile(freshProfile);
            } else {
              profile = freshProfile;
            }
          } catch (_) {
            // Keep expectedRegimeVersion received in error hint.
          }
          message = 'Версия налоговых режимов изменилась. Подтвердите режим заново — черновик сохранён.';
          return;
        }
        final reason = _tryDecodeHintJson(e.hint)?['reason'];
        message = reason is String && reason.isNotEmpty
            ? 'Ошибка ${e.code}: $reason. Черновик сохранён.'
            : 'Ошибка ${e.code}. ${e.hint ?? 'Проверьте выделенные поля — черновик сохранён.'}';
        return;
      }
      rethrow;
    }
    if (session!.personaTransport case final NativePersonaTransport nativeApi) {
      nativeApi.activeRole = role;
    }
    if (branch == 'company') {
      final Json state;
      try {
        state = await _localStore.readOnboardingState(session!, org);
      } catch (_) {
        _pendingOutcomeUnknown = true;
        _unknownOutcomeCheckedEmpty = false;
        _saveLocalDraft(org, activeBranch: branch);
        message = 'Команда отправлена, но не удалось перечитать реквизиты компании. Проверьте статус.';
        return;
      }
      if (_CompanySnapshot.looksCommitted(state)) {
        _applyCompanySnapshot(_CompanySnapshot.fromState(state, fallbackOrgId: org), recovered: false);
        return;
      }
      _companySnapshotUnverified = true;
      _companyFieldErrors = const <String, String>{};
      _deleteLocalDraft();
      accepted = true;
      ready = false;
      return;
    }
    if (branch == 'demo') {
      if (!mounted || epoch != _demoEpoch) return;
      _pendingCmdId = '';
      try {
        final ok = await _refreshDemoState(session!, org, expectedEpoch: epoch);
        if (!ok || !mounted || epoch != _demoEpoch) return;
      } catch (e) {
        if (!mounted || epoch != _demoEpoch) return;
        if (_isDemoCollisionError(e)) {
          _withdrawDemoForCollision(e is ProblemDetails ? e.detail : 'конфликт при чтении демо');
          return;
        }
        // Keep fail-closed demo marking when state enrichment is temporarily unavailable.
        _demoState = const DemoStateSnapshot(
          demoLabel: 'ДЕМО-РЕЖИМ',
          isDemo: true,
          externalActionsAllowed: false,
          isLegacyResponse: true,
        );
        final suffix = e is ProblemDetails ? ' (${e.status} ${e.code})' : '';
        _demoStatus = 'Расширенное состояние демо недоступно$suffix. Внешняя отправка заблокирована.';
      }
      accepted = true;
      ready = true;
      return;
    }
    if (branch != 'demo') _deleteLocalDraft();
    accepted = true;
    ready = branch != 'company';
  }

  Widget action(String label, Future<void> Function() fn, {Key? key}) {
    Future<void> handle() => run(fn);
    return AfButton(key: key, onPressed: busy ? null : handle, child: Text(label));
  }

  List<Widget> _buildTeamBody() {
    if (_teamStep == 'team_resume' && _savedTeamBinding != null) {
      final saved = _savedTeamBinding!;
      return [
        const Text('Подключение к команде'),
        Text('Сервер: ${saved.serverOrigin}'),
        Text('Компания: ${saved.orgLabel} (${saved.orgId})'),
        if (saved.taxId.isNotEmpty) Text('ИНН: ${saved.taxId}'),
        Text('Роль: ${saved.role}'),
        if (saved.targetDocId.isNotEmpty)
          Text('Документ: ${saved.targetDocLabel.isNotEmpty ? saved.targetDocLabel : saved.targetDocId}'),
        const Text('Доступ будет проверен заново на сервере.'),
        action('Проверить доступ и открыть', () => _loadMemberships(resumeMode: true), key: const ValueKey('team_resume_btn')),
        cancelAction('Выбрать другой сервер', () {
          _resetTeamSelection(clearInviteInput: true);
          _teamStep = 'server';
        }, key: const ValueKey('team_switch_server_btn')),
        cancelAction('Отменить привязку', () {
          _resetTeamSelection(clearInviteInput: true);
          _deleteTeamBinding();
          branch = '';
        }, key: const ValueKey('team_cancel_binding_btn')),
      ];
    }
    if (_teamStep == 'invite_review' && _pendingInvite != null) {
      final info = _pendingInvite!;
      return [
        const Text('Приглашение в команду'),
        Text('Сервер: ${info.serverOrigin}'),
        Text('Компания: ${info.orgLabel} (${info.orgId})'),
        if (info.taxId.isNotEmpty) Text('ИНН: ${info.taxId}'),
        if (info.roleHint.isNotEmpty) Text('Предложенная роль (подтверждается сервером): ${info.roleHint}'),
        if (info.expiresAt.isNotEmpty) Text('Срок действия: ${info.expiresAt}'),
        if (info.targetDocId.isNotEmpty)
          Text('Документ: ${info.targetDocLabel.isNotEmpty ? info.targetDocLabel : info.targetDocId}'),
        action('Принять приглашение', _acceptInvite, key: const ValueKey('team_invite_accept_btn')),
        cancelAction('Отменить приглашение', () {
          ++_teamEpoch;
          _pendingInvite = null;
          _teamStep = 'server';
          message = 'Приглашение не принято. Локальная база не изменена.';
        }, key: const ValueKey('team_invite_cancel_btn')),
        cancelAction('Выбрать другой сервер', () {
          _resetTeamSelection(clearInviteInput: true);
          _teamStep = 'server';
        }, key: const ValueKey('team_switch_server_btn')),
      ];
    }
    if (_teamStep == 'membership_select') {
      final selected = _memberships.where((m) => m.orgId == _selectedOrgId).firstOrNull;
      return [
        const Text('Выбор компании и роли'),
        Text('Сервер: $server'),
        Wrap(
          children: [
            for (final m in _memberships)
              AfFilterChip(
                key: ValueKey('team_org_${m.orgId}'),
                label: Text('${m.orgLabel} · ${m.orgId}${m.taxId.isNotEmpty ? " · ИНН ${m.taxId}" : ""}'),
                selected: _selectedOrgId == m.orgId,
                onSelected: (_) => setState(() {
                  _selectedOrgId = m.orgId;
                  _selectedTeamRole = '';
                }),
              ),
          ],
        ),
        if (selected != null) ...[
          const Text('Доступные роли'),
          Wrap(
            children: [
              for (final r in selected.roles)
                AfFilterChip(
                  key: ValueKey('team_role_$r'),
                  label: Text(r),
                  selected: _selectedTeamRole == r,
                  onSelected: (_) => setState(() => _selectedTeamRole = r),
                ),
            ],
          ),
        ],
        AfTextField(
          key: const ValueKey('team_target_doc_field'),
          label: 'Документ для открытия (необязательно)',
          controller: _targetDocController,
        ),
        if (selected != null && _selectedTeamRole.isNotEmpty)
          action('Подтвердить и открыть', _confirmTeamSelection, key: const ValueKey('team_confirm_open_btn')),
        if (_teamNoMembership)
          action('Запросить приглашение', () async {
            _teamRequestSent = false;
            _teamStep = 'request_invite';
          }, key: const ValueKey('team_request_invite_btn')),
        cancelAction('Выбрать другой сервер', () {
          _resetTeamSelection(clearInviteInput: true);
          _teamStep = 'server';
        }, key: const ValueKey('team_switch_server_btn')),
        cancelAction('Отменить привязку', () {
          _resetTeamSelection(clearInviteInput: true);
          branch = '';
        }, key: const ValueKey('team_cancel_binding_btn')),
      ];
    }
    if (_teamStep == 'request_invite') {
      return [
        const Text('Запрос приглашения'),
        Text('Сервер: $server'),
        AfTextField(
          key: const ValueKey('team_request_contact_field'),
          label: 'Контакт или комментарий для администратора',
          initialValue: _requestContact,
          onChanged: (v) => _requestContact = v,
        ),
        if (!_teamRequestSent)
          action('Отправить запрос', _submitInviteRequest, key: const ValueKey('team_request_submit_btn')),
        cancelAction('Выбрать другой сервер', () {
          _resetTeamSelection(clearInviteInput: true);
          _teamStep = 'server';
        }, key: const ValueKey('team_switch_server_btn')),
        cancelAction('Назад', () {
          _teamStep = 'server';
        }, key: const ValueKey('team_back_btn')),
      ];
    }
    return [
      AfTextField(
        key: const ValueKey('team_server_field'),
        label: 'Адрес сервера команды (HTTPS)',
        controller: _serverController,
        onChanged: (v) => server = v,
      ),
      AfTextField(
        key: const ValueKey('team_invite_field'),
        label: 'Код приглашения (необязательно)',
        controller: _inviteCodeController,
        obscureText: true,
      ),
      action('Проверить приглашение', _inspectInvite, key: const ValueKey('team_inspect_invite_btn')),
      action('Войти по членству', () => _loadMemberships(), key: const ValueKey('team_login_membership_btn')),
      if (_teamInviteExpired || _teamNoMembership)
        action('Запросить приглашение', () async {
          _teamRequestSent = false;
          _teamStep = 'request_invite';
        }, key: const ValueKey('team_request_invite_btn')),
      cancelAction('Назад', () {
        _resetTeamSelection(clearInviteInput: true);
        branch = '';
        password.clear();
      }, key: const ValueKey('team_back_btn')),
    ];
  }

  @override
  Widget build(BuildContext context) {
    if (ready && recovery.isEmpty) {
      if (branch == 'migration')
        return Column(
          children: [
            AfButton(
              key: const ValueKey('migration_enter_workspace_btn'),
              onPressed: _migrationWorkspaceAllowed
                  ? () => setState(() => branch = 'workspace')
                  : null,
              child: const Text('Перейти в рабочее пространство'),
            ),
            if (!_migrationWorkspaceAllowed)
              const Text(
                'Рабочий переход закрыт до сверки F42 и отдельного решения по профилю.',
                key: ValueKey('migration_gate_blocked_notice'),
              ),
            Expanded(
              child: MigrationWizardSlot(
                api: session!.personaTransport!,
                orgId: org,
                storageDir: _activeDataDir,
                onWorkspaceGateChanged: (allowed) {
                  if (mounted && _migrationWorkspaceAllowed != allowed) {
                    setState(() => _migrationWorkspaceAllowed = allowed);
                  }
                },
                onExitToMenu: () => setState(() {
                  ready = false;
                  branch = '';
                  _migrationWorkspaceAllowed = false;
                }),
              ),
            ),
          ],
        );
      return Column(
        children: [
          if (branch == 'demo') _buildDemoStepBanner(showActions: true),
          if (_demoWithdrawn && branch != 'demo') _buildDemoWithdrawnNotice(),
          if ((branch == 'company' || branch == 'workspace') && !_demoWithdrawn)
            ColoredBox(
              key: const ValueKey('working_base_demo_entry_banner'),
              color: const Color(0xfffff6e5),
              child: Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  const Text('Учебная область доступна отдельно от рабочей базы.'),
                  Focus(
                    focusNode: _demoReturnFocusNode,
                    child: AfButton(
                      key: const ValueKey('open_demo_from_work_btn'),
                      onPressed: busy ? null : () => run(_enterDemoFromCurrent),
                      child: const Text('Открыть демо'),
                    ),
                  ),
                ],
              ),
            ),
          if (branch == 'team')
            ColoredBox(
              key: const ValueKey('team_active_banner'),
              color: const Color(0xffeef4ff),
              child: Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text('Сервер: ${session!.serverOrigin ?? server}'),
                  Text('Компания: ${_savedTeamBinding?.orgLabel ?? org} ($org)'),
                  if (session!.activeRole != null) Text('Роль: ${session!.activeRole}'),
                  if (_verifiedTargetDocId.isNotEmpty)
                    Text('Документ: ${_targetDocLabel.isNotEmpty ? _targetDocLabel : _verifiedTargetDocId}'),
                  action('Сменить сервер', () async {
                    ready = false;
                    _resetTeamSelection(clearInviteInput: true);
                    _teamStep = 'server';
                  }, key: const ValueKey('team_banner_switch_btn')),
                ],
              ),
            ),
          if (branch == 'company' && _statementStatus != 'uploaded')
            ColoredBox(
              key: const ValueKey('statement_menu_return_banner'),
              color: const Color(0xfff4f7fb),
              child: Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    _statementStatus == 'deferred'
                        ? 'Выписка отложена · загрузка не выполнена'
                        : 'Шаг выписки открыт · загрузка не выполнена',
                    key: const ValueKey('statement_menu_status_text'),
                  ),
                  if (_statementResponsible.isNotEmpty && !_statementCanImport)
                    Text('Ответственный: $_statementResponsible'),
                  AfButton(
                    key: const ValueKey('statement_return_from_menu_btn'),
                    onPressed: () => _returnToStatementsFromMenu(),
                    child: const Text('Вернуться к выписке'),
                  ),
                ],
              ),
            ),
          Expanded(
            child: AifinaApp(
              session: session!,
              initialSection: openStatements ? 'statements' : null,
              initialOwnerRoute: config.initialOwnerRoute,
            ),
          ),
        ],
      );
    }
    return AfPage(
      body: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 620),
          child: ListView(
            shrinkWrap: true,
            padding: const EdgeInsets.all(24),
            children: [
              const Text('AiFina', style: TextStyle(fontSize: 30, fontWeight: FontWeight.w600)),
              if (_demoWithdrawn && branch != 'demo') _buildDemoWithdrawnNotice(),
              if (branch == 'demo') _buildDemoStepBanner(showActions: false),
              if (branch.isEmpty) ...[
                for (final item in const {
                  'company': 'Начать с компанией',
                  'migration': 'Перенести базу из 1С',
                  'team': 'Подключиться к команде',
                  'demo': 'Демо-компания',
                }.entries)
                  if (!(item.key == 'demo' && _demoWithdrawn))
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 6),
                      child: action(item.value, () async {
                        if (item.key == 'demo') {
                          await _enterDemoFromCurrent();
                          return;
                        }
                        branch = item.key;
                        if (branch == 'team') {
                          _teamStep = _savedTeamBinding != null ? 'team_resume' : 'server';
                        }
                      }),
                    ),
              ] else if (branch == 'team')
                ..._buildTeamBody()
              else if (branch == 'local_recovery') ...[
                Text(
                  _localInspection?.status == LocalStoreStatus.missingPointer
                      ? 'Обнаружено хранилище без указателя'
                      : _localInspection?.status == LocalStoreStatus.missingStoreFiles
                          ? 'Файлы локальной базы не найдены'
                          : 'Повреждён указатель локальной базы',
                ),
                Text('Каталог базы: $_activeDataDir'),
                if ((_localInspection?.reason ?? '').isNotEmpty) Text(_localInspection!.reason),
                if (_localInspection?.hasExistingStore == true)
                  const Text('Пересоздание поверх существующей базы запрещено.'),
                AfTextField(
                  key: const ValueKey('local_alt_dir_field'),
                  label: 'Путь к проверенному хранилищу',
                  controller: _altDataDirController,
                ),
                action('Проверить каталог', _selectAndInspectLocalDir, key: const ValueKey('local_check_dir_btn')),
                if (_localInspection?.hasDbFile == true && _localInspection?.hasKeystoreFile == true) ...[
                  AfTextField(
                    key: const ValueKey('local_recovery_org_field'),
                    label: 'Идентификатор организации (org_...)',
                    controller: _recoveryOrgController,
                  ),
                  AfTextField(
                    key: const ValueKey('local_password_field'),
                    label: 'Пароль хранилища (от 12 символов)',
                    controller: password,
                    obscureText: true,
                  ),
                  action(
                    'Восстановить указатель и открыть',
                    () => _recoverAndOpenLocal(repairPointer: true),
                    key: const ValueKey('local_recovery_open_btn'),
                  ),
                ],
                action('Подключиться к команде', () async {
                  branch = 'team';
                  _teamStep = _savedTeamBinding != null ? 'team_resume' : 'server';
                }),
              ]
              else if (session == null) ...[
                if (branch == 'unlock') ...[
                  Text(
                    _resumeRequiresSetup
                        ? 'Продолжить настройку локальной базы'
                        : 'Разблокировка локальной базы',
                  ),
                  Text('Каталог базы: $_activeDataDir'),
                  Text('Организация: ${_localInspection?.pointerOrgId ?? ''}'),
                ],
                if (branch != 'demo')
                  AfTextField(
                    key: const ValueKey('local_password_field'),
                    label: 'Пароль хранилища (от 12 символов)',
                    controller: password,
                    obscureText: true,
                  ),
                action('Продолжить', start, key: const ValueKey('local_continue_btn')),
                if (branch == 'unlock') ...[
                  cancelAction('Выбрать другую базу', () {
                    branch = 'local_recovery';
                    password.clear();
                  }, key: const ValueKey('local_switch_db_btn')),
                  if (!_demoWithdrawn)
                    Focus(
                      focusNode: _demoReturnFocusNode,
                      child: action(
                        'Открыть демо',
                        _enterDemoFromCurrent,
                        key: const ValueKey('open_demo_from_unlock_btn'),
                      ),
                    ),
                ],
                cancelAction('Назад', () {
                  branch = '';
                  password.clear();
                }),
              ] else if (recovery.isNotEmpty) ...[
                const Text('Сохраните слова восстановления в безопасном месте'),
                Text(recovery),
                action('Слова сохранены', () async => recovery = ''),
              ] else if (accepted) ...[
                if (_createdCompany case final _CompanySnapshot snap) ...[
                  AfCard(
                    key: const ValueKey('company_created_card'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          _companyRecovered ? 'Компания восстановлена по сохранённой ссылке' : 'Компания создана',
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                        Text('Название: ${snap.name} (${_snapshotSourceLabel(snap.nameSource)})'),
                        if (snap.taxId.isNotEmpty) Text('ИНН: ${snap.taxId}'),
                        Text('Действующий режим: ${snap.regime}'),
                        if (snap.confirmedRegime.isNotEmpty) Text('Подтверждённый режим: ${snap.confirmedRegime}'),
                        if (snap.regimeVersion.isNotEmpty) Text('Версия режима: ${snap.regimeVersion}'),
                        Text('Подтверждение: ${snap.confirmed ? 'подтверждено' : 'не подтверждено'}'),
                        if (snap.confirmedBy.isNotEmpty) Text('Автор подтверждения: ${snap.confirmedBy}'),
                        if (snap.confirmedAt != null) Text('Время подтверждения (UTC мс): ${snap.confirmedAt}'),
                        if (snap.creationKey.isNotEmpty) Text('Ключ попытки: ${snap.creationKey}'),
                        if (snap.pending) const Text('Сверка реквизитов со справочником ожидается.'),
                        Text(
                          snap.hasFinancialData
                              ? 'Финансовые данные: есть (${snap.entryCount} проводок)'
                              : 'Финансовые данные: пока нет (0 проводок)',
                        ),
                        if (!snap.hasFinancialData && snap.nextTask == 'bank_statement_import')
                          const Text('Следующая задача: загрузка банковской выписки'),
                      ],
                    ),
                  ),
                  if (_companyMismatchNotice.isNotEmpty)
                    Text(_companyMismatchNotice, key: const ValueKey('company_snapshot_mismatch')),
                ] else if (_companySnapshotUnverified)
                  const Text(
                    'Карточка компании не вернулась при повторном чтении — перечитайте реквизиты.',
                    key: ValueKey('company_snapshot_unverified'),
                  ),
                if (branch == 'company')
                  action('Перечитать реквизиты', () => _rereadCompanyState(), key: const ValueKey('company_reread_state_btn')),
                const Text('Банковская выписка'),
                Text('Текущая роль: $role', key: const ValueKey('statement_current_role')),
                if (_statementPanelOpen) ...[
                  if (_statementLoading)
                    const Text('Проверяем доступ и список счетов…')
                  else if (_statementUnavailable) ...[
                    Text(_statementNotice, key: const ValueKey('statement_unavailable_notice')),
                    action('Повторить проверку', () => _loadStatementAccess(), key: const ValueKey('statement_retry_access_btn')),
                  ] else if (_statementAccessLoaded && !_statementCanImport) ...[
                    Text(_statementNotice, key: const ValueKey('statement_no_permission_notice')),
                    Text(
                      'Ответственный за загрузку: $_statementResponsible',
                      key: const ValueKey('statement_responsible_label'),
                    ),
                  ] else if (_statementAccessLoaded && _statementCanImport) ...[
                    if (_statementNotice.isNotEmpty)
                      Text(_statementNotice, key: const ValueKey('statement_step_notice')),
                    if (_statementAccounts.isEmpty)
                      const Text('Нет доступных банковских счетов для выбранной роли.')
                    else
                      Wrap(
                        spacing: 8,
                        runSpacing: 4,
                        children: [
                          for (final acct in _statementAccounts)
                            AfFilterChip(
                              key: ValueKey('statement_account_${acct.id}'),
                              label: Text(acct.label),
                              selected: _selectedStatementAccountId == acct.id,
                              onSelected: (_) => setState(() {
                                _selectedStatementAccountId = acct.id;
                                _selectedStatementAccountLabel = acct.label;
                                if (!_statementStatus.contains('uploaded')) {
                                  _statementStatus = 'account_selected';
                                }
                                _statementNotice = 'Выбран счёт ${acct.label}.';
                                _saveStatementStateForOrg(org);
                              }),
                            ),
                        ],
                      ),
                    if (_selectedStatementAccountId.isNotEmpty)
                      AfButton(
                        key: const ValueKey('statement_pick_file_btn'),
                        onPressed: _pickStatementFile,
                        child: const Text('Выбрать файл выписки'),
                      ),
                    if (_statementStatus == 'uploaded')
                      const Text('Выписка успешно загружена', key: ValueKey('statement_uploaded_badge')),
                  ],
                  action('Отложить шаг', _deferStatements, key: const ValueKey('statement_defer_btn')),
                ] else ...[
                  action('Открыть выписки', _openStatementsStep, key: const ValueKey('statement_open_btn')),
                  action('Пропустить', _deferStatements, key: const ValueKey('statement_skip_btn')),
                ],
              ] else if (branch == 'company') ...[
                if (_draftNotice.isNotEmpty) Text(_draftNotice, key: const ValueKey('local_draft_notice')),
                if (_pendingOutcomeUnknown)
                  AfCard(
                    key: const ValueKey('company_unknown_outcome_banner'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        const Text('Статус создания компании проверяется. Не создавайте вторую компанию заново.'),
                        if (_pendingCmdId.isNotEmpty) Text('Ключ попытки: $_pendingCmdId'),
                        action(
                          'Проверить статус',
                          () => _rereadCompanyState(fromUnknownOutcome: true),
                          key: const ValueKey('company_recheck_state_btn'),
                        ),
                        if (_unknownOutcomeCheckedEmpty)
                          action(
                            'Повторить с тем же ключом',
                            _retrySameCompanyKey,
                            key: const ValueKey('company_retry_same_key_btn'),
                          ),
                      ],
                    ),
                  ),
                AfTextField(
                  key: const ValueKey('company_tax_id_field'),
                  label: 'ИНН',
                  controller: _taxIdController,
                  error: _companyFieldErrors['/taxId'],
                  onChanged: _onTaxIdChanged,
                ),
                Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    AfButton(
                      key: const ValueKey('company_lookup_btn'),
                      onPressed: _lookupCompany,
                      child: const Text('Найти компанию'),
                    ),
                    if (_lookupInFlight) ...[
                      const Text('Поиск...', key: ValueKey('company_lookup_progress')),
                      cancelAction('Отменить поиск', _cancelLookup, key: const ValueKey('company_lookup_cancel_btn')),
                    ],
                  ],
                ),
                if (_lookupStatus.isNotEmpty && _lookupStatus != 'searching')
                  Text('Статус поиска: $_lookupStatus', key: const ValueKey('company_lookup_status')),
                AfTextField(
                  key: const ValueKey('company_name_field'),
                  label: 'Название',
                  controller: _nameController,
                  error: _companyFieldErrors['/name'],
                  onChanged: _onNameChanged,
                ),
                Text(_nameSourceLabel(), key: const ValueKey('company_name_source')),
                if (_lookupSuggestedPendingConfirm)
                  action(
                    'Подтвердить предложенное название',
                    () async {
                      _nameSource = 'lookup_confirmed';
                      _lookupSuggestedPendingConfirm = false;
                      _saveLocalDraft(org, activeBranch: branch);
                    },
                    key: const ValueKey('company_confirm_suggested_name_btn'),
                  ),
                const Text('Налоговый режим'),
                Text(
                  regime.isNotEmpty ? 'Выбранный режим: $regime' : 'Выбранный режим: не выбран',
                  key: const ValueKey('company_active_regime'),
                ),
                if (_activeRegimeVersion.isNotEmpty)
                  Text('Версия профиля режимов: $_activeRegimeVersion', key: const ValueKey('company_regime_version')),
                if (_regimeChanged && _previousRegime.isNotEmpty && regime != _previousRegime)
                  Text(
                    'Режим изменён: $_previousRegime → $regime. Требуется новое подтверждение.',
                    key: const ValueKey('company_regime_change_notice'),
                  ),
                if (_regimeVersionStale)
                  const Text(
                    'Версия профиля режимов обновилась. Подтвердите налоговый режим заново.',
                    key: ValueKey('company_regime_version_notice'),
                  ),
                if (_companyFieldErrors['/regime'] case final String err)
                  Text(err, key: const ValueKey('company_regime_error')),
                if (_companyFieldErrors['/regimeVersion'] case final String err)
                  Text(err, key: const ValueKey('company_regime_version_error')),
                Wrap(
                  children: [
                    for (final v in (profile!['regimes'] as List<Object?>).cast<String>())
                      AfFilterChip(
                        key: ValueKey('company_regime_chip_$v'),
                        label: Text(v),
                        selected: regime == v,
                        onSelected: (_) => setState(() {
                          if (regime != v) {
                            if (regime.isNotEmpty) {
                              _previousRegime = regime;
                              _regimeChanged = true;
                            }
                            regime = v;
                            _clearCompanyConfirmation();
                            _clearCompanyFieldError('/regime');
                            _clearCompanyFieldError('/confirmed');
                            _saveLocalDraft(org, activeBranch: branch);
                          }
                        }),
                      ),
                  ],
                ),
                for (final r in const {'owner': 'Руководитель', 'chief_accountant': 'Главный бухгалтер'}.entries)
                  AfFilterChip(
                    key: ValueKey('company_role_chip_${r.key}'),
                    label: Text(r.value),
                    selected: role == r.key,
                    onSelected: (_) => setState(() {
                      role = r.key;
                      _saveLocalDraft(org, activeBranch: branch);
                    }),
                  ),
                AfFilterChip(
                  key: const ValueKey('company_confirm_regime_chip'),
                  label: const Text('Подтверждаю налоговый режим'),
                  selected: confirmed,
                  onSelected: (v) => setState(() {
                    if (v && regime.isNotEmpty) {
                      confirmed = true;
                      _confirmedRegime = regime;
                      _confirmedRegimeVersion = _activeRegimeVersion;
                      _regimeVersionStale = false;
                      _clearCompanyFieldError('/confirmed');
                      _clearCompanyFieldError('/regimeVersion');
                    } else {
                      _clearCompanyConfirmation();
                    }
                  }),
                ),
                if (_companyFieldErrors['/confirmed'] case final String err)
                  Text(err, key: const ValueKey('company_confirmed_error')),
                if (_companyFieldErrors['/creationKey'] case final String err)
                  Text(err, key: const ValueKey('company_creation_key_error')),
                if (_canSubmitCompany) action('Создать компанию', finish),
              ] else if (branch == 'demo')
                action('Повторить', finish, key: const ValueKey('demo_retry_start_btn'))
              else
                action('Повторить', finish),
              if (message.isNotEmpty) ...[
                Text(message, key: const ValueKey('launch_error_message')),
                if (supportRef.isNotEmpty)
                  Text('Код обращения · $supportRef', key: const ValueKey('launch_support_ref')),
                AfButton(
                  key: const ValueKey('launch_error_help_btn'),
                  onPressed: () => setState(() => showHelp = !showHelp),
                  child: const Text('Локальная помощь'),
                ),
                AfButton(
                  key: const ValueKey('launch_error_support_code_btn'),
                  onPressed: () => setState(() {
                    showSupportCode = !showSupportCode;
                    if (showSupportCode) {
                      _supportCodeController.bindContext(
                        orgId: '',
                        actorId: '',
                      );
                      _supportCodeController.prepareReport(
                        code: supportRef.isNotEmpty ? supportRef : 'unavailable',
                        phase: 'pre_menu',
                        version: '2.0.0',
                        errorClass: errorIsLocal ? 'local_store_error' : 'network_unavailable',
                      );
                    }
                  }),
                  child: const Text('Код обращения'),
                ),
                if (showHelp)
                  ContextualHelpCard(
                    const <String>[],
                    isLocalMode: errorIsLocal,
                    supportRef: supportRef,
                    entry: OfflineHelpCatalog.builtIn.resolve(
                      role: '*',
                      state: 'pre_menu',
                    ),
                    onOpenSupportCode: () => setState(() {
                      showSupportCode = true;
                      _supportCodeController.bindContext(orgId: '', actorId: '');
                      _supportCodeController.prepareReport(
                        code: supportRef.isNotEmpty ? supportRef : 'unavailable',
                        phase: 'pre_menu',
                        version: '2.0.0',
                        errorClass: errorIsLocal ? 'local_store_error' : 'network_unavailable',
                      );
                    }),
                  ),
                if (showSupportCode)
                  SupportCodeRecoveryView(
                    controller: _supportCodeController,
                    onCopyCode: () => unawaited(
                      _supportCodeController.copyPreview().then((_) {
                        if (mounted) setState(() {});
                      }),
                    ),
                    onCheckOutcome: () => unawaited(
                      _supportCodeController.checkOutcome(
                        null,
                        orgId: '',
                        actorId: '',
                        attemptKey: '',
                        onChanged: () {
                          if (mounted) setState(() {});
                        },
                      ),
                    ),
                    onBackToSignIn: () => setState(() {
                      showSupportCode = false;
                      _supportCodeController.clearOnCollapseOrRevocation();
                    }),
                  ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class DemoActions extends StatefulWidget {
  const DemoActions({super.key, required this.api, required this.org, required this.dir});
  final NativePersonaTransport api;
  final String org, dir;
  @override
  State<DemoActions> createState() => _DemoActions();
}

class _DemoActions extends State<DemoActions> {
  String status = '', key = '';
  bool busy = false;
  Future<void> perform(String kind) async {
    if (busy) return;
    setState(() => busy = true);
    try {
      if (kind == 'invoice') {
        if (key.isEmpty) key = 'cmd_${Ulid().toString().toUpperCase()}';
        final r = await widget.api.migrationOperation({'write': true, 'key': 'onboarding.demo_invoice'}, {}, widget.org, key);
        status = 'Проведено · ${r["aggregateId"]}';
        key = '';
      } else {
        final r = await widget.api.migrationOperation(
          {'key': 'reports.osv.$kind'},
          {
            'currency': (await widget.api.load('onboarding.profile'))['currency'],
            'bookCode': 'MGMT',
            'period': {'start': '2026-03-01', 'end': '2026-03-31'},
          },
          widget.org,
          '',
        );
        final file = File('${widget.dir}/sandbox/ОСВ-${Ulid()}.$kind');
        await file.writeAsBytes(base64Decode(r['content'] as String), flush: true);
        status = file.path;
      }
    } catch (_) {
      status = 'Операция не выполнена. Повторите.';
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => ColoredBox(
    color: const Color(0xffffce72),
    child: Wrap(
      children: [
        const Text('ДЕМО-РЕЖИМ · Горизонт', style: TextStyle(color: Color(0xff35220a))),
        for (final a in const {'invoice': 'Провести счёт', 'pdf': 'ОСВ PDF', 'xlsx': 'ОСВ XLSX'}.entries)
          AfButton(onPressed: busy ? null : () => perform(a.key), child: Text(a.value)),
        Text(status),
      ],
    ),
  );
}