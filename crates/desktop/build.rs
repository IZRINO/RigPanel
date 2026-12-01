use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn main() {
    index_hardware_images().expect("failed to index RigPanel hardware art");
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

fn index_hardware_images() -> io::Result<()> {
    let crate_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = crate_dir.join("assets").join("hardware");
    println!("cargo:rerun-if-changed={}", source.display());

    let mut assets = Vec::new();
    for plugin in fs::read_dir(source)? {
        let plugin = plugin?;
        if !plugin.file_type()?.is_dir() {
            continue;
        }
        let id = plugin.file_name();
        let Some(id) = id.to_str() else { continue };
        for asset in fs::read_dir(plugin.path())? {
            let asset = asset?;
            if !asset.file_type()?.is_file() {
                continue;
            }
            let name = asset.file_name();
            let Some(name) = name.to_str() else { continue };
            if matches!(
                Path::new(name).extension().and_then(|ext| ext.to_str()),
                Some("png" | "webp")
            ) {
                assets.push((format!("hardware/{id}/{name}"), asset.path()));
            }
        }
    }

    assets.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("hardware_assets.rs");
    let mut index = fs::File::create(output)?;
    writeln!(index, "const HARDWARE_ASSETS: &[(&str, &[u8])] = &[")?;
    for (key, path) in assets {
        writeln!(index, "    ({key:?}, include_bytes!({path:?})),")?;
    }
    writeln!(index, "];")?;
    Ok(())
}
