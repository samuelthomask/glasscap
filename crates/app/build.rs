//! Compiles the resource file with the version taken from Cargo.toml.

use std::path::Path;

fn main() {
    let version = env!("CARGO_PKG_VERSION");
    let out = std::env::var("OUT_DIR").unwrap();
    let template = std::fs::read_to_string("glasscap.rc").unwrap();
    let text = template
        .replace("@VERSION@", version)
        .replace("@COMMA@", &format!("{},0", version.replace('.', ",")))
        // rc.exe resolves the icon relative to the generated file.
        .replace(
            "@ICON@",
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("glasscap.ico")
                .display()
                .to_string()
                .replace('\\', "/"),
        );
    let rc = Path::new(&out).join("resources.rc");
    std::fs::write(&rc, text).unwrap();
    println!("cargo:rerun-if-changed=glasscap.rc");
    println!("cargo:rerun-if-changed=glasscap.ico");
    // Only the update helpers need HTTP: do not load it into the window.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:winhttp.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
