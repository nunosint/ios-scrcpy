//! Greffe de l'écran dans le runner WDA : ajoute au binaire Mach-O (arm64, éventuellement dans une enveloppe
//! « fat ») une commande LC_LOAD_WEAK_DYLIB vers notre bibliothèque. Elle prend place dans le rembourrage qui
//! suit les commandes (des kilo-octets dans le runner d'Xcode) : rien d'autre ne bouge. Faible : sans la
//! bibliothèque, le runner démarre comme avant. Le binaire doit être sans signature (la ferme le signe ensuite).

const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const LC_SEGMENT_64: u32 = 0x19;
const LC_LOAD_DYLIB: u32 = 0x0c;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const S_ZEROFILL: u32 = 0x1;
const S_GB_ZEROFILL: u32 = 0xc;
const S_THREAD_LOCAL_ZEROFILL: u32 = 0x12;

fn lu32(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).ok_or_else(|| "binaire coupé".to_string())
}
fn be32(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|x| u32::from_be_bytes(x.try_into().unwrap())).ok_or_else(|| "binaire coupé".to_string())
}

/// Les bibliothèques chargées par une tranche arm64 (thin) : (commande, chemin).
pub fn bibliotheques(tranche: &[u8]) -> Result<Vec<(u32, String)>, String> {
    if lu32(tranche, 0)? != MH_MAGIC_64 {
        return Err("pas un Mach-O 64 bits".into());
    }
    let n = lu32(tranche, 16)? as usize;
    let mut o = 32;
    let mut r = Vec::new();
    for _ in 0..n {
        let (cmd, taille) = (lu32(tranche, o)?, lu32(tranche, o + 4)? as usize);
        if taille < 8 {
            return Err("commande de chargement invalide".into());
        }
        if [LC_LOAD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB].contains(&cmd) {
            let debut = o + lu32(tranche, o + 8)? as usize;
            let nom = tranche.get(debut..o + taille).ok_or("chemin coupé")?;
            let fin = nom.iter().position(|&c| c == 0).unwrap_or(nom.len());
            r.push((cmd, String::from_utf8_lossy(&nom[..fin]).into_owned()));
        }
        o += taille;
    }
    Ok(r)
}

/// Ajoute le chargement faible de `chemin` à une tranche arm64. Rend false si elle le charge déjà.
fn greffer_tranche(t: &mut [u8], chemin: &str) -> Result<bool, String> {
    if bibliotheques(t)?.iter().any(|(_, c)| c == chemin) {
        return Ok(false);
    }
    let (ncmds, taille_cmds) = (lu32(t, 16)? as usize, lu32(t, 20)? as usize);
    // première donnée de section dans le fichier : les commandes ne doivent pas la dépasser
    let mut o = 32;
    let mut premiere = t.len();
    for _ in 0..ncmds {
        let (cmd, taille) = (lu32(t, o)?, lu32(t, o + 4)? as usize);
        if cmd == LC_CODE_SIGNATURE {
            return Err("binaire signé : retire d'abord sa signature (codesign --remove-signature)".into());
        }
        if cmd == LC_SEGMENT_64 {
            let nsects = lu32(t, o + 64)? as usize;
            for s in 0..nsects {
                let sect = o + 72 + s * 80;
                let (taille_s, decalage, drapeaux) = (u64::from_le_bytes(t.get(sect + 40..sect + 48).ok_or("section coupée")?.try_into().unwrap()), lu32(t, sect + 48)? as usize, lu32(t, sect + 64)?);
                let genre = drapeaux & 0xff;
                if decalage > 0 && taille_s > 0 && ![S_ZEROFILL, S_GB_ZEROFILL, S_THREAD_LOCAL_ZEROFILL].contains(&genre) {
                    premiere = premiere.min(decalage);
                }
            }
        }
        o += taille;
    }
    let nom = chemin.as_bytes();
    let taille = (24 + nom.len() + 1).div_ceil(8) * 8;
    let debut = 32 + taille_cmds;
    if debut + taille > premiere {
        return Err(format!("pas de place pour la commande ({} octets libres, {taille} requis)", premiere.saturating_sub(debut)));
    }
    if t[debut..debut + taille].iter().any(|&c| c != 0) {
        return Err("le rembourrage après les commandes n'est pas vide".into());
    }
    let mut c = Vec::with_capacity(taille);
    for v in [LC_LOAD_WEAK_DYLIB, taille as u32, 24, 2, 0x1_0000, 0x1_0000] {
        c.extend_from_slice(&v.to_le_bytes());
    }
    c.extend_from_slice(nom);
    c.resize(taille, 0);
    t[debut..debut + taille].copy_from_slice(&c);
    t[16..20].copy_from_slice(&((ncmds + 1) as u32).to_le_bytes());
    t[20..24].copy_from_slice(&((taille_cmds + taille) as u32).to_le_bytes());
    Ok(true)
}

/// Ajoute le chargement faible de `chemin` à un binaire (thin arm64 ou fat). Rend false s'il le chargeait déjà.
pub fn greffer(binaire: &mut [u8], chemin: &str) -> Result<bool, String> {
    match (be32(binaire, 0)?, lu32(binaire, 0)?) {
        (FAT_MAGIC, _) => {
            let n = be32(binaire, 4)? as usize;
            let mut change = false;
            for i in 0..n {
                let a = 8 + i * 20;
                let (decalage, taille) = (be32(binaire, a + 8)? as usize, be32(binaire, a + 12)? as usize);
                let tranche = binaire.get_mut(decalage..decalage + taille).ok_or("tranche hors du fichier")?;
                change |= greffer_tranche(tranche, chemin)?;
            }
            Ok(change)
        }
        (_, MH_MAGIC_64) => greffer_tranche(binaire, chemin),
        _ => Err("pas un binaire Mach-O 64 bits".into()),
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    /// Un petit exécutable arm64 : en-tête, un LC_SEGMENT_64 __TEXT avec une section __text à 0x4000,
    /// et un LC_LOAD_DYLIB.
    fn binaire(signe: bool) -> Vec<u8> {
        let mut cmds = Vec::new();
        // LC_SEGMENT_64 (72 + 80)
        let mut seg = Vec::new();
        for v in [LC_SEGMENT_64, 152] {
            seg.extend_from_slice(&u32::to_le_bytes(v));
        }
        seg.extend_from_slice(b"__TEXT\0\0\0\0\0\0\0\0\0\0");
        seg.extend_from_slice(&[0u8; 32]); // vmaddr, vmsize, fileoff, filesize
        seg.extend_from_slice(&[0u8; 8]); // maxprot, initprot
        seg.extend_from_slice(&1u32.to_le_bytes()); // nsects
        seg.extend_from_slice(&0u32.to_le_bytes()); // flags
        let mut sect = vec![0u8; 80];
        sect[..7].copy_from_slice(b"__text\0");
        sect[16..23].copy_from_slice(b"__TEXT\0");
        sect[40..48].copy_from_slice(&0x100u64.to_le_bytes());
        sect[48..52].copy_from_slice(&0x4000u32.to_le_bytes());
        sect[64..68].copy_from_slice(&0x8000_0400u32.to_le_bytes());
        seg.extend_from_slice(&sect);
        cmds.extend_from_slice(&seg);
        let nom = b"/usr/lib/libSystem.B.dylib\0";
        let t = (24 + nom.len()).div_ceil(8) * 8;
        for v in [LC_LOAD_DYLIB, t as u32, 24, 2, 0x1_0000, 0x1_0000] {
            cmds.extend_from_slice(&v.to_le_bytes());
        }
        cmds.extend_from_slice(nom);
        cmds.resize(152 + t, 0);
        let mut n = 2;
        if signe {
            for v in [LC_CODE_SIGNATURE, 16, 0x5000, 0x100] {
                cmds.extend_from_slice(&u32::to_le_bytes(v));
            }
            n += 1;
        }
        let mut b = Vec::new();
        for v in [MH_MAGIC_64, 0x0100_000c, 0, 2, n, cmds.len() as u32, 0x0020_0085, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&cmds);
        b.resize(0x4000, 0);
        b.extend_from_slice(&[0xc0, 0x03, 0x5f, 0xd6].repeat(0x40)); // ret
        b
    }

    const CHEMIN: &str = "@executable_path/Frameworks/libscx_iphone.dylib";

    #[test]
    fn greffe_thin() {
        let mut b = binaire(false);
        let avant = b.clone();
        assert!(greffer(&mut b, CHEMIN).unwrap());
        assert_eq!(b.len(), avant.len());
        assert_eq!(&b[0x4000..], &avant[0x4000..], "le code ne bouge pas");
        let l = bibliotheques(&b).unwrap();
        assert_eq!(l, [(LC_LOAD_DYLIB, "/usr/lib/libSystem.B.dylib".into()), (LC_LOAD_WEAK_DYLIB, CHEMIN.into())]);
        assert_eq!(lu32(&b, 16).unwrap(), 3);
        // une seconde fois : rien
        let une = b.clone();
        assert!(!greffer(&mut b, CHEMIN).unwrap());
        assert_eq!(b, une);
    }

    #[test]
    fn greffe_fat() {
        let t = binaire(false);
        let mut b = Vec::new();
        for v in [FAT_MAGIC, 1, 0x0100_000c, 0, 0x4000, t.len() as u32, 14] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        b.resize(0x4000, 0);
        b.extend_from_slice(&t);
        let entete = b[..0x4000].to_vec();
        assert!(greffer(&mut b, CHEMIN).unwrap());
        assert_eq!(bibliotheques(&b[0x4000..]).unwrap().last().unwrap().1, CHEMIN);
        assert_eq!(b[..0x4000], entete[..], "en-tête fat inchangé");
    }

    #[test]
    fn refus() {
        let mut b = binaire(true);
        assert!(greffer(&mut b, CHEMIN).unwrap_err().contains("signé"));
        let mut b = binaire(false);
        let long = format!("@executable_path/{}", "x".repeat(0x4000));
        assert!(greffer(&mut b, &long).unwrap_err().contains("pas de place"));
        assert!(greffer(&mut [0u8; 64], CHEMIN).is_err());
        assert!(greffer(&mut [0u8; 2], CHEMIN).is_err());
    }

    /// Le vrai runner d'Xcode (s'il est là) : assez de place, et la greffe se relit.
    #[test]
    fn runner_d_xcode() {
        let p = "/Applications/Xcode.app/Contents/Developer/Platforms/iPhoneOS.platform/Developer/Library/Xcode/Agents/XCTRunner.app/XCTRunner";
        let Ok(mut b) = std::fs::read(p) else { return };
        // le runner d'Xcode est signé ad hoc : sa signature retirée comme le fait wda/construire.sh n'est pas
        // reproductible ici sans codesign ; on vérifie seulement qu'il se lit et charge XCTest.
        let t = if be32(&b, 0).unwrap() == FAT_MAGIC { be32(&b, 16).unwrap() as usize } else { 0 };
        assert!(bibliotheques(&b[t..]).unwrap().iter().any(|(_, c)| c.contains("XCTest")));
        assert!(greffer(&mut b, CHEMIN).is_err_and(|e| e.contains("signé")));
    }
}
