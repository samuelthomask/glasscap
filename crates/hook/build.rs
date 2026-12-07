fn main() {
    embed_resource::compile("hook.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
