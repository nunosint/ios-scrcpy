//! Serveurs sous Windows : les mêmes gestes que sur un serveur Linux (installation, mise à jour, relances, réveil),
//! en PowerShell par SSH. Le script d'installation est installer/windows.ps1.

use crate::{Command, Machine, ssh};
use base64::Engine;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const INSTALLEUR: &str = include_str!("../../../../installer/windows.ps1");
#[cfg(test)]
const TACHE: &str = "ios-scrcpy ferme";

/// La commande à donner à ssh : encodée, elle passe telle quelle que l'interpréteur de SSH soit cmd ou PowerShell.
pub fn commande(script: &str) -> String {
    let complet = format!("$ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);{script}");
    let utf16: Vec<u8> = complet.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!("powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}", base64::engine::general_purpose::STANDARD.encode(utf16))
}

/// Système d'un serveur, demandé à son interpréteur de commandes : « windows », « linux », ou rien s'il ne répond pas.
pub async fn systeme(hote: &str) -> Option<&'static str> {
    let o = tokio::time::timeout(Duration::from_secs(20), ssh(hote).arg(SONDE).output()).await.ok()?.ok()?;
    systeme_lu(&String::from_utf8_lossy(&o.stdout))
}
/// sh, cmd et PowerShell remplacent chacun leur propre écriture de la variable OS
pub const SONDE: &str = "echo scx-%OS%-$env:OS";
pub fn systeme_lu(sortie: &str) -> Option<&'static str> {
    sortie.contains("scx-").then(|| if sortie.contains("Windows_NT") { "windows" } else { "linux" })
}

/// Lance un script court ; rend sa sortie, ou sa dernière ligne d'erreur.
pub async fn executer(m: &Machine, script: &str, secondes: u64) -> Result<String, String> {
    let o = tokio::time::timeout(Duration::from_secs(secondes), ssh(&m.hote).arg(commande(script)).output())
        .await
        .map_err(|_| format!("{} ne répond pas en SSH", m.nom))?
        .map_err(|e| e.to_string())?;
    let sortie = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    if !o.status.success() {
        return Err(format!("{} : {}", m.nom, sortie.lines().last().filter(|l| !l.is_empty()).unwrap_or("échec")));
    }
    Ok(sortie)
}

/// Script qui range la clé publique lue sur l'entrée là où OpenSSH la cherche : pour un administrateur, un fichier
/// commun à part, ignoré si d'autres comptes peuvent l'écrire.
pub const AUTORISER: &str = r#"$ErrorActionPreference='Stop';$c=[Console]::In.ReadToEnd().Trim()
$adm=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$f=if($adm){"$env:ProgramData\ssh\administrators_authorized_keys"}else{"$env:USERPROFILE\.ssh\authorized_keys"}
New-Item -ItemType Directory -Force (Split-Path $f)|Out-Null
$t=if(Test-Path $f){[IO.File]::ReadAllText($f)}else{''}
if(-not $t.Contains($c)){if($t -and -not $t.EndsWith("`n")){$t+="`r`n"};[IO.File]::WriteAllText($f,$t+$c+"`r`n",[Text.UTF8Encoding]::new($false))}
if($adm){icacls $f /inheritance:r /grant '*S-1-5-32-544:F' '*S-1-5-18:F' /Q|Out-Null}"#;

/// Installe ou met à jour le serveur ; chaque ligne du script est donnée à `dire`. Err : la raison donnée par le script.
pub async fn installer(hote: &str, mut dire: impl FnMut(&str)) -> Result<(), String> {
    // SCX_SETUP_WINDOWS : un installateur de ce poste, envoyé au serveur (essai d'une version pas encore publiée)
    let mut depose = String::new();
    if let Some(local) = std::env::var_os("SCX_SETUP_WINDOWS") {
        let f = std::fs::File::open(&local).map_err(|e| format!("SCX_SETUP_WINDOWS : {e}"))?;
        let mut c = ssh(hote);
        c.arg(commande(r#"$f="$env:TEMP\ios-scrcpy-envoi.exe";$s=[IO.File]::Create($f);[Console]::OpenStandardInput().CopyTo($s);$s.Close();[Console]::Out.Write($f)"#));
        let o = tokio::time::timeout(Duration::from_secs(600), c.stdin(Stdio::from(f)).output()).await.map_err(|_| "envoi trop long")?.map_err(|e| e.to_string())?;
        depose = String::from_utf8_lossy(&o.stdout).trim().to_owned();
        if !o.status.success() || depose.is_empty() {
            return Err("envoi de l'installateur impossible".into());
        }
    }
    let script = INSTALLEUR.replace("__VERSION__", env!("CARGO_PKG_VERSION")).replace("__INSTALLATEUR__", &depose);
    let mut c: Command = ssh(hote);
    // trop long pour une ligne de commande : lu sur l'entrée
    c.arg(commande("[Console]::InputEncoding=[Text.UTF8Encoding]::new($false);$t=[Console]::In.ReadToEnd();& ([ScriptBlock]::Create($t.TrimStart([char]0xFEFF)))"));
    let mut enfant = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
    let mut entree = enfant.stdin.take().unwrap();
    entree.write_all(script.as_bytes()).await.map_err(|e| e.to_string())?;
    drop(entree);
    let mut lignes = BufReader::new(enfant.stdout.take().unwrap()).lines();
    let suivre = async {
        let mut fin = Err("l'installation s'est arrêtée en route".to_owned());
        while let Ok(Some(l)) = lignes.next_line().await {
            match l.trim() {
                "" => {}
                "FINI" => fin = Ok(()),
                l => match l.strip_prefix("ERREUR ") {
                    Some(e) => fin = Err(e.to_owned()),
                    None => dire(l),
                },
            }
        }
        fin
    };
    tokio::time::timeout(Duration::from_secs(1800), suivre).await.map_err(|_| "installation trop longue (30 min)".to_owned())?
}

/// Arrêt poli de la ferme : les sessions ferment WDA et verrouillent leur iPhone avant de partir.
const ARRETER: &str = r#"$f="$env:USERPROFILE\ios-ferme\arret-demande";if((Get-ScheduledTask 'ios-scrcpy ferme').State -eq 'Running'){[IO.File]::WriteAllText($f,'');for($i=0;$i -lt 120 -and (Test-Path $f);$i++){Start-Sleep -Milliseconds 500}};"#;
const DEMARRER: &str = "Start-ScheduledTask 'ios-scrcpy ferme';";

pub async fn action(m: &Machine, action: &str) -> Result<String, String> {
    let (script, fait) = match action {
        "ferme_relancer" => (format!("{ARRETER}{DEMARRER}"), "Ferme relancée : les iPhones redémarrent un par un"),
        "ferme_arreter" => (ARRETER.to_owned(), "Ferme arrêtée"),
        "ferme_demarrer" => (DEMARRER.to_owned(), "Ferme démarrée"),
        "usb_relancer" => (format!("{ARRETER}Restart-Service 'Apple Mobile Device Service' -Force;Start-Sleep 2;{DEMARRER}"), "USB relancé (service Apple, ferme)"),
        "redemarrer" => (format!("{ARRETER}shutdown /r /t 2"), "Serveur en cours de redémarrage (1 à 2 min)"),
        "eteindre" => (format!("{ARRETER}shutdown /s /t 2"), "Serveur en cours d'extinction"),
        "tunnel_relancer" => return Err("pas de tunnel à relancer sur un serveur Windows".into()),
        _ => return Err("action inconnue".into()),
    };
    executer(m, &format!("$ErrorActionPreference='Stop';try{{{script}}}catch{{$_.Exception.Message;exit 1}}"), 100).await?;
    Ok(fait.into())
}

/// Même sortie que le script Linux de `configurer_reveil` : if, mac, ip, ts, service, wol.
pub const REVEIL: &str = r#"$r=Get-NetRoute -DestinationPrefix '0.0.0.0/0'|Sort-Object {$_.RouteMetric+$_.InterfaceMetric}|Select-Object -First 1
$a=Get-NetAdapter -InterfaceIndex $r.InterfaceIndex;$ip=Get-NetIPAddress -InterfaceIndex $r.InterfaceIndex -AddressFamily IPv4|Select-Object -First 1
"if=$($a.Name)";"mac=$($a.MacAddress.Replace('-',':').ToLower())";"ip=$($ip.IPAddress)/$($ip.PrefixLength)"
$ts="$env:ProgramFiles\Tailscale\tailscale.exe";if(Test-Path $ts){"ts=$(& $ts ip -4 2>$null|Select-Object -First 1)"}
try{Set-NetAdapterPowerManagement -Name $a.Name -WakeOnMagicPacket Enabled -ErrorAction Stop;'service=ok'}catch{}
if((Get-NetAdapterPowerManagement -Name $a.Name -ErrorAction SilentlyContinue).WakeOnMagicPacket -eq 'Enabled'){'wol=g'}"#;

pub const TAILSCALE_ETAT: &str = r#"& "$env:ProgramFiles\Tailscale\tailscale.exe" status --json"#;

/// Écrit l'entrée dans un fichier, lisible par ce compte, les administrateurs et le système seulement.
pub fn ecrire_secret(fichier: &str) -> String {
    format!(
        r#"$ErrorActionPreference='Stop';$f='{}';New-Item -ItemType Directory -Force (Split-Path $f)|Out-Null
[IO.File]::WriteAllText($f,[Console]::In.ReadToEnd());$u=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
icacls $f /inheritance:r /grant "*${{u}}:F" '*S-1-5-18:F' '*S-1-5-32-544:F' /Q|Out-Null"#,
        fichier.replace('\'', "''")
    )
}

/// Le jeton de la ferme, gardé dans le dossier personnel du serveur.
pub fn lire_fichier(chemin: &str) -> String {
    let c = chemin.replace('\'', "''");
    let c = c.strip_prefix("~/").map(|r| format!("(Join-Path $env:USERPROFILE '{r}')")).unwrap_or(format!("'{c}'"));
    format!("$f={c};if(Test-Path $f){{[Console]::Out.Write([IO.File]::ReadAllText($f))}}else{{[Console]::Error.Write('No such file');exit 1}}")
}


#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn systeme_reconnu() {
        assert_eq!(systeme_lu("scx-%OS%-:OS\n"), Some("linux"), "sh");
        assert_eq!(systeme_lu("scx-Windows_NT-$env:OS\r\n"), Some("windows"), "cmd");
        assert_eq!(systeme_lu("scx-%OS%-Windows_NT\r\n"), Some("windows"), "PowerShell");
        assert_eq!(systeme_lu(""), None);
    }

    #[test]
    fn commande_encodee_et_script_complet() {
        let c = commande("'é'");
        let b = base64::engine::general_purpose::STANDARD.decode(c.rsplit(' ').next().unwrap()).unwrap();
        let t = String::from_utf16(&b.chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>()).unwrap();
        assert!(t.ends_with("'é'"));
        for x in ["__VERSION__", "__INSTALLATEUR__"] {
            assert_eq!(INSTALLEUR.matches(x).count(), 2, "{x} : en tête, et dans le commentaire");
        }
        assert!(INSTALLEUR.contains(&format!("$Tache = '{TACHE}'")) && ARRETER.contains(TACHE) && DEMARRER.contains(TACHE));
        assert!(commande(AUTORISER).len() < 8000, "cmd.exe coupe les lignes à 8191 caractères");
        assert!(lire_fichier("~/ios-ferme/jeton-chef").contains("'ios-ferme/jeton-chef'"));
    }

    /// Sur un vrai serveur : SCX_ESSAI_WINDOWS=hôte cargo test -p scx-app serveur_reel -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "demande un serveur Windows installé"]
    async fn serveur_reel() {
        let hote = std::env::var("SCX_ESSAI_WINDOWS").unwrap();
        assert_eq!(systeme(&hote).await, Some("windows"));
        let m = Machine { nom: "essai".into(), hote, port_api: 8700, fichier_jeton: "~/ios-ferme/jeton-chef".into(), reveil: None, systeme: "windows".into() };
        assert_eq!(crate::lire_jeton(&m).await.unwrap().trim().len(), 24);
        let ecoute = "[bool](Get-NetTCPConnection -LocalPort 8700 -State Listen -EA SilentlyContinue)";
        for (a, attendu) in [("ferme_arreter", "False"), ("ferme_demarrer", "True"), ("ferme_relancer", "True")] {
            let debut = std::time::Instant::now();
            println!("{a} : {}", action(&m, a).await.unwrap());
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(executer(&m, ecoute, 20).await.unwrap(), attendu, "{a}");
            println!("  en {:.1} s", debut.elapsed().as_secs_f32());
        }
        println!("{}", executer(&m, REVEIL, 60).await.unwrap().lines().filter(|l| !l.starts_with("mac=")).collect::<Vec<_>>().join(" "));
        assert!(executer(&m, TAILSCALE_ETAT, 20).await.unwrap().contains("BackendState"));
        // un secret : écrit tel quel, lu par ce compte, les administrateurs et le système seulement
        let f = executer(&m, r#"[Console]::Out.Write("$env:USERPROFILE\ios-ferme\essai-secret")"#, 20).await.unwrap();
        let mut c = ssh(&m.hote);
        c.arg(commande(&ecrire_secret(&f)));
        assert!(crate::ssh_avec_entree(c, "1234", 20).await.unwrap().0);
        let lu = executer(&m, &format!("{};'|'+(Get-Acl $f).Access.Count;Remove-Item $f", lire_fichier(&f)), 20).await.unwrap();
        assert_eq!(lu, "1234|3");
    }
}
