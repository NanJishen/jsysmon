fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "极限系统监控");
        res.set("FileDescription", "极限系统监控 (JSysMon) - 轻量级 Windows 系统监控悬浮面板");
        res.set("LegalCopyright", "MIT License");
        res.set("OriginalFilename", "jsysmon.exe");
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
