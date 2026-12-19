//! Embeds the application icon and version information into the Windows
//! executable. The GPUI crate already embeds the application manifest via its
//! own `windows-manifest` feature; this script only adds icon and version
//! resources so the resource IDs do not collide.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/commandeer.ico");
    println!("cargo:rerun-if-env-changed=COMMANDEER_RELEASE_VERSION");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    // Same rule as `profile::APP_VERSION`: packaging sets the release version.
    let version = env::var("COMMANDEER_RELEASE_VERSION")
        .or_else(|_| env::var("CARGO_PKG_VERSION"))
        .expect("package version");
    let numbers = version_numbers(&version);
    // `build.ps1` refuses to package an executable without this entry.
    let production = env::var_os("CARGO_FEATURE_PRODUCTION_PROFILE").is_some()
        && env::var("PROFILE").as_deref() == Ok("release");
    let storage_profile = if production { "production" } else { "preview" };
    let icon = manifest_dir
        .join("assets")
        .join("commandeer.ico")
        .display()
        .to_string()
        .replace('\\', "/");

    let rc_path = out_dir.join("commandeer-resources.rc");
    let rc = format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "commandeer"
      VALUE "FileDescription", "Commandeer"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "commandeer"
      VALUE "OriginalFilename", "commandeer.exe"
      VALUE "ProductName", "commandeer"
      VALUE "ProductVersion", "{version}"
      VALUE "StorageProfile", "{storage_profile}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = icon.replace('"', "'"),
        major = numbers[0],
        minor = numbers[1],
        patch = numbers[2],
        version = version.replace('"', "'"),
    );
    fs::write(&rc_path, rc).expect("write resource script");
    println!("cargo:rerun-if-changed={}", rc_path.display());

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("compile Windows resources");
}

fn version_numbers(version: &str) -> [u32; 3] {
    let mut parts = version.split('.');
    let mut numbers = [0u32; 3];
    for slot in &mut numbers {
        *slot = parts
            .next()
            .and_then(|part| part.split('-').next())
            .and_then(|part| part.parse().ok())
            .unwrap_or(0);
    }
    numbers
}
