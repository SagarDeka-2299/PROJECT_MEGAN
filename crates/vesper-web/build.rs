//! Picks the web app to embed: the built one (`web/dist/index.html`, from
//! `npm run build` in `web/app`) when it is there, else the classic page
//! (`web/index.html`), so a Rust-only build still serves a working app.

use std::path::Path;

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let web = Path::new(&manifest).join("../../web");
    let built = web.join("dist/index.html");
    let classic = web.join("index.html");
    println!("cargo:rerun-if-changed={}", built.display());
    println!("cargo:rerun-if-changed={}", classic.display());
    println!("cargo:rerun-if-changed={}", web.join("login.html").display());
    println!("cargo::rustc-check-cfg=cfg(vesper_app_built)");
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let app = if built.is_file() {
        println!("cargo:rustc-cfg=vesper_app_built");
        built
    } else {
        println!("cargo:warning=web/dist/index.html not built (npm ci && npm run build in web/app): the classic web app is embedded");
        classic
    };
    std::fs::copy(&app, Path::new(&out).join("app.html")).expect("copying the web app");
}
