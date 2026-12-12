//! Essai : signer une IPA avec l'identité de scx et un profil donné.
//! signer <ipa> <sortie.ipa> <profil.mobileprovision>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let dossier = std::path::PathBuf::from(std::env::var("HOME")?).join(".config/scx/signature");
    let identite = scx_signature::Identite::charger(&dossier)?;
    let profil = std::fs::read(&a[3])?;
    let s = scx_signature::signer_ipa(a[1].as_ref(), a[2].as_ref(), &identite, &profil)?;
    println!("signé : {} (équipe {}, {} iPhones)", s.identifiant, s.equipe, s.iphones);
    Ok(())
}
