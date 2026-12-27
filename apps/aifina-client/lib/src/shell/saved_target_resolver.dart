/// Single re-resolution guard for Favorites, Recents, and saved deep links.
///
/// Mirrors `L78a` (`Z244`):
/// - One rule ([SavedTargetController.openTarget]) governs Favorites, Recents,
///   and saved links identically before any target label is rendered.
/// - References are partitioned by `(actorId, orgId, role)` and never show cached
///   titles before live server/host permission resolution returns `allowed: true`.
/// - Zero substitution by document number across orgs or after revocation.
/// - Does not alter server preference storage.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

enum SavedTargetKind { favorite, recent, deepLink }

enum SavedTargetStatus { idle, resolving, resolved, denied, unconfigured, error }

final class SavedTargetScope {
  const SavedTargetScope({
    required this.actorId,
    required this.orgId,
    required this.role,
    required this.permissionsVersion,
  });

  final String actorId;
  final String orgId;
  final String role;
  final String permissionsVersion;

  String get partitionKey => '$actorId|$orgId|$role';
}

final class SavedTargetRef {
  const SavedTargetRef({
    required this.targetId,
    required this.routeKey,
    required this.scope,
    this.docNumber = '',
    this.version = 0,
    this.cachedLabel = '',
  });

  final String targetId;
  final String docNumber;
  final String routeKey;
  final int version;

  /// Held internally for identification only; never rendered prior to live resolution.
  final String cachedLabel;
  final SavedTargetScope scope;
}

final class SavedTargetResolution {
  const SavedTargetResolution({
    required this.allowed,
    required this.orgId,
    required this.targetId,
    required this.permissionsVersion,
    this.resolvedLabel = '',
    this.resolvedVersion = 0,
    this.routeKey = '',
    this.reason = '',
  });

  final bool allowed;
  final String orgId;
  final String targetId;
  final String permissionsVersion;
  final String resolvedLabel;
  final int resolvedVersion;
  final String routeKey;
  final String reason;
}

abstract interface class SavedTargetResolver {
  Future<SavedTargetResolution> resolveTarget({
    required SavedTargetScope scope,
    required String targetId,
    required SavedTargetKind via,
  });
}

const String kSavedTargetUnconfiguredMsg =
    'Источник проверки сохранённых целей не подключён. Переход закрыт без подстановки.';
const String kSavedTargetDeniedMsg =
    'Сохранённая цель недоступна или отозвана. Подпись скрыта; подмена по номеру запрещена.';
const String kSavedTargetDirtyLeaveMsg =
    'Есть незавершённый ввод. Отмените смену, чтобы сохранить черновик, или подтвердите переход.';

final class SavedTargetController {
  int _epoch = 0;
  int _reqSeq = 0;
  SavedTargetScope _scope = const SavedTargetScope(
    actorId: '',
    orgId: '',
    role: '',
    permissionsVersion: '',
  );
  final Map<String, List<SavedTargetRef>> _favoritesByPartition =
      <String, List<SavedTargetRef>>{};
  final Map<String, List<SavedTargetRef>> _recentsByPartition =
      <String, List<SavedTargetRef>>{};

  /// Set of `partitionKey|targetId` confirmed allowed in the current live session.
  final Map<String, SavedTargetResolution> _resolvedByKey =
      <String, SavedTargetResolution>{};

  SavedTargetStatus _status = SavedTargetStatus.idle;
  SavedTargetKind? _lastVia;
  SavedTargetResolution? _activeTarget;
  String _notice = '';
  String _supportRef = '';
  bool _dirtyInputPendingLeave = false;

  SavedTargetScope get scope => _scope;
  SavedTargetStatus get status => _status;
  SavedTargetKind? get lastVia => _lastVia;
  SavedTargetResolution? get activeTarget => _activeTarget;
  String get notice => _notice;
  String get supportRef => _supportRef;
  bool get dirtyInputPendingLeave => _dirtyInputPendingLeave;

  String _itemKey(String partition, String targetId) => '$partition|$targetId';

  List<SavedTargetRef> get currentFavorites =>
      List<SavedTargetRef>.unmodifiable(_favoritesByPartition[_scope.partitionKey] ?? const []);

  List<SavedTargetRef> get currentRecents =>
      List<SavedTargetRef>.unmodifiable(_recentsByPartition[_scope.partitionKey] ?? const []);

  /// Never leaks `cachedLabel` prior to live resolution in the current scope & epoch.
  String safeDisplayLabel(SavedTargetRef ref) {
    if (ref.scope.partitionKey != _scope.partitionKey) return 'Недоступно';
    final res = _resolvedByKey[_itemKey(_scope.partitionKey, ref.targetId)];
    if (res == null ||
        !res.allowed ||
        res.orgId != _scope.orgId ||
        res.targetId != ref.targetId ||
        (res.permissionsVersion.isNotEmpty &&
            _scope.permissionsVersion.isNotEmpty &&
            res.permissionsVersion != _scope.permissionsVersion)) {
      return 'Требуется проверка доступа';
    }
    return res.resolvedLabel.isNotEmpty ? res.resolvedLabel : ref.targetId;
  }

  void syncScope(SavedTargetScope next, {bool clearResolvedLabels = true}) {
    final changed = next.partitionKey != _scope.partitionKey ||
        next.permissionsVersion != _scope.permissionsVersion;
    _scope = next;
    if (changed) {
      _epoch++;
      _reqSeq++;
      _activeTarget = null;
      _status = SavedTargetStatus.idle;
      _notice = '';
      _supportRef = '';
      _dirtyInputPendingLeave = false;
      if (clearResolvedLabels) {
        _resolvedByKey.clear();
      }
    }
  }

  void clearOnRevocation({String message = kSavedTargetDeniedMsg}) {
    _epoch++;
    _reqSeq++;
    _resolvedByKey.clear();
    _activeTarget = null;
    _status = SavedTargetStatus.denied;
    _notice = message;
    _supportRef = '';
    _dirtyInputPendingLeave = false;
  }

  void clearOnLogoutOrColdStart() {
    _epoch++;
    _reqSeq++;
    _resolvedByKey.clear();
    _activeTarget = null;
    _status = SavedTargetStatus.idle;
    _notice = '';
    _supportRef = '';
    _dirtyInputPendingLeave = false;
  }

  /// Checks unsaved-input leave guard before switching org/context.
  bool requestLeave({required bool hasDirtyInput, required bool userConfirmed}) {
    if (hasDirtyInput && !userConfirmed) {
      _dirtyInputPendingLeave = true;
      _notice = kSavedTargetDirtyLeaveMsg;
      return false;
    }
    _dirtyInputPendingLeave = false;
    return true;
  }

  void pinFavorite(SavedTargetRef ref) {
    final part = _scope.partitionKey;
    if (ref.scope.partitionKey != part) return;
    final list = _favoritesByPartition.putIfAbsent(part, () => <SavedTargetRef>[]);
    list.removeWhere((e) => e.targetId == ref.targetId);
    list.insert(0, ref);
  }

  void removeFavorite(String targetId) {
    final part = _scope.partitionKey;
    _favoritesByPartition[part]?.removeWhere((e) => e.targetId == targetId);
    if (_activeTarget?.targetId == targetId) {
      _activeTarget = null;
    }
    _resolvedByKey.remove(_itemKey(part, targetId));
  }

  void recordRecent(SavedTargetRef ref) {
    final part = _scope.partitionKey;
    if (ref.scope.partitionKey != part) return;
    final list = _recentsByPartition.putIfAbsent(part, () => <SavedTargetRef>[]);
    list.removeWhere((e) => e.targetId == ref.targetId);
    list.insert(0, ref);
  }

  Future<SavedTargetResolution?> openFavorite(
    SavedTargetResolver? resolver,
    SavedTargetRef ref, {
    required VoidCallback onChanged,
  }) => _openViaRule(resolver, ref, SavedTargetKind.favorite, onChanged: onChanged);

  Future<SavedTargetResolution?> openRecent(
    SavedTargetResolver? resolver,
    SavedTargetRef ref, {
    required VoidCallback onChanged,
  }) => _openViaRule(resolver, ref, SavedTargetKind.recent, onChanged: onChanged);

  Future<SavedTargetResolution?> openDeepLink(
    SavedTargetResolver? resolver,
    SavedTargetRef ref, {
    required VoidCallback onChanged,
  }) => _openViaRule(resolver, ref, SavedTargetKind.deepLink, onChanged: onChanged);

  /// Single unified re-resolution path for Favorites, Recents, and saved deep links.
  Future<SavedTargetResolution?> _openViaRule(
    SavedTargetResolver? resolver,
    SavedTargetRef ref,
    SavedTargetKind via, {
    required VoidCallback onChanged,
  }) async {
    _lastVia = via;
    if (resolver == null) {
      _activeTarget = null;
      _status = SavedTargetStatus.unconfigured;
      _notice = kSavedTargetUnconfiguredMsg;
      onChanged();
      return null;
    }
    // Cross-org / cross-actor / cross-role saved links never open or substitute by number.
    if (ref.scope.orgId != _scope.orgId ||
        ref.scope.actorId != _scope.actorId ||
        ref.scope.role != _scope.role) {
      _activeTarget = null;
      _status = SavedTargetStatus.denied;
      _notice = kSavedTargetDeniedMsg;
      onChanged();
      return null;
    }

    final reqEpoch = _epoch;
    final reqSeq = ++_reqSeq;
    final activeScope = _scope;
    _status = SavedTargetStatus.resolving;
    _notice = '';
    _supportRef = '';
    _activeTarget = null;
    onChanged();

    try {
      final res = await resolver.resolveTarget(
        scope: activeScope,
        targetId: ref.targetId,
        via: via,
      );
      if (reqEpoch != _epoch || reqSeq != _reqSeq) return null;
      // Reject wrong org, wrong targetId (no substitution by doc number!), or changed perms.
      if (!res.allowed ||
          res.orgId != activeScope.orgId ||
          res.targetId != ref.targetId ||
          (res.permissionsVersion.isNotEmpty &&
              activeScope.permissionsVersion.isNotEmpty &&
              res.permissionsVersion != activeScope.permissionsVersion)) {
        _resolvedByKey.remove(_itemKey(activeScope.partitionKey, ref.targetId));
        _activeTarget = null;
        _status = SavedTargetStatus.denied;
        _notice = res.reason.isNotEmpty ? res.reason : kSavedTargetDeniedMsg;
        onChanged();
        return null;
      }
      _resolvedByKey[_itemKey(activeScope.partitionKey, ref.targetId)] = res;
      _activeTarget = res;
      _status = SavedTargetStatus.resolved;
      _notice = '';
      recordRecent(ref);
      onChanged();
      return res;
    } catch (e) {
      if (reqEpoch != _epoch || reqSeq != _reqSeq) return null;
      _resolvedByKey.remove(_itemKey(activeScope.partitionKey, ref.targetId));
      _activeTarget = null;
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      _status = isAuth ? SavedTargetStatus.denied : SavedTargetStatus.error;
      _notice = isAuth
          ? kSavedTargetDeniedMsg
          : (e is ProblemDetails ? e.detail : 'Не удалось проверить доступ к цели.');
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
      return null;
    }
  }
}

final class SavedTargetPanelView extends StatelessWidget {
  const SavedTargetPanelView({
    super.key,
    required this.controller,
    required this.onOpenFavorite,
    required this.onRemoveFavorite,
    required this.onOpenRecent,
    required this.onOpenHelp,
    this.onPinCurrent,
    this.canPinCurrent = false,
    this.onOpenDeepLink,
    this.onCancelLeave,
    this.onConfirmLeave,
  });

  final SavedTargetController controller;
  final ValueChanged<SavedTargetRef> onOpenFavorite;
  final ValueChanged<String> onRemoveFavorite;
  final ValueChanged<SavedTargetRef> onOpenRecent;
  final VoidCallback onOpenHelp;
  final VoidCallback? onPinCurrent;
  final bool canPinCurrent;
  final VoidCallback? onOpenDeepLink;
  final VoidCallback? onCancelLeave;
  final VoidCallback? onConfirmLeave;

  @override
  Widget build(BuildContext context) {
    final favs = controller.currentFavorites;
    final recents = controller.currentRecents;
    final active = controller.activeTarget;
    return AfCard(
      key: const ValueKey('saved_targets_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text('Сохранённые цели', softWrap: true),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('saved_targets_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (controller.dirtyInputPendingLeave &&
              (onCancelLeave != null || onConfirmLeave != null))
            Wrap(
              spacing: 6,
              children: [
                if (onCancelLeave != null)
                  AfButton(
                    key: const ValueKey('saved_targets_cancel_leave_btn'),
                    onPressed: onCancelLeave,
                    child: const Text('Остаться'),
                  ),
                if (onConfirmLeave != null)
                  AfButton(
                    key: const ValueKey('saved_targets_confirm_leave_btn'),
                    onPressed: onConfirmLeave,
                    child: const Text('Перейти'),
                  ),
              ],
            ),
          if (controller.supportRef.isNotEmpty)
            Text('Код обращения · ${controller.supportRef}', softWrap: true),
          if (active != null && controller.status == SavedTargetStatus.resolved)
            AfCard(
              key: ValueKey('saved_target_active_${active.targetId}'),
              child: Text(
                'Открыта цель · ${active.resolvedLabel} (v${active.resolvedVersion})',
                softWrap: true,
              ),
            ),
          if (canPinCurrent && onPinCurrent != null || onOpenDeepLink != null)
            Wrap(
              spacing: 6,
              children: [
                if (canPinCurrent && onPinCurrent != null)
                  AfButton(
                    key: const ValueKey('saved_targets_pin_active_btn'),
                    onPressed: onPinCurrent,
                    child: const Text('Закрепить текущий'),
                  ),
                if (onOpenDeepLink != null)
                  AfButton(
                    key: const ValueKey('saved_targets_open_link_btn'),
                    onPressed: onOpenDeepLink,
                    child: const Text('Открыть по ссылке'),
                  ),
              ],
            ),
          const Text('Избранное', softWrap: true),
          if (favs.isEmpty)
            const Text('В текущей области избранного нет.', key: ValueKey('saved_favs_empty'))
          else
            for (final ref in favs)
              Wrap(
                spacing: 6,
                children: [
                  AfButton(
                    key: ValueKey('saved_fav_open_${ref.targetId}'),
                    onPressed: () => onOpenFavorite(ref),
                    child: Text(controller.safeDisplayLabel(ref)),
                  ),
                  AfButton(
                    key: ValueKey('saved_fav_remove_${ref.targetId}'),
                    onPressed: () => onRemoveFavorite(ref.targetId),
                    child: const Text('Убрать'),
                  ),
                ],
              ),
          const Text('Недавние', softWrap: true),
          if (recents.isEmpty)
            const Text('В текущей области недавних нет.', key: ValueKey('saved_recents_empty'))
          else
            for (final ref in recents)
              AfButton(
                key: ValueKey('saved_recent_open_${ref.targetId}'),
                onPressed: () => onOpenRecent(ref),
                child: Text(controller.safeDisplayLabel(ref)),
              ),
          AfButton(
            key: const ValueKey('saved_targets_help_btn'),
            onPressed: onOpenHelp,
            child: const Text('Помощь'),
          ),
        ],
      ),
    );
  }
}
