//! Garder l'app active sans WDA. Lancée par XCTest, c'est la session de test qui la tient éveillée ; ouverte autrement,
//! iOS l'endort dans la seconde et ferme ses connexions (le proxy 4G avec). Elle joue donc un son muet en boucle, mélangé
//! à ceux des autres apps : rien ne s'entend et rien n'est coupé. Le mode d'arrière-plan « audio » est ajouté au runner
//! par wda/greffer-ecran.sh.

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSData, NSNotification, NSNotificationCenter, NSOperationQueue, NSString, NSTimer};
use objc2_ui_kit::{UIApplication, UIApplicationDidFinishLaunchingNotification};
use std::cell::RefCell;
use std::ptr::{NonNull, null_mut};

/// AVAudioSessionCategoryOptionMixWithOthers
const MELANGE: usize = 1;

thread_local! {
    static LECTEUR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// À appeler avant le `main` de l'app : tout commence quand elle a fini de s'ouvrir.
pub fn preparer() {
    let ouverte = RcBlock::new(|_: NonNull<NSNotification>| {
        let Some(mtm) = MainThreadMarker::new() else { return };
        // quelques secondes accordées par iOS, le temps que le son parte
        let app = UIApplication::sharedApplication(mtm);
        let _ = app.beginBackgroundTaskWithExpirationHandler(None);
        tenir();
        // un appel ou un redémarrage du son d'iOS l'arrête : il repart tout seul
        let tic = RcBlock::new(|_: NonNull<NSTimer>| tenir());
        // SAFETY : minuterie sur la boucle principale, bloc gardé par elle.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(5.0, true, &tic) };
    });
    let principale = NSOperationQueue::mainQueue();
    // SAFETY : nom de notification d'UIKit, bloc 'static gardé par le centre (l'observateur vit autant que l'app).
    let o = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UIApplicationDidFinishLaunchingNotification),
            None,
            Some(&principale),
            &ouverte,
        )
    };
    std::mem::forget(o);
}

/// Le son muet tourne : relancé s'il s'est arrêté.
fn tenir() {
    LECTEUR.with(|l| {
        let mut l = l.borrow_mut();
        if let Some(lecteur) = l.as_ref() {
            // SAFETY : AVAudioPlayer, méthodes publiques.
            let joue: Bool = unsafe { msg_send![&**lecteur, isPlaying] };
            if joue.as_bool() {
                return;
            }
        }
        *l = jouer();
    });
}

fn jouer() -> Option<Retained<AnyObject>> {
    // SAFETY : framework du système, jamais déchargé ; sélecteurs publics d'AVAudioSession et d'AVAudioPlayer.
    unsafe {
        if libc::dlopen(c"/System/Library/Frameworks/AVFAudio.framework/AVFAudio".as_ptr(), libc::RTLD_LAZY).is_null() {
            return None;
        }
        let session: Option<Retained<AnyObject>> = msg_send![AnyClass::get(c"AVAudioSession")?, sharedInstance];
        let session = session?;
        let categorie = NSString::from_str("AVAudioSessionCategoryPlayback");
        let mode = NSString::from_str("AVAudioSessionModeDefault");
        let rien: *mut *mut AnyObject = null_mut();
        let _: Bool = msg_send![&*session, setCategory: &*categorie, mode: &*mode, options: MELANGE, error: rien];
        let _: Bool = msg_send![&*session, setActive: Bool::YES, error: rien];
        let son = NSData::with_bytes(&silence());
        let neuf: Allocated<AnyObject> = msg_send![AnyClass::get(c"AVAudioPlayer")?, alloc];
        let lecteur: Option<Retained<AnyObject>> = msg_send![neuf, initWithData: &*son, error: rien];
        let lecteur = lecteur?;
        let _: () = msg_send![&*lecteur, setNumberOfLoops: -1isize];
        let parti: Bool = msg_send![&*lecteur, play];
        parti.as_bool().then_some(lecteur)
    }
}

/// Deux secondes de silence en WAV (8 kHz, mono, 16 bits).
fn silence() -> Vec<u8> {
    const TAILLE: u32 = 32_000;
    let mut v = Vec::with_capacity(44 + TAILLE as usize);
    v.extend(b"RIFF");
    v.extend((36 + TAILLE).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend([1u16, 1].map(u16::to_le_bytes).concat());
    v.extend([8_000u32, 16_000].map(u32::to_le_bytes).concat());
    v.extend([2u16, 16].map(u16::to_le_bytes).concat());
    v.extend(b"data");
    v.extend(TAILLE.to_le_bytes());
    v.resize(44 + TAILLE as usize, 0);
    v
}
