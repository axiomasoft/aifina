import 'package:aifina_client/src/ledger/af_journal_entry_chain_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

void main() {
  test('Z196 reversal group nets to 0 before replacement and 33550 after replacement', () {
    final reversed = JournalChainSnapshot.fromStudioJournal(
      {
        'orgId': _orgA,
        'postingGroupId': 'grp_01',
        'entries': [
          {'entryId': 'jrn_orig', 'kind': 'original', 'amount': {'minor': '34050', 'currency': 'RUB'}},
          {
            'entryId': 'jrn_rev',
            'kind': 'reversal',
            'reversesEntryId': 'jrn_orig',
            'reason': 'Ошибка суммы',
            'amount': {'minor': '-34050', 'currency': 'RUB'},
          },
        ],
        'draft': {'id': 'doc_01', 'number': 'УПД №184'},
      },
      expectedOrgId: _orgA,
    );
    expect(reversed.reversalGroupCount, 1);
    expect(reversed.netAmount.minorString, '0');
    expect(reversed.canShowSourceAndCorrection, isTrue);

    final replaced = JournalChainSnapshot.fromStudioJournal(
      {
        'orgId': _orgA,
        'postingGroupId': 'grp_01',
        'entries': [
          {'entryId': 'jrn_orig', 'kind': 'original', 'amount': {'minor': '34050', 'currency': 'RUB'}},
          {
            'entryId': 'jrn_rev',
            'kind': 'reversal',
            'reversesEntryId': 'jrn_orig',
            'amount': {'minor': '-34050', 'currency': 'RUB'},
          },
          {
            'entryId': 'jrn_repl',
            'kind': 'replacement',
            'replacesEntryId': 'jrn_orig',
            'reason': 'Уточнённая сумма',
            'amount': {'minor': '33550', 'currency': 'RUB'},
          },
        ],
      },
      expectedOrgId: _orgA,
    );
    expect(replaced.reversalGroupCount, 1);
    expect(replaced.netAmount.minorString, '33550');
    // Closed/absent source hides both source fields and correction command.
    expect(replaced.canShowSourceAndCorrection, isFalse);

    expect(
      () => JournalChainSnapshot.fromStudioJournal(
        {'orgId': _orgB, 'entries': <Object?>[]},
        expectedOrgId: _orgA,
      ),
      throwsStateError,
    );
  });

  testWidgets('Z196 view hides source/correction when closed and renders interactive empty cue', (t) async {
    int changePeriodClicks = 0;
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfJournalEntryChainView(
            state: const JournalChainState(kind: JournalChainKind.empty),
            onChangePeriod: () => changePeriodClicks++,
          ),
        ),
      ),
    );
    await t.tap(find.byKey(const ValueKey('journal_empty_change_period')));
    expect(changePeriodClicks, 1);

    final closed = JournalChainSnapshot.fromStudioJournal(
      {
        'orgId': _orgA,
        'postingGroupId': 'grp_closed',
        'sourceDenied': true,
        'entries': [
          {'entryId': 'jrn_orig', 'kind': 'original', 'amount': {'minor': '34050', 'currency': 'RUB'}},
          {
            'entryId': 'jrn_rev',
            'kind': 'reversal',
            'reversesEntryId': 'jrn_orig',
            'amount': {'minor': '-34050', 'currency': 'RUB'},
          },
          {
            'entryId': 'jrn_repl',
            'kind': 'replacement',
            'replacesEntryId': 'jrn_orig',
            'reason': 'Замена',
            'amount': {'minor': '33550', 'currency': 'RUB'},
          },
        ],
      },
      expectedOrgId: _orgA,
    );
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfJournalEntryChainView(
            state: JournalChainState(kind: JournalChainKind.ready, snapshot: closed),
            onOpenCorrection: () {},
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('journal_chain_net')), findsOneWidget);
    expect(find.byKey(const ValueKey('journal_source_snapshot')), findsNothing);
    expect(find.byKey(const ValueKey('journal_correction_btn')), findsNothing);
    expect(find.byKey(const ValueKey('journal_source_closed_notice')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
}
