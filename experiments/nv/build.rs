fn main() {
    println!("cargo:rerun-if-env-changed=SC_NV_HEADERS");
    let headers = std::env::var_os("SC_NV_HEADERS")
        .expect("Set SC_NV_HEADERS to nv-codec-headers n13.0.19.0 include/ffnvcodec");
    println!("cargo:rerun-if-changed=nv.cpp");
    println!("cargo:rerun-if-changed=blend.inc");
    println!("cargo:rerun-if-changed={}", headers.to_string_lossy());
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .flag("/EHsc")
        .include(headers)
        .file("nv.cpp")
        .compile("sc_nv");
}
