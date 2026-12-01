//! Embeds every file icon in `assets/files` as `FILE_ICONS`, sorted by name.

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
}
