//! Profils de configuration (com.apple.mobile.MCInstall) : ajouté pour scx.
//!
//! Sur un iPhone non supervisé, `install_profile` dépose le profil dans Réglages (« Profil téléchargé ») : la
//! personne (ou la ferme, au doigt) le valide avec le code de l'iPhone.

use crate::{Idevice, IdeviceError, IdeviceService};

#[derive(Debug)]
pub struct McInstallClient {
    pub idevice: Idevice,
}

impl IdeviceService for McInstallClient {
    fn service_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("com.apple.mobile.MCInstall")
    }

    async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
        Ok(Self { idevice })
    }
}

impl McInstallClient {
    async fn demander(&mut self, req: plist::Value) -> Result<plist::Dictionary, IdeviceError> {
        self.idevice.send_plist(req).await?;
        let res = self.idevice.read_plist().await?;
        if res.get("Status").and_then(|s| s.as_string()) != Some("Acknowledged") {
            let erreur = res
                .get("ErrorChain")
                .and_then(|e| e.as_array())
                .and_then(|e| e.first())
                .and_then(|e| e.as_dictionary())
                .and_then(|e| e.get("LocalizedDescription").or_else(|| e.get("USEnglishDescription")))
                .and_then(|e| e.as_string())
                .unwrap_or("refus de MCInstall")
                .to_owned();
            return Err(IdeviceError::UnexpectedResponse(erreur));
        }
        Ok(res)
    }

    /// Les profils installés (OrderedIdentifiers, ProfileMetadata…)
    pub async fn profiles(&mut self) -> Result<plist::Dictionary, IdeviceError> {
        self.demander(crate::plist!({"RequestType": "GetProfileList"})).await
    }

    /// Dépose un profil (.mobileconfig) : à valider dans Réglages sur un iPhone non supervisé
    pub async fn install_profile(&mut self, profil: Vec<u8>) -> Result<(), IdeviceError> {
        self.demander(crate::plist!({"RequestType": "InstallProfile", "Payload": profil})).await.map(|_| ())
    }
}
