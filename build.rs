fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set("FileDescription", "winshot");
        res.set("ProductName", "winshot");
        res.set("InternalName", "winshot");
        res.set("OriginalFilename", "winshot.exe");
        // RT_MANIFEST (id 1): DPI PerMonitorV2, caminhos longos, página de código UTF-8, asInvoker.
        res.set_manifest_file("app.manifest");
        res.compile().expect("falha ao embutir os recursos do Windows");
    }
    println!("cargo:rerun-if-changed=app.manifest");
}
