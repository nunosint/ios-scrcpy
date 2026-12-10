// Mac : petit bout d'IOKit en C pour « rebrancher » un iPhone sans toucher au câble (réénumération USB).
fn main() {
    println!("cargo:rerun-if-changed=src/usb_mac.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new().file("src/usb_mac.c").compile("scx_usb_mac");
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }
}
