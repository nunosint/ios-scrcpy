//! Ce qu'un proxy accepte, sans jamais afficher ses identifiants : ports <fichier.json> [nom:port…]
use scx_tunnel::mandataire::{Proxy, ouvrir};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let p = Proxy::de_json(&serde_json::from_slice(&std::fs::read(&a[1]).unwrap()).unwrap()).expect("proxy illisible");
    let defaut = ["www.cloudflare.com:443", "www.cloudflare.com:80", "courier.push.apple.com:5223", "courier.push.apple.com:443",
        "imap.gmail.com:993", "[2606:4700:4700::1111]:443", "1.1.1.1:443"].map(String::from).to_vec();
    for c in if a.len() > 2 { a[2..].to_vec() } else { defaut } {
        let t = std::time::Instant::now();
        let r = ouvrir(&p, &c).await;
        println!("{c:<34} {:>5} ms  {}", t.elapsed().as_millis(), r.map_or_else(|e| e.to_string(), |_| "ouvert".into()));
    }
}
