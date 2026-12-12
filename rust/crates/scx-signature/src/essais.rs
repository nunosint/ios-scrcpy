//! Essais hors ligne : profil .mobileprovision factice (plist dans une enveloppe binaire, comme le CMS
//! d'Apple), IPA fabriquées pour l'occasion.

use super::*;

fn dossier_essai(nom: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("scx-signature-essai-{nom}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Un .mobileprovision factice : le plist d'essai entouré d'octets binaires (en-tête et signature CMS).
fn profil_factice() -> Vec<u8> {
    let plist = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../essais/donnees/apple/profil-wda.plist")).unwrap();
    let mut p = b"\x30\x82\x2f\x10\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02\xa0\x82".to_vec();
    p.extend(&plist);
    p.extend(b"\xa0\x82\x0b\x00\x30\x82</plistless>\xff\x00");
    p
}

/// IPA d'essai : (chemin dans l'archive, contenu).
fn ipa(chemin: &Path, fichiers: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(chemin).unwrap());
    for (nom, contenu) in fichiers {
        zip.start_file(*nom, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(contenu).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn profil_lu_dans_son_enveloppe() {
    let infos = plist_du_profil(&profil_factice()).unwrap();
    assert_eq!(infos.get("Name").and_then(|n| n.as_string()), Some("scx WDA 20261209-2240"));
    let equipe = infos.get("TeamIdentifier").and_then(|t| t.as_array()).and_then(|t| t.first()).and_then(|t| t.as_string());
    assert_eq!(equipe, Some("FAUXTEAM01"));
    assert_eq!(infos.get("ProvisionedDevices").and_then(|d| d.as_array()).map(Vec::len), Some(3));

    assert_eq!(plist_du_profil(b"\x30\x82 rien").unwrap_err().to_string(), "profil sans plist");
    let plist = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../essais/donnees/apple/profil-wda.plist")).unwrap();
    let coupe = &plist.as_bytes()[..plist.len() / 2];
    assert_eq!(plist_du_profil(coupe).unwrap_err().to_string(), "profil coupé");
}

#[test]
fn iphones_du_profil_d_une_ipa() {
    let d = dossier_essai("ipa");
    let f = d.join("wda.ipa");
    let profil = profil_factice();
    let autre = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>ProvisionedDevices</key><array><string>INTRUS</string></array></dict></plist>";
    ipa(&f, &[
        ("Payload/WebDriverAgentRunner-Runner.app/Info.plist", b"<plist/>"),
        // profil d'un bundle imbriqué : ignoré, seul celui de l'app compte
        ("Payload/WebDriverAgentRunner-Runner.app/PlugIns/WebDriverAgentRunner.xctest/embedded.mobileprovision", autre),
        ("Payload/WebDriverAgentRunner-Runner.app/embedded.mobileprovision", &profil),
    ]);
    assert_eq!(iphones_du_profil_ipa(&f).unwrap(), ["00008101-000A1B2C3D4E5F60", "00008101-000B1B2C3D4E5F61", "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"]);

    ipa(&f, &[("Payload/WebDriverAgentRunner-Runner.app/Info.plist", b"<plist/>")]);
    assert!(iphones_du_profil_ipa(&f).unwrap_err().to_string().starts_with("pas de profil dans"));
    let sans_iphone = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>Name</key><string>x</string></dict></plist>";
    ipa(&f, &[("Payload/A.app/embedded.mobileprovision", sans_iphone)]);
    assert!(iphones_du_profil_ipa(&f).unwrap().is_empty(), "profil sans liste (distribution) : aucun iPhone");
    assert!(iphones_du_profil_ipa(&d.join("absente.ipa")).unwrap_err().to_string().contains("illisible"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn ipa_aux_chemins_suspects_refusee() {
    let d = dossier_essai("suspect");
    for nom in ["../evade.txt", "Payload/../../evade.txt", "/tmp/scx-evade-absolu.txt"] {
        let f = d.join("suspecte.ipa");
        ipa(&f, &[("Payload/A.app/Info.plist", b"<plist/>"), (nom, b"x")]);
        let r = extraire(&f, &d.join("sortie"));
        assert!(r.is_err(), "{nom} accepté");
        assert_eq!(r.unwrap_err().to_string(), "chemin suspect dans l'IPA");
        assert!(!d.join("evade.txt").exists() && !std::env::temp_dir().join("evade.txt").exists());
    }
    assert!(!Path::new("/tmp/scx-evade-absolu.txt").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn ipa_refaite_a_l_identique() {
    use std::os::unix::fs::PermissionsExt;
    let d = dossier_essai("aller-retour");
    let source = d.join("source");
    let app = source.join("Payload/WDA.app");
    std::fs::create_dir_all(app.join("Frameworks/X.framework/Versions/A")).unwrap();
    std::fs::write(app.join("WDA"), b"\xcf\xfa\xed\xfe binaire").unwrap();
    std::fs::set_permissions(app.join("WDA"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(app.join("Info.plist"), b"<plist/>").unwrap();
    std::fs::set_permissions(app.join("Info.plist"), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(app.join("Frameworks/X.framework/Versions/A/X"), b"lib").unwrap();
    std::os::unix::fs::symlink("Versions/A/X", app.join("Frameworks/X.framework/X")).unwrap();
    let f = d.join("refaite.ipa");
    compresser(&source, &f).unwrap();
    let sortie = d.join("sortie");
    extraire(&f, &sortie).unwrap();
    let app2 = sortie.join("Payload/WDA.app");
    assert_eq!(std::fs::read(app2.join("WDA")).unwrap(), b"\xcf\xfa\xed\xfe binaire");
    assert_eq!(std::fs::metadata(app2.join("WDA")).unwrap().permissions().mode() & 0o777, 0o755, "l'exécutable reste exécutable");
    assert_eq!(std::fs::metadata(app2.join("Info.plist")).unwrap().permissions().mode() & 0o777, 0o644);
    let lien = app2.join("Frameworks/X.framework/X");
    assert!(std::fs::symlink_metadata(&lien).unwrap().file_type().is_symlink(), "lien symbolique gardé (frameworks)");
    assert_eq!(std::fs::read_link(&lien).unwrap(), Path::new("Versions/A/X"));
    assert_eq!(std::fs::read(&lien).unwrap(), b"lib");
    // Archive stable : mêmes fichiers dans le même ordre
    let noms = |f: &Path| zip::ZipArchive::new(std::fs::File::open(f).unwrap()).unwrap().file_names().map(str::to_owned).collect::<Vec<_>>();
    let f2 = d.join("refaite2.ipa");
    compresser(&source, &f2).unwrap();
    assert_eq!(noms(&f), noms(&f2));
    assert!(noms(&f).contains(&"Payload/WDA.app/".to_owned()));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn profil_qui_convient_ou_pourquoi() {
    let cert = b"\x30\x82certificat-de-cette-machine";
    let avec_cert = |c: &[u8]| {
        let p = profil_factice();
        let motif = b"<key>Entitlements"; let i = p.windows(motif.len()).position(|w| w == motif).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(c);
        let mut n = p[..i].to_vec();
        n.extend(format!("<key>DeveloperCertificates</key><array><data>{data}</data></array>\n  ").as_bytes());
        n.extend(&p[i..]);
        n
    };
    let p = avec_cert(cert);
    let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000); // 2027-01
    let app = "com.nunosint.iphonecontrol.compagnon";
    profil_convient(&p, cert, app, "00008101-000A1B2C3D4E5F60", t).unwrap();
    let e = |r: Result<()>| r.unwrap_err().to_string();
    assert!(e(profil_convient(&p, cert, app, "00008150-001919190C23C01C", t)).contains("pas inscrit"));
    assert!(e(profil_convient(&p, b"autre", app, "00008101-000A1B2C3D4E5F60", t)).contains("autre certificat"));
    assert!(e(profil_convient(&p, cert, "fr.autre.app", "00008101-000A1B2C3D4E5F60", t)).contains("ne couvre pas"));
    let tard = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_900_000_000); // 2030
    assert!(e(profil_convient(&p, cert, app, "00008101-000A1B2C3D4E5F60", tard)).contains("expiré"));
    assert!(e(profil_convient(&profil_factice(), cert, app, "00008101-000A1B2C3D4E5F60", t)).contains("autre certificat"));
}
