/// Thin Z196 journal entry and correction chain viewer for Flutter (`L30a`).
///
/// Consumes the real `studio.journal` backend payload
/// (`crates/aifina-studio/src/adapters/persona.rs`: `journalEntryId`, `postingGroupId`,
/// `orgId`, `entries`, optional `draft` posted snapshot).
/// Uses `BigInt` minor units exclusively (zero `double`/`num`) and strictly hides
/// source document fields and correction commands when the source is closed/denied.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

typedef JournalJson = Map<String, Object?>;

BigInt _minorValue(MoneyDto m) => BigInt.parse(m.minorString);

/// One entry inside a `studio.journal` group (`original`, `reversal`, or `replacement`).
final class JournalChainEntry {
  const JournalChainEntry({
    required this.entryId,
    required this.kind,
    required this.amount,
    this.reason = '',
    this.reversesEntryId,
    this.replacesEntryId,
  });

  final String entryId;
  final String kind;
  final MoneyDto amount;
  final String reason;
  final String? reversesEntryId;
  final String? replacesEntryId;

  bool get isReversal => kind == 'reversal' || (reversesEntryId?.isNotEmpty ?? false);

  factory JournalChainEntry.fromJson(JournalJson raw) {
    final rawId =
        raw['journalEntryId']?.toString() ??
        raw['entryId']?.toString() ??
        raw['id']?.toString() ??
        '';
    if (rawId.trim().isEmpty) {
      throw const FormatException('Missing journalEntryId/entryId in studio.journal entry');
    }
    final amountRaw = raw['amount'];
    if (amountRaw is! JournalJson) {
      throw FormatException('Missing structured amount in studio.journal entry $rawId');
    }
    final amount = MoneyDto.fromJson(amountRaw);
    final rawReverses = raw['reversesEntryId']?.toString();
    final rawReplaces = raw['replacesEntryId']?.toString();
    return JournalChainEntry(
      entryId: rawId.trim(),
      kind: (raw['kind']?.toString().trim().isNotEmpty ?? false)
          ? raw['kind']!.toString().trim()
          : 'original',
      amount: amount,
      reason: raw['reason']?.toString() ?? '',
      reversesEntryId: (rawReverses != null && rawReverses.isNotEmpty) ? rawReverses : null,
      replacesEntryId: (rawReplaces != null && rawReplaces.isNotEmpty) ? rawReplaces : null,
    );
  }
}

/// Verified journal chain snapshot with exact minor-unit net balance & reversal count.
final class JournalChainSnapshot {
  const JournalChainSnapshot({
    required this.orgId,
    required this.postingGroupId,
    required this.entries,
    required this.currency,
    this.sourceDocument,
    this.sourceDenied = false,
  });

  final String orgId;
  final String postingGroupId;
  final List<JournalChainEntry> entries;
  final String currency;
  final JournalJson? sourceDocument;
  final bool sourceDenied;

  /// Number of reversal entries in the chain (must stay 1 before replacement — no double storno).
  int get reversalGroupCount => entries.where((e) => e.isReversal).length;

  /// Exact net sum across all entries in minor units (0 after reversal before replacement).
  MoneyDto get netAmount {
    var total = BigInt.zero;
    for (final entry in entries) {
      if (entry.amount.currency == currency) {
        total += _minorValue(entry.amount);
      }
    }
    return MoneyDto.fromJson(<String, Object?>{
      'minor': total.toString(),
      'currency': currency,
    });
  }

  /// True only when source snapshot is present and NOT closed/denied.
  bool get canShowSourceAndCorrection => sourceDocument != null && !sourceDenied;

  factory JournalChainSnapshot.fromStudioJournal(
    JournalJson payload, {
    required String expectedOrgId,
  }) {
    final orgId = payload['orgId']?.toString() ?? '';
    if (orgId.isNotEmpty && orgId != expectedOrgId) {
      throw StateError('aifina.auth.org_mismatch');
    }
    final rawChain = payload['chain'];
    final rawEntries = (rawChain is List<Object?> && rawChain.isNotEmpty)
        ? rawChain
        : payload['entries'];
    final entries = rawEntries is List<Object?>
        ? rawEntries
              .whereType<JournalJson>()
              .map(JournalChainEntry.fromJson)
              .toList(growable: false)
        : const <JournalChainEntry>[];
    final currency = entries.isNotEmpty ? entries.first.amount.currency : 'RUB';
    final draft = payload['draft'] is JournalJson ? payload['draft']! as JournalJson : null;
    final denied = payload['sourceDenied'] == true || draft == null;
    return JournalChainSnapshot(
      orgId: orgId.isNotEmpty ? orgId : expectedOrgId,
      postingGroupId: payload['postingGroupId']?.toString() ??
          payload['journalEntryId']?.toString() ??
          '',
      entries: entries,
      currency: currency,
      sourceDocument: denied ? null : draft,
      sourceDenied: denied,
    );
  }
}

enum JournalChainKind { idle, loading, empty, denied, error, ready }

final class JournalChainState {
  const JournalChainState({
    required this.kind,
    this.snapshot,
    this.message = '',
    this.supportRef = '',
  });

  final JournalChainKind kind;
  final JournalChainSnapshot? snapshot;
  final String message;
  final String supportRef;
}

/// Thin chief-accountant Z196 journal entry and reversal chain view (`ledger` / `open_entry`).
class AfJournalEntryChainView extends StatelessWidget {
  const AfJournalEntryChainView({
    super.key,
    required this.state,
    this.onChangePeriod,
    this.onOpenCorrection,
    this.onRetry,
    this.onBack,
  });

  final JournalChainState state;
  final VoidCallback? onChangePeriod;
  final VoidCallback? onOpenCorrection;
  final VoidCallback? onRetry;
  final VoidCallback? onBack;

  @override
  Widget build(BuildContext context) {
    switch (state.kind) {
      case JournalChainKind.idle:
        return const SizedBox.shrink();
      case JournalChainKind.loading:
        return const AfCard(
          key: ValueKey('journal_chain_loading'),
          child: Text('Загружаем проводку и цепочку исправлений…', softWrap: true),
        );
      case JournalChainKind.empty:
        return AfCard(
          key: const ValueKey('journal_chain_empty'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Проводки за выбранный период не найдены.',
                softWrap: true,
              ),
              AfButton(
                key: const ValueKey('journal_empty_change_period'),
                onPressed: onChangePeriod,
                child: const Text('Изменить период', softWrap: true),
              ),
            ],
          ),
        );
      case JournalChainKind.denied:
        return AfCard(
          key: const ValueKey('journal_chain_denied'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Доступ к проводке или её источнику отозван.',
                softWrap: true,
              ),
              if (state.supportRef.isNotEmpty)
                Text('Код обращения · ${state.supportRef}', softWrap: true),
              if (onBack != null)
                AfButton(
                  key: const ValueKey('journal_chain_back'),
                  onPressed: onBack,
                  child: const Text('Вернуться к журналу', softWrap: true),
                ),
            ],
          ),
        );
      case JournalChainKind.error:
        return AfCard(
          key: const ValueKey('journal_chain_error'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Не удалось загрузить цепочку проводок.',
                softWrap: true,
              ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (onRetry != null)
                    AfButton(
                      key: const ValueKey('journal_chain_retry'),
                      onPressed: onRetry,
                      child: const Text('Повторить', softWrap: true),
                    ),
                  if (onChangePeriod != null)
                    AfButton(
                      key: const ValueKey('journal_empty_change_period'),
                      onPressed: onChangePeriod,
                      child: const Text('Изменить период', softWrap: true),
                    ),
                ],
              ),
            ],
          ),
        );
      case JournalChainKind.ready:
        final snap = state.snapshot;
        if (snap == null) return const SizedBox.shrink();
        final net = snap.netAmount;
        return AfCard(
          key: ValueKey('journal_chain_ready_${snap.postingGroupId}'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                'Группа проводок · ${snap.postingGroupId}',
                key: const ValueKey('journal_chain_group_id'),
                softWrap: true,
              ),
              Text(
                'Итог: ${net.formatDisplay()} · Обратных групп: ${snap.reversalGroupCount}',
                key: const ValueKey('journal_chain_net'),
                softWrap: true,
              ),
              for (final entry in snap.entries)
                AfCard(
                  key: ValueKey('journal_chain_entry_${entry.entryId}'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 2,
                    children: [
                      Text(
                        '${entry.kind} · ${entry.entryId} · ${entry.amount.formatDisplay()}',
                        softWrap: true,
                      ),
                      if (entry.reason.isNotEmpty)
                        Text('Причина: ${entry.reason}', softWrap: true),
                      if (entry.reversesEntryId != null)
                        Text('Сторнирует: ${entry.reversesEntryId}', softWrap: true),
                      if (entry.replacesEntryId != null)
                        Text('Заменяет: ${entry.replacesEntryId}', softWrap: true),
                    ],
                  ),
                ),
              if (snap.canShowSourceAndCorrection) ...[
                AfCard(
                  key: const ValueKey('journal_source_snapshot'),
                  child: Text(
                    'Основание: ${snap.sourceDocument!['number'] ?? snap.sourceDocument!['id'] ?? '—'}',
                    softWrap: true,
                  ),
                ),
                if (onOpenCorrection != null)
                  AfButton(
                    key: const ValueKey('journal_correction_btn'),
                    onPressed: onOpenCorrection,
                    child: const Text('Исправить запись', softWrap: true),
                  ),
              ] else
                const Text(
                  'Источник недоступен: поля основания и команда исправления скрыты.',
                  key: ValueKey('journal_source_closed_notice'),
                  softWrap: true,
                ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (onChangePeriod != null)
                    AfButton(
                      key: const ValueKey('journal_empty_change_period'),
                      onPressed: onChangePeriod,
                      child: const Text('Изменить период', softWrap: true),
                    ),
                  if (onBack != null)
                    AfButton(
                      key: const ValueKey('journal_chain_back'),
                      onPressed: onBack,
                      child: const Text('Вернуться к журналу', softWrap: true),
                    ),
                ],
              ),
            ],
          ),
        );
    }
  }
}
