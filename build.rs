fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
    println!("cargo:rerun-if-changed=assets/suzu.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut about = winresource::WindowsResource::new();
        about.set_icon("assets/suzu.ico").set("ProductName", "Suzu Music").set("FileDescription", "Suzu Music");
        about.compile().unwrap();
    }
}
