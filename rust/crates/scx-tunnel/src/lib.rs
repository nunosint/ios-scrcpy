//! Le tunnel de l'iPhone : une extension « Packet Tunnel » (wda/tunnel) reçoit tous les paquets IP des apps et les
//! donne à cette bibliothèque, qui les fait sortir par le proxy HTTP du profil. Règle : le proxy, ou rien.
//! - TCP : CONNECT dans le proxy (mandataire.rs, seule porte de sortie) ;
//! - DNS : réponse inventée ici, le proxy résout le vrai nom (noms.rs) ;
//! - UDP (donc QUIC), ping et le reste : refusés (paquets.rs).

pub mod mandataire;
pub mod moteur;
pub mod noms;
pub mod paquets;

mod ffi;
