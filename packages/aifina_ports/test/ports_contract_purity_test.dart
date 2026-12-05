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
    test('root pubspec.yaml declares sqlite3mc hook and AGENTS.md <= 2048 bytes', () {
      final rootPubspec = File('${repoRoot.path}/pubspec.yaml').readAsStringSync();
      expect(
        RegExp(r'source:\s*sqlite3mc').hasMatch(rootPubspec),
        isTrue,
      );
      expect(rootPubspec.contains('tools/axioma_lints'), isFalse);

      final agentsBytes = File('${repoRoot.path}/AGENTS.md').readAsBytesSync();
      expect(agentsBytes.length, lessThanOrEqualTo(2048));
    });

    test('all 29 workspace packages exist and have acyclic dependencies', () {
      final groups = ['apps', 'packages', 'modules', 'configurations'];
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

      expect(pkgDeps.length, equals(29));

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
}
