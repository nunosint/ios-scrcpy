include!("../../empreinte.rs");

fn main() {
    let racine = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for c in CRATES_FERME {
        println!("cargo:rerun-if-changed=../{c}");
    }
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    println!("cargo:rerun-if-changed=../../vendor");
    println!("cargo:rustc-env=SCX_EMPREINTE={}", empreinte_ferme(&racine));
}
