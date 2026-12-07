//! Compiles the resources with the version taken from Cargo.toml. The programs
//! to install come from the folder named by GLASSCAP_PAYLOAD. Without it the
//! setup still builds, so that `--workspace` works, but refuses to install.

use std::path::Path;

fn main() {
    let version = env!("CARGO_PKG_VERSION");
    let out = std::env::var("OUT_DIR").unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    // rc.exe resolves paths relative to the generated file, so make them whole.
    let path = |name: &str| here.join(name).display().to_string().replace('\\', "/");
    let template = std::fs::read_to_string("setup.rc").unwrap();
    let text = template
        .replace("@VERSION@", version)
        .replace("@COMMA@", &format!("{},0", version.replace('.', ",")))
        .replace("@ICON@", &path("../app/glasscap.ico"))
        .replace("@MANIFEST@", &path("setup.manifest"));
    let rc = Path::new(&out).join("resources.rc");
    std::fs::write(&rc, text).unwrap();
    for file in ["setup.rc", "setup.manifest", "../app/glasscap.ico"] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-env-changed=GLASSCAP_PAYLOAD");
    if std::env::var_os("GLASSCAP_PAYLOAD").is_none() {
        let empty = Path::new(&out).join("no-payload");
        std::fs::create_dir_all(&empty).unwrap();
        for name in ["glasscap.exe", "glasscap_hook.dll"] {
            std::fs::write(empty.join(name), []).unwrap();
        }
        println!("cargo:rustc-env=GLASSCAP_PAYLOAD={}", empty.display());
    }
    // Setup is often run from the Downloads folder: take DLLs from System32 only.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
