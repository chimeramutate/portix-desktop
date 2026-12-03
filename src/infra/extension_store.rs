//! The Store: the list in the `portix-extensions` repository, and packages
//! downloaded from it. A package is installed only when its size and sha256
//! match the list and its id and version match the entry.
//!
//! `PORTIX_STORE_INDEX=/path/extensions.json` reads the list from a file
//! instead, and then `download` may be a local path too: for extension
//! authors trying a registry, and for the demo, which uses no network.

use std::io::Read;

use portix_extension::package::{Package, sha256, unpack};
use portix_extension::registry::{self, Entry, INDEX_URL, MAX_INDEX};

use crate::infra::ssh::backend;

fn local_index() -> Option<String> {
    std::env::var("PORTIX_STORE_INDEX").ok().filter(|p| !p.is_empty())
}

fn get(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let response = ureq::get(url).call().map_err(|e| format!("Could not reach the Store: {e}"))?;
    let mut bytes = Vec::new();
    response.into_body().into_reader().take(max + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err("The Store sent more than it should.".into());
    }
    Ok(bytes)
}

/// The Store's entries. Blocks; run it off the UI thread.
pub fn fetch_index() -> Result<Vec<Entry>, String> {
    let json = match local_index() {
        Some(path) => std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?,
        None if backend::on() => return Err("The Store is not available in demo mode. Set PORTIX_STORE_INDEX to a local extensions.json to try it.".into()),
        None => String::from_utf8(get(INDEX_URL, MAX_INDEX as u64)?).map_err(|_| "The Store's list is not text.".to_string())?,
    };
    registry::parse(&json)
}

/// Downloads `entry`'s package and checks it against the entry.
pub fn download(entry: &Entry) -> Result<Package, String> {
    let bytes = match local_index() {
        Some(_) if !entry.download.starts_with("https://") => std::fs::read(&entry.download).map_err(|e| e.to_string())?,
        _ if backend::on() => return Err("Nothing is downloaded in demo mode.".into()),
        _ => get(&entry.download, entry.size)?,
    };
    if bytes.len() as u64 != entry.size || sha256(&bytes) != entry.sha256 {
        return Err(format!("The download of {} does not match the Store's checksum, so it was not installed.", entry.name));
    }
    let package = unpack(&bytes)?;
    if package.manifest.id != entry.id || package.manifest.version != entry.version {
        return Err(format!("The package is {} {}, but the Store lists {} {}.", package.manifest.id, package.manifest.version, entry.id, entry.version));
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn package(id: &str) -> Vec<u8> {
        let toml = format!("id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\nschema_version = 1\n");
        let p = portix_extension::package::from_files(BTreeMap::from([("extension.toml".to_owned(), toml.into_bytes())])).unwrap();
        portix_extension::package::pack(&p).unwrap()
    }

    #[test]
    fn installs_only_what_the_list_vouches_for() {
        let dir = std::env::temp_dir().join(format!("portix-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = package("good");
        let file = |name: &str, bytes: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            p.display().to_string()
        };
        let entry = |id: &str, download: String, bytes: &[u8]| Entry {
            id: id.into(),
            name: id.into(),
            version: "0.1.0".into(),
            description: String::new(),
            authors: vec![],
            repository: String::new(),
            download,
            sha256: sha256(bytes),
            size: bytes.len() as u64,
        };
        let ok = entry("good", file("good.tar.gz", &good), &good);
        let mut tampered = ok.clone();
        tampered.sha256 = sha256(b"something else");
        let liar = entry("other", file("liar.tar.gz", &good), &good);
        // `download` paths only count with a local list; the index must parse with https URLs.
        let index = dir.join("extensions.json");
        let mut listed = ok.clone();
        listed.download = "https://example.com/good.tar.gz".into();
        std::fs::write(&index, registry::render(&[listed])).unwrap();
        // SAFETY: the only test that reads this variable.
        unsafe { std::env::set_var("PORTIX_STORE_INDEX", &index) };
        assert_eq!(fetch_index().unwrap()[0].id, "good");
        assert_eq!(download(&ok).unwrap().manifest.id, "good");
        assert!(download(&tampered).unwrap_err().contains("checksum"));
        assert!(download(&liar).unwrap_err().contains("Store lists other"));
        unsafe { std::env::remove_var("PORTIX_STORE_INDEX") };
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
