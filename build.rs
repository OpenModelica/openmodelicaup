fn main() {
    println!("cargo:rerun-if-changed=openmodelicaup.rc");
    println!("cargo:rerun-if-changed=openmodelicaup.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("openmodelicaup.rc", embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }
}
