//! Verifies the independently distributed RU VAT component against the bundled signed release.

#[path = "../release/verification.rs"]
mod verification;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::var_os("AIFINA_RU_VAT_RELEASE_COMPONENT")
        .ok_or("AIFINA_RU_VAT_RELEASE_COMPONENT must name the published WASI component")?;
    let bytes = std::fs::read(&path)?;
    verification::verify_published_component(&bytes)?;
    println!(
        "Verified the signed RU VAT release and component {}",
        std::path::Path::new(&path).display()
    );
    Ok(())
}
