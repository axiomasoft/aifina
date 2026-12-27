/// Wire DTOs, defensive completeness validation, route parsing, and compatibility
/// guards for «Группа компаний → Показать состав» (B53a).
///
/// Mirrors the accepted backend contracts:
/// - `crates/aifina-api/src/routes/holding_consolidated.rs` (B52a)
/// - `crates/aifina-client-bridge/src/core/holding_snapshot.rs` (B52b)
/// - `crates/aifina-analytics/src/consolidation_snapshot/types.rs`
///
/// All monetary values are represented strictly as [MoneyDto] (`minor` decimal string +
/// ISO-4217 currency code). Zero `double`/`num` for money, zero fallback to `RUB`.
library;

import '../transport/aifina_transport.dart';

const String kHoldingSupportedServerEntry = 'POST /api/v1/reports/holding/consolidated';
const String kHoldingViewKey = 'holding.consolidated';
const int kDefaultHoldingPageSize = 100;
const List<int> kAllowedHoldingPageSizes = <int>[25, 50, 100, 200];

final RegExp _kSafePeriodRe = RegExp(r'^\d{4}-\d{2}$');
final RegExp _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,96}$');
final RegExp _kIso4217Re = RegExp(r'^[A-Z]{3}$');

enum HoldingEmptyKind {
  notEmpty('not_empty'),
  confirmedEmpty('confirmed_empty'),
  forbidden('forbidden');

  const HoldingEmptyKind(this.wire);
  final String wire;

  static HoldingEmptyKind parse(Object? raw) {
    final s = raw is String ? raw.trim() : '';
    for (final v in values) {
      if (v.wire == s) return v;
    }
    return HoldingEmptyKind.notEmpty;
  }
}

enum HoldingIncompleteReason {
  unknownCurrency('unknown_currency'),
  eliminationBroken('elimination_broken'),
  eliminationDisputed('elimination_disputed'),
  eliminationUnconfirmed('elimination_unconfirmed'),
  incompleteRead('incomplete_read'),
  permissionRevoked('permission_revoked'),
  scopeChanged('scope_changed'),
  outOfPerimeter('out_of_perimeter'),
  grandTotalClosed('grand_total_closed');

  const HoldingIncompleteReason(this.wire);
  final String wire;

  static HoldingIncompleteReason? parse(Object? raw) {
    if (raw is! String || raw.trim().isEmpty) return null;
    final s = raw.trim();
    for (final v in values) {
      if (v.wire == s) return v;
    }
    return HoldingIncompleteReason.incompleteRead;
  }

  String get labelRu => switch (this) {
    HoldingIncompleteReason.unknownCurrency =>
      'Неизвестная валюта строки — итог удержан (подстановка RUB запрещена)',
    HoldingIncompleteReason.eliminationBroken =>
      'Нарушена пара исключения оборота — итог удержан',
    HoldingIncompleteReason.eliminationDisputed =>
      'Спор по паре исключения оборота — итог удержан',
    HoldingIncompleteReason.eliminationUnconfirmed =>
      'Неподтверждённая пара исключения оборота — итог удержан',
    HoldingIncompleteReason.incompleteRead =>
      'Незавершённое чтение или разрыв потока — запросите новый снимок',
    HoldingIncompleteReason.permissionRevoked =>
      'Состав ограничен отзывом прав — полный итог скрыт',
    HoldingIncompleteReason.scopeChanged =>
      'Область или снимок изменились — продолжение недействительно',
    HoldingIncompleteReason.outOfPerimeter =>
      'Строка вне периметра без объяснения исключения',
    HoldingIncompleteReason.grandTotalClosed =>
      'Публикация общего итога снята (откат маршрута)',
  };
}

enum HoldingNarrowPane { list, rowDetail, pairDetail }

enum HoldingViewStatus { idle, loading, loaded, error, sessionExpired, incompatible }

final class HoldingCompatDecision {
  const HoldingCompatDecision({
    required this.readAllowed,
    required this.writeAllowed,
    required this.mode,
    this.prompt,
  });

  final bool readAllowed;
  final bool writeAllowed;
  final String mode;
  final String? prompt;
}

HoldingCompatDecision evaluateHoldingClientCompatibility(String rawVersion) {
  final v = rawVersion.trim();
  if (v == '1' || v == '1.0') {
    return const HoldingCompatDecision(
      readAllowed: true,
      writeAllowed: true,
      mode: 'new_client_new_core',
    );
  }
  if (v.isEmpty) {
    return const HoldingCompatDecision(
      readAllowed: false,
      writeAllowed: false,
      mode: 'missing_version',
      prompt: 'Требуется версия контракта v1 и поддержка полноты (supportsCompleteness: true).',
    );
  }
  return HoldingCompatDecision(
    readAllowed: false,
    writeAllowed: false,
    mode: 'incompatible_client_core',
    prompt:
        'Версия клиента «$v» не поддерживает конверт полноты и мультивалютность. Используйте $kHoldingSupportedServerEntry.',
  );
}

MoneyDto? _parseMoney(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  final minor = raw['minor'];
  final ccy = raw['currency'];
  if (minor is! String || ccy is! String) return null;
  final code = ccy.trim().toUpperCase();
  if (!_kIso4217Re.hasMatch(code)) return null;
  if (BigInt.tryParse(minor.trim()) == null) return null;
  try {
    return MoneyDto.fromJson(<String, Object?>{'minor': minor.trim(), 'currency': code});
  } catch (_) {
    return null;
  }
}

String formatHoldingMoney(MoneyDto? value) {
  if (value == null) return '— (не подтверждено)';
  return value.formatDisplay();
}

String? _optStr(Object? raw) {
  if (raw is! String) return null;
  final t = raw.trim();
  return t.isEmpty ? null : t;
}

int? _optInt(Object? raw) {
  if (raw is int) return raw;
  return null;
}

final class HoldingScopeState {
  const HoldingScopeState({
    required this.period,
    this.snapshotId,
    this.cursor,
    required this.cursorValid,
    required this.complete,
    required this.restrictedScope,
    required this.emptyKind,
    this.reason,
    this.directionIds = const <String>[],
  });

  final String period;
  final String? snapshotId;
  final String? cursor;
  final bool cursorValid;
  final bool complete;
  final bool restrictedScope;
  final HoldingEmptyKind emptyKind;
  final HoldingIncompleteReason? reason;
  final List<String> directionIds;

  HoldingScopeState copyWith({
    bool? complete,
    bool? cursorValid,
    String? cursor,
    bool clearCursor = false,
    HoldingIncompleteReason? reason,
    bool clearReason = false,
    HoldingEmptyKind? emptyKind,
  }) => HoldingScopeState(
    period: period,
    snapshotId: snapshotId,
    cursor: clearCursor ? null : (cursor ?? this.cursor),
    cursorValid: cursorValid ?? this.cursorValid,
    complete: complete ?? this.complete,
    restrictedScope: restrictedScope,
    emptyKind: emptyKind ?? this.emptyKind,
    reason: clearReason ? null : (reason ?? this.reason),
    directionIds: directionIds,
  );
}

final class HoldingIncludedCompany {
  const HoldingIncludedCompany({required this.orgId, required this.title});

  final String orgId;
  final String title;
}

final class HoldingExclusion {
  const HoldingExclusion({required this.orgId, required this.reason, required this.basis});

  final String orgId;
  final String reason;
  final String basis;

  String get reasonLabelRu => switch (reason) {
    'outside_consolidation_perimeter' => 'Вне периметра консолидации',
    'immaterial' => 'Ниже порога существенности',
    'held_for_sale' => 'Предназначена для продажи',
    _ => reason,
  };
}

final class HoldingCurrencyTotal {
  const HoldingCurrencyTotal({
    required this.currency,
    required this.complete,
    this.preElimTotal,
    this.elimTotal,
    this.consolidatedTotal,
    required this.rollupCubeMatched,
    this.incompleteReason,
  });

  final String currency;
  final bool complete;
  final MoneyDto? preElimTotal;
  final MoneyDto? elimTotal;
  final MoneyDto? consolidatedTotal;
  final bool rollupCubeMatched;
  final HoldingIncompleteReason? incompleteReason;

  HoldingCurrencyTotal closed(HoldingIncompleteReason reason) => HoldingCurrencyTotal(
    currency: currency,
    complete: false,
    preElimTotal: null,
    elimTotal: null,
    consolidatedTotal: null,
    rollupCubeMatched: false,
    incompleteReason: reason,
  );
}

final class HoldingLineBookmark {
  const HoldingLineBookmark({
    required this.lineId,
    this.snapshotId,
    this.policyEpoch,
    required this.position,
    required this.pageNumber,
  });

  final String lineId;
  final String? snapshotId;
  final int? policyEpoch;
  final int position;
  final int pageNumber;
}

final class HoldingPairSummary {
  const HoldingPairSummary({
    required this.pairId,
    required this.memberA,
    required this.memberB,
    required this.currency,
    this.adjustment,
    required this.status,
    this.sourceBookmarks = const <HoldingLineBookmark>[],
    this.sourceLineIds = const <String>[],
  });

  final String pairId;
  final String memberA;
  final String memberB;
  final String currency;
  final MoneyDto? adjustment;
  final String status;
  final List<HoldingLineBookmark> sourceBookmarks;
  final List<String> sourceLineIds;

  String get statusLabelRu => switch (status) {
    'confirmed' => 'Подтверждена',
    'broken' => 'Нарушена',
    'disputed' => 'Спор',
    'unconfirmed' => 'Не подтверждена',
    _ => status,
  };
}

final class HoldingDetailRow {
  const HoldingDetailRow({
    required this.lineId,
    this.orgId,
    this.orgTitle,
    this.account,
    this.occurredOn,
    this.book,
    this.directionId,
    this.amount,
    this.currency,
    this.level,
    this.position,
    this.linkedPairIds = const <String>[],
  });

  final String lineId;
  final String? orgId;
  final String? orgTitle;
  final String? account;
  final String? occurredOn;
  final String? book;
  final String? directionId;
  final MoneyDto? amount;
  final String? currency;
  final String? level;
  final int? position;
  final List<String> linkedPairIds;
}

final class HoldingConsolidatedEnvelope {
  const HoldingConsolidatedEnvelope({
    required this.contractVersion,
    required this.postingPeriod,
    required this.grouping,
    this.policyEpoch,
    required this.attemptKey,
    this.lastConfirmedVersion,
    required this.scope,
    required this.ignoredSubtotalCount,
    required this.deduplicatedPairCount,
    this.includedCompanies = const <HoldingIncludedCompany>[],
    this.explainedExclusions = const <HoldingExclusion>[],
    this.currencies = const <String, HoldingCurrencyTotal>{},
    this.pairs = const <String, HoldingPairSummary>{},
    this.rows = const <HoldingDetailRow>[],
    this.mgmtTotal,
    this.elimTotal,
    this.consolidatedTotal,
    this.reconciliationDigest,
    this.hint,
    this.supportedServerEntry,
  });

  final String contractVersion;
  final String postingPeriod;
  final String grouping;
  final int? policyEpoch;
  final String attemptKey;
  final String? lastConfirmedVersion;
  final HoldingScopeState scope;
  final int ignoredSubtotalCount;
  final int deduplicatedPairCount;
  final List<HoldingIncludedCompany> includedCompanies;
  final List<HoldingExclusion> explainedExclusions;
  final Map<String, HoldingCurrencyTotal> currencies;
  final Map<String, HoldingPairSummary> pairs;
  final List<HoldingDetailRow> rows;
  final MoneyDto? mgmtTotal;
  final MoneyDto? elimTotal;
  final MoneyDto? consolidatedTotal;
  final String? reconciliationDigest;
  final String? hint;
  final String? supportedServerEntry;

  bool get isRestricted => scope.restrictedScope;
  bool get isComplete => scope.complete && !scope.restrictedScope && scope.reason == null;
}

/// Safe rollback helper mirroring `close_grand_total_envelope` in `holding_consolidated.rs`.
HoldingConsolidatedEnvelope closeGrandTotalEnvelope(
  HoldingConsolidatedEnvelope env, {
  HoldingIncompleteReason reason = HoldingIncompleteReason.grandTotalClosed,
}) {
  final closedCurrencies = <String, HoldingCurrencyTotal>{
    for (final entry in env.currencies.entries) entry.key: entry.value.closed(reason),
  };
  return HoldingConsolidatedEnvelope(
    contractVersion: env.contractVersion,
    postingPeriod: env.postingPeriod,
    grouping: env.grouping,
    policyEpoch: env.policyEpoch,
    attemptKey: env.attemptKey,
    lastConfirmedVersion: env.lastConfirmedVersion,
    scope: env.scope.copyWith(complete: false, reason: reason),
    ignoredSubtotalCount: env.ignoredSubtotalCount,
    deduplicatedPairCount: env.deduplicatedPairCount,
    includedCompanies: env.includedCompanies,
    explainedExclusions: env.explainedExclusions,
    currencies: closedCurrencies,
    pairs: env.pairs,
    rows: env.rows,
    mgmtTotal: null,
    elimTotal: null,
    consolidatedTotal: null,
    reconciliationDigest: null,
    hint: 'Остановите чтение потока и запросите новый снимок с текущими правами.',
    supportedServerEntry: env.supportedServerEntry,
  );
}

HoldingConsolidatedEnvelope parseHoldingEnvelope(PersonaJson raw) {
  final scopeMap = raw['scope'] is Map<Object?, Object?>
      ? (raw['scope'] as Map<Object?, Object?>)
      : const <Object?, Object?>{};
  final rawReason = HoldingIncompleteReason.parse(scopeMap['reason']);
  final restricted = scopeMap['restrictedScope'] == true;
  final forceRollback = raw['unconfirmedRoute'] == true;
  final rawComplete = scopeMap['complete'] == true && !restricted && rawReason == null && !forceRollback;
  final dirList = scopeMap['directionIds'] is List<Object?>
      ? (scopeMap['directionIds'] as List<Object?>)
          .whereType<String>()
          .map((e) => e.trim())
          .where((e) => e.isNotEmpty)
          .toList(growable: false)
      : const <String>[];

  final scope = HoldingScopeState(
    period: _optStr(scopeMap['period']) ?? _optStr(raw['postingPeriod']) ?? '',
    snapshotId: _optStr(scopeMap['snapshotId']),
    cursor: _optStr(scopeMap['cursor']),
    cursorValid: scopeMap['cursorValid'] != false,
    complete: rawComplete,
    restrictedScope: restricted,
    emptyKind: HoldingEmptyKind.parse(scopeMap['emptyKind']),
    reason: forceRollback ? HoldingIncompleteReason.grandTotalClosed : rawReason,
    directionIds: dirList,
  );

  final exclusions = <HoldingExclusion>[];
  if (raw['explainedExclusions'] is List<Object?>) {
    for (final item in raw['explainedExclusions'] as List<Object?>) {
      if (item is Map<Object?, Object?>) {
        final id = _optStr(item['orgId']);
        if (id != null) {
          exclusions.add(
            HoldingExclusion(
              orgId: id,
              reason: _optStr(item['reason']) ?? 'outside_consolidation_perimeter',
              basis: _optStr(item['basis']) ?? '',
            ),
          );
        }
      }
    }
  }

  final currencies = <String, HoldingCurrencyTotal>{};
  if (raw['currencies'] is Map<Object?, Object?>) {
    final cMap = raw['currencies'] as Map<Object?, Object?>;
    for (final entry in cMap.entries) {
      final code = entry.key is String ? (entry.key as String).trim().toUpperCase() : '';
      if (!_kIso4217Re.hasMatch(code) || entry.value is! Map<Object?, Object?>) continue;
      final v = entry.value as Map<Object?, Object?>;
      final localReason = HoldingIncompleteReason.parse(v['incompleteReason']);
      final ccyComplete = rawComplete && v['complete'] == true && localReason == null;
      currencies[code] = HoldingCurrencyTotal(
        currency: code,
        complete: ccyComplete,
        preElimTotal: ccyComplete ? _parseMoney(v['preElimTotal']) : null,
        elimTotal: ccyComplete ? _parseMoney(v['elimTotal']) : null,
        consolidatedTotal: ccyComplete ? _parseMoney(v['consolidatedTotal']) : null,
        rollupCubeMatched: ccyComplete && v['rollupCubeMatched'] == true,
        incompleteReason: localReason ?? (rawComplete ? null : scope.reason),
      );
    }
  }

  final pairs = <String, HoldingPairSummary>{};
  if (raw['pairs'] is Map<Object?, Object?>) {
    final pMap = raw['pairs'] as Map<Object?, Object?>;
    for (final entry in pMap.entries) {
      if (entry.value is! Map<Object?, Object?>) continue;
      final v = entry.value as Map<Object?, Object?>;
      final id = _optStr(v['pairId']) ?? _optStr(entry.key);
      if (id == null) continue;
      final bookmarks = <HoldingLineBookmark>[];
      if (v['sourceBookmarks'] is List<Object?>) {
        for (final bm in v['sourceBookmarks'] as List<Object?>) {
          if (bm is Map<Object?, Object?>) {
            final lineId = _optStr(bm['lineId']);
            if (lineId != null) {
              bookmarks.add(
                HoldingLineBookmark(
                  lineId: lineId,
                  snapshotId: _optStr(bm['snapshotId']),
                  policyEpoch: _optInt(bm['policyEpoch']),
                  position: _optInt(bm['position']) ?? 0,
                  pageNumber: _optInt(bm['pageNumber']) ?? 1,
                ),
              );
            }
          }
        }
      }
      final srcLines = v['sourceLineIds'] is List<Object?>
          ? (v['sourceLineIds'] as List<Object?>).whereType<String>().toList(growable: false)
          : bookmarks.map((b) => b.lineId).toList(growable: false);
      pairs[id] = HoldingPairSummary(
        pairId: id,
        memberA: _optStr(v['memberA']) ?? '',
        memberB: _optStr(v['memberB']) ?? '',
        currency: _optStr(v['currency'])?.toUpperCase() ?? '',
        adjustment: _parseMoney(v['adjustment']),
        status: _optStr(v['status']) ?? 'unconfirmed',
        sourceBookmarks: bookmarks,
        sourceLineIds: srcLines,
      );
    }
  }

  final rows = <HoldingDetailRow>[];
  if (raw['rows'] is List<Object?>) {
    for (final item in raw['rows'] as List<Object?>) {
      if (item is! Map<Object?, Object?>) continue;
      final lineId = _optStr(item['lineId']);
      if (lineId == null) continue;
      final amount = _parseMoney(item['amount']);
      final rowCcy = _optStr(item['currency'])?.toUpperCase() ?? amount?.currency;
      final linked = item['linkedPairIds'] is List<Object?>
          ? (item['linkedPairIds'] as List<Object?>)
              .whereType<String>()
              .map((s) => s.trim())
              .where((s) => s.isNotEmpty)
              .toList(growable: false)
          : const <String>[];
      rows.add(
        HoldingDetailRow(
          lineId: lineId,
          orgId: _optStr(item['orgId']),
          orgTitle: _optStr(item['orgTitle']),
          account: _optStr(item['account']),
          occurredOn: _optStr(item['occurredOn']),
          book: _optStr(item['book']),
          directionId: _optStr(item['directionId']),
          amount: amount,
          currency: (rowCcy != null && _kIso4217Re.hasMatch(rowCcy)) ? rowCcy : null,
          level: _optStr(item['level']),
          position: _optInt(item['position']),
          linkedPairIds: linked,
        ),
      );
    }
  }

  // Accepted B52a/B52b wire envelopes omit `includedCompanies` and carry company IDs
  // in `rows[*].orgId`; derive unique entries when explicit metadata is absent and
  // never disclose entities on a `forbidden` scope.
  final included = <HoldingIncludedCompany>[];
  if (scope.emptyKind != HoldingEmptyKind.forbidden) {
    final seenIncluded = <String>{};
    if (raw['includedCompanies'] is List<Object?>) {
      for (final item in raw['includedCompanies'] as List<Object?>) {
        if (item is Map<Object?, Object?>) {
          final id = _optStr(item['orgId']);
          if (id != null && seenIncluded.add(id)) {
            included.add(HoldingIncludedCompany(orgId: id, title: _optStr(item['title']) ?? id));
          }
        }
      }
    }
    if (included.isEmpty) {
      for (final row in rows) {
        final id = row.orgId;
        if (id != null && id.isNotEmpty && seenIncluded.add(id)) {
          included.add(HoldingIncludedCompany(orgId: id, title: row.orgTitle ?? id));
        }
      }
    }
  }

  final parsed = HoldingConsolidatedEnvelope(
    contractVersion: _optStr(raw['contractVersion']) ?? '1',
    postingPeriod: _optStr(raw['postingPeriod']) ?? scope.period,
    grouping: _optStr(raw['grouping']) ?? 'ROLLUP',
    policyEpoch: _optInt(raw['policyEpoch']),
    attemptKey: _optStr(raw['attemptKey']) ?? '',
    lastConfirmedVersion: _optStr(raw['lastConfirmedVersion']),
    scope: scope,
    ignoredSubtotalCount: _optInt(raw['ignoredSubtotalCount']) ?? 0,
    deduplicatedPairCount: _optInt(raw['deduplicatedPairCount']) ?? 0,
    includedCompanies: included,
    explainedExclusions: exclusions,
    currencies: currencies,
    pairs: pairs,
    rows: rows,
    mgmtTotal: rawComplete ? _parseMoney(raw['mgmtTotal']) : null,
    elimTotal: rawComplete ? _parseMoney(raw['elimTotal']) : null,
    consolidatedTotal: rawComplete ? _parseMoney(raw['consolidatedTotal']) : null,
    reconciliationDigest: rawComplete ? _optStr(raw['reconciliationDigest']) : null,
    hint: _optStr(raw['hint']),
    supportedServerEntry: _optStr(raw['supportedServerEntry']),
  );
  return forceRollback ? closeGrandTotalEnvelope(parsed) : parsed;
}

final class HoldingQueryInput {
  const HoldingQueryInput({
    required this.postingPeriod,
    required this.grouping,
    required this.pageSize,
    required this.attemptKey,
    this.directionId = '',
    this.cursor,
    this.snapshotId,
    this.lastConfirmedVersion,
    this.expectedPolicyEpoch,
    this.clientVersion = '1.0',
  });

  final String postingPeriod;
  final String grouping;
  final int pageSize;
  final String attemptKey;
  final String directionId;
  final String? cursor;
  final String? snapshotId;
  final String? lastConfirmedVersion;
  final int? expectedPolicyEpoch;
  final String clientVersion;

  PersonaJson toHttpBody() => <String, Object?>{
    'postingPeriod': postingPeriod,
    'grouping': grouping,
    'pageSize': pageSize,
    'attemptKey': attemptKey,
    'clientVersion': clientVersion,
    'supportsCompleteness': true,
    'supportsMultiCurrency': true,
    if (directionId.isNotEmpty) 'directionId': directionId,
    if (directionId.isNotEmpty) 'directionIds': <String>[directionId],
    if (cursor != null && cursor!.isNotEmpty) 'cursor': cursor,
    if (snapshotId != null && snapshotId!.isNotEmpty) 'snapshotId': snapshotId,
    if (lastConfirmedVersion != null && lastConfirmedVersion!.isNotEmpty)
      'lastConfirmedVersion': lastConfirmedVersion,
  };

  PersonaJson toBridgeFilter() => <String, Object?>{
    'postingPeriod': postingPeriod,
    'pageSize': pageSize,
    'attemptKey': attemptKey,
    'clientVersion': clientVersion,
    'supportsCompleteness': true,
    'supportsMultiCurrency': true,
    if (directionId.isNotEmpty) 'directionIds': <String>[directionId],
    if (cursor != null && cursor!.isNotEmpty) 'cursor': cursor,
    if (snapshotId != null && snapshotId!.isNotEmpty) 'snapshotId': snapshotId,
    if (lastConfirmedVersion != null && lastConfirmedVersion!.isNotEmpty)
      'lastConfirmedVersion': lastConfirmedVersion,
    if (expectedPolicyEpoch != null) 'expectedPolicyEpoch': expectedPolicyEpoch,
  };
}

final class HoldingScopeContext {
  const HoldingScopeContext({
    required this.orgId,
    required this.role,
    required this.policyEpoch,
    required this.canRead,
    this.allowedDirections = const <String>[],
    this.clientVersion = '1.0',
  });

  final String orgId;
  final String role;
  final int policyEpoch;
  final bool canRead;
  final List<String> allowedDirections;
  final String clientVersion;
}

final class HoldingRouteLink {
  const HoldingRouteLink({
    this.period = '',
    this.direction = '',
    this.snapshotId = '',
    this.lineId = '',
    this.pairId = '',
    this.pageSize = kDefaultHoldingPageSize,
    this.malformed = false,
  });

  final String period;
  final String direction;
  final String snapshotId;
  final String lineId;
  final String pairId;
  final int pageSize;
  final bool malformed;
}

String _sanitizeRef(String? raw) {
  if (raw == null) return '';
  final t = raw.trim();
  return _kSafeRefRe.hasMatch(t) ? t : '';
}

int normalizeHoldingPageSize(int? raw) =>
    (raw != null && kAllowedHoldingPageSizes.contains(raw)) ? raw : kDefaultHoldingPageSize;

HoldingRouteLink parseHoldingRouteLink(String rawQuery) {
  try {
    final clean = rawQuery.startsWith('?') ? rawQuery.substring(1) : rawQuery;
    final uri = Uri(query: clean);
    final params = uri.queryParameters;
    final rawPeriod = (params['holdingPeriod'] ?? '').trim();
    final rawSize = int.tryParse((params['holdingPageSize'] ?? '').trim());
    return HoldingRouteLink(
      period: _kSafePeriodRe.hasMatch(rawPeriod) ? rawPeriod : '',
      direction: _sanitizeRef(params['holdingDir']),
      snapshotId: _sanitizeRef(params['holdingSnapshot']),
      lineId: _sanitizeRef(params['holdingLine']),
      pairId: _sanitizeRef(params['holdingPair']),
      pageSize: normalizeHoldingPageSize(rawSize),
    );
  } catch (_) {
    return const HoldingRouteLink(malformed: true);
  }
}
