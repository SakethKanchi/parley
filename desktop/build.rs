use std::{env, fs, path::PathBuf};

/// Embeds the Windows icon and version into the exe. GPUI loads icon resource 1 for the
/// window and taskbar, and Explorer shows it and the version in the file's properties.
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    let workspace = manifest_dir.join("../Cargo.toml");
    let icon = manifest_dir.join("packaging/windows/parley.ico");
    println!("cargo:rerun-if-changed={}", workspace.display());
    println!("cargo:rerun-if-changed={}", icon.display());

    let version =
        workspace_version(&fs::read_to_string(&workspace).expect("read the workspace Cargo.toml"));
    let mut numbers: Vec<u16> = version
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse().expect("a numeric workspace version"))
        .collect();
    numbers.resize(4, 0);
    let numbers = numbers
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let icon = icon.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Parley"
      VALUE "FileDescription", "Parley"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "parley-desktop"
      VALUE "OriginalFilename", "parley-desktop.exe"
      VALUE "ProductName", "Parley"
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
    let rc_file = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("parley.rc");
    fs::write(&rc_file, rc).expect("write parley.rc");
    embed_resource::compile(&rc_file, embed_resource::NONE)
        .manifest_optional()
        .expect("compile the Windows resources");
}

/// `version` from `[workspace.package]`, the version the app shows and releases are tagged with.
fn workspace_version(manifest: &str) -> String {
    manifest
        .split("[workspace.package]")
        .nth(1)
        .and_then(|section| {
            section
                .lines()
                .take_while(|line| !line.starts_with('['))
                .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        })
        .expect("a [workspace.package] version")
        .to_owned()
}
