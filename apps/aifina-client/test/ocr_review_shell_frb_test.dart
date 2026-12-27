import 'dart:convert';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docD = 'doc_01J0000000000000000000000D';
const _docEdo = 'doc_01J00000000000000000000EDO';
const _shaPdfD = '1111111111111111111111111111111111111111111111111111111111111111';
const _shaPdfClean = '2222222222222222222222222222222222222222222222222222222222222222';

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport({this.orgId = _orgA, this.role = 'primary_accountant'});

  String orgId;
  String role;
  String permissionsVersion = 'p7';

  @override
  Future<void> activate(String targetRole) async {
    role = targetRole;
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      final dest = <String, Object?>{
        'role': role,
        'title': role == 'chief_accountant' ? 'Главный бухгалтер' : 'Бухгалтер',
        'screenKey': role == 'chief_accountant' ? 'studio.chief' : 'studio.primary',
        'permissionsVersion': permissionsVersion,
        'navSections': <String>['primary_docs', 'ledger'],
      };
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': orgId == _orgA ? 'ООО Синтетика А' : 'ООО Синтетика Б',
        'period': '2026-12',
        'permissionsVersion': permissionsVersion,
        'active': dest,
        'destinations': <PersonaJson>[dest],
      };
    }
    return <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgId == _orgA ? 'ООО Синтетика А' : 'ООО Синтетика Б',
      'role': role,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'primary_docs',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.primary',
            'title': 'Документы',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
      'queue': const <PersonaJson>[],
      'items': const <PersonaJson>[],
      'drafts': const <PersonaJson>[],
    };
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

/// Faithful in-process stand-in for `aifina-client-bridge` command/query wire payloads.
final class _FrbWireHarness {
  final List<CommandEnvelope> commands = <CommandEnvelope>[];
  final List<({String view, String filters})> queries = <({String view, String filters})>[];
  final Map<String, Map<String, Object?>> drafts = <String, Map<String, Object?>>{};
  final Map<String, String> shaToDraft = <String, String>{};
  final Map<String, Map<String, Object?>> attempts = <String, Map<String, Object?>>{};
  final Map<String, Map<String, Object?>> pairs = <String, Map<String, Object?>>{};
  final Set<String> postedDocs = <String>{};

  bool failNextBind422 = false;
  bool failNextReplace503CommitBeforeDrop = false;
  bool failNextConfirm503CommitBeforeDrop = false;
  bool failNextResolve503CommitBeforeDrop = false;
  bool failNextPost503CommitBeforeDrop = false;
  bool failNextConfirm409 = false;
  bool failNextRead403 = false;
  bool failNextRead404 = false;
  int policyEpoch = 7;

  Future<CommandReceipt> dispatch(CommandEnvelope env) async {
    commands.add(env);
    final body = jsonDecode(env.payloadJcs) as Map<String, Object?>;
    switch (env.commandType) {
      case kOcrBindSourceCmd:
        if (failNextBind422) {
          failNextBind422 = false;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:ocr:unreadable',
            code: 'aifina.ocr.unreadable_file',
            status: 422,
            title: 'Unreadable file',
            detail: 'Файл нечитаем. Замените файл.',
          );
        }
        final blobRef = body['blobRef'] as String;
        final existingId = shaToDraft[blobRef];
        if (existingId != null) {
          final existing = drafts[existingId]!;
          attempts[env.idempotencyKey] = <String, Object?>{
            'draftId': existingId,
            'blobRef': blobRef,
            'revision': existing['revision'],
            'sameBytesReplay': true,
            'originalFileName': body['fileName'],
            'attemptKey': env.idempotencyKey,
            'readable': true,
          };
          return CommandReceipt(
            cmdReceiptId: 'rcp_${env.idempotencyKey}',
            aggregateId: existingId,
            newVersion: existing['revision'] as int,
            idempotencyReplayed: true,
            committedAtUtcMs: 1,
          );
        }
        final proposed = body['proposedTotal'] as Map<String, Object?>?;
        drafts[_docD] = <String, Object?>{
          'draftId': _docD,
          'sourceBlobRef': blobRef,
          'revision': 1,
          'lastConfirmedRevision': 0,
          'factsHash': 'hash_1',
          'verifiedFields': <String, Object?>{},
          'latestOcrProposedMinor': proposed?['minor']?.toString() ?? '125900',
          'ocrHistoryLen': 1,
          'pendingUnacceptedEdit': null,
        };
        shaToDraft[blobRef] = _docD;
        attempts[env.idempotencyKey] = <String, Object?>{
          'draftId': _docD,
          'blobRef': blobRef,
          'revision': 1,
          'sameBytesReplay': false,
          'originalFileName': body['fileName'],
          'attemptKey': env.idempotencyKey,
          'readable': body['readable'] != false,
        };
        return CommandReceipt(
          cmdReceiptId: 'rcp_${env.idempotencyKey}',
          aggregateId: _docD,
          newVersion: 1,
          idempotencyReplayed: false,
          committedAtUtcMs: 1,
        );

      case kOcrReplaceSourceCmd:
        final docId = body['draftId'] as String;
        final d = drafts[docId]!;
        final nextRev = (d['revision'] as int) + 1;
        d['sourceBlobRef'] = body['newBlobRef'];
        d['revision'] = nextRev;
        shaToDraft[body['newBlobRef'] as String] = docId;
        if (failNextReplace503CommitBeforeDrop) {
          failNextReplace503CommitBeforeDrop = false;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:infra:unavailable',
            code: 'aifina.infra.upstream_unavailable',
            status: 503,
            title: 'Unavailable',
            detail: 'Connection dropped after commit',
            retryable: true,
          );
        }
        return CommandReceipt(
          cmdReceiptId: 'rcp_${env.idempotencyKey}',
          aggregateId: docId,
          newVersion: nextRev,
          idempotencyReplayed: false,
          committedAtUtcMs: 2,
        );

      case kOcrConfirmFieldCmd:
        final docId = body['draftId'] as String;
        final d = drafts[docId]!;
        if (failNextConfirm409) {
          failNextConfirm409 = false;
          d['revision'] = (d['revision'] as int) + 1;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:ocr:conflict',
            code: 'aifina.ocr.draft_revision_conflict',
            status: 409,
            title: 'Conflict',
            detail: 'Concurrent edit detected',
          );
        }
        final nextRev = (d['revision'] as int) + 1;
        final fieldName = body['fieldName'] as String;
        final vf = Map<String, Object?>.from(d['verifiedFields'] as Map<String, Object?>);
        vf[fieldName] = <String, Object?>{
          'fieldName': fieldName,
          'page': body['page'],
          'sourceBlobRef': d['sourceBlobRef'],
          'proposedValue': body['proposedValue'],
          'confirmedValue': body['confirmedValue'],
          'authorId': 'act_1',
          'confirmedRevision': nextRev,
          'confirmedAt': 3,
        };
        d['verifiedFields'] = vf;
        d['revision'] = nextRev;
        d['lastConfirmedRevision'] = nextRev;
        if (failNextConfirm503CommitBeforeDrop) {
          failNextConfirm503CommitBeforeDrop = false;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:infra:unavailable',
            code: 'aifina.infra.upstream_unavailable',
            status: 503,
            title: 'Unavailable',
            detail: 'Connection dropped after commit',
            retryable: true,
          );
        }
        return CommandReceipt(
          cmdReceiptId: 'rcp_${env.idempotencyKey}',
          aggregateId: docId,
          newVersion: nextRev,
          idempotencyReplayed: false,
          committedAtUtcMs: 3,
        );

      case kOcrResolvePairCmd:
        final key = '${body['existingDocumentId']}|${body['candidateDocumentId']}';
        final chosen = body['chosenDocumentId'] as String;
        final rec = <String, Object?>{
          'auditId': 'aud_z150',
          'pairKey': 'pk_z150',
          'attemptKey': body['attemptKey'],
          'existingDocId': body['existingDocumentId'],
          'existingRevision': body['expectedExistingRevision'],
          'existingSource': body['existingSource'],
          'existingTotal': <String, Object?>{'minor': '125000', 'currency': 'RUB'},
          'existingDate': '2026-12-20',
          'candidateDocId': body['candidateDocumentId'],
          'candidateRevision': body['expectedCandidateRevision'],
          'candidateSource': body['candidateSource'],
          'candidateTotal': <String, Object?>{'minor': '125001', 'currency': 'RUB'},
          'candidateDate': '2026-12-20',
          'chosenDocId': chosen,
          'justification': body['justification'],
          'actorId': 'act_1',
          'policyEpoch': policyEpoch,
          'resolvedAt': 4,
          'replayed': pairs.containsKey(key),
        };
        pairs[key] = rec;
        if (failNextResolve503CommitBeforeDrop) {
          failNextResolve503CommitBeforeDrop = false;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:infra:unavailable',
            code: 'aifina.infra.upstream_unavailable',
            status: 503,
            title: 'Unavailable',
            detail: 'Connection dropped after commit',
            retryable: true,
          );
        }
        return CommandReceipt(
          cmdReceiptId: 'rcp_${env.idempotencyKey}',
          aggregateId: 'aud_z150',
          newVersion: 1,
          idempotencyReplayed: rec['replayed'] == true,
          committedAtUtcMs: 4,
        );

      case kOcrPostPrimaryCmd:
        final docId = body['docId'] as String;
        final already = postedDocs.contains(docId);
        postedDocs.add(docId);
        if (failNextPost503CommitBeforeDrop) {
          failNextPost503CommitBeforeDrop = false;
          throw const ProblemDetails(
            type: 'urn:aifina:problem:infra:unavailable',
            code: 'aifina.infra.upstream_unavailable',
            status: 503,
            title: 'Unavailable',
            detail: 'Connection dropped after commit',
            retryable: true,
          );
        }
        return CommandReceipt(
          cmdReceiptId: 'rcp_post_$docId',
          aggregateId: docId,
          newVersion: 1,
          idempotencyReplayed: already,
          committedAtUtcMs: 5,
        );

      default:
        throw StateError('Unexpected command: ${env.commandType}');
    }
  }

  Future<Map<String, Object?>> query(String view, String filtersJson) async {
    queries.add((view: view, filters: filtersJson));
    final filters = jsonDecode(filtersJson) as Map<String, Object?>;
    if (failNextRead403) {
      failNextRead403 = false;
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.policy_epoch_stale',
        status: 403,
        title: 'Forbidden',
        detail: 'Access revoked (p8)',
        traceId: 'tr_403_revoked',
      );
    }
    if (failNextRead404) {
      failNextRead404 = false;
      throw const ProblemDetails(
        type: 'urn:aifina:problem:resource:not_found',
        code: 'aifina.resource.not_found',
        status: 404,
        title: 'Not found',
        detail: 'Document missing',
      );
    }
    switch (view) {
      case kOcrVerifiedDraftView:
        final id = filters['id'] as String;
        final d = drafts[id];
        if (d == null) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:resource:not_found',
            code: 'aifina.resource.not_found',
            status: 404,
            title: 'Not found',
            detail: 'Draft not found',
          );
        }
        return Map<String, Object?>.from(d);

      case kOcrAttemptView:
        final key = filters['attemptKey'] as String;
        final att = attempts[key];
        if (att == null) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:resource:not_found',
            code: 'aifina.resource.not_found',
            status: 404,
            title: 'Not found',
            detail: 'Attempt not found',
          );
        }
        return Map<String, Object?>.from(att);

      case kOcrPairResolutionView:
        final key = '${filters['existingDocumentId']}|${filters['candidateDocumentId']}';
        final p = pairs[key];
        if (p == null) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:resource:not_found',
            code: 'aifina.resource.not_found',
            status: 404,
            title: 'Not found',
            detail: 'Pair not resolved yet',
          );
        }
        return Map<String, Object?>.from(p);

      case kOcrWorkbenchJournalView:
        final id = filters['id'] as String;
        return postedDocs.contains(id)
            ? <String, Object?>{'journalEntryId': 'jrn_1', 'cmdReceiptId': 'rcp_post_$id'}
            : <String, Object?>{};

      default:
        throw StateError('Unexpected query: $view');
    }
  }
}

Widget _wrapShell({
  Key? shellKey,
  required PersonaTransport api,
  required FrbOcrReviewDataSource ocrSource,
  required Future<OcrUploadPick?> Function() onPick,
  required double width,
  bool allowOcrUpload = true,
  String orgId = _orgA,
}) =>
    AfTheme(
      data: const AfThemeData(),
      child: WidgetsApp(
        color: const Color(0xFFFFFFFF),
        pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
          settings: settings,
          pageBuilder: (context, _, _) => builder(context),
        ),
        home: Directionality(
          textDirection: TextDirection.ltr,
          child: MediaQuery(
            data: MediaQueryData(size: Size(width, 900)),
            child: AfDualPersonaShell(
              key: shellKey,
              orgId: orgId,
              initialSection: 'primary_docs',
              api: api,
              ocrReviewSource: ocrSource,
              allowOcrUpload: allowOcrUpload,
              onPickOcrUpload: onPick,
              account: const Text('Аккаунт'),
            ),
          ),
        ),
      ),
    );

void main() {
  testWidgets(
    'AfDualPersonaShell wires FrbOcrReviewDataSource for Z148/Z149/Z150, resize, focus return, 403/404/409/503, and rollback',
    (tester) async {
      final harness = _FrbWireHarness();
      final source = FrbOcrReviewDataSource(
        dispatchCommand: harness.dispatch,
        queryMetadata: harness.query,
        permissionsVersion: 'p7',
      );
      final api = _FakePersonaTransport();
      final picks = <OcrUploadPick>[
        OcrUploadPick(
          fileName: 'invoice_d_bad.pdf',
          sha256Hex: _shaPdfD,
          mimeType: 'application/pdf',
          proposedTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125900', 'currency': 'RUB'}),
          readable: false,
        ),
        OcrUploadPick(
          fileName: 'invoice_d_unreadable_saved.pdf',
          sha256Hex: _shaPdfD,
          mimeType: 'application/pdf',
          proposedTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125900', 'currency': 'RUB'}),
          readable: false,
        ),
        OcrUploadPick(
          fileName: 'invoice_d_clean.pdf',
          sha256Hex: _shaPdfClean,
          mimeType: 'application/pdf',
          proposedTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125900', 'currency': 'RUB'}),
          readable: true,
        ),
        OcrUploadPick(
          fileName: 'invoice_d_renamed.pdf',
          sha256Hex: _shaPdfClean,
          mimeType: 'application/pdf',
          proposedTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125900', 'currency': 'RUB'}),
          readable: true,
        ),
      ];
      var pickIdx = 0;
      Future<OcrUploadPick?> nextPick() async =>
          pickIdx < picks.length ? picks[pickIdx++] : picks.last;

      await tester.binding.setSurfaceSize(const Size(1400, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(_wrapShell(api: api, ocrSource: source, onPick: nextPick, width: 1366));
      await tester.pumpAndSettle();

      // Shell mounts AfOcrMatchPanel directly on primary_docs for primary_accountant.
      expect(find.byKey(const ValueKey('ocr_panel')), findsOneWidget);

      // 1) Z148: unreadable upload -> 422 banner -> save unreadable draft -> replace via kOcrReplaceSourceCmd.
      harness.failNextBind422 = true;
      await tester.tap(find.byKey(const ValueKey('ocr_upload_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_upload_error_banner')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('ocr_replace_file_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_upload_error_banner')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('ocr_replace_file_btn')));
      await tester.pumpAndSettle();
      expect(harness.commands.any((c) => c.commandType == kOcrReplaceSourceCmd), isTrue);
      expect(find.textContaining('125900'), findsWidgets);

      // Verify wide layout shows preview + editor together.
      expect(find.byKey(const ValueKey('ocr_wide_layout')), findsOneWidget);

      // 2) Edit 125900 -> 125000, drop response (503 committed before drop), resize 1366 -> 720.
      await tester.enterText(find.byKey(const ValueKey('ocr_minor_input')), '125000');
      await tester.pump();
      harness.failNextConfirm503CommitBeforeDrop = true;
      await tester.tap(find.byKey(const ValueKey('ocr_save_line_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_pending_view')), findsOneWidget);

      await tester.binding.setSurfaceSize(const Size(720, 900));
      await tester.pumpWidget(_wrapShell(api: api, ocrSource: source, onPick: nextPick, width: 720));
      await tester.pumpAndSettle();
      // Pending draft & attemptKey survive resize outside widget.
      expect(find.byKey(const ValueKey('ocr_pending_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('ocr_preserved_draft')), findsOneWidget);

      // Recover via docs.ocr_attempt (404 for confirm_field, matching live Rust)
      // -> fallback docs.ocr_verified_draft -> restores confirmed 125000 and keeps proposed 125900.
      final confirmCmd = harness.commands.lastWhere((c) => c.commandType == kOcrConfirmFieldCmd);
      expect(harness.attempts.containsKey(confirmCmd.idempotencyKey), isFalse);
      await tester.tap(find.byKey(const ValueKey('ocr_recover_btn')));
      await tester.pumpAndSettle();
      expect(find.textContaining('125900'), findsWidgets);
      expect(find.textContaining('125000'), findsWidgets);

      // Narrow screen open line -> Back restores FocusNode to ocr_line_ln_1.
      expect(find.byKey(const ValueKey('ocr_narrow_list')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('ocr_line_ln_1')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_narrow_details')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('ocr_narrow_back_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_narrow_list')), findsOneWidget);
      expect(FocusManager.instance.primaryFocus?.debugLabel, 'ocr_line_ln_1');

      // 3) Same bytes under renamed file deduplicates to single doc (_docD) and 0 journal groups.
      await tester.tap(find.byKey(const ValueKey('ocr_upload_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_notice')), findsOneWidget);
      expect(find.textContaining('Групп проводок: 0'), findsOneWidget);

      // 4) Z149: separate post command creates exactly 1 journal group.
      await tester.tap(find.byKey(const ValueKey('ocr_line_ln_1')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('ocr_post_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_narrow_back_btn')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('ocr_narrow_back_btn')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Групп проводок: 1'), findsOneWidget);

      // 5) Z150: set hardBlock pair context -> open match -> pick EDO basis -> resolve via FRB.
      source.setPairContext(
        OcrPairContext(
          existingDocId: _docD,
          existingRevision: 2,
          existingSource: DocOriginalSource.scan,
          candidateDocId: _docEdo,
          candidateRevision: 1,
          candidateSource: DocOriginalSource.edo,
          existingTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125000', 'currency': 'RUB'}),
          candidateTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125001', 'currency': 'RUB'}),
          diffs: const <DocFieldDiffDto>[
            DocFieldDiffDto(field: 'gross_total', label: 'Сумма', scanValue: '125000', edoValue: '125001'),
          ],
        ),
      );
      await tester.tap(find.byKey(const ValueKey('ocr_match_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_block_reason')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('ocr_choose_basis_$_docEdo')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('ocr_confirm_basis_btn')));
      await tester.pumpAndSettle();
      expect(harness.commands.any((c) => c.commandType == kOcrResolvePairCmd), isTrue);

      // 6) Conflict 409 shows comparison state.
      harness.failNextConfirm409 = true;
      await tester.tap(find.byKey(const ValueKey('ocr_line_ln_1')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('ocr_save_line_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_conflict_view')), findsOneWidget);

      // 7) 403 revocation wipes preview, field values, and links.
      harness.failNextRead403 = true;
      await tester.tap(find.byKey(const ValueKey('ocr_refresh_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_forbidden_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('ocr_original_preview')), findsNothing);
      expect(find.byKey(const ValueKey('ocr_minor_input')), findsNothing);

      // 8) 404 after org switch does not auto-substitute foreign doc.
      final apiOrgB = _FakePersonaTransport(orgId: _orgB);
      harness.failNextRead404 = true;
      await tester.pumpWidget(
        _wrapShell(
          shellKey: const ValueKey('shell_orgB'),
          api: apiOrgB,
          ocrSource: source,
          onPick: nextPick,
          width: 1366,
          orgId: _orgB,
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('ocr_upload_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_error_view')), findsOneWidget);

      // 9) Rollback mode disables new upload while preserving manual panel view.
      await tester.pumpWidget(
        _wrapShell(
          shellKey: const ValueKey('shell_orgB'),
          api: apiOrgB,
          ocrSource: source,
          onPick: nextPick,
          width: 1366,
          orgId: _orgB,
          allowOcrUpload: false,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_rollback_badge')), findsOneWidget);
      expect(find.byKey(const ValueKey('ocr_upload_btn')), findsNothing);

      // Confirm real FRB command sequence was dispatched through FrbOcrReviewDataSource.
      expect(harness.commands.any((c) => c.commandType == kOcrBindSourceCmd), isTrue);
      expect(harness.commands.any((c) => c.commandType == kOcrReplaceSourceCmd), isTrue);
      expect(harness.commands.any((c) => c.commandType == kOcrConfirmFieldCmd), isTrue);
      expect(harness.commands.any((c) => c.commandType == kOcrPostPrimaryCmd), isTrue);
      expect(harness.queries.any((q) => q.view == kOcrAttemptView), isTrue);
      expect(harness.queries.any((q) => q.view == kOcrVerifiedDraftView), isTrue);
      expect(harness.queries.any((q) => q.view == kOcrPairResolutionView), isTrue);
      expect(harness.queries.any((q) => q.view == kOcrWorkbenchJournalView), isTrue);

      // Verify Escape dismiss shortcut on 1366px doesn't throw.
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();

      // Verify chief_accountant sees «Документы → Загрузить» button and switches into OCR panel.
      final chiefApi = _FakePersonaTransport(orgId: _orgB, role: 'chief_accountant');
      await tester.pumpWidget(
        _wrapShell(
          shellKey: const ValueKey('shell_chief'),
          api: chiefApi,
          ocrSource: source,
          onPick: nextPick,
          width: 1366,
          orgId: _orgB,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_open_ocr_review_btn')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('shell_open_ocr_review_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('ocr_panel')), findsOneWidget);
    },
  );

  test(
    'FrbOcrReviewDataSource recovers replace/confirm/resolve/post after 503 when docs.ocr_attempt returns 404',
    () async {
      final harness = _FrbWireHarness();
      final source = FrbOcrReviewDataSource(
        dispatchCommand: harness.dispatch,
        queryMetadata: harness.query,
        permissionsVersion: 'p7',
      );
      source.setPendingUploadMeta(
        proposedTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125900', 'currency': 'RUB'}),
        readable: false,
      );
      final uploaded = await source.uploadFile(
        orgId: _orgA,
        fileName: 'scan_bad.pdf',
        sha256Hex: _shaPdfD,
        mimeType: 'application/pdf',
        attemptKey: 'att_bind_1',
      );
      expect(uploaded.snapshot.docId, _docD);

      // Replace source with 503 after commit -> recover via docs.ocr_verified_draft.
      harness.failNextReplace503CommitBeforeDrop = true;
      await expectLater(
        source.uploadFile(
          orgId: _orgA,
          fileName: 'scan_clean.pdf',
          sha256Hex: _shaPdfClean,
          mimeType: 'application/pdf',
          attemptKey: 'att_replace_1',
          replaceDocId: _docD,
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 503)),
      );
      expect(harness.attempts.containsKey('att_replace_1'), isFalse);
      final recReplace = await source.recoverByAttemptKey(
        orgId: _orgA,
        attemptKey: 'att_replace_1',
      );
      expect(recReplace, isNotNull);
      expect(recReplace!.replayed, isTrue);
      expect(recReplace.snapshot.revision, 'v2');
      expect(recReplace.snapshot.sources.first.sha256Hex, _shaPdfClean);

      // Confirm field on fresh source instance opened only via readDocument (Note 2 check).
      final freshSource = FrbOcrReviewDataSource(
        dispatchCommand: harness.dispatch,
        queryMetadata: harness.query,
        permissionsVersion: 'p7',
      );
      final loaded = await freshSource.readDocument(orgId: _orgA, docId: _docD);
      expect(loaded.lines.first.proposedAmount.minorString, '125900');

      harness.failNextConfirm503CommitBeforeDrop = true;
      await expectLater(
        freshSource.confirmLineCorrection(
          orgId: _orgA,
          docId: _docD,
          lineId: kOcrDefaultLineId,
          confirmedAmount: MoneyDto.fromJson(<String, Object?>{'minor': '125000', 'currency': 'RUB'}),
          expectedRevision: loaded.revision,
          attemptKey: 'att_confirm_1',
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 503)),
      );
      final confirmBody = jsonDecode(
        harness.commands.lastWhere((c) => c.commandType == kOcrConfirmFieldCmd).payloadJcs,
      ) as Map<String, Object?>;
      expect(confirmBody['proposedValue'], '125900');
      expect(confirmBody['confirmedValue'], '125000');
      expect(harness.attempts.containsKey('att_confirm_1'), isFalse);
      final recConfirm = await freshSource.recoverByAttemptKey(
        orgId: _orgA,
        attemptKey: 'att_confirm_1',
      );
      expect(recConfirm, isNotNull);
      expect(recConfirm!.snapshot.lines.first.proposedAmount.minorString, '125900');
      expect(recConfirm.snapshot.lines.first.confirmedAmount?.minorString, '125000');

      // Cross-org recovery must return null without calling verified draft for foreign org.
      final recForeign = await freshSource.recoverByAttemptKey(
        orgId: _orgB,
        attemptKey: 'att_confirm_1',
      );
      expect(recForeign, isNull);

      // Unknown attempt key must return null.
      final recUnknown = await freshSource.recoverByAttemptKey(
        orgId: _orgA,
        attemptKey: 'att_never_sent',
      );
      expect(recUnknown, isNull);

      // 403 during fallback draft read must propagate (not turn into null).
      harness.failNextRead403 = true;
      await expectLater(
        freshSource.recoverByAttemptKey(orgId: _orgA, attemptKey: 'att_confirm_1'),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      // Resolve pair with 503 after commit -> recover via docs.ocr_pair_resolution.
      final pairCtx = OcrPairContext(
        existingDocId: _docD,
        existingRevision: 3,
        existingSource: DocOriginalSource.scan,
        candidateDocId: _docEdo,
        candidateRevision: 1,
        candidateSource: DocOriginalSource.edo,
        existingTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125000', 'currency': 'RUB'}),
        candidateTotal: MoneyDto.fromJson(<String, Object?>{'minor': '125001', 'currency': 'RUB'}),
      );
      freshSource.setPairContext(pairCtx);
      harness.failNextResolve503CommitBeforeDrop = true;
      await expectLater(
        freshSource.resolveMatchBasis(
          orgId: _orgA,
          docId: _docD,
          chosenArtifactId: _docEdo,
          expectedRevision: 'v3',
          attemptKey: 'att_resolve_1',
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 503)),
      );
      expect(harness.attempts.containsKey('att_resolve_1'), isFalse);
      final recResolve = await freshSource.recoverByAttemptKey(
        orgId: _orgA,
        attemptKey: 'att_resolve_1',
      );
      expect(recResolve, isNotNull);
      expect(recResolve!.snapshot.selectedBasisArtifactId, _docEdo);

      // Post primary with 503 after commit -> recover via docs.workbench.journal.
      harness.failNextPost503CommitBeforeDrop = true;
      await expectLater(
        freshSource.postDocument(
          orgId: _orgA,
          docId: _docD,
          expectedRevision: 'v3',
          attemptKey: 'att_post_1',
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 503)),
      );
      expect(harness.attempts.containsKey('att_post_1'), isFalse);
      final recPost = await freshSource.recoverByAttemptKey(
        orgId: _orgA,
        attemptKey: 'att_post_1',
      );
      expect(recPost, isNotNull);
      expect(recPost!.snapshot.isPosted, isTrue);
      expect(recPost.snapshot.journalGroupCount, 1);
    },
  );
}
