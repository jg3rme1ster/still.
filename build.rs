fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    if std::env::var_os("CARGO_FEATURE_DESKTOP").is_none() {
        return;
    }
    let mut resources = tauri_winres::WindowsResource::new();
    let root = std::env::var("CARGO_MANIFEST_DIR").expect("Projektordner");
    // GPUI loads the application icon from resource ID 1 when registering its
    // Windows class. tauri-winres' default ID 32512 leaves that class icon empty.
    resources.set_icon_with_id(&format!("{root}/icons/icon.ico"), "1");
    resources.set_manifest_file(&format!("{root}/app.manifest"));
    resources
        .set("ProductName", "still.")
        .set("FileDescription", "still. – Native GPUI Radio");
    resources
        .compile()
        .expect("Die Windows-Ressourcen konnten nicht gebaut werden.");
}
