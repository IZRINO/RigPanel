fn main() {
    // Build dependencies are selected for the host. Check the target too.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed=assets/rigpanel.rc");
        println!("cargo:rerun-if-changed=assets/rigpanel.ico");
        embed_resource::compile_for(
            "assets/rigpanel.rc",
            ["rigpanel-desktop"],
            embed_resource::ParamsIncludeDirs(["assets"]),
        )
        .manifest_required()
        .expect("failed to embed the RigPanel application icon");
    }
}
