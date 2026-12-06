import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:test/test.dart';

void main() {
  final repoRoot = Directory.current.path.endsWith('aifina_ports')
      ? Directory.current.parent.parent
      : Directory.current;

  group('1. Architectural purity of packages/aifina_ports/lib', () {
    test('contains zero forbidden imports and zero double/num types', () {
      final libDir = Directory('${repoRoot.path}/packages/aifina_ports/lib');
      expect(libDir.existsSync(), isTrue);

      final forbiddenImportRe = RegExp(
        r'''(dart:io|dart:ffi|dart:html|dart:js_interop|package:flutter|package:drift|package:postgres|package:sqlite3|package:http)''',
      );
      final forbiddenNumberRe = RegExp(r'\b(double|num)\b');

      final dartFiles = libDir
          .listSync(recursive: true)
          .whereType<File>()
          .where((f) => f.path.endsWith('.dart'))
          .toList();

      expect(dartFiles, isNotEmpty);
      for (final file in dartFiles) {
        final content = file.readAsStringSync();
        expect(
          forbiddenImportRe.hasMatch(content),
          isFalse,
          reason: 'Forbidden import/reference found in ${file.path}',
        );
        expect(
          forbiddenNumberRe.hasMatch(content),
          isFalse,
          reason: 'Forbidden double/num found in ${file.path}',
        );
      }
    });
  });

  group('2. HumanActorProof & Money Execution Ban', () {
    test('BankConnectorPort has zero auto-debit or signAndSend methods', () {
      final bankPortFile = File(
        '${repoRoot.path}/packages/aifina_ports/lib/src/domain/bank_connector_port.dart',
      );
      final source = bankPortFile.readAsStringSync();
      expect(source.contains('signAndSend'), isFalse);
      expect(source.contains('executePayment'), isFalse);
      expect(source.contains('required HumanActorProof humanProof'), isTrue);
    });

    test('InMemoryBankConnectorPort rejects expired or empty HumanActorProof', () async {
      final bank = InMemoryBankConnectorPort(nowEpochSeconds: 1000);
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final connId = BankConnectionId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final order = ValidatedPaymentOrder58n(
        orderId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        documentNumber: '1',
        documentDate: const BusinessDate(2026, 12, 6),
        payerAccount20: '40702810000000000001',
        payeeAccount20: '40702810000000000002',
        payeeBik9: '044525225',
        payeeInn: '7701234567',
        payeeName: 'Supplier LLC',
        amountRub: const Money(10000, 'RUB'),
        vatCode: '22',
        purpose: 'Payment',
        priority58n: 5,
      );

      final expiredProof = HumanActorProof(
        actorUserId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        sessionId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        proofToken: 'valid-token',
        issuedAtEpochSeconds: 600, // age 400s > 300s
      );
      final expiredRes = await bank.pushPaymentOrderDraft(
        orgId: orgId,
        connectionId: connId,
        humanProof: expiredProof,
        order: order,
      );
      expect(expiredRes, isA<Err<BankDraftUploadReceipt>>());

      final emptyProof = HumanActorProof(
        actorUserId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        sessionId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        proofToken: '   ',
        issuedAtEpochSeconds: 990,
      );
      final emptyRes = await bank.pushPaymentOrderDraft(
        orgId: orgId,
        connectionId: connId,
        humanProof: emptyProof,
        order: order,
      );
      expect(emptyRes, isA<Err<BankDraftUploadReceipt>>());

      final validProof = HumanActorProof(
        actorUserId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        sessionId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        proofToken: 'mfa-ok-123',
        issuedAtEpochSeconds: 950,
      );
      final okRes = await bank.pushPaymentOrderDraft(
        orgId: orgId,
        connectionId: connId,
        humanProof: validProof,
        order: order,
      );
      expect(okRes, isA<Ok<BankDraftUploadReceipt>>());
      expect((okRes as Ok<BankDraftUploadReceipt>).value.bankStatus, 'for-sign');
    });

    test('InMemoryTaxSubmissionPort rejects expired HumanActorProof', () async {
      final tax = InMemoryTaxSubmissionPort(nowEpochSeconds: 1000);
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final subId = Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV');

      final expiredProof = HumanActorProof(
        actorUserId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        sessionId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        proofToken: 'mfa-ok',
        issuedAtEpochSeconds: 500,
      );
      final res = await tax.submitSignedContainer(
        orgId: orgId,
        submissionId: subId,
        humanProof: expiredProof,
        clientDetachedCadesBes: Uint8List(4),
      );
      expect(res, isA<Err<TksPdoReceipt>>());
    });

    test('InMemoryFileCustodyPort enforces HTTP 423 Locked and InMemoryRustComputePort rejects cloud paths', () async {
      final custody = InMemoryFileCustodyPort();
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final putRes = await custody.putImmutableBlob(
        orgId: orgId,
        bytes: Uint8List.fromList([1, 2, 3]),
        contentType: 'application/pdf',
        idempotencyKey: 'k1',
      );
      final blobRef = (putRes as Ok<CustodyPutReceipt>).value.blobRef;
      await custody.applyRetentionHold(
        orgId: orgId,
        blobRef: blobRef,
        mode: CustodyHoldMode.wormRetention,
        retainUntilEpochSeconds: 2000000000,
      );
      final delRes = await custody.tryDeleteBlob(orgId: orgId, blobRef: blobRef);
      expect(delRes, isA<Err<void>>());

      final rust = InMemoryRustComputePort();
      final unsafeRes = await rust.checkStorageSafety(
        const StorageSafetyCheckRequest(databasePath: '/Users/a/OneDrive/db.aifina'),
      );
      expect(unsafeRes, isA<Err<StorageSafetyVerdict>>());
    });
  });

  group('3. Workspace resolution, AGENTS.md budget & sqlite3mc hook', () {
    test('root pubspec.yaml declares hooks.user_defines.sqlite3.source=sqlite3mc, workspace globs, and AGENTS.md <= 2048 bytes', () {
      final rootPubspecLines = File('${repoRoot.path}/pubspec.yaml').readAsLinesSync();
      final rootPubspec = rootPubspecLines.join('\n');

      // Verify nested path hooks -> user_defines -> sqlite3 -> source: sqlite3mc.
      var inHooks = false;
      var inUserDefines = false;
      var inSqlite3 = false;
      var hasSqlite3mcSource = false;
      var inWorkspace = false;
      final workspaceGlobs = <String>{};

      for (final rawLine in rootPubspecLines) {
        final trimmed = rawLine.trim();
        if (trimmed.isEmpty || trimmed.startsWith('#')) continue;
        final indent = rawLine.length - rawLine.trimLeft().length;

        if (indent == 0) {
          inHooks = trimmed == 'hooks:';
          inUserDefines = false;
          inSqlite3 = false;
          inWorkspace = trimmed == 'workspace:';
          continue;
        }
        if (inHooks) {
          if (indent == 2) {
            inUserDefines = trimmed == 'user_defines:';
            inSqlite3 = false;
          } else if (inUserDefines && indent == 4) {
            inSqlite3 = trimmed == 'sqlite3:';
          } else if (inSqlite3 && indent == 6) {
            if (RegExp(r'^source:\s*sqlite3mc\s*$').hasMatch(trimmed)) {
              hasSqlite3mcSource = true;
            }
          }
        } else if (inWorkspace && indent == 2 && trimmed.startsWith('- ')) {
          workspaceGlobs.add(trimmed.substring(2).trim());
        }
      }

      expect(hasSqlite3mcSource, isTrue);
      expect(
        workspaceGlobs,
        containsAll(const ['apps/*', 'packages/*', 'modules/*', 'packs/*', 'configs/*']),
      );
      expect(rootPubspec.contains('tools/axioma_lints'), isFalse);

      final agentsBytes = File('${repoRoot.path}/AGENTS.md').readAsBytesSync();
      expect(agentsBytes.length, lessThanOrEqualTo(2048));
    });

    test('all 31 workspace packages exist and have acyclic dependencies', () {
      final groups = ['apps', 'packages', 'modules', 'packs', 'configs'];
      final pkgDeps = <String, List<String>>{};

      for (final g in groups) {
        final dir = Directory('${repoRoot.path}/$g');
        expect(dir.existsSync(), isTrue, reason: 'Missing $g/');
        for (final entry in dir.listSync().whereType<Directory>()) {
          final pubspec = File('${entry.path}/pubspec.yaml');
          expect(pubspec.existsSync(), isTrue, reason: 'Missing ${pubspec.path}');
          final lines = pubspec.readAsLinesSync();
          String? pkgName;
          final deps = <String>[];
          var inDeps = false;
          for (final line in lines) {
            if (line.startsWith('name:')) {
              pkgName = line.split(':')[1].trim();
            } else if (line.trim() == 'dependencies:') {
              inDeps = true;
            } else if (inDeps && !line.startsWith(' ') && line.trim().isNotEmpty) {
              inDeps = false;
            } else if (inDeps && RegExp(r'^  [a-z0-9_]+:').hasMatch(line)) {
              deps.add(line.trim().split(':')[0]);
            }
          }
          expect(pkgName, isNotNull);
          pkgDeps[pkgName!] = deps;
        }
      }

      expect(pkgDeps.length, equals(31));

      // DFS cycle detection over workspace packages.
      final state = <String, int>{}; // 0=unvisited, 1=visiting, 2=done
      bool hasCycle(String node) {
        state[node] = 1;
        for (final dep in pkgDeps[node] ?? const <String>[]) {
          if (!pkgDeps.containsKey(dep)) continue;
          if (state[dep] == 1) return true;
          if ((state[dep] ?? 0) == 0 && hasCycle(dep)) return true;
        }
        state[node] = 2;
        return false;
      }

      for (final pkg in pkgDeps.keys) {
        expect(hasCycle(pkg), isFalse, reason: 'Cycle detected at $pkg');
      }
    });
  });

  group('4. Security ceilings, immutability, and port fake invariants', () {
    test('HumanActorProof clamps maxAgeSeconds > 300s to hard 300s ceiling', () {
      final proof = HumanActorProof(
        actorUserId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        sessionId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        proofToken: 'mfa-ok',
        issuedAtEpochSeconds: 1000,
        maxAgeSeconds: 600,
      );
      expect(proof.isValidAt(1300), isTrue);
      expect(proof.isValidAt(1301), isFalse);
    });

    test('InMemoryEgressPort blocks all RFC1918/loopback/link-local and enforces DraftOnlyPayloadGuard', () async {
      final egress = InMemoryEgressPort();
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));

      for (final blockedUrl in [
        'https://127.0.0.2/api',
        'https://172.16.0.1/api',
        'https://172.31.255.254/api',
        'https://10.20.30.40/api',
        'https://192.168.1.1/api',
        'https://169.254.169.254/latest/meta-data',
        'https://[::1]/api',
        'https://[fe80::1]/api',
        'https://[::ffff:127.0.0.1]/api',
      ]) {
        final res = await egress.sendSignedOrPinnedRequest(
          EgressRequest(
            orgId: orgId,
            connectorKey: 'bank',
            method: EgressHttpMethod.post,
            targetUri: Uri.parse(blockedUrl),
          ),
        );
        expect(res, isA<Err<EgressResponse>>(), reason: 'Should block $blockedUrl');
      }

      for (final blockedPath in [
        'https://api.example.ru/payments/sign',
        'https://api.example.ru/payments/execute',
        'https://api.example.ru/payments/confirm-otp',
        'https://api.example.ru/payments/confirm',
        'https://api.example.ru/payments/execute-payment',
      ]) {
        final signPathRes = await egress.sendSignedOrPinnedRequest(
          EgressRequest(
            orgId: orgId,
            connectorKey: 'bank',
            method: EgressHttpMethod.post,
            targetUri: Uri.parse(blockedPath),
            enforceDraftOnlyPayloadGuard: true,
          ),
        );
        expect(signPathRes, isA<Err<EgressResponse>>(), reason: 'Should block $blockedPath');
      }

      final malformedRes = await egress.sendSignedOrPinnedRequest(
        EgressRequest(
          orgId: orgId,
          connectorKey: 'bank',
          method: EgressHttpMethod.post,
          targetUri: Uri.parse('https://api.example.ru/payments/draft'),
          enforceDraftOnlyPayloadGuard: true,
          bodyBytes: Uint8List.fromList(utf8.encode('not-json{')),
        ),
      );
      expect(malformedRes, isA<Err<EgressResponse>>());
      expect(egress.recordedRequests, isEmpty);

      final draftRes = await egress.sendSignedOrPinnedRequest(
        EgressRequest(
          orgId: orgId,
          connectorKey: 'bank',
          method: EgressHttpMethod.post,
          targetUri: Uri.parse('https://api.example.ru/payments/draft'),
          enforceDraftOnlyPayloadGuard: true,
          bodyBytes: Uint8List.fromList(
            utf8.encode(
              '{"amount":"100.00","digestSignatures":["sig"],"nested":{"cmsSignature":"x","keep":1}}',
            ),
          ),
        ),
      );
      expect(draftRes, isA<Ok<EgressResponse>>());
      expect(egress.recordedRequests.length, 1);
      final recordedBody = utf8.decode(egress.recordedRequests.single.bodyBytes!);
      expect(recordedBody.contains('digestSignatures'), isFalse);
      expect(recordedBody.contains('cmsSignature'), isFalse);
      expect(recordedBody.contains('"keep":1'), isTrue);
    });

    test('InMemoryTabularParserPort rejects limits above 128 MiB / 500,000 rows', () async {
      final parser = InMemoryTabularParserPort();
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final blobRef = CustodyBlobRef('vault://sha256/${'a' * 64}');

      final overRows = await parser
          .streamSpreadsheetRows(
            TabularParseRequest(
              orgId: orgId,
              blobRef: blobRef,
              limits: const TabularParseLimits(maxRows: 500001),
            ),
          )
          .toList();
      expect(overRows.single, isA<Err<TabularRow>>());

      final overBytes = await parser
          .streamSpreadsheetRows(
            TabularParseRequest(
              orgId: orgId,
              blobRef: blobRef,
              limits: const TabularParseLimits(
                maxCompressedBytes: 128 * 1024 * 1024 + 1,
              ),
            ),
          )
          .toList();
      expect(overBytes.single, isA<Err<TabularRow>>());
    });

    test('InMemoryGostSignerPort enforces single-use challengeId and TTL', () async {
      final signer = InMemoryGostSignerPort(nowEpochSeconds: 1000);
      final challenge = OneTimeSignChallenge(
        challengeId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'),
        jwsCompact: 'eyJhbGciOiJHT1NUIn0.e30.sig',
        issuedAtEpochSeconds: 950,
        ttlSeconds: 60,
      );

      final first = await signer.signDetachedCadesBes(
        certThumbprintStribog: 'ABCDEF0123456789',
        exactPayloadBytes: Uint8List.fromList([1, 2, 3]),
        surface: SigningSurface.desktopPkcs11Ffi,
        challengeJws: challenge,
      );
      expect(first, isA<Ok<DetachedCadesBesSignature>>());

      final replay = await signer.signDetachedCadesBes(
        certThumbprintStribog: 'ABCDEF0123456789',
        exactPayloadBytes: Uint8List.fromList([1, 2, 3]),
        surface: SigningSurface.desktopPkcs11Ffi,
        challengeJws: challenge,
      );
      expect(replay, isA<Err<DetachedCadesBesSignature>>());

      final expired = await signer.signDetachedCadesBes(
        certThumbprintStribog: 'ABCDEF0123456789',
        exactPayloadBytes: Uint8List.fromList([1, 2, 3]),
        surface: SigningSurface.desktopPkcs11Ffi,
        challengeJws: OneTimeSignChallenge(
          challengeId: Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAW'),
          jwsCompact: 'eyJhbGciOiJHT1NUIn0.e30.sig',
          issuedAtEpochSeconds: 900, // age 100s > 60s
          ttlSeconds: 60,
        ),
      );
      expect(expired, isA<Err<DetachedCadesBesSignature>>());
    });

    test('RenderedPdfArtifact exposes an unmodifiable pdfBytes view', () {
      final raw = Uint8List.fromList([0x25, 0x50, 0x44, 0x46]);
      final artifact = RenderedPdfArtifact(
        pdfBytes: raw,
        sha256Hex: 'deadbeef',
        pageCount: 1,
        elapsedMicros: 10,
      );
      raw[0] = 0x00;
      expect(artifact.pdfBytes[0], equals(0x25));
      expect(() => artifact.pdfBytes[0] = 0x00, throwsUnsupportedError);
    });
  });
}
