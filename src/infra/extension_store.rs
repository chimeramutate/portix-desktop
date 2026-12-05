//! The Store: the list in the `portix-extensions` repository, and packages
//! downloaded from it. A package is installed only when its size and sha256
//! match the list and its id and version match the entry.
//!
//! `PORTIX_STORE_INDEX=/path/extensions.json` reads the list from a file
//! instead, and a package is taken from that file's folder when one there
//! has the download's file name: for extension authors trying a registry,
//! and for the demo, which uses no network.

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
    let beside = local_index().and_then(|index| {
        let name = entry.download.rsplit('/').next()?.to_owned();
        let path = std::path::Path::new(&index).parent()?.join(name);
        path.is_file().then_some(path)
    });
    let bytes = match beside {
        Some(path) => std::fs::read(&path).map_err(|e| e.to_string())?,
        None if backend::on() => return Err("Nothing is downloaded in demo mode; put the package next to the local extensions.json.".into()),
        None => get(&entry.download, entry.size)?,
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
        let file = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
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
            provides: vec![],
            min_portix: None,
        };
        file("good.tar.gz", &good);
        file("liar.tar.gz", &good);
        let ok = entry("good", "https://example.com/good.tar.gz".into(), &good);
        let mut tampered = ok.clone();
        tampered.sha256 = sha256(b"something else");
        let liar = entry("other", "https://example.com/liar.tar.gz".into(), &good);
        // With a local list, packages come from its folder by file name.
        let index = dir.join("extensions.json");
        std::fs::write(&index, registry::render(std::slice::from_ref(&ok))).unwrap();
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
