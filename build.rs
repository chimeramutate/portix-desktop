//! Embeds every file icon in `assets/files` as `FILE_ICONS`, sorted by name,
//! and on Windows the app icon and the exe's name and version.

use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/files");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".svg").map(str::to_owned))
        .collect();
    names.sort();
    let rows: String = names
        .iter()
        .map(|n| format!("    ({n:?}, include_bytes!({:?})),\n", dir.join(format!("{n}.svg"))))
        .collect();
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("file_icons.rs");
    fs::write(out, format!("pub static FILE_ICONS: &[(&str, &[u8])] = &[\n{rows}];\n")).unwrap();
    #[cfg(windows)]
    windows_resource();
}

/// Icon 1 is the one gpui gives the window and the taskbar; Explorer and Task
/// Manager show the name and version.
#[cfg(windows)]
fn windows_resource() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).to_path_buf();
    let icon = root.join("assets/app-icon/portix.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let v = env::var("CARGO_PKG_VERSION").unwrap();
    let n: Vec<&str> = v.split(['.', '-']).take(3).collect();
    let nums = format!("{},{},{},0", n[0], n[1], n[2]);
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {nums}
PRODUCTVERSION {nums}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "The Portix Authors"
      VALUE "FileDescription", "Portix"
      VALUE "FileVersion", "{v}"
      VALUE "InternalName", "portix"
      VALUE "OriginalFilename", "portix.exe"
      VALUE "ProductName", "Portix"
      VALUE "ProductVersion", "{v}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = icon.display().to_string().replace('\\', "/"),
    );
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("portix.rc");
    fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().unwrap();
}
