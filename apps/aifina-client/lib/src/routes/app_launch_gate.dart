part of '../../main.dart';

class AppLaunchGate extends StatefulWidget {
  const AppLaunchGate({super.key, required this.config, this.lookup});
  final AifinaLaunchConfig config;
  final Future<String?> Function(String)? lookup;
  @override
  State<AppLaunchGate> createState() => _Launch();
}

class _Launch extends State<AppLaunchGate> {
  String branch = '', message = '', supportRef = '', role = 'owner', regime = '', taxId = '', name = '', server = '', recovery = '';
  bool confirmed = false, busy = false, enriched = false, ready = false, accepted = false, openStatements = false, showHelp = false, showSupportCode = false, errorIsLocal = false;
  final SupportCodeRecoveryController _supportCodeController = SupportCodeRecoveryController();
  final password = TextEditingController();
  BootstrappedAifinaClient? session;
  Json? profile;
  String get org => session!.orgId!;
  NativePersonaTransport get api => session!.personaTransport! as NativePersonaTransport;
  AifinaLaunchConfig get config => widget.config;
  File get pointer => File('${config.resolveAppDataDir()}/active-org');
  @override
  void initState() {
    super.initState();
    server = config.cloudServerUri?.toString() ?? '';
    if (pointer.existsSync()) branch = 'unlock';
  }

  @override
  void dispose() {
    password.dispose();
    _supportCodeController.clearOnCollapseOrRevocation();
    super.dispose();
  }

  Future<void> run(Future<void> Function() action) async {
    if (busy) return;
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
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> start() async {
    if (branch == 'team' || branch == 'unlock') {
      final team = branch == 'team';
      final uri = Uri.tryParse(server);
      if (team && (uri == null || uri.scheme != 'https' || uri.host.isEmpty || uri.userInfo.isNotEmpty)) throw const FormatException();
      if (team && Platform.environment.containsKey('AIFINA_BEARER_TOKEN') && uri?.origin != config.cloudServerUri?.origin) {
        message = 'Используйте адрес настроенного сервера команды.';
        return;
      }
      final opened = await bootstrapAifinaClient(
        AifinaLaunchConfig(
          cloudServerUri: team ? uri : null,
          orgId: team ? '' : await pointer.readAsString(),
          appDataDir: config.appDataDir,
          authoritySealDir: config.authoritySealDir,
          nativeLibraryPath: config.nativeLibraryPath,
          osVaultMode: config.osVaultMode,
        ),
        credential: password.text.isEmpty ? const OsVaultUnlockCredential() : MasterPasswordUnlockCredential(password: password.text),
      );
      if (opened.unlockProblem case final ProblemDetails p) {
        opened.lifecycle?.dispose();
        throw p;
      }
      password.clear();
      session = opened;
      if (!team) {
        final state = await api.migrationOperation({'key': 'onboarding.state'}, {}, org, '');
        if (state.isEmpty) {
          profile = await api.load('onboarding.profile');
          branch = 'company';
          return;
        }
        api.activeRole = state['persona'] as String;
      }
      ready = true;
      return;
    }
    await initAifinaRustLib(libraryPath: config.nativeLibraryPath);
    final demo = branch == 'demo', id = 'org_${Ulid().toString().toUpperCase()}';
    final suffix = demo ? '/sandbox/demo_gorizont/$id' : '';
    final init = await FrbNativeRustBridgeInvoker.initializeLocalCore(
      appDataDir: '${config.resolveAppDataDir()}$suffix',
      orgId: id,
      masterPassword: demo ? '${Ulid()}${Ulid()}' : password.text,
      authoritySealDir: '${config.resolveAuthoritySealDir()}$suffix',
      osVaultMode: config.osVaultMode,
    );
    password.clear();
    final host = FrbNativeTransport(init.invoker);
    final lifecycle = AifinaLifecycleCoordinator(host);
    await lifecycle.attach();
    session = BootstrappedAifinaClient(
      orgId: id,
      transport: host,
      lifecycle: lifecycle,
      formTransport: host,
      initialSchema: await host.fetchUiSchemaV2(config.initialSchemaId),
      personaTransport: NativePersonaTransport(host),
    );
    profile = await api.load('onboarding.profile');
    if (!demo) {
      recovery = init.recoveryMnemonic24Words;
      await pointer.writeAsString(id, flush: true);
    }
    if (branch != 'company') await finish();
  }

  Future<void> finish() async {
    await api.migrationOperation(
      {'write': true, 'key': 'onboarding.start'},
      {'branch': branch, 'persona': role, 'taxId': taxId, 'name': name, 'regime': regime, 'confirmed': confirmed, 'enriched': enriched},
      org,
      'cmd_${Ulid().toString().toUpperCase()}',
    );
    api.activeRole = role;
    accepted = true;
    ready = branch != 'company';
  }

  Widget action(String label, Future<void> Function() fn) {
    Future<void> handle() => run(fn);
    return AfButton(onPressed: busy ? null : handle, child: Text(label));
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
                      if (branch == 'demo') await start();
                    }),
                  )
              else if (session == null) ...[
                if (branch == 'team')
                  AfTextField(label: 'Адрес сервера команды (HTTPS)', initialValue: server, onChanged: (v) => server = v)
                else if (branch != 'demo')
                  AfTextField(label: 'Пароль хранилища (от 12 символов)', controller: password, obscureText: true),
                action('Продолжить', start),
                action('Назад', () async {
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
                AfTextField(
                  label: 'ИНН',
                  onChanged: (v) => setState(() {
                    taxId = v;
                    confirmed = false;
                    enriched = false;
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
                  }
                  if (value == null) message = 'Нет связи. Введите название вручную.';
                }),
                AfTextField(key: ValueKey(enriched), label: 'Название', initialValue: name, onChanged: (v) => name = v),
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
                        }),
                      ),
                  ],
                ),
                for (final r in const {'owner': 'Руководитель', 'chief_accountant': 'Главный бухгалтер'}.entries)
                  AfFilterChip(label: Text(r.value), selected: role == r.key, onSelected: (_) => setState(() => role = r.key)),
                AfFilterChip(
                  label: const Text('Подтверждаю налоговый режим'),
                  selected: confirmed,
                  onSelected: (v) => setState(() => confirmed = v),
                ),
                if (confirmed && regime.isNotEmpty) action('Создать компанию', finish),
              ] else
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
