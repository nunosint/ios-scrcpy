//! La session d'un iPhone en Rust : remplace `ios_scrcpy.py` pour la ferme (vidéo wda en H.264, coredevice et
//! captures ; son à la demande). Tunnel CoreDevice, XCTest, WDA, HID et serveur web, tout par idevice : ni
//! Python, ni go-ios, ni pymobiledevice3.

pub mod captures;
pub mod centre_controle;
pub mod connectivite;
pub mod raccourci;
pub mod coredevice;
pub mod developpeur;
pub mod diffusion;
pub mod distance;
pub mod doigt;
pub mod empreinte;
pub mod garde;
pub mod h264;
pub mod hevc;
pub mod installation;
pub mod invite;
pub mod journal;
pub mod maitre;
pub mod memoire;
pub mod offre;
pub mod outils;
pub mod pave;
pub mod photos;
pub mod preparer;
pub mod presse;
pub mod rtp;
pub mod serveur;
pub mod rouvrir;
pub mod session;
pub mod son;
pub mod toucher;
pub mod video;
pub mod wda;
pub mod wifi;

pub use session::{Options, lancer};
