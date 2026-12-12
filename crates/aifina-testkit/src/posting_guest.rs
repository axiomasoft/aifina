//! Canonical ABI posting component shared by host and storage tests.
use aifina_core::PrefixedUlid;
use enc::{
    Instruction::*,
    ValType::{I32, I64},
};
use wasm_encoder as enc;

// Canonical ABI guest: before-post checks the exact full-width total. On
// mismatch it returns the document id as its hint. On-post returns two lines.
/// Encode the posting component that expects `total` in `currency`.
pub fn guest(total: i64, currency: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    metered_guest(total, currency, 1, &[])
}

/// Sign fixture bytes with a test-only guest publisher key.
pub fn sign_guest(message: &[u8]) -> ([u8; 32], Vec<u8>) {
    use ed25519_dalek::{Signer, SigningKey};
    let key = SigningKey::from_bytes(&[47; 32]);
    (
        key.verifying_key().to_bytes(),
        key.sign(message).to_bytes().to_vec(),
    )
}

/// Insert a metering workload before the same canonical on-post result.
pub fn metered_guest(
    total: i64,
    currency: &str,
    maximum_pages: u64,
    workload: &[enc::Instruction<'_>],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let accounts = [
        "acc_01J00000000000000000000051",
        "acc_01J00000000000000000000062",
    ];
    let mut module = enc::Module::new();
    let mut types = enc::TypeSection::new();
    types.ty().function([I32, I32, I64, I32, I32], [I32]);
    types.ty().function([I32; 4], [I32]);
    module.section(&types);
    let mut funcs = enc::FunctionSection::new();
    module.section(funcs.function(0).function(0).function(1));
    let mut memories = enc::MemorySection::new();
    module.section(memories.memory(enc::MemoryType {
        minimum: 1,
        maximum: Some(maximum_pages),
        memory64: false,
        shared: false,
        page_size_log2: None,
    }));
    let mut exports = enc::ExportSection::new();
    exports.export("memory", enc::ExportKind::Memory, 0);
    for (i, name) in ["before-post", "on-post", "cabi_realloc"]
        .into_iter()
        .enumerate()
    {
        exports.export(name, enc::ExportKind::Func, i as u32);
    }
    module.section(&exports);
    let slot = |offset| enc::MemArg {
        offset,
        align: 2,
        memory_index: 0,
    };
    let function = |ops: &[enc::Instruction<'_>]| {
        let mut f = enc::Function::new([]);
        for op in ops {
            f.instruction(op);
        }
        f
    };
    let mut code = enc::CodeSection::new();
    code.function(&function(&[
        I32Const(0),
        LocalGet(2),
        I64Const(total),
        I64Ne,
        I32Store(slot(0)),
        I32Const(0),
        LocalGet(0),
        I32Store(slot(4)),
        I32Const(0),
        LocalGet(1),
        I32Store(slot(8)),
        I32Const(0),
        End,
    ]));
    let mut post = function(workload);
    code.function(post.instruction(&I32Const(16)).instruction(&End));
    // These are the only two input strings. Use disjoint slots for their lengths.
    code.function(&function(&[
        I32Const(512),
        I32Const(576),
        LocalGet(3),
        I32Const(3),
        I32Eq,
        Select,
        End,
    ]));
    module.section(&code);
    let mut data = enc::DataSection::new();
    // ok(result) at 16 -> list(ptr=32,len=2). Each posting-line occupies 48 bytes.
    let mut records = vec![0_u8; 128];
    records[20..24].copy_from_slice(&32_u32.to_le_bytes());
    records[24..28].copy_from_slice(&2_u32.to_le_bytes());
    for (index, (debit, credit)) in [(17_i64, 0_i64), (0, 17)].into_iter().enumerate() {
        let start = 32 + index * 48;
        let name = PrefixedUlid::from_parts("jln", 0, 0, index as u64)?;
        let account = accounts[index];
        for (field, offset, s) in [
            (0, 160 + index * 64, name.as_str()),
            (8, 192 + index * 64, account),
            (24, 320, currency),
            (40, 320, currency),
        ] {
            data.active(0, &enc::ConstExpr::i32_const(offset as i32), s.bytes());
            let p = start + field;
            records[p..p + 4].copy_from_slice(&(offset as u32).to_le_bytes());
            records[p + 4..p + 8].copy_from_slice(&(s.len() as u32).to_le_bytes());
        }
        records[start + 16..start + 24].copy_from_slice(&debit.to_le_bytes());
        records[start + 32..start + 40].copy_from_slice(&credit.to_le_bytes());
    }
    data.active(0, &enc::ConstExpr::i32_const(0), records);
    module.section(&data);
    let mut core = module.finish();
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve.push_source(
        "aifina-docs.wit",
        include_str!("../../../contracts/wit/aifina-docs.wit"),
    )?;
    let world = resolve.select_world(&[pkg], Some("doc-posting-hook"))?;
    wit_component::embed_component_metadata(
        &mut core,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
        false,
    )?;
    Ok(wit_component::ComponentEncoder::default()
        .module(&core)?
        .validate(true)
        .encode()?)
}
