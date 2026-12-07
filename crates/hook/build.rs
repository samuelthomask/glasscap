//! Compiles the resource file with the version taken from Cargo.toml.

use std::path::Path;

fn main() {
    let version = env!("CARGO_PKG_VERSION");
    let out = std::env::var("OUT_DIR").unwrap();
    let template = std::fs::read_to_string("hook.rc").unwrap();
    let text = template
        .replace("@VERSION@", version)
        .replace("@COMMA@", &format!("{},0", version.replace('.', ",")));
    let rc = Path::new(&out).join("resources.rc");
    std::fs::write(&rc, text).unwrap();
    println!("cargo:rerun-if-changed=hook.rc");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
