fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        let source = "src/menu/input/ios_text_field.m";
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rustc-link-lib=framework=CoreText");
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .compile("cinnabar_text_field");
    }
}
