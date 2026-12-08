fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=comctl6.manifest");
    println!("cargo:rerun-if-changed=../../packaging/Assets/newborg.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let _ = embed_resource::compile("app.rc", embed_resource::NONE);
    }
}
