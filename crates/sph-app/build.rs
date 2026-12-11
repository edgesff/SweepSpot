use std::path::PathBuf;

fn main() {
    // Use the Fluent style on every platform for a consistent look (it follows the OS
    // light/dark setting). Images are embedded in the exe (Slint's default for Rust, made
    // explicit): the app is one portable file and never reads its UI assets from disk.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    windows_resources();
}

/// Builds the icon (assets/app.ico, all sizes) and the version info shown in Explorer's
/// Properties and Task Manager into the Windows exe. The target, not the host, decides: the WSL
/// cross-build gets them too.
fn windows_resources() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo"));
    // Forward slashes: both rc.exe and windres accept them, and they need no escaping.
    let icon = manifest_dir.join("assets").join("app.ico").to_string_lossy().replace('\\', "/");

    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split(['.', '-', '+']).map(|p| p.parse::<u16>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    let numeric = format!("{},{},{},0", next(), next(), next());
    let name = "SweepSpot";
    let exe = "sweepspot";

    // Numeric constants instead of #include <winver.h>, so it compiles the same with rc.exe and
    // windres: VOS_NT_WINDOWS32 = 0x40004, VFT_APP = 1, US English + Unicode = 0x409, 1200.
    let rc = format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "{name}"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "{exe}"
            VALUE "OriginalFilename", "{exe}.exe"
            VALUE "ProductName", "{name}"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    let rc_path = out_dir.join("app.rc");
    std::fs::write(&rc_path, rc).expect("cannot write app.rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_required()
        .expect("embedding the Windows icon and version info failed (needs rc.exe or windres)");
}
