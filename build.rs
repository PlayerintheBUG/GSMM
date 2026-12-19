// Su Windows incorpora l'icona di GSMM nell'eseguibile (Esplora risorse,
// barra delle applicazioni, collegamenti dell'installer).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/icons/gsmm.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("packaging/icons/gsmm.ico");
            if let Err(e) = res.compile() {
                println!("cargo:warning=Icona Windows non incorporata: {e}");
            }
        }
    }
}
