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
    // /sys/bus/usb/devices/<port>/authorized : 0 détache l'appareil, 1 le rattache (root, ou sudo sans mot de passe)
    let mut port = None;
    for e in std::fs::read_dir("/sys/bus/usb/devices")?.flatten() {
        let lu = std::fs::read_to_string(e.path().join("serial")).unwrap_or_default();
        if lu.trim().eq_ignore_ascii_case(serie) {
            port = Some(e.path().join("authorized"));
            break;
        }
    }
    let Some(autorise) = port else { bail!("iPhone absent de l'USB") };
    let ecrire = |v: &str| -> Result<()> {
        if std::fs::write(&autorise, v).is_ok() {
            return Ok(());
        }
        let mut sudo = std::process::Command::new("sudo")
            .args(["-n", "tee"])
            .arg(&autorise)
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
    ecrire("0")?;
    std::thread::sleep(std::time::Duration::from_millis(1500));
    ecrire("1")
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rebrancher_os(_serie: &str) -> Result<()> {
    bail!("pas de rebranchement USB logiciel sur ce système")
}
