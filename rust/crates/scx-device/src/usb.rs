//! « Rebrancher » un iPhone sans toucher au câble : il quitte l'USB puis revient, comme débranché et rebranché.
//! Sert à refaire apparaître « Se fier » après un « Ne pas se fier » (iOS ne repose la question qu'à un nouveau
//! branchement).

use anyhow::{Result, bail};

/// Coupe puis rétablit l'iPhone sur l'USB. Bloquant (~1 s) : à appeler hors de la boucle async.
pub fn rebrancher(udid: &str) -> Result<()> {
    let serie = udid.replace('-', "");
    rebrancher_os(&serie)
}

#[cfg(target_os = "macos")]
fn rebrancher_os(serie: &str) -> Result<()> {
    unsafe extern "C" {
        fn scx_reenumerer_usb(serie: *const std::os::raw::c_char) -> i32;
    }
    let c = std::ffi::CString::new(serie)?;
    match unsafe { scx_reenumerer_usb(c.as_ptr()) } {
        0 => Ok(()),
        -1 => bail!("iPhone absent de l'USB"),
        e => bail!("réénumération USB refusée par macOS (code {e:#x})"),
    }
}

#[cfg(target_os = "linux")]
fn rebrancher_os(serie: &str) -> Result<()> {
    // Le port du hub est désactivé puis réactivé (/sys/.../<appareil>/port/disable) : Linux voit partir l'appareil
    // puis en arriver un nouveau, et usbmuxd le reprend. (Basculer « authorized » ne suffit pas : l'appareil reste
    // le même pour Linux, usbmuxd ne le reprend jamais et l'iPhone disparaît de la ferme.) Root, ou sudo sans mot
    // de passe.
    let mut appareil = None;
    for e in std::fs::read_dir("/sys/bus/usb/devices")?.flatten() {
        let lu = std::fs::read_to_string(e.path().join("serial")).unwrap_or_default();
        if lu.trim().eq_ignore_ascii_case(serie) {
            appareil = Some(e.path());
            break;
        }
    }
    let Some(appareil) = appareil else { bail!("iPhone absent de l'USB") };
    let desactiver = std::fs::canonicalize(appareil.join("port"))?.join("disable");
    let ecrire = |v: &str| -> Result<()> {
        if std::fs::write(&desactiver, v).is_ok() {
            return Ok(());
        }
        let mut sudo = std::process::Command::new("sudo")
            .args(["-n", "tee"])
            .arg(&desactiver)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        use std::io::Write;
        sudo.stdin.take().map(|mut s| s.write_all(v.as_bytes()));
        if !sudo.wait()?.success() {
            bail!("couper l'USB demande root (sudo sans mot de passe)");
        }
        Ok(())
    };
    ecrire("1")?;
    std::thread::sleep(std::time::Duration::from_secs(2));
    ecrire("0")
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rebrancher_os(_serie: &str) -> Result<()> {
    bail!("pas de rebranchement USB logiciel sur ce système")
}
