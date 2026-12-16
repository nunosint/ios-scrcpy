//! L'écran de l'app « ios-scrcpy » de l'iPhone. Cette app est le runner WDA (XCTest) que la ferme installe :
//! son `main` est celui d'Apple, donc pas de Tauri mobile ici. On y greffe cette bibliothèque (wda/greffer-ecran.sh) :
//! lancée depuis l'écran d'accueil, l'app montre l'interface de l'app Mac (mêmes styles, icônes et traductions)
//! dans une WKWebView, le moteur de Tauri sur iOS. Toute la logique est en Rust : lecture de l'état de l'iPhone
//! (etat), fermes vues (machines), pages en HTML (vue) ; la page ne fait qu'afficher et transmettre les touchers.
//! Lancée par la ferme (XCTest), l'app reste WDA : rien n'est changé à son démarrage.

pub mod etat;
pub mod machines;
pub mod macho;
#[cfg(target_vendor = "apple")]
pub mod relais;
pub mod vue;

#[cfg(target_os = "ios")]
mod acces;
#[cfg(target_os = "ios")]
mod eveil;
#[cfg(target_os = "ios")]
mod ios;
