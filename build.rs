fn main() {
    println!("cargo:rerun-if-changed=logo.ico");
    println!("cargo:rerun-if-changed=dylr/assets");
    println!("cargo:rerun-if-changed=dylr/webui/assets");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("logo.ico")
            .set("ProductName", "StreamCap")
            .set("FileDescription", "StreamCap Live Recorder")
            .set("CompanyName", "南昌科宅网络科技有限公司")
            .set("LegalCopyright", "© 2026 南昌科宅网络科技有限公司")
            .compile()
            .expect("Windows resource compiler required");
    }
}
