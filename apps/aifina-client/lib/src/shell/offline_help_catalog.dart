/// Structured offline help catalog mirroring `packs/ru/screen_help_offline.json` (`L80` / `L81a`).
///
/// Works strictly offline with zero network and zero AI model calls.
/// When the native bridge returns `onboarding.profile['help']`, [OfflineHelpCatalog.fromJson]
/// parses that live payload; otherwise [OfflineHelpCatalog.builtIn] provides the exact
/// packaged `L80` contract snapshot.
library;

final class OfflineHelpContact {
  const OfflineHelpContact({
    required this.channel,
    required this.label,
    required this.approvedBySupportOwner,
    required this.autoSend,
  });

  factory OfflineHelpContact.fromJson(Map<String, Object?> json) => OfflineHelpContact(
    channel: (json['channel'] as String?) ?? 'support_desk',
    label: (json['label'] as String?) ?? kDefaultSupportContactLabel,
    approvedBySupportOwner: json['approvedBySupportOwner'] == true,
    autoSend: json['autoSend'] == true,
  );

  final String channel;
  final String label;
  final bool approvedBySupportOwner;
  final bool autoSend;
}

final class OfflineHelpCommand {
  const OfflineHelpCommand({
    required this.screenId,
    required this.actionId,
    required this.label,
    required this.readOnly,
    required this.requiresConfirmation,
    required this.availability,
  });

  factory OfflineHelpCommand.fromJson(Map<String, Object?> json) => OfflineHelpCommand(
    screenId: (json['screenId'] as String?) ?? '',
    actionId: (json['actionId'] as String?) ?? '',
    label: (json['label'] as String?) ?? '',
    readOnly: json['readOnly'] != false,
    requiresConfirmation: json['requiresConfirmation'] == true,
    availability: (json['availability'] as String?) ?? 'host_local',
  );

  final String screenId;
  final String actionId;
  final String label;
  final bool readOnly;
  final bool requiresConfirmation;
  final String availability;
}

final class OfflineHelpEntry {
  const OfflineHelpEntry({
    required this.id,
    required this.screenId,
    required this.role,
    required this.state,
    required this.title,
    required this.purpose,
    required this.consequence,
    required this.text,
    this.field,
    this.confirmedFailureOnly = false,
    this.requiredRight,
    this.command,
    this.missingRouteReason,
    this.contactRef,
    this.targetField,
    this.statusLabel,
  });

  factory OfflineHelpEntry.fromJson(Map<String, Object?> json) {
    final rawCmd = json['command'];
    final rawReturn = json['returnTo'];
    return OfflineHelpEntry(
      id: (json['id'] as String?) ?? '',
      screenId: (json['screenId'] as String?) ?? '*',
      role: (json['role'] as String?) ?? '*',
      state: (json['state'] as String?) ?? 'fallback',
      field: json['field'] as String?,
      confirmedFailureOnly: json['confirmedFailureOnly'] == true,
      title: (json['title'] as String?) ?? 'Локальная помощь',
      purpose: (json['purpose'] as String?) ?? '',
      consequence: (json['consequence'] as String?) ?? '',
      requiredRight: json['requiredRight'] as String?,
      text: (json['text'] as String?) ?? '',
      command: rawCmd is Map<String, Object?> ? OfflineHelpCommand.fromJson(rawCmd) : null,
      missingRouteReason: json['missingRouteReason'] as String?,
      contactRef: json['contactRef'] as String?,
      targetField: rawReturn is Map<String, Object?> ? rawReturn['targetField'] as String? : null,
      statusLabel: json['statusLabel'] as String?,
    );
  }

  final String id;
  final String screenId;
  final String role;
  final String state;
  final String? field;
  final bool confirmedFailureOnly;
  final String title;
  final String purpose;
  final String consequence;
  final String? requiredRight;
  final String text;
  final OfflineHelpCommand? command;
  final String? missingRouteReason;
  final String? contactRef;
  final String? targetField;
  final String? statusLabel;
}

const String kDefaultSupportContactLabel =
    'Обратитесь к администратору организации или в службу поддержки '
    '(контакт и хранение согласует владелец поддержки до отправки).';

const List<String> kDefaultLocalHelpLines = <String>[
  'Ввод текста: сочетания клавиш (в том числе Shift+R / «К») не срабатывают внутри полей поиска, имени и причины.',
  'Исправление записи: используйте видимую кнопку «Исправление» или Shift+R вне текстового поля.',
  'Потеря связи: локальная база доступна без сети; в сетевом режиме при наличии разрешённого снимка видны его дата и ограничение.',
  'Прерванное действие: не повторяйте отправку вручную — нажмите «Узнать результат» и сверьте квитанцию по ключу операции.',
  'Поддержка: сообщайте только код обращения. Не передавайте документы, текст переписки и реквизиты.',
];

final class OfflineHelpCatalog {
  const OfflineHelpCatalog({
    required this.schemaVersion,
    required this.fallback,
    required this.fallbackLines,
    required this.contact,
    required this.entries,
    required this.workspaceLines,
  });

  final String schemaVersion;
  final OfflineHelpEntry fallback;
  final List<String> fallbackLines;
  final OfflineHelpContact contact;
  final List<OfflineHelpEntry> entries;
  final List<String> workspaceLines;

  static OfflineHelpCatalog? tryFromJson(Object? raw) {
    if (raw is! Map<String, Object?>) return null;
    if (raw['schemaVersion'] != 'aifina.help/v1') return null;
    final rawFallback = raw['fallback'];
    final rawEntries = raw['entries'];
    if (rawFallback is! Map<String, Object?> || rawEntries is! List<Object?>) return null;
    final rawContact = rawFallback['contact'];
    final rawLines = rawFallback['lines'];
    final rawWorkspace = raw['workspace'];
    return OfflineHelpCatalog(
      schemaVersion: 'aifina.help/v1',
      fallback: OfflineHelpEntry.fromJson(rawFallback),
      fallbackLines: rawLines is List<Object?>
          ? rawLines.whereType<String>().toList(growable: false)
          : kDefaultLocalHelpLines,
      contact: rawContact is Map<String, Object?>
          ? OfflineHelpContact.fromJson(rawContact)
          : builtIn.contact,
      entries: rawEntries
          .whereType<Map<String, Object?>>()
          .map(OfflineHelpEntry.fromJson)
          .toList(growable: false),
      workspaceLines: rawWorkspace is List<Object?>
          ? rawWorkspace.whereType<String>().toList(growable: false)
          : const <String>[],
    );
  }

  /// Resolves the best matching `L80` help entry without network or AI model.
  ///
  /// When [confirmedFailure] is false, entries marked `confirmedFailureOnly` are skipped.
  OfflineHelpEntry resolve({
    required String role,
    required String state,
    String? field,
    bool confirmedFailure = false,
  }) {
    OfflineHelpEntry? best;
    var bestScore = -1;
    for (final entry in entries) {
      if (entry.state != state) continue;
      if (entry.confirmedFailureOnly && !confirmedFailure) continue;
      final roleExact = entry.role == role;
      final roleWild = entry.role == '*';
      if (!roleExact && !roleWild) continue;
      if (entry.field != null && entry.field != field) continue;
      final fieldExact = field != null && entry.field == field;
      final score = (roleExact ? 4 : 0) + (fieldExact ? 2 : 0) + (entry.field == null ? 0 : 1);
      if (score > bestScore) {
        bestScore = score;
        best = entry;
      }
    }
    return best ?? fallback;
  }

  /// Returns contact text when the entry explicitly references `fallback.general.contact`.
  String? contactFor(OfflineHelpEntry entry) =>
      entry.contactRef == 'fallback.general.contact' ? contact.label : null;

  /// Exact compiled-in snapshot of `packs/ru/screen_help_offline.json` (`aifina.help/v1`).
  static const OfflineHelpCatalog builtIn = OfflineHelpCatalog(
    schemaVersion: 'aifina.help/v1',
    fallback: OfflineHelpEntry(
      id: 'fallback.general',
      screenId: '*',
      role: '*',
      state: 'fallback',
      title: 'Локальная помощь',
      purpose:
          'Показать безопасную справку без сети и ИИ при входе до меню, неизвестной роли или неизвестной версии пакета подсказок.',
      consequence: 'Данные организации и документов не загружаются и не изменяются.',
      text:
          'Сочетания клавиш (в том числе Shift+R / «К») не срабатывают внутри полей поиска, имени и причины. Локальная база доступна без сети; в сетевом режиме при наличии снимка видны его дата и ограничение. Не повторяйте прерванную запись вручную — сначала проверьте статус.',
      missingRouteReason: 'До подтверждения роли и маршрута команды недоступны.',
      contactRef: 'fallback.general.contact',
    ),
    fallbackLines: kDefaultLocalHelpLines,
    contact: OfflineHelpContact(
      channel: 'support_desk',
      label: kDefaultSupportContactLabel,
      approvedBySupportOwner: false,
      autoSend: false,
    ),
    workspaceLines: <String>[
      'Alt+P — сменить роль',
      'Alt+I — подробности',
      'Alt+A — помощник',
      'Alt+D — плотность таблицы',
      'Shift+R — исправить документ',
    ],
    entries: <OfflineHelpEntry>[
      OfflineHelpEntry(
        id: 'pre_menu.general',
        screenId: 'app.launch_gate',
        role: '*',
        state: 'pre_menu',
        title: 'Помощь до загрузки меню',
        purpose: 'Помочь войти в разрешённую организацию или открыть локальную базу без сети и ИИ.',
        consequence: 'Переходы и предметные записи недоступны до подтверждения сеанса.',
        text:
            'Меню ещё не загружено. Без сети доступна только собственная локальная база; для сетевого входа дождитесь связи. Если вход прервался, скопируйте только код обращения после просмотра и передайте его поддержке.',
        missingRouteReason: 'До завершения входа маршруты разделов и команд недоступны.',
      ),
      OfflineHelpEntry(
        id: 'empty.owner.statement',
        screenId: 'studio.owner_cockpit',
        role: 'owner',
        state: 'empty',
        title: 'Выписка пуста',
        purpose:
            'Пояснить отсутствие строк выписки без показа нулевого остатка и без автоматической смены роли.',
        consequence: 'Финансовые данные и записи не создаются; чек-лист остаётся без изменений.',
        requiredRight: 'bank.statement.read',
        text:
            'Для выбранного периода строки выписки отсутствуют. У роли владельца нет права импорта выписки (bank.statement.import_match): обратитесь к бухгалтеру или в поддержку с кодом обращения. Автоматическое переключение роли не выполняется.',
        missingRouteReason:
            'У роли owner отсутствует право bank.statement.import_match; маршрут импорта намеренно отсутствует.',
        contactRef: 'fallback.general.contact',
      ),
      OfflineHelpEntry(
        id: 'empty.chief_accountant.statement',
        screenId: 'studio.chief_workbench',
        role: 'chief_accountant',
        state: 'empty',
        title: 'Очередь или выписка пуста',
        purpose: 'Пояснить пустой разрешённый список и сохранить переход к вводу или повторному чтению.',
        consequence: 'Записи не создаются, проводки не формируются, чек-лист не меняется.',
        requiredRight: 'doc.primary.read',
        text:
            'По выбранному фильтру документов нет. Сбросьте фильтр или обновите список после загрузки данных; импорт выписки доступен при наличии права bank.statement.import_match.',
        command: OfflineHelpCommand(
          screenId: 'studio.chief_workbench',
          actionId: 'view.refresh',
          label: 'Обновить список',
          readOnly: true,
          requiresConfirmation: false,
          availability: 'host_local',
        ),
      ),
      OfflineHelpEntry(
        id: 'field_error.chief_accountant.line2_warehouse',
        screenId: 'studio.chief_workbench',
        role: 'chief_accountant',
        state: 'field_error',
        field: 'lines[1].warehouseId',
        confirmedFailureOnly: true,
        title: 'Не указан склад во второй строке',
        purpose: 'Указать конкретное поле второй строки, вызвавшее достоверный отказ проведения.',
        consequence:
            'Проведение не выполнено. Документ остался черновиком, складских движений и проводок нет.',
        requiredRight: 'doc.primary.post',
        text: 'Выберите склад для второй строки. Проведение не выполнено.',
        command: OfflineHelpCommand(
          screenId: 'studio.chief_workbench',
          actionId: 'field.focus',
          label: 'Перейти к складу во второй строке',
          readOnly: true,
          requiresConfirmation: false,
          availability: 'host_local',
        ),
        targetField: 'lines[1].warehouseId',
      ),
      OfflineHelpEntry(
        id: 'field_error.primary_accountant.line2_warehouse',
        screenId: 'studio.chief_workbench',
        role: 'primary_accountant',
        state: 'field_error',
        field: 'lines[1].warehouseId',
        confirmedFailureOnly: true,
        title: 'Не указан склад во второй строке',
        purpose: 'Указать конкретное поле второй строки, вызвавшее достоверный отказ проведения.',
        consequence:
            'Проведение не выполнено. Документ остался черновиком, складских движений и проводок нет.',
        requiredRight: 'doc.primary.post',
        text: 'Выберите склад для второй строки. Проведение не выполнено.',
        command: OfflineHelpCommand(
          screenId: 'studio.chief_workbench',
          actionId: 'field.focus',
          label: 'Перейти к складу во второй строке',
          readOnly: true,
          requiresConfirmation: false,
          availability: 'host_local',
        ),
        targetField: 'lines[1].warehouseId',
      ),
      OfflineHelpEntry(
        id: 'field_error.generic',
        screenId: '*',
        role: '*',
        state: 'field_error',
        confirmedFailureOnly: true,
        title: 'Ошибка заполнения поля',
        purpose: 'Вернуть пользователя к ошибочному полю без потери черновика.',
        consequence: 'Изменение не зафиксировано до исправления поля и повторного подтверждения.',
        text:
            'Проверьте отмеченное поле и повторите подтверждение только после достоверного отказа. Ввод текста в поле не запускает сочетания клавиш и сторно.',
        missingRouteReason: 'Конкретный обработчик перехода к полю зависит от активного экрана.',
      ),
      OfflineHelpEntry(
        id: 'ready.chief_accountant.correction_preview',
        screenId: 'studio.journal',
        role: 'chief_accountant',
        state: 'ready',
        title: 'Сравнение исправления записи',
        purpose: 'Открыть сравнение исправления допустимой записи мышью или кнопкой без записи в книгу.',
        consequence:
            'Открывается только сравнение (предпросмотр); проводки и сторно не выполняются до отдельного подтверждения.',
        requiredRight: 'ledger.entry.reverse',
        text:
            'Нажмите видимую кнопку «Исправление» или используйте Shift+R вне текстовых полей поиска, имени и причины. Ввод символа «К» внутри поля ввода не вызывает сторно.',
        command: OfflineHelpCommand(
          screenId: 'studio.journal',
          actionId: 'correction.preview',
          label: 'Открыть сравнение исправления',
          readOnly: true,
          requiresConfirmation: false,
          availability: 'host_local',
        ),
      ),
      OfflineHelpEntry(
        id: 'unknown_outcome.any',
        screenId: '*',
        role: '*',
        state: 'unknown_outcome',
        title: 'Узнать результат',
        purpose:
            'Исключить повторную отправку операции при потере ответа и предложить проверку статуса по прежнему ключу попытки.',
        consequence:
            'Исход операции неизвестен: запись могла уже зафиксироваться. Новая попытка с другим ключом заблокирована до сверки квитанции.',
        text:
            'Не повторяйте действие вручную. Нажмите «Узнать результат» после восстановления связи или обратитесь в поддержку, передав только код обращения, фазу, версию и класс ошибки.',
        missingRouteReason:
            'Выделенный контракт чтения квитанции cmd_receipt по ключу идемпотентности отсутствует (studio.journal принимает только DocumentId); автоматическая сверка помечена как открытый пробел поставщика.',
        contactRef: 'fallback.general.contact',
        statusLabel: 'Узнать результат',
      ),
      OfflineHelpEntry(
        id: 'forbidden.any',
        screenId: '*',
        role: '*',
        state: 'forbidden',
        title: 'Доступ ограничен',
        purpose:
            'Сообщить об отсутствии допуска без раскрытия сведений о компании, документах, суммах и скрытых полях.',
        consequence: 'Действие не выполнено. Закрытые данные скрыты; прежние подсказки и предпросмотр недоступны.',
        text:
            'Недостаточно прав для просмотра или действия. Используйте разрешённое меню или обратитесь к администратору организации. В обращении передайте только безопасный код ошибки и версию.',
        missingRouteReason: 'При запрете команда недоступна и не подставляется альтернативной формой.',
        contactRef: 'fallback.general.contact',
      ),
    ],
  );
}
