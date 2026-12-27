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

/// Non-secret setup draft persisted separately from passwords and recovery words.
final class LocalOnboardingDraft {
  const LocalOnboardingDraft({
    required this.orgId,
    required this.branch,
    this.persona = 'owner',
    this.taxId = '',
    this.name = '',
    this.regime = '',
    this.enriched = false,
    this.pendingCmdId = '',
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
  final String regime;
  final bool enriched;
  final String pendingCmdId;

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
        'regime': regime,
        'enriched': enriched,
        'pendingCmdId': pendingCmdId,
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
      regime: decoded['regime'] is String ? decoded['regime']! as String : '',
      enriched: decoded['enriched'] == true,
      pendingCmdId: decoded['pendingCmdId'] is String ? decoded['pendingCmdId']! as String : '',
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

class AppLaunchGate extends StatefulWidget {
  const AppLaunchGate({
    super.key,
    required this.config,
    this.lookup,
    this.teamGateway,
    this.httpExecutor,
    this.localStore,
  });

  final AifinaLaunchConfig config;
  final Future<String?> Function(String)? lookup;
  final TeamInviteGateway? teamGateway;
  final HttpJsonExecutor? httpExecutor;
  final LocalStoreAdapter? localStore;

  @override
  State<AppLaunchGate> createState() => _Launch();
}

class _Launch extends State<AppLaunchGate> {
  String branch = '', message = '', role = 'owner', regime = '', taxId = '', name = '', server = '', recovery = '';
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
  bool _resumeRequiresSetup = false;
  int _teamEpoch = 0;
  int _activeRunId = 0;
  bool confirmed = false, busy = false, enriched = false, ready = false, accepted = false, openStatements = false;
  final password = TextEditingController();
  final _serverController = TextEditingController();
  final _inviteCodeController = TextEditingController();
  final _targetDocController = TextEditingController();
  final _altDataDirController = TextEditingController();
  final _recoveryOrgController = TextEditingController();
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

  void _saveLocalDraft(String orgId, {String? activeBranch}) {
    if (!_isValidOrgId(orgId)) return;
    final draft = LocalOnboardingDraft(
      orgId: orgId,
      branch: activeBranch ?? (branch == 'unlock' ? 'company' : branch),
      persona: role,
      taxId: taxId,
      name: name,
      regime: regime,
      enriched: enriched,
      pendingCmdId: _pendingCmdId,
    );
    _writeFileAtomic(_draftFile, jsonEncode(draft.toJson()));
  }

  void _deleteLocalDraft() {
    if (_draftFile.existsSync()) _draftFile.deleteSync();
    _draftNotice = '';
    _pendingCmdId = '';
    _resumeRequiresSetup = false;
  }

  void _applyDraft(LocalOnboardingDraft? draft) {
    if (draft == null) {
      _draftNotice = 'Черновик настройки не найден. Несохранённые поля нужно заполнить заново: ИНН, название, налоговый режим.';
      confirmed = false;
      return;
    }
    role = draft.persona;
    taxId = draft.taxId;
    name = draft.name;
    regime = draft.regime;
    enriched = draft.enriched;
    _pendingCmdId = draft.pendingCmdId;
    confirmed = false;
    final missing = draft.missingCompanyFields;
    _draftNotice = missing.isEmpty
        ? 'Черновик восстановлен. Подтвердите налоговый режим перед сохранением.'
        : 'Черновик восстановлен. Несохранённые поля: ${missing.join(', ')}.';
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
    password.dispose();
    _serverController.dispose();
    _inviteCodeController.dispose();
    _targetDocController.dispose();
    _altDataDirController.dispose();
    _recoveryOrgController.dispose();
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
    });
    try {
      await action();
    } catch (e) {
      if (runId == _activeRunId) {
        const retry = 'Проверьте данные и повторите.';
        message = e is ProblemDetails ? 'Ошибка ${e.code}. ${e.hint ?? retry}' : retry;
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

  Future<void> _resumeAfterLocalOpen(BootstrappedAifinaClient opened, String targetOrg) async {
    final state = await _localStore.readOnboardingState(opened, targetOrg);
    final rawPersona = state['persona'];
    final rawBranch = state['branch'];
    if (state.isEmpty || rawPersona is! String || rawPersona.isEmpty) {
      profile = await _localStore.loadOnboardingProfile(opened);
      final draft = _localInspection?.draft;
      final sameOrgDraft = draft != null && draft.orgId == targetOrg ? draft : null;
      _applyDraft(sameOrgDraft);
      branch = sameOrgDraft?.branch == 'migration' || rawBranch == 'migration' ? 'migration' : 'company';
      return;
    }
    _deleteLocalDraft();
    if (opened.personaTransport case final NativePersonaTransport nativeApi) {
      nativeApi.activeRole = rawPersona;
    }
    role = rawPersona;
    if (rawBranch == 'migration') {
      branch = 'migration';
    }
    ready = true;
  }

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
    if (!demo) {
      _refreshLocalInspection();
      if (_localInspection!.status != LocalStoreStatus.empty) {
        branch = _localInspection!.status == LocalStoreStatus.readyToUnlock ? 'unlock' : 'local_recovery';
        message = 'В этой папке уже есть локальная база. Пересоздание поверх неё запрещено.';
        return;
      }
    }
    final id = 'org_${Ulid().toString().toUpperCase()}';
    final created = await _localStore.createNew(
      config: _effectiveLocalConfig,
      orgId: id,
      branch: branch,
      masterPassword: demo ? '${Ulid()}${Ulid()}' : password.text,
    );
    password.clear();
    session = created.session;
    profile = created.profile;
    if (!demo) {
      recovery = created.recoveryMnemonic24Words;
      _pendingCmdId = '';
      // Save non-secret draft BEFORE writing active-org so crash before pointer keeps orgId/branch.
      _saveLocalDraft(id, activeBranch: branch);
      _writeFileAtomic(pointer, id);
      _refreshLocalInspection();
    }
    if (branch != 'company') await finish();
  }

  Future<void> finish() async {
    if (_pendingCmdId.isEmpty) {
      _pendingCmdId = 'cmd_${Ulid().toString().toUpperCase()}';
      if (branch != 'demo') _saveLocalDraft(org, activeBranch: branch);
    }
    await _localStore.submitOnboardingStart(
      session!,
      org,
      <String, Object?>{
        'branch': branch,
        'persona': role,
        'taxId': taxId,
        'name': name,
        'regime': regime,
        'confirmed': confirmed,
        'enriched': enriched,
      },
      _pendingCmdId,
    );
    if (session!.personaTransport case final NativePersonaTransport nativeApi) {
      nativeApi.activeRole = role;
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
            action('Перейти в рабочее пространство', () async => branch = 'workspace'),
            Expanded(
              child: MigrationWizardSlot(api: api, orgId: org),
            ),
          ],
        );
      return Column(
        children: [
          if (branch == 'demo') DemoActions(api: api, org: org, dir: config.resolveAppDataDir()),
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
          Expanded(
            child: AifinaApp(
              session: session!,
              initialSection: openStatements ? 'statements' : null,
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
              if (branch.isEmpty)
                for (final item in const {
                  'company': 'Начать с компанией',
                  'migration': 'Перенести базу из 1С',
                  'team': 'Подключиться к команде',
                  'demo': 'Демо-компания',
                }.entries)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 6),
                    child: action(item.value, () async {
                      branch = item.key;
                      if (branch == 'team') {
                        _teamStep = _savedTeamBinding != null ? 'team_resume' : 'server';
                      }
                      if (branch == 'demo') await start();
                    }),
                  )
              else if (branch == 'team')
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
                if (branch == 'unlock')
                  cancelAction('Выбрать другую базу', () {
                    branch = 'local_recovery';
                    password.clear();
                  }, key: const ValueKey('local_switch_db_btn')),
                cancelAction('Назад', () {
                  branch = '';
                  password.clear();
                }),
              ] else if (recovery.isNotEmpty) ...[
                const Text('Сохраните слова восстановления в безопасном месте'),
                Text(recovery),
                action('Слова сохранены', () async => recovery = ''),
              ] else if (accepted) ...[
                const Text('Банковская выписка'),
                action('Открыть выписки', () async {
                  // Preserve operator's chosen role instead of overwriting with chief_accountant (B34a).
                  api.activeRole = role;
                  openStatements = true;
                  ready = true;
                }),
                action('Пропустить', () async {
                  openStatements = false;
                  ready = true;
                }),
              ] else if (branch == 'company') ...[
                if (_draftNotice.isNotEmpty) Text(_draftNotice, key: const ValueKey('local_draft_notice')),
                AfTextField(
                  key: const ValueKey('company_tax_id_field'),
                  label: 'ИНН',
                  initialValue: taxId,
                  onChanged: (v) => setState(() {
                    taxId = v;
                    confirmed = false;
                    enriched = false;
                    _saveLocalDraft(org, activeBranch: branch);
                  }),
                ),
                action('Найти компанию', () async {
                  final requested = taxId;
                  String? value;
                  try {
                    value = await widget.lookup?.call(requested).timeout(const Duration(milliseconds: 2500));
                  } on Exception {
                    value = null;
                  }
                  if (requested != taxId) return;
                  if (value != null && name.isEmpty) {
                    name = value;
                    enriched = true;
                    _saveLocalDraft(org, activeBranch: branch);
                  }
                  if (value == null) message = 'Нет связи. Введите название вручную.';
                }),
                AfTextField(
                  key: ValueKey('company_name_$enriched'),
                  label: 'Название',
                  initialValue: name,
                  onChanged: (v) {
                    name = v;
                    _saveLocalDraft(org, activeBranch: branch);
                  },
                ),
                const Text('Налоговый режим'),
                Wrap(
                  children: [
                    for (final v in (profile!['regimes'] as List<Object?>).cast<String>())
                      AfFilterChip(
                        label: Text(v),
                        selected: regime == v,
                        onSelected: (_) => setState(() {
                          regime = v;
                          confirmed = false;
                          _saveLocalDraft(org, activeBranch: branch);
                        }),
                      ),
                  ],
                ),
                for (final r in const {'owner': 'Руководитель', 'chief_accountant': 'Главный бухгалтер'}.entries)
                  AfFilterChip(
                    label: Text(r.value),
                    selected: role == r.key,
                    onSelected: (_) => setState(() {
                      role = r.key;
                      _saveLocalDraft(org, activeBranch: branch);
                    }),
                  ),
                AfFilterChip(
                  label: const Text('Подтверждаю налоговый режим'),
                  selected: confirmed,
                  onSelected: (v) => setState(() => confirmed = v),
                ),
                if (confirmed && regime.isNotEmpty) action('Создать компанию', finish),
              ] else
                action('Повторить', finish),
              if (message.isNotEmpty) Text(message),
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