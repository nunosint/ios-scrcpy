// Empreinte du code de la ferme (crates qui font le binaire scx) : la même calculée par la ferme et par l'app.
// Une ferme dont l'empreinte diffère de celle de l'app n'est pas à jour. Inclus par les build.rs
// (scx-ferme, scx-app) : FNV-1a 64 bits, stable d'une machine et d'un Rust à l'autre.
#[allow(dead_code)]
const CRATES_FERME: [&str; 6] = ["scx", "scx-apple", "scx-device", "scx-ferme", "scx-session", "scx-signature"];

#[allow(dead_code)]
fn empreinte_ferme(racine: &std::path::Path) -> String {
    fn fichiers(dossier: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(l) = std::fs::read_dir(dossier) else { return };
        for e in l.flatten() {
            let p = e.path();
            let nom = e.file_name().to_string_lossy().to_string();
            if nom.starts_with('.') || nom == "target" { continue; }
            if p.is_dir() { fichiers(&p, out) } else if nom.ends_with(".rs") || nom == "Cargo.toml" { out.push(p) }
        }
    }
    let mut liste = Vec::new();
    for c in CRATES_FERME {
        fichiers(&racine.join("crates").join(c), &mut liste);
    }
    // copies locales de bibliothèques (idevice corrigé) : elles changent aussi le binaire
    fichiers(&racine.join("vendor"), &mut liste);
    liste.push(racine.join("Cargo.lock"));
    let mut cles: Vec<(String, std::path::PathBuf)> = liste.into_iter().map(|p| (p.strip_prefix(racine).unwrap_or(&p).to_string_lossy().replace('\\', "/"), p)).collect();
    cles.sort();
    let mut h: u64 = 0xcbf29ce484222325;
    for (nom, p) in cles {
        for o in nom.bytes().chain(std::iter::once(0)).chain(std::fs::read(&p).unwrap_or_default().into_iter().filter(|&b| b != b'\r')).chain(std::iter::once(0)) {
            h ^= o as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("{h:016x}")
}
