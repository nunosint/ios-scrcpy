include!("../../empreinte.rs");

fn main() {
    // version des fermes que cette app attend, et le commit d'où les serveurs la téléchargent pour se mettre à jour
    let racine = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for c in CRATES_FERME {
        println!("cargo:rerun-if-changed=../{c}");
    }
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    println!("cargo:rerun-if-changed=../../vendor");
    println!("cargo:rerun-if-changed=../../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../../.git/refs/heads");
    println!("cargo:rustc-env=SCX_EMPREINTE={}", empreinte_ferme(&racine));
    let commit = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&racine).output().ok()
        .filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
    println!("cargo:rustc-env=SCX_COMMIT={commit}");
    tauri_build::build()
}
