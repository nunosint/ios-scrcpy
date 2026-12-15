//! Les autorisations de l'app (Réglages › ios-scrcpy › « Autoriser ios-scrcpy à accéder à ») : leur état, et les
//! demandes d'iOS, une à la fois. iOS ne liste un accès dans Réglages qu'après que l'app l'a demandé. Santé, Maison et
//! Siri exigent un droit donné par Apple à la signature : absents ici. Face ID aussi : sa demande lance un scan, et les
//! échecs d'un iPhone sans personne devant finissent par bloquer Face ID jusqu'au code.
//!
//! Les frameworks sont chargés seulement quand cette page sert : le démarrage de WDA n'en dépend pas.

use crate::etat::{Acces, EtatAcces};
use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::{NSDate, NSOperationQueue, NSString};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoi {
    Notifications,
    Photos,
    Camera,
    Micro,
    Position,
    Contacts,
    Calendrier,
    Rappels,
    Bluetooth,
    Reseau,
    Mouvement,
    Parole,
    Musique,
    Suivi,
}
use Quoi::*;

const TOUS: [(Quoi, &str); 14] = [
    (Notifications, "Notifications"),
    (Photos, "Photos"),
    (Camera, "Appareil photo"),
    (Micro, "Micro"),
    (Position, "Position"),
    (Contacts, "Contacts"),
    (Calendrier, "Calendriers"),
    (Rappels, "Rappels"),
    (Bluetooth, "Bluetooth"),
    (Reseau, "Réseau local"),
    (Mouvement, "Mouvements et forme"),
    (Parole, "Reconnaissance vocale"),
    (Musique, "Médias et Apple Music"),
    (Suivi, "Suivi par les apps"),
];

/// Une demande restée sans réponse ne bloque pas les suivantes.
const ATTENTE: Duration = Duration::from_secs(45);

thread_local! {
    /// les demandes en cours : celles qui restent, et la dernière posée
    static FILE: RefCell<Vec<Quoi>> = const { RefCell::new(Vec::new()) };
    static POSEE: Cell<Option<(Quoi, Instant)>> = const { Cell::new(None) };
    /// objets à garder en vie tant qu'iOS attend la réponse
    static GARDES: RefCell<Vec<Retained<AnyObject>>> = const { RefCell::new(Vec::new()) };
}
/// UNAuthorizationStatus, lu en différé par iOS (-1 : pas encore lu)
static NOTIFICATIONS: AtomicIsize = AtomicIsize::new(-1);

fn charger(framework: &str) {
    let c = CString::new(format!("/System/Library/Frameworks/{framework}.framework/{framework}")).unwrap_or_default();
    // SAFETY : chemin d'un framework du système.
    unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW) };
}

fn classe(framework: &str, nom: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(nom).or_else(|| {
        charger(framework);
        AnyClass::get(nom)
    })
}

/// L'accès qu'iOS ne sait pas dire (réseau local) : on retient ici qu'il a été demandé.
fn retenu(q: Quoi) -> Option<NSStringCle> {
    (q == Reseau).then(|| NSString::from_str("scx.acces.reseau"))
}
type NSStringCle = Retained<NSString>;

fn etat(q: Quoi) -> EtatAcces {
    use EtatAcces::*;
    // états communs à la plupart des frameworks : 0 à demander, 1 restreint, 2 refusé, 3 autorisé, 4 limité
    let usuel = |v: isize| match v {
        0 => ADemander,
        3 => Autorise,
        4 => Limite,
        _ => Refuse,
    };
    if let Some(cle) = retenu(q) {
        // SAFETY : réglages de l'app elle-même.
        let fait: bool = unsafe {
            let d: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
            msg_send![&*d, boolForKey: &*cle]
        };
        return if fait { Demande } else { ADemander };
    }
    // SAFETY : méthodes publiques et sans effet de ces classes, avec leurs types déclarés.
    unsafe {
        match q {
            Notifications => {
                let Some(c) = classe("UserNotifications", c"UNUserNotificationCenter") else { return Absent };
                let centre: Retained<AnyObject> = msg_send![c, currentNotificationCenter];
                let lu = RcBlock::new(|r: *mut AnyObject| {
                    let v: isize = msg_send![r, authorizationStatus];
                    NOTIFICATIONS.store(v, Ordering::Relaxed);
                });
                let _: () = msg_send![&*centre, getNotificationSettingsWithCompletionHandler: &*lu];
                match NOTIFICATIONS.load(Ordering::Relaxed) {
                    -1 | 0 => ADemander,
                    1 => Refuse,
                    _ => Autorise,
                }
            }
            Photos => classe("Photos", c"PHPhotoLibrary").map_or(Absent, |c| usuel(msg_send![c, authorizationStatusForAccessLevel: 2isize])),
            Camera | Micro => {
                let m = NSString::from_str(if q == Camera { "vide" } else { "soun" });
                classe("AVFoundation", c"AVCaptureDevice").map_or(Absent, |c| usuel(msg_send![c, authorizationStatusForMediaType: &*m]))
            }
            Position => {
                let Some(c) = classe("CoreLocation", c"CLLocationManager") else { return Absent };
                let g: Retained<AnyObject> = msg_send![c, new];
                let v: i32 = msg_send![&*g, authorizationStatus];
                match v {
                    0 => ADemander,
                    3 | 4 => Autorise,
                    _ => Refuse,
                }
            }
            Contacts => classe("Contacts", c"CNContactStore").map_or(Absent, |c| usuel(msg_send![c, authorizationStatusForEntityType: 0isize])),
            Calendrier | Rappels => {
                let genre = usize::from(q == Rappels);
                classe("EventKit", c"EKEventStore").map_or(Absent, |c| usuel(msg_send![c, authorizationStatusForEntityType: genre]))
            }
            Bluetooth => classe("CoreBluetooth", c"CBManager").map_or(Absent, |c| usuel(msg_send![c, authorization])),
            Mouvement => classe("CoreMotion", c"CMMotionActivityManager").map_or(Absent, |c| usuel(msg_send![c, authorizationStatus])),
            // ces deux-là : 0 à demander, 1 refusé, 2 restreint, 3 autorisé
            Parole => classe("Speech", c"SFSpeechRecognizer").map_or(Absent, |c| usuel(msg_send![c, authorizationStatus])),
            Musique => classe("MediaPlayer", c"MPMediaLibrary").map_or(Absent, |c| usuel(msg_send![c, authorizationStatus])),
            Suivi => classe("AppTrackingTransparency", c"ATTrackingManager").map_or(Absent, |c| {
                let v: usize = msg_send![c, trackingAuthorizationStatus];
                usuel(v as isize)
            }),
            Reseau => Absent,
        }
    }
}

/// L'état de tous les accès, pour la page.
pub fn lire() -> Vec<Acces> {
    TOUS.iter().map(|(q, nom)| Acces { nom: (*nom).into(), etat: etat(*q) }).filter(|a| a.etat != EtatAcces::Absent).collect()
}

pub fn en_cours() -> bool {
    POSEE.with(|p| p.get().is_some()) || FILE.with(|f| !f.borrow().is_empty())
}

/// « Tout autoriser » : iOS posera une question par accès pas encore demandé.
pub fn tout_demander() {
    if en_cours() {
        return;
    }
    let mut reste: Vec<Quoi> = TOUS.iter().map(|(q, _)| *q).filter(|q| etat(*q) == EtatAcces::ADemander).collect();
    reste.reverse();
    FILE.with(|f| *f.borrow_mut() = reste);
    avancer();
}

/// L'app quitte le premier plan : iOS n'afficherait plus les questions.
pub fn arreter() {
    FILE.with(|f| f.borrow_mut().clear());
    POSEE.with(|p| p.set(None));
    GARDES.with(|g| g.borrow_mut().clear());
}

/// Appelée chaque demi-seconde pendant les demandes : la suivante part quand la précédente a sa réponse.
pub fn avancer() {
    if let Some((q, quand)) = POSEE.with(|p| p.get()) {
        // sans état lisible : le temps qu'iOS affiche la question, puis qu'on y réponde (l'app redevient active)
        let repondu = if retenu(q).is_some() { quand.elapsed() > Duration::from_secs(3) && active() } else { etat(q) != EtatAcces::ADemander };
        if !repondu && quand.elapsed() < ATTENTE {
            return;
        }
        POSEE.with(|p| p.set(None));
        return; // un temps entre deux questions : iOS en perd une posée pendant que l'autre se ferme
    }
    if !active() {
        return;
    }
    if let Some(q) = FILE.with(|f| f.borrow_mut().pop()) {
        // sans Wi-Fi, iOS ne demande rien pour le réseau local : on passe à la suite
        if q != Reseau || adresse_wifi().is_some() {
            POSEE.with(|p| p.set(Some((q, Instant::now()))));
            demander(q);
        }
    }
}

/// Aucune question d'iOS par-dessus l'app ?
fn active() -> bool {
    // SAFETY : sur le fil principal (minuterie et messages de la page) ; UIApplicationStateActive = 0.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(UIApplication), sharedApplication];
        let etat: isize = msg_send![&*app, applicationState];
        etat == 0
    }
}

fn garder(o: Retained<AnyObject>) {
    GARDES.with(|g| g.borrow_mut().push(o));
}

fn demander(q: Quoi) {
    // les réponses sont lues par `etat` : les blocs ne font rien
    let nombre = RcBlock::new(|_: isize| {});
    let oui_non = RcBlock::new(|_: Bool| {});
    let oui_erreur = RcBlock::new(|_: Bool, _: *mut AnyObject| {});
    // SAFETY : méthodes publiques, types déclarés par les frameworks, blocs copiés par iOS, objets gardés.
    unsafe {
        match q {
            Notifications => {
                let Some(c) = classe("UserNotifications", c"UNUserNotificationCenter") else { return };
                let centre: Retained<AnyObject> = msg_send![c, currentNotificationCenter];
                // pastille, son, bannière
                let _: () = msg_send![&*centre, requestAuthorizationWithOptions: 7usize, completionHandler: &*oui_erreur];
            }
            Photos => {
                if let Some(c) = classe("Photos", c"PHPhotoLibrary") {
                    let _: () = msg_send![c, requestAuthorizationForAccessLevel: 2isize, handler: &*nombre];
                }
            }
            Camera | Micro => {
                let m = NSString::from_str(if q == Camera { "vide" } else { "soun" });
                if let Some(c) = classe("AVFoundation", c"AVCaptureDevice") {
                    let _: () = msg_send![c, requestAccessForMediaType: &*m, completionHandler: &*oui_non];
                }
            }
            Position => {
                let Some(c) = classe("CoreLocation", c"CLLocationManager") else { return };
                let g: Retained<AnyObject> = msg_send![c, new];
                let _: () = msg_send![&*g, requestAlwaysAuthorization];
                garder(g);
            }
            Contacts => {
                let Some(c) = classe("Contacts", c"CNContactStore") else { return };
                let s: Retained<AnyObject> = msg_send![c, new];
                let _: () = msg_send![&*s, requestAccessForEntityType: 0isize, completionHandler: &*oui_erreur];
                garder(s);
            }
            Calendrier | Rappels => {
                let Some(c) = classe("EventKit", c"EKEventStore") else { return };
                let s: Retained<AnyObject> = msg_send![c, new];
                let recent: bool = msg_send![&*s, respondsToSelector: objc2::sel!(requestFullAccessToEventsWithCompletion:)];
                let _: () = match (recent, q == Rappels) {
                    (true, false) => msg_send![&*s, requestFullAccessToEventsWithCompletion: &*oui_erreur],
                    (true, true) => msg_send![&*s, requestFullAccessToRemindersWithCompletion: &*oui_erreur],
                    (false, r) => msg_send![&*s, requestAccessToEntityType: usize::from(r), completion: &*oui_erreur],
                };
                garder(s);
            }
            Bluetooth => {
                let Some(c) = classe("CoreBluetooth", c"CBCentralManager") else { return };
                // sans l'alerte « Activez le Bluetooth » quand il est éteint (CBCentralManagerOptionShowPowerAlertKey)
                let non: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithBool: false];
                let cle = NSString::from_str("kCBInitOptionShowPowerAlert");
                let options: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionaryWithObject: &*non, forKey: &*cle];
                let a: Allocated<AnyObject> = msg_send![c, alloc];
                let m: Retained<AnyObject> = msg_send![a, initWithDelegate: null_mut::<AnyObject>(), queue: null_mut::<AnyObject>(), options: &*options];
                garder(m);
            }
            Mouvement => {
                let Some(c) = classe("CoreMotion", c"CMMotionActivityManager") else { return };
                let m: Retained<AnyObject> = msg_send![c, new];
                let maintenant = NSDate::now();
                let file = NSOperationQueue::mainQueue();
                let rien = RcBlock::new(|_: *mut AnyObject, _: *mut AnyObject| {});
                let _: () = msg_send![&*m, queryActivityStartingFromDate: &*maintenant, toDate: &*maintenant, toQueue: &*file, withHandler: &*rien];
                garder(m);
            }
            Parole => {
                if let Some(c) = classe("Speech", c"SFSpeechRecognizer") {
                    let _: () = msg_send![c, requestAuthorization: &*nombre];
                }
            }
            Musique => {
                if let Some(c) = classe("MediaPlayer", c"MPMediaLibrary") {
                    let _: () = msg_send![c, requestAuthorization: &*nombre];
                }
            }
            Suivi => {
                let rep = RcBlock::new(|_: usize| {});
                if let Some(c) = classe("AppTrackingTransparency", c"ATTrackingManager") {
                    let _: () = msg_send![c, requestTrackingAuthorizationWithCompletionHandler: &*rep];
                }
            }
            Reseau => {
                // pas d'API : iOS pose la question à la première connexion vers le réseau local (Wi-Fi nécessaire)
                let Some(ip) = adresse_wifi() else { return };
                let [a, b, c, _] = ip.octets();
                std::thread::spawn(move || {
                    let _ = TcpStream::connect_timeout(&SocketAddr::from(([a, b, c, 1], 80)), Duration::from_secs(2));
                });
                noter(q);
            }
        }
    }
}

fn noter(q: Quoi) {
    let Some(cle) = retenu(q) else { return };
    // SAFETY : réglages de l'app elle-même.
    unsafe {
        let d: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let _: () = msg_send![&*d, setBool: true, forKey: &*cle];
    }
}

fn adresse_wifi() -> Option<Ipv4Addr> {
    crate::etat::lire_interfaces().get("en0")?.iter().find_map(|a| a.parse().ok())
}
