fn main() {
    println!("cargo:rerun-if-changed=logo.ico");
    println!("cargo:rerun-if-changed=dylr/assets");
    println!("cargo:rerun-if-changed=dylr/webui/assets");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("logo.ico")
            .set("ProductName", "StreamCap")
            .set("FileDescription", "StreamCap Live Recorder")
            .set("CompanyName", "a5768549")
            .set("LegalCopyright", "© 2026 a5768549 · MIT License")
            .compile()
            .expect("Windows resource compiler required");
    }
}
