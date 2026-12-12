//! greffer <exécutable du runner> <chemin de la bibliothèque> : ajoute le chargement faible de l'écran
//! (crates/scx-iphone) au runner WDA. Utilisé par wda/greffer-ecran.sh.

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let [_, binaire, chemin] = a.as_slice() else {
        eprintln!("usage : greffer <exécutable> <chemin de la bibliothèque, ex. @executable_path/Frameworks/libscx_iphone.dylib>");
        std::process::exit(2);
    };
    let r = std::fs::read(binaire).map_err(|e| e.to_string()).and_then(|mut b| {
        let change = scx_iphone::macho::greffer(&mut b, chemin)?;
        if change {
            std::fs::write(binaire, &b).map_err(|e| e.to_string())?;
        }
        Ok(change)
    });
    match r {
        Ok(true) => println!("{binaire} : charge maintenant {chemin}"),
        Ok(false) => println!("{binaire} : charge déjà {chemin}"),
        Err(e) => {
            eprintln!("{binaire} : {e}");
            std::process::exit(1);
        }
    }
}
