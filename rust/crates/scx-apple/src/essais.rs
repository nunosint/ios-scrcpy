//! Essais hors ligne de l'API App Store Connect : réponses d'Apple lues depuis des fichiers factices
//! (essais/donnees/apple), jeton ES256 signé avec une clé créée pour l'occasion. Aucun appel à Apple.

use super::*;

fn donnee(nom: &str) -> Value {
    let chemin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../essais/donnees/apple").join(nom);
    serde_json::from_slice(&std::fs::read(&chemin).unwrap()).unwrap()
}

fn liste(nom: &str) -> Vec<Value> {
    donnee(nom)["data"].as_array().unwrap().clone()
}

fn date(texte: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(texte).unwrap().with_timezone(&chrono::Utc)
}

#[test]
fn appareils_lus() {
    let page = donnee("appareils-page1.json");
    let a: Vec<Appareil> = page["data"].as_array().unwrap().iter().map(Apple::appareil_de).collect();
    assert_eq!(a.len(), 2);
    assert_eq!((a[0].id.as_str(), a[0].nom.as_str(), a[0].udid.as_str()), ("FAUX0001", "iphone-01", "00008101-000A1B2C3D4E5F60"));
    assert_eq!((a[0].etat.as_str(), a[0].classe.as_str()), ("ENABLED", "IPHONE"));
    assert_eq!(a[0].ajoute, "2026-10-01T10:00:00.000+0000");
    assert_eq!(a[1].etat, "PROCESSING");
    // Champs absents : vides plutôt qu'une erreur
    let vide = Apple::appareil_de(&json!({"id": "X"}));
    assert_eq!((vide.id.as_str(), vide.udid.as_str(), vide.etat.as_str()), ("X", "", ""));
}

#[test]
fn pages_suivies_jusqu_au_bout() {
    assert_eq!(page_suivante(&donnee("appareils-page1.json")).as_deref(), Some("/v1/devices?cursor=Mg.AAAA&limit=2"), "lien absolu ramené à un chemin");
    assert_eq!(page_suivante(&donnee("appareils-page2.json")), None, "dernière page");
    assert_eq!(page_suivante(&json!({})), None);
}

#[test]
fn erreurs_d_apple_lisibles() {
    let texte = donnee("erreur.json").to_string();
    assert_eq!(detail_erreur(&texte), "A device with number '00008101-000A1B2C3D4E5F60' already exists on this team.");
    assert_eq!(detail_erreur("<html>Service Unavailable</html>"), "<html>Service Unavailable</html>");
    assert_eq!(detail_erreur(&"é".repeat(500)).chars().count(), 200, "réponse inconnue : 200 caractères au plus");
    assert_eq!(detail_erreur(r#"{"errors": []}"#), r#"{"errors": []}"#);
}

#[test]
fn certificats_et_profils_lus() {
    let c: Vec<Certificat> = liste("certificats.json").iter().map(certificat_de).collect();
    assert_eq!((c[0].id.as_str(), c[0].type_.as_str(), c[0].numero.as_str()), ("CERTFAUX01", "DEVELOPMENT", "1A2B3C4D5E6F"));
    assert_eq!(c[1].type_, "IOS_DEVELOPMENT");
    let p: Vec<Profil> = liste("profils.json").iter().map(profil_de).collect();
    assert_eq!((p[0].nom.as_str(), p[0].etat.as_str()), ("scx WDA 20261209-2240", "ACTIVE"));
    assert_eq!(p[0].uuid, "11111111-2222-3333-4444-555555555555");
    assert!(p[0].nom.starts_with(PROFIL_WDA));
}

#[test]
fn perimes_choisis() {
    let (profils, certificats) = (liste("profils.json"), liste("certificats.json"));
    let r = perimes_parmi(&profils, &certificats, None, date("2026-01-01T00:00:00Z")).unwrap();
    assert_eq!(r.0.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["PROFFAUX02"], "un profil invalide l'est à toute date");
    assert!(perimes_parmi(&profils, &certificats, Some("10/12/2026"), chrono::Utc::now()).is_err(), "date AAAA-MM-JJ exigée");
    let sans_date = vec![json!({"id": "P", "attributes": {"profileState": "ACTIVE"}})];
    assert!(perimes_parmi(&sans_date, &[], None, chrono::Utc::now()).unwrap().0.is_empty(), "date illisible : gardé");
}

#[test]
fn profil_wda_seulement_les_iphones_actifs() {
    let mut appareils: Vec<Appareil> = liste("appareils-page1.json").iter().map(Apple::appareil_de).collect();
    appareils.extend(liste("appareils-page2.json").iter().map(Apple::appareil_de));
    let (corps, n) = demande_profil_wda("scx WDA 20261210-0900", "APPFAUX", "CERTFAUX01\n", &appareils);
    assert_eq!(n, 1);
    assert_eq!(corps["data"]["relationships"]["devices"]["data"], json!([{"type": "devices", "id": "FAUX0001"}]), "ni PROCESSING ni DISABLED");
    assert_eq!(corps["data"]["relationships"]["certificates"]["data"][0]["id"], "CERTFAUX01", "identifiant lu dans un fichier : sans retour à la ligne");
    assert_eq!(corps["data"]["relationships"]["bundleId"]["data"]["id"], "APPFAUX");
    assert_eq!(corps["data"]["attributes"], json!({"name": "scx WDA 20261210-0900", "profileType": "IOS_APP_DEVELOPMENT"}));
}

// ---------------------------------------------------------------------------------------------------------
// Clé .p8 et jeton ES256

fn dossier_essai(nom: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("scx-apple-essai-{nom}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Une clé P-256 comme celles d'App Store Connect (PKCS#8 en PEM), créée pour l'essai.
fn cle_p8(dossier: &Path) -> (PathBuf, Vec<u8>) {
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
    let b64 = STANDARD.encode(pkcs8.as_ref());
    let lignes: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lignes.join("\n"));
    let chemin = dossier.join("AuthKey_FAUX123456.p8");
    std::fs::write(&chemin, pem).unwrap();
    let paire = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &SystemRandom::new()).unwrap();
    use ring::signature::KeyPair;
    (chemin, paire.public_key().as_ref().to_vec())
}

#[test]
fn jeton_es256_signe_et_garde() {
    let dossier = dossier_essai("jeton");
    let (fichier_cle, publique) = cle_p8(&dossier);
    let config = Config { cle_id: "FAUX123456".into(), emetteur: "00000000-1111-2222-3333-444444444444".into(), fichier_cle };
    let apple = Apple::nouveau(config).unwrap();
    let jeton = apple.jeton().unwrap();
    let morceaux: Vec<&str> = jeton.split('.').collect();
    assert_eq!(morceaux.len(), 3);
    let lire = |m: &str| -> Value { serde_json::from_slice(&URL_SAFE_NO_PAD.decode(m).unwrap()).unwrap() };
    assert_eq!(lire(morceaux[0]), json!({"alg": "ES256", "kid": "FAUX123456", "typ": "JWT"}));
    let corps = lire(morceaux[1]);
    assert_eq!(corps["iss"], "00000000-1111-2222-3333-444444444444");
    assert_eq!(corps["aud"], "appstoreconnect-v1");
    let (iat, exp) = (corps["iat"].as_u64().unwrap(), corps["exp"].as_u64().unwrap());
    assert_eq!(exp - iat, 1200, "20 min, le maximum accepté par Apple");
    assert!(iat.abs_diff(maintenant()) < 5);
    let signature = URL_SAFE_NO_PAD.decode(morceaux[2]).unwrap();
    assert_eq!(signature.len(), 64, "ES256 : r‖s, pas du DER");
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &publique)
        .verify(format!("{}.{}", morceaux[0], morceaux[1]).as_bytes(), &signature)
        .expect("signature valable");
    assert_eq!(apple.jeton().unwrap(), jeton, "gardé tant qu'il lui reste plus de 2 min");
    *apple.jeton.lock().unwrap() = Some(("ancien".into(), maintenant() + 60));
    assert_ne!(apple.jeton().unwrap(), "ancien", "refait 2 min avant la fin");
    let _ = std::fs::remove_dir_all(&dossier);
}

#[test]
fn cle_p8_refusee_clairement() {
    let dossier = dossier_essai("cle");
    let f = dossier.join("mauvaise.p8");
    std::fs::write(&f, "-----BEGIN PRIVATE KEY-----\n@@@ pas du base64 @@@\n-----END PRIVATE KEY-----\n").unwrap();
    assert!(format!("{:#}", lire_cle(&f).err().unwrap()).contains("base64 invalide"));
    std::fs::write(&f, format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(b"pas une cle"))).unwrap();
    assert!(lire_cle(&f).err().unwrap().to_string().contains("clé .p8 refusée"));
    assert!(lire_cle(&dossier.join("absente.p8")).err().unwrap().to_string().starts_with("clé illisible"));
    let _ = std::fs::remove_dir_all(&dossier);
}

#[test]
fn config_apple_json() {
    // Format de ~/.config/scx/apple.json : noms de champs fixes (écrits par les versions précédentes)
    let c: Config = serde_json::from_value(json!({"cle_id": "FAUX123456", "emetteur": "E", "fichier_cle": "/x/AuthKey.p8"})).unwrap();
    assert_eq!((c.cle_id.as_str(), c.emetteur.as_str(), c.fichier_cle.as_path()), ("FAUX123456", "E", Path::new("/x/AuthKey.p8")));
    assert_eq!(serde_json::to_value(&c).unwrap(), json!({"cle_id": "FAUX123456", "emetteur": "E", "fichier_cle": "/x/AuthKey.p8"}));
}

/// Apple écrit ses dates « 2026-11-30T00:00:00.000+0000 » (décalage sans deux-points), que RFC 3339 refuse :
/// aucun profil ni certificat n'était jamais trouvé expiré par sa date (seulement les profils invalides).
#[test]
fn correction_dates_d_apple_sans_deux_points() {
    let (profils, certificats) = (liste("profils.json"), liste("certificats.json"));
    let ids = |r: &(Vec<Profil>, Vec<Certificat>)| {
        (r.0.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), r.1.iter().map(|c| c.id.clone()).collect::<Vec<_>>())
    };
    let r = perimes_parmi(&profils, &certificats, None, date("2026-12-10T12:00:00Z")).unwrap();
    assert_eq!(ids(&r), (vec!["PROFFAUX02".into(), "PROFFAUX03".into()], vec!["CERTFAUX02".into()]), "invalide ou expiré");
    let r = perimes_parmi(&profils, &certificats, Some("2027-12-31"), date("2026-12-10T12:00:00Z")).unwrap();
    assert_eq!((r.0.len(), r.1.len()), (3, 2), "« avant » une date future : tout ce qui expire d'ici là");
    for (texte, attendu) in [
        ("2026-11-30T00:00:00.000+0000", "2026-11-30T00:00:00Z"),
        ("2026-11-30T01:00:00.000+01:00", "2026-11-30T00:00:00Z"),
        ("2026-11-30T00:00:00Z", "2026-11-30T00:00:00Z"),
        ("2026-11-30T00:00:00+0000", "2026-11-30T00:00:00Z"),
    ] {
        assert_eq!(date_apple(texte), Some(date(attendu)), "{texte}");
    }
    assert_eq!(date_apple(""), None);
    assert_eq!(date_apple("30/11/2026"), None);
}
