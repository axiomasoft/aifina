import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/aifina_rust_bridge.dart';
import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:crypto/crypto.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';

/// Builds a pure deterministic WASM module `(func (export "contribute_posting") (result i32) i32.const 42)`.
Uint8List _buildPureReturn42Wasm() => Uint8List.fromList(<int>[
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  // Type section: () -> i32
  0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
  // Function section: func 0 -> type 0
  0x03, 0x02, 0x01, 0x00,
  // Export section: "contribute_posting" -> func 0
  0x07, 0x16, 0x01, 0x12,
  ...utf8.encode('contribute_posting'),
  0x00, 0x00,
  // Code section: i32.const 42, end
  0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2a, 0x0b,
]);

/// Builds hostile `(module (func (export "contribute_posting") (loop br 0)))`.
Uint8List _buildInfiniteLoopWasm() => Uint8List.fromList(<int>[
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
  0x03, 0x02, 0x01, 0x00,
  0x07, 0x16, 0x01, 0x12,
  ...utf8.encode('contribute_posting'),
  0x00, 0x00,
  0x0a, 0x09, 0x01, 0x07, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b,
]);

/// Builds hostile `(module (memory 1) (func (export "grow_64m") (drop (memory.grow (i32.const 1024)))))`.
Uint8List _buildMemoryGrow64MibWasm() => Uint8List.fromList(<int>[
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
  0x03, 0x02, 0x01, 0x00,
  0x05, 0x03, 0x01, 0x00, 0x01,
  0x07, 0x0c, 0x01, 0x08,
  ...utf8.encode('grow_64m'),
  0x00, 0x00,
  // Body: 0 locals, i32.const 1024 (0x80 0x08), memory.grow 0, drop, end (8 bytes)
  0x0a, 0x0a, 0x01, 0x08, 0x00, 0x41, 0x80, 0x08, 0x40, 0x00, 0x1a, 0x0b,
]);

/// Builds hostile module importing `wasi:filesystem/types::open-at`.
Uint8List _buildForbiddenWasiImportWasm() {
  final modBytes = utf8.encode('wasi:filesystem/types');
  final nameBytes = utf8.encode('open-at');
  final impPayload = <int>[
    0x01,
    modBytes.length,
    ...modBytes,
    nameBytes.length,
    ...nameBytes,
    0x00,
    0x00,
  ];
  return Uint8List.fromList(<int>[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
    0x02, impPayload.length, ...impPayload,
    0x03, 0x02, 0x01, 0x00,
    0x07, 0x16, 0x01, 0x12,
    ...utf8.encode('contribute_posting'),
    0x00, 0x01,
    0x0a, 0x06, 0x01, 0x04, 0x00, 0x10, 0x00, 0x0b,
  ]);
}

Future<Uint8List> _collectStream(Stream<Uint8List> stream) async {
  final builder = BytesBuilder(copy: false);
  await for (final chunk in stream) {
    builder.add(chunk);
  }
  return builder.takeBytes();
}

int _readLinuxVmRssBytes() {
  if (Platform.isLinux) {
    final statusFile = File('/proc/self/status');
    if (statusFile.existsSync()) {
      for (final line in statusFile.readAsLinesSync()) {
        if (line.startsWith('VmRSS:')) {
          final parts = line.split(RegExp(r'\s+'));
          if (parts.length >= 2) {
            final kb = int.tryParse(parts[1]);
            if (kb != null) {
              return kb * 1024;
            }
          }
        }
      }
    }
  }
  return ProcessInfo.currentRss;
}

String _locateRepoRoot() {
  var dir = Directory.current;
  for (var i = 0; i < 6; i++) {
    if (File(p.join(dir.path, 'crates', 'aifina-rs', 'Cargo.toml')).existsSync()) {
      return dir.path;
    }
    dir = dir.parent;
  }
  throw StateError('Unable to locate repository root from ${Directory.current.path}');
}

Future<String> _ensureSidecarBinary(String repoRoot) async {
  final rustDir = p.join(repoRoot, 'crates', 'aifina-rs');
  final binName = Platform.isWindows ? 'aifina-sidecar.exe' : 'aifina-sidecar';
  final binPath = p.join(rustDir, 'target', 'release', binName);
  if (File(binPath).existsSync()) {
    return binPath;
  }
  final res = await Process.run(
    'cargo',
    <String>[
      'build',
      '--manifest-path',
      p.join(rustDir, 'Cargo.toml'),
      '-p',
      'aifina-sidecar',
      '--release',
    ],
    workingDirectory: rustDir,
  );
  if (res.exitCode != 0) {
    throw StateError('Failed to build aifina-sidecar:\n${res.stderr}');
  }
  return binPath;
}

void main() {
  late Process sidecarProc;
  late Directory tmpDir;
  late SidecarRustComputeAdapter sidecar;
  late FfiRustComputeAdapter ffi;
  var xlsxAbortCount = 0;

  setUpAll(() async {
    final repoRoot = _locateRepoRoot();
    final sidecarBin = await _ensureSidecarBinary(repoRoot);
    tmpDir = await Directory.systemTemp.createTemp('aifina_p14_parity_');

    final SidecarTransport transport;
    final List<String> args;
    if (Platform.isWindows) {
      args = <String>['--bind', '127.0.0.1:0'];
      sidecarProc = await Process.start(sidecarBin, args);
      final readyLine = await sidecarProc.stdout
          .transform(utf8.decoder)
          .transform(const LineSplitter())
          .firstWhere((l) => l.startsWith('AIFINA_SIDECAR_READY tcp='));
      final addr = readyLine.split('tcp=')[1].trim();
      final parts = addr.split(':');
      transport = SidecarTransport.tcp(
        host: parts[0],
        port: int.parse(parts[1]),
      );
    } else {
      final sockPath = p.join(tmpDir.path, 'sidecar.sock');
      args = <String>['--uds', sockPath];
      sidecarProc = await Process.start(sidecarBin, args);
      await sidecarProc.stdout
          .transform(utf8.decoder)
          .transform(const LineSplitter())
          .firstWhere((l) => l.startsWith('AIFINA_SIDECAR_READY uds='));
      transport = SidecarTransport.unixDomainSocket(sockPath);
    }

    sidecar = SidecarRustComputeAdapter(transport: transport);
    ffi = FfiRustComputeAdapter(
      onXlsxAbort: () {
        xlsxAbortCount += 1;
      },
    );
  });

  tearDownAll(() async {
    sidecar.close(force: true);
    sidecarProc.kill();
    await sidecarProc.exitCode;
    if (tmpDir.existsSync()) {
      await tmpDir.delete(recursive: true);
    }
  });

  test('Sidecar /readyz exposes healthy 3-OS Sandbox Matrix', () async {
    final readyz = await sidecar.checkReadyz();
    expect(readyz['ready'], isTrue);
    expect(readyz['wasm_sandbox_ok'], isTrue);
    final matrix = readyz['sandbox_matrix']! as Map<String, Object?>;
    expect(matrix['third_party_wasm'], isA<String>());
    expect(matrix['linux_bwrap_mandatory_args'], contains('--unshare-net'));
    expect(matrix['linux_bwrap_mandatory_args'], contains('/run'));
  });

  test(
    'FFI === Sidecar byte-for-byte parity across all 9 operations (positive & negative)',
    () async {
      // 1. renderTypstPdfA (positive + negative)
      const pdfReq = TypstRenderRequest(
        templateId: 'osv_form_v1',
        payloadJcs: '{"company":"OOO Alpha","period":"2026-Q1","total_minor":125000}',
      );
      final ffiPdf = (await ffi.renderTypstPdfA(pdfReq)).getOrThrow();
      final sidecarPdf = (await sidecar.renderTypstPdfA(pdfReq)).getOrThrow();
      expect(ffiPdf.pdfBytes, equals(sidecarPdf.pdfBytes));
      expect(ffiPdf.sha256Hex, equals(sidecarPdf.sha256Hex));
      expect(
        sha256.convert(ffiPdf.pdfBytes).toString(),
        equals(ffiPdf.sha256Hex),
      );
      expect(ffiPdf.pageCount, equals(sidecarPdf.pageCount));

      const badPdfReq = TypstRenderRequest(
        templateId: '@preview/evil:0.1.0',
        payloadJcs: '{}',
      );
      final ffiPdfErr = (await ffi.renderTypstPdfA(badPdfReq)).failureOrNull!;
      final sidecarPdfErr =
          (await sidecar.renderTypstPdfA(badPdfReq)).failureOrNull!;
      expect(ffiPdfErr.code, equals(sidecarPdfErr.code));
      expect(
        ffiPdfErr.details['status_code'],
        equals(sidecarPdfErr.details['status_code']),
      );

      // 2. streamXlsxZip64 (positive + negative)
      const xlsxSpec = XlsxStreamSpec(
        sheetName: 'OSV_2026',
        headers: <String>['Account', 'Debit', 'Credit'],
      );
      final batchNdjson = Uint8List.fromList(
        utf8.encode(
          '{"cells":[{"type":"text","value":"51"},{"type":"money_minor","minor":100050},{"type":"money_minor","minor":0}]}\n'
          '{"cells":[{"type":"text","value":"60.01"},{"type":"money_minor","minor":0},{"type":"money_minor","minor":100050}]}\n',
        ),
      );
      final batch = XlsxRowBatch(ndjsonBytes: batchNdjson, rowCount: 2);
      final ffiXlsx = await _collectStream(
        ffi.streamXlsxZip64(xlsxSpec, Stream<XlsxRowBatch>.value(batch)),
      );
      final sidecarXlsx = await _collectStream(
        sidecar.streamXlsxZip64(xlsxSpec, Stream<XlsxRowBatch>.value(batch)),
      );
      expect(ffiXlsx, equals(sidecarXlsx));
      expect(ffiXlsx.length, greaterThan(100));

      const badXlsxSpec = XlsxStreamSpec(sheetName: '', headers: <String>['A']);
      Failure? ffiXlsxErr;
      Failure? sidecarXlsxErr;
      try {
        await _collectStream(
          ffi.streamXlsxZip64(badXlsxSpec, const Stream<XlsxRowBatch>.empty()),
        );
      } on Failure catch (f) {
        ffiXlsxErr = f;
      }
      try {
        await _collectStream(
          sidecar.streamXlsxZip64(
            badXlsxSpec,
            const Stream<XlsxRowBatch>.empty(),
          ),
        );
      } on Failure catch (f) {
        sidecarXlsxErr = f;
      }
      expect(ffiXlsxErr, isNotNull);
      expect(sidecarXlsxErr, isNotNull);
      expect(ffiXlsxErr!.code, equals(sidecarXlsxErr!.code));

      // 3. parseCalamineSheet (positive + negative)
      final ffiCal = (await ffi.parseCalamineSheet(ffiXlsx)).getOrThrow();
      final sidecarCal =
          (await sidecar.parseCalamineSheet(sidecarXlsx)).getOrThrow();
      expect(ffiCal, equals(sidecarCal));
      expect(ffiCal, contains('51'));

      final corruptXlsx = Uint8List.fromList(utf8.encode('not-a-zip-file'));
      final ffiCalErr =
          (await ffi.parseCalamineSheet(corruptXlsx)).failureOrNull!;
      final sidecarCalErr =
          (await sidecar.parseCalamineSheet(corruptXlsx)).failureOrNull!;
      expect(ffiCalErr.code, equals(sidecarCalErr.code));
      expect(
        ffiCalErr.details['status_code'],
        equals(sidecarCalErr.details['status_code']),
      );

      // 4. validateXmlXsd (positive real UPD 5.03 + negative XXE)
      const validUpd503Xml =
          '<?xml version="1.0" encoding="UTF-8"?>\n'
          '<Файл ИдФайл="ON_NSCHFDOPPR_2BM-123_2BM-456_20260401_GUID" ВерсФорм="5.03">\n'
          '  <Документ КНД="1115131" Функция="СЧФДОП" ДатаИнфПр="01.04.2026">\n'
          '    <СвСчФакт НомерДок="42" ДатаДок="01.04.2026" КодОКВ="643">\n'
          '      <СвПрод><ИдСв><СвЮЛУч ИННЮЛ="7707083893" КПП="773601001"/></ИдСв></СвПрод>\n'
          '      <СвПокуп><ИдСв><СвЮЛУч ИННЮЛ="7702070139" КПП="770201001"/></ИдСв></СвПокуп>\n'
          '      <СвАвСчФ НомСчФПродАв="АВ-100" ДатаСчФПродАв="15.03.2026"/>\n'
          '    </СвСчФакт>\n'
          '    <ТаблСчФакт>\n'
          '      <СведТов НомСтр="1" НаимТов="Серверная стойка" КолТов="2.500" ЦенаТов="10000.00" СтТовБезНДС="25000.00" СтТовУчНал="30500.00"/>\n'
          '      <ВсегоОпл СтТовБезНДСВсего="25000.00" СтТовУчНалВсего="30500.00"/>\n'
          '    </ТаблСчФакт>\n'
          '  </Документ>\n'
          '</Файл>';
      final okXmlReq = XmlXsdValidationRequest(
        xmlBytes: Uint8List.fromList(utf8.encode(validUpd503Xml)),
        xsdSchemaId: '',
        expectedEncoding: 'utf-8',
      );
      final ffiXml = (await ffi.validateXmlXsd(okXmlReq)).getOrThrow();
      final sidecarXml = (await sidecar.validateXmlXsd(okXmlReq)).getOrThrow();
      expect(ffiXml.valid, equals(sidecarXml.valid));
      expect(ffiXml.detectedEncoding, equals(sidecarXml.detectedEncoding));

      final xxeReq = XmlXsdValidationRequest(
        xmlBytes: Uint8List.fromList(
          utf8.encode('<?xml version="1.0"?><!DOCTYPE a><root/>'),
        ),
        xsdSchemaId: '',
        expectedEncoding: 'utf-8',
      );
      final ffiXmlErr = (await ffi.validateXmlXsd(xxeReq)).failureOrNull!;
      final sidecarXmlErr =
          (await sidecar.validateXmlXsd(xxeReq)).failureOrNull!;
      expect(ffiXmlErr.code, equals(sidecarXmlErr.code));
      expect(
        ffiXmlErr.details['status_code'],
        equals(AifinaRsStatus.errXmlMalformedOrEncoding),
      );
      expect(
        sidecarXmlErr.details['status_code'],
        equals(AifinaRsStatus.errXmlMalformedOrEncoding),
      );

      // 5. unpack1cContainer (positive 1CClientBankExchange 1.03 + negative invalid afmig)
      const cbText =
          '1CClientBankExchange\r\n'
          'ВерсияФормата=1.03\r\n'
          'Кодировка=UTF-8\r\n'
          'СекцияДокумент=Платежное поручение\r\n'
          'Номер=42\r\n'
          'Дата=01.04.2026\r\n'
          'Сумма=1500.00\r\n'
          'КонецДокумента\r\n'
          'КонецФайла\r\n';
      final cbReq = Unpack1cRequest(
        format: Unpack1cFormat.clientBankExchange103,
        containerBytes: Uint8List.fromList(utf8.encode(cbText)),
      );
      final ffiCb = await ffi.unpack1cContainer(cbReq).toList();
      final sidecarCb = await sidecar.unpack1cContainer(cbReq).toList();
      expect(ffiCb.length, equals(sidecarCb.length));
      expect(ffiCb.first.recordsJcs, equals(sidecarCb.first.recordsJcs));
      expect(ffiCb.first.recordCount, equals(sidecarCb.first.recordCount));

      final badAfmigReq = Unpack1cRequest(
        format: Unpack1cFormat.afmig,
        containerBytes: Uint8List.fromList(utf8.encode('corrupted-afmig')),
      );
      Failure? ffiUnpackErr;
      Failure? sidecarUnpackErr;
      try {
        await ffi.unpack1cContainer(badAfmigReq).toList();
      } on Failure catch (f) {
        ffiUnpackErr = f;
      }
      try {
        await sidecar.unpack1cContainer(badAfmigReq).toList();
      } on Failure catch (f) {
        sidecarUnpackErr = f;
      }
      expect(ffiUnpackErr, isNotNull);
      expect(sidecarUnpackErr, isNotNull);
      expect(ffiUnpackErr!.code, equals(sidecarUnpackErr!.code));

      // 6. enhanceCadesXLong (deterministic failure parity on invalid detached CMS)
      final cadesReq = CadesEnhanceRequest(
        detachedCadesBesBytes: Uint8List.fromList(<int>[0x30, 0x03, 0x01, 0x01, 0x00]),
        tspResponseBytes: Uint8List(0),
        ocspOrCrlBytes: Uint8List(0),
      );
      final ffiCadesErr =
          (await ffi.enhanceCadesXLong(cadesReq)).failureOrNull!;
      final sidecarCadesErr =
          (await sidecar.enhanceCadesXLong(cadesReq)).failureOrNull!;
      expect(ffiCadesErr.code, equals(sidecarCadesErr.code));
      expect(
        ffiCadesErr.details['status_code'],
        equals(sidecarCadesErr.details['status_code']),
      );

      // 7. validateMchd003 (deterministic fail-closed parity without signer identity/roots)
      final mchdReq = MchdValidationRequest(
        mchdXmlBytes: Uint8List.fromList(
          utf8.encode('<Доверенность ВерсФорм="003"/>'),
        ),
        signatureBytes: Uint8List.fromList(<int>[0x30, 0x00]),
        signingTimeEpochSeconds: 1775037605,
      );
      final ffiMchdErr = (await ffi.validateMchd003(mchdReq)).failureOrNull!;
      final sidecarMchdErr =
          (await sidecar.validateMchd003(mchdReq)).failureOrNull!;
      expect(ffiMchdErr.code, equals(sidecarMchdErr.code));
      expect(
        ffiMchdErr.details['status_code'],
        equals(AifinaRsStatus.errMchd003ValidationFailed),
      );
      expect(
        sidecarMchdErr.details['status_code'],
        equals(AifinaRsStatus.errMchd003ValidationFailed),
      );

      // 8. runWasmHook (positive pure hook + hostile fuel / memory / import negatives)
      final okWasmReq = WasmHookInvocation(
        wasmModuleBytes: _buildPureReturn42Wasm(),
        hookFunctionName: 'contribute_posting',
        prefetchSnapshotJcs: '{"doc":"INV-42"}',
      );
      final ffiWasm = (await ffi.runWasmHook(okWasmReq)).getOrThrow();
      final sidecarWasm = (await sidecar.runWasmHook(okWasmReq)).getOrThrow();
      expect(ffiWasm.resultJcs, equals(sidecarWasm.resultJcs));
      expect(ffiWasm.fuelConsumed, equals(sidecarWasm.fuelConsumed));

      for (final hostile in <(Uint8List, String, int, int, int)>[
        (
          _buildInfiniteLoopWasm(),
          'contribute_posting',
          1000000,
          15,
          AifinaRsStatus.errWasmFuelExhausted,
        ),
        (
          _buildInfiniteLoopWasm(),
          'contribute_posting',
          10000000,
          1,
          AifinaRsStatus.errWasmEpochTimeout,
        ),
        (
          _buildMemoryGrow64MibWasm(),
          'grow_64m',
          10000000,
          15,
          AifinaRsStatus.errWasmMemoryLimitExceeded,
        ),
        (
          _buildForbiddenWasiImportWasm(),
          'contribute_posting',
          10000000,
          15,
          AifinaRsStatus.errWasmInvalidModule,
        ),
      ]) {
        final req = WasmHookInvocation(
          wasmModuleBytes: hostile.$1,
          hookFunctionName: hostile.$2,
          prefetchSnapshotJcs: '{}',
          fuelLimit: hostile.$3,
          timeoutMillis: hostile.$4,
        );
        final fErr = (await ffi.runWasmHook(req)).failureOrNull!;
        final sErr = (await sidecar.runWasmHook(req)).failureOrNull!;
        expect(fErr.code, equals(sErr.code));
        expect(fErr.details['status_code'], equals(hostile.$5));
        expect(sErr.details['status_code'], equals(hostile.$5));
        if (hostile.$5 == AifinaRsStatus.errWasmEpochTimeout) {
          expect(fErr, isA<InfraFailure>());
          expect((fErr as InfraFailure).retryable, isTrue);
          expect(fErr.details['timeout_outcome'], equals('INFRA_RETRYABLE'));
          expect(sErr, isA<InfraFailure>());
          expect((sErr as InfraFailure).retryable, isTrue);
          expect(sErr.details['timeout_outcome'], equals('INFRA_RETRYABLE'));
        }
      }

      // 9. queryArrowOlap (positive 3-Gate recon + negative invalid IPC)
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final okOlapReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs: jsonEncode(<String, Object?>{
          'kind': 'mig3_gate_recon',
          'control_1c_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'subconto': 'INN:7707083893',
              'closing_credit_minor': 500000,
            },
          ],
          'aifina_gl_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'subconto': 'INN:7707083893',
              'closing_credit_minor': 500000,
            },
          ],
          'open_items_60_62': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'subconto': 'INN:7707083893',
              'open_credit_minor': 500000,
            },
          ],
        }),
        arrowInputStreamBytes: Uint8List(0),
      );
      final ffiOlap = (await ffi.queryArrowOlap(okOlapReq)).getOrThrow();
      final sidecarOlap =
          (await sidecar.queryArrowOlap(okOlapReq)).getOrThrow();
      expect(ffiOlap.rowCount, equals(sidecarOlap.rowCount));
      expect(
        ffiOlap.arrowIpcStreamBytes,
        equals(sidecarOlap.arrowIpcStreamBytes),
      );

      final badOlapReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs:
            '{"kind":"arrow_rollup","group_by":[],"sum_columns":["debit_minor"]}',
        arrowInputStreamBytes: Uint8List.fromList(<int>[1, 2, 3, 4]),
      );
      final ffiOlapErr = (await ffi.queryArrowOlap(badOlapReq)).failureOrNull!;
      final sidecarOlapErr =
          (await sidecar.queryArrowOlap(badOlapReq)).failureOrNull!;
      expect(ffiOlapErr.code, equals(sidecarOlapErr.code));
      expect(
        ffiOlapErr.details['status_code'],
        equals(AifinaRsStatus.errOlapQueryFailed),
      );
      expect(
        sidecarOlapErr.details['status_code'],
        equals(AifinaRsStatus.errOlapQueryFailed),
      );
    },
  );

  test(
    'Streaming streamXlsxZip64 200,000 rows keeps Dart+Rust RSS delta <= 32 MiB and early cancel at 50,000 calls abort',
    () async {
      const spec = XlsxStreamSpec(
        sheetName: 'LEDGER_200K',
        headers: <String>['Doc', 'Account', 'AmountMinor'],
      );

      // Build one reusable 1,000-row NDJSON batch (~80 KiB, well under 256 KiB cap).
      final batchBuf = StringBuffer();
      for (var i = 0; i < 1000; i++) {
        batchBuf.writeln(
          '{"cells":[{"type":"text","value":"DOC-$i"},{"type":"text","value":"60.01"},{"type":"money_minor","minor":12345}]}',
        );
      }
      final oneThousandRowsBytes = Uint8List.fromList(
        utf8.encode(batchBuf.toString()),
      );

      // 1. Stream 200,000 rows (200 batches x 1,000 rows) measuring end-to-end Dart+Rust RSS.
      final rssBefore = _readLinuxVmRssBytes();
      var peakRss = rssBefore;
      var totalCompressedBytes = 0;
      Uint8List? firstChunkHeader;

      Stream<XlsxRowBatch> generateBatches(int totalBatches) async* {
        for (var b = 0; b < totalBatches; b++) {
          yield XlsxRowBatch(ndjsonBytes: oneThousandRowsBytes, rowCount: 1000);
        }
      }

      await for (final chunk in ffi.streamXlsxZip64(spec, generateBatches(200))) {
        if (firstChunkHeader == null && chunk.length >= 4) {
          firstChunkHeader = Uint8List.fromList(chunk.sublist(0, 4));
        }
        totalCompressedBytes += chunk.length;
        final currentRss = _readLinuxVmRssBytes();
        if (currentRss > peakRss) {
          peakRss = currentRss;
        }
      }

      final rssDeltaBytes = peakRss - rssBefore;
      expect(
        firstChunkHeader,
        equals(Uint8List.fromList(<int>[0x50, 0x4b, 0x03, 0x04])),
        reason: 'Stream must begin with ZIP Local File Header (PK\\x03\\x04)',
      );
      expect(totalCompressedBytes, greaterThan(100 * 1024));
      expect(
        rssDeltaBytes,
        lessThanOrEqualTo(32 * 1024 * 1024),
        reason:
            'End-to-end Dart+Rust RSS delta ${(rssDeltaBytes / (1024 * 1024)).toStringAsFixed(2)} MiB exceeded 32 MiB budget',
      );

      // 2. Early StreamSubscription.cancel() at 50,000 rows deterministically calls aifina_rs_xlsx_abort!
      final abortsBefore = xlsxAbortCount;
      final cancelController = StreamController<XlsxRowBatch>();
      var sentRows = 0;
      late final StreamSubscription<Uint8List> sub;
      final cancelledCompleter = Completer<void>();

      sub = ffi.streamXlsxZip64(spec, cancelController.stream).listen((_) {
        if (sentRows >= 50000 && !cancelledCompleter.isCompleted) {
          cancelledCompleter.complete();
        }
      });

      for (var b = 0; b < 50; b++) {
        sentRows += 1000;
        cancelController.add(
          XlsxRowBatch(ndjsonBytes: oneThousandRowsBytes, rowCount: 1000),
        );
        await Future<void>.delayed(Duration.zero);
      }

      await cancelledCompleter.future.timeout(const Duration(seconds: 10));
      await sub.cancel();
      await cancelController.close();

      expect(
        xlsxAbortCount,
        equals(abortsBefore + 1),
        reason: 'Early cancel at 50,000 rows must deterministically invoke aifina_rs_xlsx_abort',
      );
    },
    timeout: const Timeout(Duration(minutes: 2)),
  );

  test(
    'Mandatory --release FFI fault-injection panic returns status 255 and Dart VM survives',
    () async {
      final panicStatus = await ffi.triggerFaultInjectionPanic();
      expect(
        panicStatus,
        equals(AifinaRsStatus.errPanicCaught),
        reason: 'catch_unwind in --release (panic=unwind) MUST return 255',
      );

      // Immediately execute a normal FFI call proving Dart VM + Rust allocator survived cleanly!
      final postPanicRes = await ffi.runWasmHook(
        WasmHookInvocation(
          wasmModuleBytes: _buildPureReturn42Wasm(),
          hookFunctionName: 'contribute_posting',
          prefetchSnapshotJcs: '{"after_panic":true}',
        ),
      );
      expect(postPanicRes.isOk, isTrue);
      expect(postPanicRes.getOrThrow().resultJcs, contains('"return_code":42'));
    },
  );
}
