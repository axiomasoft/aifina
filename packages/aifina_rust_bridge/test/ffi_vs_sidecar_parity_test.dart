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

import '../hook/build.dart' as build_hook;

// Deterministic real GOST R 34.10-2012 / Streebog-256 cryptographic fixtures (M8),
// verified `.afmig/1` migration container (M11), and ZSTD Parquet dataset (M7).
const String _fixtureCaCertHex =
    '308201923082013fa003020102020101300a06082a85030701010302303f31233021060355'
    '04030c1a4d696e74636966727920464e53205465737420526f6f742043413118301606052a'
    '850364010c0d313034373730323032363730313022180f3230323331313134323231333230'
    '5a180f32303333303531383033333332305a303f3123302106035504030c1a4d696e746369'
    '66727920464e53205465737420526f6f742043413118301606052a850364010c0d31303437'
    '373032303236373031305e301706082a85030701010101300b06092a850307010201010103'
    '430004406fd0909edd2d848d9c03ad64933b463de0db9efd7a4962f9b7c24910b6033fd683'
    '52d34c2f4741169e613af4af4a71289e1f802cdccf69ea4e7eacea40a1bf57a3233021300f'
    '0603551d130101ff040530030101ff300e0603551d0f0101ff040403020106300a06082a85'
    '03070101030203410014523c51af3e13fd61b8c1d93f19da736470b1fc39ffaed3ab7bcad2'
    '85c6b7b701b86a5aaa083315a4a11b6b4668ba6fbcce906aacf58421937dee924505a147';

const String _fixtureCadesContentHex =
    '3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f7773'
    '2d31323531223f3e3cd4e0e9eb3e3cc4eeeaf3ece5edf23ed3cfc420b934323c2fc4eeeaf3'
    'ece5edf23e3c2fd4e0e9eb3e';

const String _fixtureCadesBesHex =
    '3082035d06092a864886f70d010702a082034e3082034a020101310c300a06082a85030701'
    '010202300b06092a864886f70d010701a08201e9308201e530820192a00302010202020222'
    '300a06082a85030701010302303f3123302106035504030c1a4d696e74636966727920464e'
    '53205465737420526f6f742043413118301606052a850364010c0d31303437373032303236'
    '3730313022180f32303233313131343232313332305a180f32303330303331373137343634'
    '305a308196312f302d06035504030c26d098d0b2d0b0d0bdd0bed0b220d098d0b2d0b0d0bd'
    '20d098d0b2d0b0d0bdd0bed0b2d0b8d1873115301306052a850364040c0a37373037303833'
    '383933311a301806082a850303810301010c0c373730373132333435363738311830160605'
    '2a850364010c0d313032373730303133323139353116301406052a850364030c0b31313232'
    '33333434353935305e301706082a85030701010101300b06092a8503070102010101034300'
    '04405aa4556e50a84fd5f37cad930a33774f18c28660c81d43b77ae429168a117a85d060ed'
    'bc2b953241ccdb4c722ae2d95dca4e427c6c539371a49e34b14ed576faa31d301b30090603'
    '551d1304023000300e0603551d0f0101ff0404030206c0300a06082a850307010103020341'
    '000a2f70b703f94dcd99a8f4f5beb59ff4de1c02679f02504a3abf7caec30158ff13306acf'
    'f739b5e2c6bbad4af642d758e8ce3432260c6e12089f872267cf264f3182013b3082013702'
    '01013045303f3123302106035504030c1a4d696e74636966727920464e5320546573742052'
    '6f6f742043413118301606052a850364010c0d313034373730323032363730310202022230'
    '0a06082a85030701010202a08190301806092a864886f70d010903310b06092a864886f70d'
    '010701302f06092a864886f70d01090431220420b70d3d744acd0a80cddf12f76598c71909'
    'aa0dbc8eb310a4927492d74bc01da73043060b2a864886f70d010910022f31343032303030'
    '2e300a06082a850307010102020420c092e3e33fb71dbe9c032640eb72a13c850bddf2cfab'
    'd602ccc17a2951a48473300a06082a85030701010302044032a3f9d3bf1ed84135d8774b26'
    '72964c13c350093ece6ecc11e6c486bef9b9051acd2e396b27eb8e66eaae52976d28590e98'
    'eaa081f14eca36027a20a62b09dc';

const String _fixtureCadesSigTspHex =
    '3082030c06092a864886f70d010702a08202fd308202f9020103310c300a06082a85030701'
    '0102023064060b2a864886f70d0109100104a0550453305102010106072a85030701000230'
    '2e300a06082a8503070101020204204436a3fea99d2b65a514910358af03738a2affc3709b'
    '4e108232ddb4ac409c17020203e9180f32303236303333313233333332305aa08201863082'
    '01823082012fa003020102020130300a06082a85030701010302303f312330210603550403'
    '0c1a4d696e74636966727920464e53205465737420526f6f742043413118301606052a8503'
    '64010c0d313034373730323032363730313022180f32303233313131343232313332305a18'
    '0f32303331313031373130343030305a301d311b301906035504030c124163637265646974'
    '656420464e5320545341305e301706082a85030701010101300b06092a8503070102010101'
    '03430004400e975dd45c97f66fb289d2e47d49e0e43d55f923403cccc67a6c0ad2ae7941c0'
    '1baeb19b43b1c05dca3423f8cf298dc6b57a6bd482fa1149343d94a1962d3909a335303330'
    '090603551d1304023000300e0603551d0f0101ff0404030206c030160603551d250101ff04'
    '0c300a06082b06010505070308300a06082a850307010103020341002f77c0120116311f8e'
    '72e8811c2a45922c1ece2c5d1a3a8b77ae483f45d38b622136d0422a6d8e9644651b54437c'
    '60ec6c21735479e0af7ef34a8068c691695d3181f53081f20201013044303f312330210603'
    '5504030c1a4d696e74636966727920464e53205465737420526f6f74204341311830160605'
    '2a850364010c0d31303437373032303236373031020130300a06082a85030701010202a04d'
    '301a06092a864886f70d010903310d060b2a864886f70d0109100104302f06092a864886f7'
    '0d01090431220420d62a92ae383ae2e1395a2b8074f99597f6b583715c0353a43566ddfbd5'
    '2116d9300a06082a8503070101030204400df78b77e17ea050cd6865ed40e58856932a1457'
    '87644d333a50a72eb169a1f716bc47aa3784a35a495c799d8fb70786ad52747f3d94cfc121'
    '9d5a9e7e3f9123';

const String _fixtureCadesOcspHex =
    '308202c30a0100a08202bc308202b806092b0601050507300101048202a9308202a53081bd'
    'a12a30283126302406035504030c1d4163637265646974656420464e53204f435350205265'
    '73706f6e646572180f32303236303333313233333332305a307e307c3054300a06082a8503'
    '070101020204200ecc5ac221e5296bb35f653700dd62f1b0a665305b1a0dc6b90c0b578efe'
    'ed68042027a3a4909e7a0f4029804d59a4075eb92cbee9da1afbba4cc222e5c4c80b4ccf02'
    '0202228000180f32303236303333313232333332305aa011180f3230323630343031323333'
    '3332305a300a06082a850307010103020341001fab18edad679161afa9289f3c5d719a59ea'
    '0bf094d7726fa4fefeb5bc178d183d67774fb30961a5122734daa979351678dffbf118cffb'
    '81f246077f72277713a08201923082018e3082018a30820137a003020102020131300a0608'
    '2a85030701010302303f3123302106035504030c1a4d696e74636966727920464e53205465'
    '737420526f6f742043413118301606052a850364010c0d3130343737303230323637303130'
    '22180f32303233313131343232313332305a180f32303331313031373130343030305a3028'
    '3126302406035504030c1d4163637265646974656420464e53204f43535020526573706f6e'
    '646572305e301706082a85030701010101300b06092a85030701020101010343000440ff64'
    '246689d21455fdbe7d8c8780d850ded01f988c919b94ebca994f2088d0153eeb0634c127f2'
    '8ae9054ad8923abd115ab0c8b3d6bfc3b4b96c6f58a55338a2a332303030090603551d1304'
    '023000300e0603551d0f0101ff04040302078030130603551d25040c300a06082b06010505'
    '070309300a06082a850307010103020341000914177304b6d8c068722ceb8a6996f4aab6ce'
    'fbec790ce3335df465aae787f220cfa3b89a7bb31c105134d7c0aaf98cea49b79638fb3f33'
    '3552c5da78c3e20c';

const String _fixtureCadesEscTspHex =
    '3082030c06092a864886f70d010702a08202fd308202f9020103310c300a06082a85030701'
    '0102023064060b2a864886f70d0109100104a0550453305102010106072a85030701000230'
    '2e300a06082a8503070101020204203ebdc26da04f460d75ebd58fc5def4c26df4c02afa0c'
    '1e22f9a377222f495a87020203ea180f32303236303333313233333332355aa08201863082'
    '01823082012fa003020102020130300a06082a85030701010302303f312330210603550403'
    '0c1a4d696e74636966727920464e53205465737420526f6f742043413118301606052a8503'
    '64010c0d313034373730323032363730313022180f32303233313131343232313332305a18'
    '0f32303331313031373130343030305a301d311b301906035504030c124163637265646974'
    '656420464e5320545341305e301706082a85030701010101300b06092a8503070102010101'
    '03430004400e975dd45c97f66fb289d2e47d49e0e43d55f923403cccc67a6c0ad2ae7941c0'
    '1baeb19b43b1c05dca3423f8cf298dc6b57a6bd482fa1149343d94a1962d3909a335303330'
    '090603551d1304023000300e0603551d0f0101ff0404030206c030160603551d250101ff04'
    '0c300a06082b06010505070308300a06082a850307010103020341002f77c0120116311f8e'
    '72e8811c2a45922c1ece2c5d1a3a8b77ae483f45d38b622136d0422a6d8e9644651b54437c'
    '60ec6c21735479e0af7ef34a8068c691695d3181f53081f20201013044303f312330210603'
    '5504030c1a4d696e74636966727920464e53205465737420526f6f74204341311830160605'
    '2a850364010c0d31303437373032303236373031020130300a06082a85030701010202a04d'
    '301a06092a864886f70d010903310d060b2a864886f70d0109100104302f06092a864886f7'
    '0d01090431220420fd0671665010e919e6f40fc757bc9fb653f0beb38348094a1162479885'
    '4938f2300a06082a850307010103020440099c13efa4b188ccbbdfbfd124f58f563e46601a'
    '7617c2af314880d56ec3291d22599ff7724694c2f8d1d1cf6aea731743c7dd14f3f1f380ed'
    '274097b21c349b';

const String _fixtureMchdXmlHex =
    '3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f'
    '3e0a3cd094d0bed0b2d0b5d180d0b5d0bdd0bdd0bed181d182d18c20d092d0b5d180d181d0'
    'a4d0bed180d0bc3d22303033223e0a20203cd094d0bed0bad183d0bcd0b5d0bdd18220d09d'
    'd0bed0bcd094d0bed0b2d0b5d1803d2235353065383430302d653239622d343164342d6137'
    '31362d3434363635353434303030302220d094d0b0d182d0b0d092d18bd0b4d094d0bed0b2'
    'd0b5d1803d22323032362d30332d30315430303a30303a30305a2220d0a1d180d0bed0bad0'
    '94d0b5d0b9d181d1823d22323032362d31322d33315432333a35393a35395a2220d09fd180'
    'd09fd0b5d180d0b5d0b4d0bed0b23d22302220d09fd180d0b0d0b2d0bed09fd0b5d180d0b5'
    'd0b4d0bed0b23d2231223e0a202020203cd0a1d0b2d0b5d0b4d094d0bed0b2d0b5d18020d0'
    '98d09dd09dd0aed09b3d22373730373038333839332220d09ed093d0a0d09d3d2231303237'
    '373030313332313935222f3e0a202020203cd0a1d0b2d0b5d0b4d0a3d0bfd09fd180d0b5d0'
    'b420d098d09dd09dd0a4d09b3d223737303731323334353637382220d0a1d09dd098d09bd0'
    'a13d223131322d3233332d343435203935222f3e0a202020203cd0a1d0b2d0b5d0b4d09fd0'
    'bed0bbd0bd20d09ad0bed0b4d09fd0bed0bbd0bd3d2230332220d09cd0b0d0bad181d0a1d1'
    '83d0bcd0bcd09ad0bed0bf3d22313030303030303030222f3e0a20203c2fd094d0bed0bad1'
    '83d0bcd0b5d0bdd1823e0a3c2fd094d0bed0b2d0b5d180d0b5d0bdd0bdd0bed181d182d18c3e';

const String _fixtureMchdSigHex =
    '3082032406092a864886f70d010702a082031530820311020101310c300a06082a85030701'
    '010202300b06092a864886f70d010701a08201b0308201ac30820159a00302010202020233'
    '300a06082a85030701010302303f3123302106035504030c1a4d696e74636966727920464e'
    '53205465737420526f6f742043413118301606052a850364010c0d31303437373032303236'
    '3730313022180f32303233313131343232313332305a180f32303330303331373137343634'
    '305a305e312b302906035504030c22d094d0b8d180d0b5d0bad182d0bed18020d09ed09ed0'
    '9e20d090d0bbd18cd184d0b03115301306052a850364040c0a373730373038333839333118'
    '301606052a850364010c0d31303237373030313332313935305e301706082a850307010101'
    '01300b06092a85030701020101010343000440d97ea5d0948bb30719050127b5b1a722200b'
    '8a443e922a6a48ced0d4673acb5267ccc5f8dd205a8623e146526839590504e676f178d811'
    '287e02d02df85bde70a31d301b30090603551d1304023000300e0603551d0f0101ff040403'
    '0206c0300a06082a8503070101030203410039e36555cca6dc31549f96211c92b75d52fcf5'
    '3838a9ec1e2e792bf504dc31681d2989e51bd7aae84d038b1cb79a74fbdff899bd2068de89'
    'fccfb77ac71cb8b93182013b308201370201013045303f3123302106035504030c1a4d696e'
    '74636966727920464e53205465737420526f6f742043413118301606052a850364010c0d31'
    '30343737303230323637303102020233300a06082a85030701010202a08190301806092a86'
    '4886f70d010903310b06092a864886f70d010701302f06092a864886f70d01090431220420'
    '5095440ac6af1633c905f7fc20a51049500deaba56926ba77085e74a9ec667403043060b2a'
    '864886f70d010910022f313430323030302e300a06082a8503070101020204204709a4323a'
    'fb1f2730f8b6d9b19c111b87c61d7f1e526ca1471a0d996a4e851c300a06082a8503070101'
    '030204403a0390ac8b47b3192943a3abcbc8a568d90d61766f62864fb31af899febb38fd27'
    '8a43b4d59285b8aef7279df9ce097f4c0f65cfd4877b0ce92cacab8164b343';

const String _fixtureAfmigHex =
    '504b0304140000000800000021003d8005c3ab000000d60000000d0000006d616e69666573'
    '742e6a736f6e15ce5d8ec2201805d0bddc6752a15310d88a31e4e3cf566d69003b9918f73e'
    '7105e7bcb15378d02db95cea4a1d1694d7e576126068614e2bb923d5b6940d1662e0030743'
    '5e9ea9c15edea01ae6e5486ea73ec32252a71317aeb463b8b7b23dc150cbaf0be5b575d891'
    'a1cd344af565488aa883ce2293d05c663f2993ce93c952f0c875544146a13c911af98f3289'
    '4436914fe76934de9307c36b0b65dd6b6a2d45e7fffaf7a4f9e7faf907504b030414000000'
    '080000002100d943b501340000005000000011000000646174612f30315f6f73762e6a736f'
    '6e6cab564a4c4ece2fcd2b51b252323554d2514a494dca2c89cfcdcccb2f52b2323500815a'
    'ae6a245566067a062085c945a929982a01504b01021403140000000800000021003d8005c3'
    'ab000000d60000000d0000000000000000000000a481000000006d616e69666573742e6a73'
    '6f6e504b0102140314000000080000002100d943b501340000005000000011000000000000'
    '0000000000a481d6000000646174612f30315f6f73762e6a736f6e6c504b05060000000002'
    '0002007a000000390100000000';

const String _fixtureParquetHex =
    '504152311504151e15304c1504150012000028b52ffd005879000002000000353105000000'
    '36302e30311500150615182c15061510150615061c3600280536302e303118023531111100'
    '000028b52ffd00581900000103041504153015424c1506150012000028b52ffd0058c10000'
    'a08601000000000050c3000000000000400d03000000000015001508151a2c150615101506'
    '15061c36002808400d030000000000180850c3000000000000111100000028b52ffd005821'
    '000002032400191102191802353119180536302e303115021916000019110219180850c300'
    '0000000000191808400d030000000000150219160000191c1654155c16000019161200191c'
    '168e021570160000001502193c480c6172726f775f736368656d61150400150c2500180761'
    '63636f756e7425004c1c00000015042500180b64656269745f6d696e6f72001606191c192c'
    '26001c150c19350006101918076163636f756e74150c160616840116a801265426081c3600'
    '280536302e3031180235311111004c1612000016e803151a16fe02152c0026001c15041935'
    '00061019180b64656269745f6d696e6f72150c160616aa0116ce01268e0226b0011c180840'
    '0d030000000000180850c300000000000016002808400d030000000000180850c300000000'
    '000011110000168204151616aa03153e0016ae021606260816f602140000191c180c415252'
    '4f573a736368656d6118f8012f2f2f2f2f37414141414151414141414141414b4141774143'
    '67414a41415141436741414142414141414141415151414341414941414141424141494141'
    '41414241414141414941414142554141414142414141414d542f2f2f385941414141494141'
    '414141414141414963414141414341414d4141514143774149414141415141414141414141'
    '4141454141414141437741414147526c596d6c3058323170626d3979414241414641415141'
    '41414144774145414141414341415141414141474141414141774141414141414141464541'
    '414141414141414141454141514142414141414163414141426859324e766457353041413d'
    '3d001819706172717565742d72732076657273696f6e2035342e332e31192c1c00001c0000'
    '002302000050415231';

/// Builds a pure deterministic WASM module `(func (export "contribute_posting") (result i32) i32.const 42)`.
Uint8List _buildPureReturn42Wasm() => Uint8List.fromList(<int>[
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
  0x03, 0x02, 0x01, 0x00,
  0x07, 0x16, 0x01, 0x12,
  ...utf8.encode('contribute_posting'),
  0x00, 0x00,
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

RustComputeAdapterConfig _buildTestAdapterConfig() {
  final caCert = decodeHex(_fixtureCaCertHex);
  return RustComputeAdapterConfig(
    typstTemplateCache: const <String, TypstTemplateEntry>{
      'osv_form_v1': TypstTemplateEntry(
        mainTyp:
            '#set page(paper: "a4", margin: 18mm)\n'
            '#set text(font: "Liberation Sans", size: 10pt)\n'
            '= Trial Balance OSV Form v1\n'
            '#for (k, v) in sys.inputs.pairs() [ *#k*: #v \\\n ]\n',
      ),
      'upd_503_v1': TypstTemplateEntry(
        mainTyp:
            '#set page(paper: "a4", margin: 12mm)\n'
            '#set text(font: "Liberation Sans", size: 9pt)\n'
            '= Statutory UPD 5.03 Universal Transfer Document\n'
            'Line 5b Advance Invoice Reference Enabled.\n'
            '#for (k, v) in sys.inputs.pairs() [ #k = #v \\\n ]\n',
      ),
    },
    cryptoConfig: RustComputeCryptoConfig(
      trustedRootsDer: <Uint8List>[caCert],
      chainCertsDer: <Uint8List>[caCert],
      defaultSignedContentBytes: decodeHex(_fixtureCadesContentHex),
      defaultEscTspDer: decodeHex(_fixtureCadesEscTspHex),
      defaultSignerInnFl: '770712345678',
      defaultSignerSnils: '11223344595',
      defaultRequiredAuthorityCode: '03',
      defaultTPrecheckUtcIso: '2026-04-01T10:00:00Z',
    ),
  );
}

void main() {
  late Process sidecarProc;
  late Directory tmpDir;
  late String repoRoot;
  late SidecarRustComputeAdapter sidecar;
  late FfiRustComputeAdapter ffi;
  var xlsxAbortCount = 0;

  setUpAll(() async {
    repoRoot = _locateRepoRoot();
    final sidecarBin = await _ensureSidecarBinary(repoRoot);
    tmpDir = await Directory.systemTemp.createTemp('aifina_p14_parity_');

    final SidecarTransport transport;
    final List<String> args;
    if (Platform.isWindows) {
      const testToken = 'aifina-parity-test-secret-token';
      args = <String>['--bind', '127.0.0.1:0', '--auth-token', testToken];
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
        bearerToken: testToken,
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

    final adapterConfig = _buildTestAdapterConfig();
    sidecar = SidecarRustComputeAdapter(
      transport: transport,
      config: adapterConfig,
    );
    ffi = FfiRustComputeAdapter(
      config: adapterConfig,
      maxWorkers: 2,
      onXlsxAbort: () {
        xlsxAbortCount += 1;
      },
    );
  });

  tearDownAll(() async {
    await ffi.dispose();
    sidecar.close(force: true);
    sidecarProc.kill();
    await sidecarProc.exitCode;
    if (tmpDir.existsSync()) {
      await tmpDir.delete(recursive: true);
    }
  });

  test('Sidecar /readyz exposes healthy 3-OS Sandbox Matrix and active bwrap mode (B1)', () async {
    final readyz = await sidecar.checkReadyz();
    expect(readyz['ready'], isTrue);
    expect(readyz['wasm_sandbox_ok'], isTrue);
    expect(readyz['native_worker_probe_ok'], isTrue);
    if (Platform.isLinux) {
      expect(readyz['bwrap_probe_ok'], isTrue);
      expect(readyz['active_parser_sandbox_mode'], equals('linux-bwrap'));
    }
    final matrix = readyz['sandbox_matrix']! as Map<String, Object?>;
    expect(matrix['third_party_wasm'], isA<String>());
    expect(matrix['linux_bwrap_mandatory_args'], contains('--unshare-net'));
    expect(matrix['linux_bwrap_mandatory_args'], contains('/run'));
    final winWorker = matrix['windows_native_worker']! as Map<String, Object?>;
    expect(winWorker['implemented'], isFalse);
    expect(winWorker['enforcement_status'], equals('fail_closed_unimplemented'));
  });

  test(
    'FFI === Sidecar byte-for-byte parity across all 9 operations (positive & negative)',
    () async {
      // 1. renderTypstPdfA (M10: real distinct .atcp templates + fail-closed missing template!)
      const osvReq = TypstRenderRequest(
        templateId: 'osv_form_v1',
        payloadJcs: '{"company":"OOO Alpha","period":"2026-Q1","total_minor":125000}',
      );
      const updReq = TypstRenderRequest(
        templateId: 'upd_503_v1',
        payloadJcs: '{"company":"OOO Alpha","period":"2026-Q1","total_minor":125000}',
      );
      final ffiOsvPdf = (await ffi.renderTypstPdfA(osvReq)).getOrThrow();
      final sidecarOsvPdf = (await sidecar.renderTypstPdfA(osvReq)).getOrThrow();
      final ffiUpdPdf = (await ffi.renderTypstPdfA(updReq)).getOrThrow();
      final sidecarUpdPdf = (await sidecar.renderTypstPdfA(updReq)).getOrThrow();

      expect(ffiOsvPdf.pdfBytes, equals(sidecarOsvPdf.pdfBytes));
      expect(ffiUpdPdf.pdfBytes, equals(sidecarUpdPdf.pdfBytes));
      expect(
        ffiOsvPdf.pdfBytes,
        isNot(equals(ffiUpdPdf.pdfBytes)),
        reason: 'Distinct .atcp templates MUST render distinct PDF artifacts',
      );
      expect(sha256.convert(ffiOsvPdf.pdfBytes).toString(), equals(ffiOsvPdf.sha256Hex));

      // Unregistered templateId MUST fail closed with status 20 (never synthesize a stub!).
      const missingTplReq = TypstRenderRequest(
        templateId: 'unregistered_statutory_form_v99',
        payloadJcs: '{}',
      );
      final ffiMissErr = (await ffi.renderTypstPdfA(missingTplReq)).failureOrNull!;
      final sidecarMissErr = (await sidecar.renderTypstPdfA(missingTplReq)).failureOrNull!;
      expect(ffiMissErr.details['status_code'], equals(AifinaRsStatus.errTypstCompileFailed));
      expect(sidecarMissErr.details['status_code'], equals(AifinaRsStatus.errTypstCompileFailed));

      const badPdfReq = TypstRenderRequest(
        templateId: '@preview/evil:0.1.0',
        payloadJcs: '{}',
      );
      final ffiPdfErr = (await ffi.renderTypstPdfA(badPdfReq)).failureOrNull!;
      final sidecarPdfErr = (await sidecar.renderTypstPdfA(badPdfReq)).failureOrNull!;
      expect(ffiPdfErr.code, equals(sidecarPdfErr.code));
      expect(ffiPdfErr.details['status_code'], equals(sidecarPdfErr.details['status_code']));

      // 2. streamXlsxZip64 (M12: real streaming NDJSON -> ZIP64 parity + negative)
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
          sidecar.streamXlsxZip64(badXlsxSpec, const Stream<XlsxRowBatch>.empty()),
        );
      } on Failure catch (f) {
        sidecarXlsxErr = f;
      }
      expect(ffiXlsxErr, isNotNull);
      expect(sidecarXlsxErr, isNotNull);
      expect(ffiXlsxErr!.code, equals(sidecarXlsxErr!.code));

      // 3. parseCalamineSheet (B1: Sidecar runs inside bwrap worker!)
      final ffiCal = (await ffi.parseCalamineSheet(ffiXlsx)).getOrThrow();
      final sidecarCal = (await sidecar.parseCalamineSheet(sidecarXlsx)).getOrThrow();
      expect(ffiCal, equals(sidecarCal));
      expect(ffiCal, contains('51'));

      final corruptXlsx = Uint8List.fromList(utf8.encode('not-a-zip-file'));
      final ffiCalErr = (await ffi.parseCalamineSheet(corruptXlsx)).failureOrNull!;
      final sidecarCalErr = (await sidecar.parseCalamineSheet(corruptXlsx)).failureOrNull!;
      expect(ffiCalErr.details['status_code'], equals(sidecarCalErr.details['status_code']));

      // 4. validateXmlXsd (M9: honors explicit xsdSchemaId AND expectedEncoding!)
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
      final updXmlBytes = Uint8List.fromList(utf8.encode(validUpd503Xml));

      // 4a. Positive: matching schema + matching encoding
      final okXmlReq = XmlXsdValidationRequest(
        xmlBytes: updXmlBytes,
        xsdSchemaId: 'ON_NSCHFDOPPR@5.03',
        expectedEncoding: 'utf-8',
      );
      final ffiXml = (await ffi.validateXmlXsd(okXmlReq)).getOrThrow();
      final sidecarXml = (await sidecar.validateXmlXsd(okXmlReq)).getOrThrow();
      expect(ffiXml.valid, isTrue);
      expect(sidecarXml.valid, isTrue);
      expect(ffiXml.detectedEncoding, equals(sidecarXml.detectedEncoding));

      // 4b. Negative (M9): SAME valid XML validated against WRONG schema `NO_NDS@5.12` -> status 32!
      final wrongSchemaReq = XmlXsdValidationRequest(
        xmlBytes: updXmlBytes,
        xsdSchemaId: 'NO_NDS@5.12',
        expectedEncoding: 'utf-8',
      );
      final ffiWrongSch = (await ffi.validateXmlXsd(wrongSchemaReq)).failureOrNull!;
      final sidecarWrongSch = (await sidecar.validateXmlXsd(wrongSchemaReq)).failureOrNull!;
      expect(ffiWrongSch.details['status_code'], equals(AifinaRsStatus.errXsdSchemaViolation));
      expect(sidecarWrongSch.details['status_code'], equals(AifinaRsStatus.errXsdSchemaViolation));

      // 4c. Negative (M9): SAME UTF-8 XML validated with `expectedEncoding: 'windows-1251'` -> status 31!
      final wrongEncReq = XmlXsdValidationRequest(
        xmlBytes: updXmlBytes,
        xsdSchemaId: 'ON_NSCHFDOPPR@5.03',
        expectedEncoding: 'windows-1251',
      );
      final ffiWrongEnc = (await ffi.validateXmlXsd(wrongEncReq)).failureOrNull!;
      final sidecarWrongEnc = (await sidecar.validateXmlXsd(wrongEncReq)).failureOrNull!;
      expect(ffiWrongEnc.details['status_code'], equals(AifinaRsStatus.errXmlMalformedOrEncoding));
      expect(
        sidecarWrongEnc.details['status_code'],
        equals(AifinaRsStatus.errXmlMalformedOrEncoding),
      );

      // 4d. Negative: XXE DOCTYPE -> status 31!
      final xxeReq = XmlXsdValidationRequest(
        xmlBytes: Uint8List.fromList(utf8.encode('<?xml version="1.0"?><!DOCTYPE a><root/>')),
        xsdSchemaId: '',
        expectedEncoding: 'utf-8',
      );
      final ffiXmlErr = (await ffi.validateXmlXsd(xxeReq)).failureOrNull!;
      final sidecarXmlErr = (await sidecar.validateXmlXsd(xxeReq)).failureOrNull!;
      expect(ffiXmlErr.details['status_code'], equals(AifinaRsStatus.errXmlMalformedOrEncoding));
      expect(sidecarXmlErr.details['status_code'], equals(AifinaRsStatus.errXmlMalformedOrEncoding));

      // 5. unpack1cContainer (M11: ALL 4 formats return normalized JSON ARRAY `[...]` with len == recordCount,
      //    and EnterpriseData preserves CDATA fields verbatim!)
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
      const edXml =
          '<?xml version="1.0" encoding="UTF-8"?>\n'
          '<Message>\n'
          '  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>\n'
          '  <Body>\n'
          '    <Документ.Реализация>'
          '<Номер>120</Номер>'
          '<Сумма>61000.00</Сумма>'
          '<Комментарий><![CDATA[ООО "Альфа" & Ко <2026>]]></Комментарий>'
          '<Примечание>Начало <![CDATA[& <Середина>]]> Конец</Примечание>'
          '</Документ.Реализация>\n'
          '  </Body>\n'
          '</Message>';

      for (final req in <Unpack1cRequest>[
        Unpack1cRequest(
          format: Unpack1cFormat.clientBankExchange103,
          containerBytes: Uint8List.fromList(utf8.encode(cbText)),
        ),
        Unpack1cRequest(
          format: Unpack1cFormat.enterpriseDataXml,
          containerBytes: Uint8List.fromList(utf8.encode(edXml)),
        ),
        Unpack1cRequest(
          format: Unpack1cFormat.afmig,
          containerBytes: decodeHex(_fixtureAfmigHex),
        ),
        Unpack1cRequest(
          format: Unpack1cFormat.xlsxCalamine,
          containerBytes: ffiXlsx,
        ),
      ]) {
        final ffiBatches = await ffi.unpack1cContainer(req).toList();
        final sidecarBatches = await sidecar.unpack1cContainer(req).toList();
        expect(ffiBatches.length, equals(sidecarBatches.length));
        expect(ffiBatches.first.recordsJcs, equals(sidecarBatches.first.recordsJcs));
        expect(ffiBatches.first.recordCount, equals(sidecarBatches.first.recordCount));
        expect(ffiBatches.first.recordCount, greaterThan(0));

        // M11 contract invariant: recordsJcs MUST be a JSON array whose length equals recordCount!
        final decoded = jsonDecode(ffiBatches.first.recordsJcs);
        expect(
          decoded,
          isA<List<Object?>>(),
          reason: '${req.format} recordsJcs MUST be a JSON array of normalized records',
        );
        expect((decoded as List<Object?>).length, equals(ffiBatches.first.recordCount));
        if (req.format == Unpack1cFormat.enterpriseDataXml) {
          final firstRec = decoded.first! as Map<String, Object?>;
          final fields = firstRec['fields']! as Map<String, Object?>;
          expect(fields['Комментарий'], equals('ООО "Альфа" & Ко <2026>'));
          expect(fields['Примечание'], equals('Начало & <Середина> Конец'));
        }
      }

      // Negative unpack1c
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

      // 6. enhanceCadesXLong (M8: REAL successful GOST CAdES-X Long Type 1 via raw DER + negative!)
      final validCadesReq = CadesEnhanceRequest(
        detachedCadesBesBytes: decodeHex(_fixtureCadesBesHex),
        tspResponseBytes: decodeHex(_fixtureCadesSigTspHex),
        ocspOrCrlBytes: decodeHex(_fixtureCadesOcspHex),
      );
      final ffiCadesOk = (await ffi.enhanceCadesXLong(validCadesReq)).getOrThrow();
      final sidecarCadesOk = (await sidecar.enhanceCadesXLong(validCadesReq)).getOrThrow();
      expect(ffiCadesOk.profile, equals('CAdES-X-Long-Type-1'));
      expect(sidecarCadesOk.profile, equals('CAdES-X-Long-Type-1'));
      expect(ffiCadesOk.tspTimestampEpochSeconds, equals(1775000000));
      expect(sidecarCadesOk.tspTimestampEpochSeconds, equals(1775000000));
      expect(
        ffiCadesOk.enhancedCmsBytes,
        equals(sidecarCadesOk.enhancedCmsBytes),
        reason: 'FFI and Sidecar MUST produce byte-identical GOST CAdES-X Long DER',
      );

      final badCadesReq = CadesEnhanceRequest(
        detachedCadesBesBytes: Uint8List.fromList(<int>[0x30, 0x03, 0x01, 0x01, 0x00]),
        tspResponseBytes: Uint8List(0),
        ocspOrCrlBytes: Uint8List(0),
      );
      final ffiCadesErr = (await ffi.enhanceCadesXLong(badCadesReq)).failureOrNull!;
      final sidecarCadesErr = (await sidecar.enhanceCadesXLong(badCadesReq)).failureOrNull!;
      expect(ffiCadesErr.details['status_code'], equals(sidecarCadesErr.details['status_code']));

      // 7. validateMchd003 (M8: REAL successful 7-step GOST MChD 003 validation via raw DER + negative!)
      final validMchdReq = MchdValidationRequest(
        mchdXmlBytes: decodeHex(_fixtureMchdXmlHex),
        signatureBytes: decodeHex(_fixtureMchdSigHex),
        signingTimeEpochSeconds: 1775037605, // 2026-04-01T10:00:05Z
      );
      final ffiMchdOk = (await ffi.validateMchd003(validMchdReq)).getOrThrow();
      final sidecarMchdOk = (await sidecar.validateMchd003(validMchdReq)).getOrThrow();
      expect(ffiMchdOk.status, equals(MchdVerdictStatus.valid));
      expect(sidecarMchdOk.status, equals(MchdVerdictStatus.valid));
      expect(ffiMchdOk.mchdGuid, equals('550e8400-e29b-41d4-a716-446655440000'));
      expect(sidecarMchdOk.mchdGuid, equals(ffiMchdOk.mchdGuid));
      expect(ffiMchdOk.reasonCode, equals('OK'));
      expect(sidecarMchdOk.reasonCode, equals('OK'));

      // Negative: MChD revoked BEFORE T_sig fails with status 42 identically!
      final revokedMchdReq = MchdValidationRequest(
        mchdXmlBytes: decodeHex(_fixtureMchdXmlHex),
        signatureBytes: decodeHex(_fixtureMchdSigHex),
        signingTimeEpochSeconds: 1775037605,
        revokedEffectiveAtEpochSeconds: 1774900000,
      );
      final ffiMchdErr = (await ffi.validateMchd003(revokedMchdReq)).failureOrNull!;
      final sidecarMchdErr = (await sidecar.validateMchd003(revokedMchdReq)).failureOrNull!;
      expect(ffiMchdErr.details['status_code'], equals(AifinaRsStatus.errMchd003ValidationFailed));
      expect(
        sidecarMchdErr.details['status_code'],
        equals(AifinaRsStatus.errMchd003ValidationFailed),
      );

      // 8. runWasmHook (positive + hostile + Sidecar KillSwitch M3)
      final okWasmReq = WasmHookInvocation(
        wasmModuleBytes: _buildPureReturn42Wasm(),
        hookFunctionName: 'contribute_posting',
        prefetchSnapshotJcs: '{"doc":"INV-42"}',
      );
      final ffiWasm = (await ffi.runWasmHook(okWasmReq)).getOrThrow();
      final sidecarWasm = (await sidecar.runWasmHook(okWasmReq)).getOrThrow();
      expect(ffiWasm.resultJcs, equals(sidecarWasm.resultJcs));
      expect(ffiWasm.fuelConsumed, equals(sidecarWasm.fuelConsumed));

      // M3: BOTH FFI (via C ABI 0x0402) AND Sidecar KillSwitch engage, interrupt with status 52 INFRA_RETRYABLE, and recover!
      await sidecar.triggerWasmKillSwitch();
      final ksErr = (await sidecar.runWasmHook(okWasmReq)).failureOrNull!;
      await sidecar.resetWasmKillSwitch();
      expect(ksErr.details['status_code'], equals(AifinaRsStatus.errWasmEpochTimeout));
      expect(ksErr.details['timeout_outcome'], equals('INFRA_RETRYABLE'));
      expect((await sidecar.runWasmHook(okWasmReq)).isOk, isTrue);

      await ffi.triggerWasmKillSwitch();
      try {
        expect(await ffi.isWasmKillSwitchTriggered(), isTrue);
        final ffiKsErr = (await ffi.runWasmHook(okWasmReq)).failureOrNull!;
        expect(ffiKsErr.details['status_code'], equals(AifinaRsStatus.errWasmEpochTimeout));
        expect(ffiKsErr.details['timeout_outcome'], equals('INFRA_RETRYABLE'));
      } finally {
        await ffi.resetWasmKillSwitch();
      }
      expect(await ffi.isWasmKillSwitchTriggered(), isFalse);
      expect((await ffi.runWasmHook(okWasmReq)).isOk, isTrue);

      // M3 out-of-band test: on a 1-worker pool executing an infinite-loop WASM hook,
      // triggerWasmKillSwitch() runs out-of-band without deadlocking behind the busy worker!
      final singleWorkerFfi = FfiRustComputeAdapter(
        config: _buildTestAdapterConfig(),
        maxWorkers: 1,
      );
      try {
        final loopReq = WasmHookInvocation(
          wasmModuleBytes: _buildInfiniteLoopWasm(),
          hookFunctionName: 'contribute_posting',
          prefetchSnapshotJcs: '{}',
          fuelLimit: 10000000,
          timeoutMillis: 15,
        );
        final inFlight = singleWorkerFfi.runWasmHook(loopReq);
        await singleWorkerFfi.triggerWasmKillSwitch().timeout(const Duration(seconds: 5));
        final loopRes = await inFlight.timeout(const Duration(seconds: 5));
        await singleWorkerFfi.resetWasmKillSwitch();
        expect(
          loopRes.failureOrNull?.details['status_code'],
          anyOf(
            equals(AifinaRsStatus.errWasmEpochTimeout),
            equals(AifinaRsStatus.errWasmFuelExhausted),
          ),
        );
      } finally {
        await singleWorkerFfi.resetWasmKillSwitch();
        await singleWorkerFfi.dispose();
      }

      for (final hostile in <(Uint8List, String, int, int, int)>[
        (_buildInfiniteLoopWasm(), 'contribute_posting', 1000000, 15, AifinaRsStatus.errWasmFuelExhausted),
        (_buildInfiniteLoopWasm(), 'contribute_posting', 10000000, 1, AifinaRsStatus.errWasmEpochTimeout),
        (_buildMemoryGrow64MibWasm(), 'grow_64m', 10000000, 15, AifinaRsStatus.errWasmMemoryLimitExceeded),
        (_buildForbiddenWasiImportWasm(), 'contribute_posting', 10000000, 15, AifinaRsStatus.errWasmInvalidModule),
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
        expect(fErr.details['status_code'], equals(hostile.$5));
        expect(sErr.details['status_code'], equals(hostile.$5));
      }

      // 9. queryArrowOlap (B4: 1-kopeck distinction via RustComputePort + M7 Parquet rollup!)
      final orgId = OrgId(Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV'));
      final passReconReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs: encodeCanonicalJcs(<String, Object?>{
          'aifina_gl_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'closing_credit_minor': 500000,
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'closing_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
          'control_1c_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'closing_credit_minor': 500000,
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'closing_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
          'kind': 'mig3_gate_recon',
          'open_items_60_62': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'open_credit_minor': 500000,
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'open_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
        }),
        arrowInputStreamBytes: Uint8List(0),
      );

      final failReconReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs: encodeCanonicalJcs(<String, Object?>{
          'aifina_gl_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'closing_credit_minor': 500001, // 1 kopeck discrepancy!
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'closing_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
          'control_1c_osv': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'closing_credit_minor': 500000,
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'closing_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
          'kind': 'mig3_gate_recon',
          'open_items_60_62': <Object?>[
            <String, Object?>{
              'account': '60.01',
              'open_credit_minor': 500000,
              'subconto': 'INN:7707083893',
            },
            <String, Object?>{
              'account': '41.01',
              'open_debit_minor': 200000,
              'subconto': 'LOT-001',
            },
          ],
        }),
        arrowInputStreamBytes: Uint8List(0),
      );

      final ffiPassOlap = (await ffi.queryArrowOlap(passReconReq)).getOrThrow();
      final sidecarPassOlap = (await sidecar.queryArrowOlap(passReconReq)).getOrThrow();
      final ffiFailOlap = (await ffi.queryArrowOlap(failReconReq)).getOrThrow();
      final sidecarFailOlap = (await sidecar.queryArrowOlap(failReconReq)).getOrThrow();

      // B4: Non-empty Arrow IPC streams, FFI === Sidecar byte-for-byte, AND pass != fail!
      expect(ffiPassOlap.arrowIpcStreamBytes, isNotEmpty);
      expect(ffiFailOlap.arrowIpcStreamBytes, isNotEmpty);
      expect(ffiPassOlap.arrowIpcStreamBytes, equals(sidecarPassOlap.arrowIpcStreamBytes));
      expect(ffiFailOlap.arrowIpcStreamBytes, equals(sidecarFailOlap.arrowIpcStreamBytes));
      expect(
        ffiPassOlap.arrowIpcStreamBytes,
        isNot(equals(ffiFailOlap.arrowIpcStreamBytes)),
        reason: 'Passing vs 1-kopeck failing 3-Gate recon MUST be distinguishable through RustComputePort',
      );
      final passReport = decodeThreeGateReconReportFromArrowIpc(ffiPassOlap.arrowIpcStreamBytes);
      final failReport = decodeThreeGateReconReportFromArrowIpc(ffiFailOlap.arrowIpcStreamBytes);
      expect(passReport?['passed'], isTrue);
      expect(failReport?['passed'], isFalse);

      // M7: Parquet (ZSTD) bytes directly through RustComputePort.queryArrowOlap!
      final parquetOlapReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs:
            '{"group_by":["account"],"kind":"arrow_rollup","sum_columns":["debit_minor"]}',
        arrowInputStreamBytes: decodeHex(_fixtureParquetHex),
      );
      final ffiPq = (await ffi.queryArrowOlap(parquetOlapReq)).getOrThrow();
      final sidecarPq = (await sidecar.queryArrowOlap(parquetOlapReq)).getOrThrow();
      expect(ffiPq.rowCount, equals(2));
      expect(sidecarPq.rowCount, equals(2));
      expect(ffiPq.arrowIpcStreamBytes, equals(sidecarPq.arrowIpcStreamBytes));
      expect(ffiPq.arrowIpcStreamBytes, isNotEmpty);

      // Negative invalid Arrow IPC
      final badOlapReq = ArrowOlapQueryRequest(
        orgId: orgId,
        compiledPlanJcs: '{"group_by":[],"kind":"arrow_rollup","sum_columns":["debit_minor"]}',
        arrowInputStreamBytes: Uint8List.fromList(<int>[1, 2, 3, 4]),
      );
      final ffiOlapErr = (await ffi.queryArrowOlap(badOlapReq)).failureOrNull!;
      final sidecarOlapErr = (await sidecar.queryArrowOlap(badOlapReq)).failureOrNull!;
      expect(ffiOlapErr.details['status_code'], equals(AifinaRsStatus.errOlapQueryFailed));
      expect(sidecarOlapErr.details['status_code'], equals(AifinaRsStatus.errOlapQueryFailed));
    },
  );

  test(
    'Streaming streamXlsxZip64 200,000 rows keeps RSS <= 32 MiB, early cancel & immediate cancel leak 0 isolates (M13)',
    () async {
      const spec = XlsxStreamSpec(
        sheetName: 'LEDGER_200K',
        headers: <String>['Doc', 'Account', 'AmountMinor'],
      );

      final batchBuf = StringBuffer();
      for (var i = 0; i < 1000; i++) {
        batchBuf.writeln(
          '{"cells":[{"type":"text","value":"DOC-$i"},{"type":"text","value":"60.01"},{"type":"money_minor","minor":12345}]}',
        );
      }
      final oneThousandRowsBytes = Uint8List.fromList(utf8.encode(batchBuf.toString()));

      // 1. M13 race test: immediate listen() + immediate cancel() before any batch arrives!
      final immediateSub = ffi
          .streamXlsxZip64(spec, const Stream<XlsxRowBatch>.empty())
          .listen((_) {});
      await immediateSub.cancel();
      expect(
        ffi.workerPool.activeWorkers,
        equals(0),
        reason: 'Immediate cancel must release pooled worker with zero leaked isolates',
      );

      // 2. Stream 200,000 rows measuring Dart+Rust RSS delta <= 32 MiB.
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
      expect(firstChunkHeader, equals(Uint8List.fromList(<int>[0x50, 0x4b, 0x03, 0x04])));
      expect(totalCompressedBytes, greaterThan(100 * 1024));
      expect(rssDeltaBytes, lessThanOrEqualTo(32 * 1024 * 1024));

      // 3. Early cancel at 50,000 rows deterministically confirms native aifina_rs_xlsx_abort!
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
        cancelController.add(XlsxRowBatch(ndjsonBytes: oneThousandRowsBytes, rowCount: 1000));
        await Future<void>.delayed(Duration.zero);
      }

      await cancelledCompleter.future.timeout(const Duration(seconds: 10));
      await sub.cancel();
      await cancelController.close();

      expect(xlsxAbortCount, equals(abortsBefore + 1));
      expect(ffi.workerPool.activeWorkers, equals(0));
    },
    timeout: const Timeout(Duration(minutes: 2)),
  );

  test('Bounded FfiWorkerPool caps concurrency and queues parallel heavy requests (M18)', () async {
    final bounded = FfiRustComputeAdapter(
      config: _buildTestAdapterConfig(),
      maxWorkers: 2,
    );
    try {
      final wasmReq = WasmHookInvocation(
        wasmModuleBytes: _buildPureReturn42Wasm(),
        hookFunctionName: 'contribute_posting',
        prefetchSnapshotJcs: '{"pool_test":true}',
      );
      final futures = List<Future<Result<WasmHookOutput>>>.generate(
        12,
        (_) => bounded.runWasmHook(wasmReq),
      );
      final results = await Future.wait(futures);
      for (final r in results) {
        expect(r.isOk, isTrue);
        expect(r.getOrThrow().resultJcs, contains('"return_code":42'));
      }
      expect(bounded.workerPool.totalSpawnedWorkers, lessThanOrEqualTo(2));
      expect(bounded.workerPool.peakActiveWorkers, lessThanOrEqualTo(2));
      expect(bounded.workerPool.totalQueuedRequests, greaterThan(0));
      expect(bounded.workerPool.activeWorkers, equals(0));
    } finally {
      await bounded.dispose();
    }
  });

  test('External Dart wire seams emit strict RFC 8785 JCS canonical bytes (M16)', () async {
    // Key insertion order independence.
    final a = encodeCanonicalJcs(<String, Object?>{
      'sheet_name': 'OSV',
      'headers': <String>['A', 'B'],
      'with_subtotal_row': true,
    });
    final b = encodeCanonicalJcs(<String, Object?>{
      'with_subtotal_row': true,
      'headers': <String>['A', 'B'],
      'sheet_name': 'OSV',
    });
    expect(a, equals(b));
    expect(a, equals('{"headers":["A","B"],"sheet_name":"OSV","with_subtotal_row":true}'));

    // Spy loopback HTTP server verifying SidecarRustComputeAdapter sends canonical sorted JCS!
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    String? capturedBody;
    server.listen((HttpRequest req) async {
      capturedBody = await utf8.decoder.bind(req).join();
      req.response
        ..statusCode = HttpStatus.ok
        ..headers.set('x-aifina-status-code', '0')
        ..write('{"triggered":true}');
      await req.response.close();
    });
    final spyAdapter = SidecarRustComputeAdapter(
      transport: SidecarTransport.tcp(
        host: server.address.address,
        port: server.port,
        bearerToken: 'spy-tok',
      ),
    );
    try {
      await spyAdapter.triggerWasmKillSwitch();
      expect(capturedBody, equals('{"action":"trigger"}'));
    } finally {
      spyAdapter.close(force: true);
      await server.close(force: true);
    }
  });

  test('Native Assets hook/build.dart tracks Cargo.lock, dependent crates, WIT, and prebuilt override (M15)', () {
    final rustWorkspaceDir = Directory(p.join(repoRoot, 'crates', 'aifina-rs'));
    final fakePrebuilt = p.join(tmpDir.path, 'custom_libaifina_ffi.so');
    final deps = build_hook
        .collectRustBuildDependencies(
          rustWorkspaceDir,
          prebuiltOverridePath: fakePrebuilt,
        )
        .map((u) => u.toFilePath())
        .toSet();

    expect(deps, contains(p.join(rustWorkspaceDir.path, 'Cargo.toml')));
    expect(deps, contains(p.join(rustWorkspaceDir.path, 'Cargo.lock')));
    expect(
      deps,
      contains(
        p.join(rustWorkspaceDir.path, 'crates', 'aifina-wasm-host', 'src', 'sandbox.rs'),
      ),
    );
    expect(
      deps,
      contains(
        p.join(rustWorkspaceDir.path, 'crates', 'aifina-wasm-host', 'wit', 'hooks.wit'),
      ),
    );
    expect(
      deps,
      contains(
        p.join(rustWorkspaceDir.path, 'crates', 'aifina-olap', 'src', 'arrow_rollup.rs'),
      ),
    );
    expect(
      deps,
      contains(
        p.join(rustWorkspaceDir.path, 'crates', 'aifina-ffi', 'include', 'aifina_rs_ffi.h'),
      ),
    );
    expect(deps, contains(File(fakePrebuilt).absolute.path));
  });

  test(
    'Large Typst template with >128 KiB virtual file and >64 KiB inputs_jcs succeeds identically on FFI and Sidecar (#6)',
    () async {
      final largeVfile = Uint8List.fromList(List<int>.filled(128 * 1024, 0x41));
      final largeConfig = RustComputeAdapterConfig(
        typstTemplateCache: <String, TypstTemplateEntry>{
          'large_attachment_v1': TypstTemplateEntry(
            mainTyp:
                '#set page(paper: "a4", margin: 15mm)\n'
                '= Large Framed Typst Template\n'
                'Payload length verified in body.\n',
            virtualFiles: <String, Uint8List>{
              'assets/large_payload.bin': largeVfile,
            },
          ),
        },
      );
      final largeFfi = FfiRustComputeAdapter(
        config: largeConfig,
        workerPool: ffi.workerPool,
      );
      final largeSidecar = SidecarRustComputeAdapter(
        transport: sidecar.transport,
        config: largeConfig,
      );
      try {
        final largePayloadJcs = encodeCanonicalJcs(<String, Object?>{
          'large_field': 'B' * (64 * 1024),
        });
        final req = TypstRenderRequest(
          templateId: 'large_attachment_v1',
          payloadJcs: largePayloadJcs,
        );
        final ffiRes = (await largeFfi.renderTypstPdfA(req)).getOrThrow();
        final sidecarRes = (await largeSidecar.renderTypstPdfA(req)).getOrThrow();
        expect(ffiRes.pdfBytes, isNotEmpty);
        expect(ffiRes.pdfBytes, equals(sidecarRes.pdfBytes));
      } finally {
        largeSidecar.close(force: true);
      }
    },
  );

  test(
    'FFI XLSX stream never deadlocks on lease() failure or source stream error (#8), and Sidecar XLSX cancel during postUrl leaks 0 listeners (#9)',
    () async {
      const spec = XlsxStreamSpec(
        sheetName: 'DEADLOCK_TEST',
        headers: <String>['ColA'],
      );

      // #8a: Disposed FfiWorkerPool throws StateError from lease(); consumer MUST receive error immediately (no deadlock!).
      final disposedAdapter = FfiRustComputeAdapter(maxWorkers: 1);
      await disposedAdapter.dispose();
      await expectLater(
        _collectStream(
          disposedAdapter.streamXlsxZip64(spec, const Stream<XlsxRowBatch>.empty()),
        ).timeout(const Duration(seconds: 5)),
        throwsA(isA<StateError>()),
      );

      // #8b: Source rows stream emitting an error MUST abort native handle, release worker, and deliver error without hanging.
      final errController = StreamController<XlsxRowBatch>();
      final errFuture = _collectStream(
        ffi.streamXlsxZip64(spec, errController.stream),
      ).timeout(const Duration(seconds: 5));
      errController.addError(StateError('upstream-rows-boom'));
      await errController.close();
      await expectLater(errFuture, throwsA(isA<StateError>()));
      expect(ffi.workerPool.activeWorkers, equals(0));

      // #9: Cancelling Sidecar streamXlsxZip64 while postUrl is still opening MUST NOT subscribe to long-lived rows!
      final spyServer = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      final acceptedSockets = <Socket>[];
      final serverSub = spyServer.listen((Socket s) {
        acceptedSockets.add(s);
      });
      final spySidecar = SidecarRustComputeAdapter(
        transport: SidecarTransport.tcp(
          host: spyServer.address.address,
          port: spyServer.port,
          bearerToken: 'cancel-race-tok',
        ),
      );
      final longLivedRows = StreamController<XlsxRowBatch>();
      try {
        final sub = spySidecar
            .streamXlsxZip64(spec, longLivedRows.stream)
            .listen((_) {});
        // Cancel IMMEDIATELY while postUrl() is still opening the TCP socket!
        await sub.cancel().timeout(const Duration(seconds: 5));
        // Give the event loop time for any leaked postUrl continuation to run.
        await Future<void>.delayed(const Duration(milliseconds: 100));
        expect(
          longLivedRows.hasListener,
          isFalse,
          reason: 'Cancelled sidecar XLSX stream MUST NEVER subscribe to long-lived rows after postUrl settles',
        );
      } finally {
        // Single-subscription StreamController that was never listened to does not complete
        // `close()` until listened, so fire-and-forget close cleanly.
        unawaited(longLivedRows.close());
        spySidecar.close(force: true);
        for (final s in acceptedSockets) {
          s.destroy();
        }
        await serverSub.cancel();
        await spyServer.close();
      }
    },
  );

  test(
    'Mandatory --release FFI fault-injection panic returns status 255 and Dart VM survives',
    () async {
      final panicStatus = await ffi.triggerFaultInjectionPanic();
      expect(panicStatus, equals(AifinaRsStatus.errPanicCaught));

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
