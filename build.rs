//! Compiles the Slint UI. On Windows it also embeds the program icon (resource 1,
//! used for the exe, the title bar and the taskbar) and the version information.
use std::path::PathBuf;

fn main() {
    slint_build::compile("ui/app.slint").expect("the Slint UI failed to compile");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"));
        let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets the output dir"));
        let icon = manifest.join("assets").join("icon.ico").display().to_string().replace('\\', "/");
        let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets the version");
        let quad = version.split('.').chain(std::iter::repeat("0")).take(4).collect::<Vec<_>>().join(",");
        let rc = format!(
            "1 ICON \"{icon}\"\n\
             1 VERSIONINFO\n\
             FILEVERSION {quad}\n\
             PRODUCTVERSION {quad}\n\
             BEGIN\n\
             BLOCK \"StringFileInfo\"\n\
             BEGIN\n\
             BLOCK \"040904b0\"\n\
             BEGIN\n\
             VALUE \"FileDescription\", \"Vela Player\"\n\
             VALUE \"FileVersion\", \"{version}\"\n\
             VALUE \"InternalName\", \"vela-player\"\n\
             VALUE \"OriginalFilename\", \"vela-player.exe\"\n\
             VALUE \"ProductName\", \"Vela Player\"\n\
             VALUE \"ProductVersion\", \"{version}\"\n\
             END\n\
             END\n\
             BLOCK \"VarFileInfo\"\n\
             BEGIN\n\
             VALUE \"Translation\", 0x409, 1200\n\
             END\n\
             END\n"
        );
        let rc_path = out.join("vela-player.rc");
        std::fs::write(&rc_path, rc).expect("could not write the resource script");
        embed_resource::compile(&rc_path, embed_resource::NONE).manifest_optional().expect("the icon could not be embedded");
    }
}
