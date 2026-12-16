//! Côté iOS : la bibliothèque est chargée par le runner WDA (commande LC_LOAD_WEAK_DYLIB ajoutée par
//! wda/greffer-ecran.sh). Son constructeur s'exécute avant le `main` d'Apple :
//! - lancée par XCTest (la ferme) : on note la ferme, WDA démarre comme avant ;
//! - lancée depuis l'écran d'accueil : le runner chercherait ses tests et quitterait aussitôt
//!   (`-[_XCTRunnerAppDelegate runTestsInBackground:]`) ; cette méthode devient sans effet, l'app reste ouverte.
//!
//! Dans les deux cas l'app ouvre son proxy 4G (relais) : il ne dépend pas de WDA. La ferme peut aussi l'ouvrir en
//! arrière-plan, sans XCTest (scx-device, ouvrir_app_mere) ; eveil.rs l'empêche alors de s'endormir.
//!
//! Dans les deux cas, quand la scène de l'app passe au premier plan (l'utilisateur la touche), une fenêtre avec
//! une WKWebView montre l'interface (ui/), et l'état de l'iPhone est relu toutes les 2 s. Elle est retirée quand
//! l'app passe en arrière-plan : WDA, qui travaille l'app en arrière-plan, ne porte pas de page web.

use crate::acces;
use crate::etat::{self, Charge, Etat, Pilotage};
use crate::machines;
use crate::vue::{self, Page};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{
    NSDictionary, NSLocale, NSNotification, NSNotificationCenter, NSOperationQueue, NSProcessInfo, NSString, NSTimeZone, NSTimer, NSURL,
};
use objc2_ui_kit::{
    UIApplication, UIApplicationOpenSettingsURLString, UIColor, UIDevice, UIDeviceBatteryState, UIScene, UISceneDidActivateNotification,
    UISceneDidEnterBackgroundNotification, UIScrollView, UIScrollViewContentInsetAdjustmentBehavior, UIUserInterfaceStyle, UIViewController,
    UIWindow, UIWindowScene,
};
use objc2_ui_kit::{UIResponder, UIView};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebViewConfiguration};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::time::{SystemTime, UNIX_EPOCH};

// objc2-web-kit ne déclare WKWebView que pour macOS (AppKit) : sur iOS c'est une UIView.
#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CFNetwork", kind = "framework")]
unsafe extern "C" {
    /// Réglages proxy du système (CFDictionaryRef à libérer) ; « __SCOPED__ » a une entrée par interface
    /// réseau en service, dont chaque tunnel VPN monté, et jamais les tunnels internes d'iOS.
    fn CFNetworkCopySystemProxySettings() -> *mut AnyObject;
}

/// Les interfaces que le système déclare en service (clés de « __SCOPED__ »).
fn vpn_systeme() -> Option<Vec<String>> {
    use objc2::ClassType;
    // SAFETY : fonction « Copy » : le dictionnaire (NSDictionary par pont gratuit) nous appartient, Retained le libère.
    let reglages: Retained<NSDictionary<NSString, AnyObject>> = unsafe { Retained::from_raw(CFNetworkCopySystemProxySettings().cast())? };
    let Some(scoped) = reglages.objectForKey(objc2_foundation::ns_string!("__SCOPED__")) else {
        return Some(Vec::new());
    };
    // SAFETY : isKindOfClass: existe sur tout objet ; allKeys seulement sur un NSDictionary, vérifié avant.
    let dico: bool = unsafe { msg_send![&*scoped, isKindOfClass: NSDictionary::<NSString, AnyObject>::class()] };
    if !dico {
        return Some(Vec::new());
    }
    let cles: Retained<objc2_foundation::NSArray<AnyObject>> = unsafe { msg_send![&*scoped, allKeys] };
    Some(cles.iter().filter_map(|k| k.downcast_ref::<NSString>().map(|s| s.to_string())).collect())
}

objc2::extern_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WKWebView"]
    struct WKWebView;
);

/// Exécuté par dyld au chargement, avant `main`, sur le fil principal.
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static DEMARRER: extern "C" fn() = demarrer;

fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

struct Lancement {
    test: bool,
    debut: u64,
}

static LANCEMENT: std::sync::OnceLock<Lancement> = std::sync::OnceLock::new();

extern "C" fn demarrer() {
    // aucune panique ne doit sortir d'ici (dyld) : au pire, l'app reste celle d'avant
    let _ = std::panic::catch_unwind(|| {
        let test = etat::mode_test(env);
        let _ = LANCEMENT.set(Lancement { test, debut: maintenant() });
        if test {
            noter_ferme();
        } else {
            neutraliser_tests();
            crate::eveil::preparer();
            // ouverte en arrière-plan par la ferme, sans WDA
            if env("SCX_MACHINE").is_some() {
                noter_ferme();
            }
        }
        // l'app elle-même porte le proxy 4G : avec ou sans WDA
        crate::relais::demarrer();
        if let Some(mtm) = MainThreadMarker::new() {
            observer_scenes(mtm);
        }
    });
}

/// Lancée par la ferme : la note dans les Documents de l'app (nom et version transmis par scx au lancement).
fn noter_ferme() {
    let Some(f) = machines::fichier() else { return };
    let mut l = machines::lire(&f);
    machines::noter(&mut l, env("SCX_MACHINE").as_deref(), env("SCX_VERSION").as_deref(), maintenant());
    let _ = machines::ecrire(&f, &l);
}

/// Hors XCTest : le runner ne cherche plus ses tests (il quitterait faute de configuration).
fn neutraliser_tests() {
    unsafe extern "C-unwind" fn rien(_moi: *mut AnyObject, _cmd: Sel, _x: *mut AnyObject) {}
    let Some(classe) = AnyClass::get(c"_XCTRunnerAppDelegate") else { return };
    let Some(methode) = classe.instance_method(sel!(runTestsInBackground:)) else { return };
    // SAFETY : même signature que la méthode remplacée (void, un objet en argument).
    unsafe {
        let imp: Imp = std::mem::transmute(rien as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject));
        methode.set_implementation(imp);
    }
}

struct Ecran {
    fenetre: Retained<UIWindow>,
    web: Retained<WKWebView>,
    minuterie: Retained<NSTimer>,
    _messages: Retained<Messages>,
    pret: bool,
}

thread_local! {
    static ECRAN: RefCell<Option<Ecran>> = const { RefCell::new(None) };
    static PAGE: std::cell::Cell<Page> = const { std::cell::Cell::new(Page::Iphone) };
    static OBSERVATEURS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(Vec::new()) };
}

fn observer_scenes(_mtm: MainThreadMarker) {
    let centre = NSNotificationCenter::defaultCenter();
    let active = RcBlock::new(|n: NonNull<NSNotification>| {
        let Some(mtm) = MainThreadMarker::new() else { return };
        // SAFETY : la notification reçue est valide pendant l'appel.
        let n = unsafe { n.as_ref() };
        let Some(scene) = n.object().and_then(|o| o.downcast::<UIWindowScene>().ok()) else { return };
        // lancée par XCTest : pas de page pendant le démarrage de WDA (la ferme ouvre puis quitte l'app)
        if let Some(l) = LANCEMENT.get()
            && l.test
            && maintenant() < l.debut + 8
        {
            return;
        }
        montrer(mtm, &scene);
    });
    let fond = RcBlock::new(|n: NonNull<NSNotification>| {
        let n = unsafe { n.as_ref() };
        if n.object().is_some_and(|o| o.downcast::<UIScene>().is_ok()) {
            cacher();
        }
    });
    let principale = NSOperationQueue::mainQueue();
    // SAFETY : noms de notifications d'UIKit, blocs 'static gardés par le centre.
    let (a, b) = unsafe {
        (
            centre.addObserverForName_object_queue_usingBlock(Some(UISceneDidActivateNotification), None, Some(&principale), &active),
            centre.addObserverForName_object_queue_usingBlock(Some(UISceneDidEnterBackgroundNotification), None, Some(&principale), &fond),
        )
    };
    OBSERVATEURS.with(|o| o.borrow_mut().extend([a, b]));
}

define_class!(
    // Reçoit les messages de la page (window.webkit.messageHandlers.scx.postMessage).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ScxEcranMessages"]
    struct Messages;

    unsafe impl NSObjectProtocol for Messages {}

    unsafe impl WKScriptMessageHandler for Messages {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn recu(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY : le corps d'un message de la page est un objet Foundation (NSString ici).
            let corps = unsafe { message.body() };
            if let Ok(texte) = corps.downcast::<NSString>() {
                recevoir(self.mtm(), &texte.to_string());
            }
        }
    }
);

impl Messages {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY : init de NSObject.
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// Un message de la page : {"pret":true}, {"page":"reseau"}, {"action":"reglages-iphone"}.
fn recevoir(mtm: MainThreadMarker, texte: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(texte) else { return };
    if v["pret"].as_bool() == Some(true) {
        ECRAN.with(|e| {
            if let Some(e) = e.borrow_mut().as_mut() {
                e.pret = true;
            }
        });
    }
    if let Some(p) = v["page"].as_str().and_then(Page::de) {
        PAGE.with(|c| c.set(p));
    }
    if v["action"].as_str() == Some("reglages-iphone") {
        let app = UIApplication::sharedApplication(mtm);
        // SAFETY : constante d'UIKit, URL valide.
        unsafe {
            if let Some(url) = NSURL::URLWithString(UIApplicationOpenSettingsURLString) {
                app.openURL_options_completionHandler(&url, &NSDictionary::new(), None);
            }
        }
    }
    if v["action"].as_str() == Some("tout-autoriser") && !acces::en_cours() {
        acces::tout_demander();
        let tic = RcBlock::new(|t: NonNull<NSTimer>| {
            acces::avancer();
            if !acces::en_cours() {
                // SAFETY : la minuterie est valide pendant son propre appel.
                unsafe { t.as_ref() }.invalidate();
            }
            if let Some(mtm) = MainThreadMarker::new() {
                rafraichir(mtm);
            }
        });
        // SAFETY : minuterie sur la boucle principale, bloc gardé par elle.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.5, true, &tic) };
    }
    rafraichir(mtm);
}

fn montrer(mtm: MainThreadMarker, scene: &UIWindowScene) {
    if ECRAN.with(|e| e.borrow().is_some()) {
        rafraichir(mtm);
        return;
    }
    let fenetre = UIWindow::initWithWindowScene(UIWindow::alloc(mtm), scene);
    let fond = UIColor::colorWithRed_green_blue_alpha(21.0 / 255.0, 21.0 / 255.0, 23.0 / 255.0, 1.0);
    fenetre.setBackgroundColor(Some(&fond));
    fenetre.setOverrideUserInterfaceStyle(UIUserInterfaceStyle::Dark);
    // au-dessus de la fenêtre vide du runner
    fenetre.setWindowLevel(1.0);

    let messages = Messages::new(mtm);
    // SAFETY : objets WebKit créés et utilisés sur le fil principal.
    let web = unsafe {
        let conf = WKWebViewConfiguration::new(mtm);
        conf.userContentController().addScriptMessageHandler_name(ProtocolObject::from_ref(&*messages), &NSString::from_str("scx"));
        let web: Retained<WKWebView> = msg_send![WKWebView::alloc(mtm), initWithFrame: fenetre.bounds(), configuration: &*conf];
        web.setOpaque(false);
        web.setBackgroundColor(Some(&fond));
        let defilement: Retained<UIScrollView> = msg_send![&*web, scrollView];
        defilement.setBackgroundColor(Some(&fond));
        // la page place elle-même ses marges (env(safe-area-inset-*))
        defilement.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
        web
    };
    let vc = UIViewController::new(mtm);
    vc.setView(Some(&web));
    fenetre.setRootViewController(Some(&vc));
    fenetre.makeKeyAndVisible();

    // les fichiers de la page, rangés dans l'app à côté du runner (scx-ecran/)
    let dossier = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("scx-ecran")));
    if let Some(d) = dossier {
        let index = NSURL::fileURLWithPath(&NSString::from_str(&d.join("index.html").to_string_lossy()));
        let acces = NSURL::fileURLWithPath(&NSString::from_str(&d.to_string_lossy()));
        // SAFETY : URL de fichiers locaux.
        unsafe {
            let _: Option<Retained<AnyObject>> = msg_send![&*web, loadFileURL: &*index, allowingReadAccessToURL: &*acces];
        }
    }

    let tic = RcBlock::new(|_t: NonNull<NSTimer>| {
        if let Some(mtm) = MainThreadMarker::new() {
            rafraichir(mtm);
        }
    });
    // SAFETY : minuterie sur la boucle principale, bloc gardé par elle.
    let minuterie = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(2.0, true, &tic) };
    ECRAN.with(|e| *e.borrow_mut() = Some(Ecran { fenetre, web, minuterie, _messages: messages, pret: false }));
}

fn cacher() {
    acces::arreter();
    let ancien = ECRAN.with(|e| e.borrow_mut().take());
    if let Some(e) = ancien {
        e.minuterie.invalidate();
        // SAFETY : retrait du gestionnaire ajouté à la création.
        unsafe {
            let conf: Retained<WKWebViewConfiguration> = msg_send![&*e.web, configuration];
            conf.userContentController().removeScriptMessageHandlerForName(&NSString::from_str("scx"));
        }
        e.fenetre.setHidden(true);
    }
}

/// Relit l'état de l'iPhone et redessine la page (si elle est prête).
fn rafraichir(mtm: MainThreadMarker) {
    let pret = ECRAN.with(|e| e.borrow().as_ref().is_some_and(|e| e.pret));
    if !pret {
        return;
    }
    let e = lire_etat(mtm);
    let script = vue::rendre(&e, PAGE.with(|p| p.get()), maintenant()).script();
    ECRAN.with(|ecran| {
        if let Some(ecran) = ecran.borrow().as_ref() {
            // SAFETY : script produit ici, sans rappel.
            unsafe {
                let rien: *const AnyObject = std::ptr::null();
                let _: () = msg_send![&*ecran.web, evaluateJavaScript: &*NSString::from_str(&script), completionHandler: rien];
            }
        }
    });
}

fn lire_etat(mtm: MainThreadMarker) -> Etat {
    let d = UIDevice::currentDevice(mtm);
    d.setBatteryMonitoringEnabled(true);
    let niveau = d.batteryLevel();
    let p = NSProcessInfo::processInfo();
    let test = LANCEMENT.get().is_some_and(|l| l.test);
    let wda = test && etat::wda_ecoute();
    if test && wda {
        noter_ferme();
    }
    let maison = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    Etat {
        nom: d.name().to_string(),
        modele: etat::lire_modele(),
        ios: d.systemVersion().to_string(),
        batterie: (niveau >= 0.0).then(|| (niveau * 100.0).round().clamp(0.0, 100.0) as u8),
        charge: match d.batteryState() {
            UIDeviceBatteryState::Unplugged => Charge::Debranche,
            UIDeviceBatteryState::Charging => Charge::EnCharge,
            UIDeviceBatteryState::Full => Charge::Pleine,
            _ => Charge::Inconnue,
        },
        economie_energie: p.isLowPowerModeEnabled(),
        thermique: p.thermalState().0.clamp(0, 3) as u8,
        allume_depuis_s: p.systemUptime() as u64,
        memoire_mo: p.physicalMemory() / 1_048_576,
        stockage: etat::lire_stockage(&maison),
        fuseau: NSTimeZone::localTimeZone().name().to_string(),
        langue: NSLocale::preferredLanguages().firstObject().map(|l| l.to_string()).unwrap_or_default(),
        interfaces: etat::lire_interfaces(),
        vpn_systeme: vpn_systeme(),
        pilotage: Pilotage {
            mode_test: test,
            wda_repond: wda,
            machine: env("SCX_MACHINE").filter(|m| !m.is_empty()),
            version_ferme: env("SCX_VERSION").filter(|v| !v.is_empty()),
            depuis: LANCEMENT.get().filter(|l| l.test).map(|l| l.debut),
        },
        machines: machines::fichier().map(|f| machines::lire(&f)).unwrap_or_default(),
        version: env!("CARGO_PKG_VERSION").into(),
        identifiant: objc2_foundation::NSBundle::mainBundle().bundleIdentifier().map(|i| i.to_string()).unwrap_or_default(),
        acces: if PAGE.with(|p| p.get()) == Page::Reglages { acces::lire() } else { Vec::new() },
        acces_en_cours: acces::en_cours(),
    }
}
