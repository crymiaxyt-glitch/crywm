// weep links libcef.so: find it next to the binary's lib dir once installed
// (<prefix>/lib/weep), or in the downloaded CEF while developing.
fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/cef");
    let dev = std::fs::read_dir(&root)
        .ok()
        .and_then(|rd| rd.flatten().map(|e| e.path().join("cef_linux_x86_64")).find(|p| p.join("libcef.so").exists()))
        .and_then(|p| p.canonicalize().ok());
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/weep");
    if let Some(d) = &dev {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", d.display());
        println!("cargo:rustc-env=WEEP_DEV_CEF={}", d.display());
    } else {
        println!("cargo:rustc-env=WEEP_DEV_CEF=");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
