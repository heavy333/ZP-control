fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            println!("cargo:rustc-link-lib=synchronization");
        }
        let mut res = winresource::WindowsResource::new();
        if cfg!(target_os = "linux") {
            res.set_windres_path("x86_64-w64-mingw32-windres")
                .set_ar_path("x86_64-w64-mingw32-ar");
        }
        res.set_icon("../resources/mark.ico")
            .set("ProductName", "ZP control")
            .set("FileDescription", "ZP control")
            .set("OriginalFilename", "ZP control.exe")
            .compile()
            .expect("Windows resources");
    }
    println!("cargo:rerun-if-changed=../resources/mark.ico");
}
