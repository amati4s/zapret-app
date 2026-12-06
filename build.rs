fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=ui/icons/zprt.ico");
        let version = [
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
            "0",
        ]
        .join(",");
        let version_macro = format!("ZPRT_FILE_VERSION={version}");
        embed_resource::compile("windows.rc", [version_macro])
            .manifest_optional()
            .expect("embed Windows application icon");
    }
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            .with_bundled_translations("translations"),
    )
    .expect("compile Slint UI");
}
