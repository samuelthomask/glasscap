fn main() {
    embed_resource::compile("glasscap.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
