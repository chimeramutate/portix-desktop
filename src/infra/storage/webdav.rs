//! WebDAV (Nextcloud, ownCloud, a NAS, Apache mod_dav) with Basic sign-in.

use std::io::Read;

use base64::Engine;
use portix_ssh::domain::sftp::RemoteFileEntry;
use ureq::http::Response;
use ureq::{Body, SendBody};

use super::{NOT_A_FOLDER, agent, net_error, dec, enc, file_entry, status_error};
use crate::domain::sftp::files::safe_remote_name;
use crate::domain::storage::{norm, split_url};

const PROPS: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>"#;

pub struct Dav {
    /// The URL without a trailing slash.
    base: String,
    /// Its path, decoded, without a trailing slash: stripped from listed hrefs.
    base_path: String,
    auth: Option<String>,
    agent: ureq::Agent,
}

impl Dav {
    pub fn new(url: &str, username: &str, password: &str) -> Result<Self, String> {
        let base = url.trim().trim_end_matches('/').to_owned();
        let (_, _, rest) = split_url(&base).ok_or("The URL is not valid.")?;
        let base_path = format!("/{}", dec(rest)).trim_end_matches('/').to_owned();
        let auth = (!username.is_empty() || !password.is_empty())
            .then(|| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))));
        Ok(Dav { base, base_path, auth, agent: agent() })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, enc(&norm(path), true))
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, String)], body: SendBody) -> Result<Response<Body>, String> {
        let mut req = ureq::http::Request::builder().method(method).uri(self.url(path));
        if let Some(a) = &self.auth {
            req = req.header("authorization", a.as_str());
        }
        for (k, v) in headers {
            req = req.header(*k, v.as_str());
        }
        let req = req.body(body).map_err(|e| e.to_string())?;
        let res = self.agent.run(req).map_err(net_error)?;
        let code = res.status().as_u16();
        if (200..300).contains(&code) { Ok(res) } else { Err(status_error(code, "")) }
    }

    fn call(&self, method: &str, path: &str, headers: &[(&str, String)]) -> Result<(), String> {
        self.send(method, path, headers, SendBody::none()).map(drop)
    }

    /// PROPFIND at `depth`; the entries with their absolute Files paths.
    fn propfind(&self, path: &str, depth: &str) -> Result<Vec<RemoteFileEntry>, String> {
        let headers = [("depth", depth.to_owned()), ("content-type", "application/xml; charset=utf-8".to_owned())];
        let res = self.send("PROPFIND", path, &headers, SendBody::from_owned_reader(std::io::Cursor::new(PROPS.as_bytes())))?;
        let text = res.into_body().with_config().limit(16 << 20).read_to_string().map_err(|e| e.to_string())?;
        Ok(self.parse(&text))
    }

    fn parse(&self, xml: &str) -> Vec<RemoteFileEntry> {
        let Ok(doc) = roxmltree::Document::parse(xml) else { return Vec::new() };
        let text = |n: roxmltree::Node, tag: &str| n.descendants().find(|c| c.has_tag_name(tag)).and_then(|c| c.text()).unwrap_or("").trim().to_owned();
        doc.descendants()
            .filter(|n| n.has_tag_name("response"))
            .filter_map(|r| {
                let href = text(r, "href");
                // An absolute URL or a path; both end in the path.
                let path = match split_url(&href) {
                    Some((_, _, rest)) => format!("/{rest}"),
                    None => href,
                };
                let path = dec(&path);
                let rel = path.strip_prefix(&self.base_path)?;
                let is_dir = r.descendants().any(|n| n.has_tag_name("collection"));
                let modified = chrono::DateTime::parse_from_rfc2822(&text(r, "getlastmodified")).map_or(0, |t| t.timestamp());
                let entry = file_entry(&norm(rel), is_dir, text(r, "getcontentlength").parse().unwrap_or(0), modified);
                // The href is untrusted: a decoded `\` or `:` in the final
                // component would escape the download folder on Windows.
                safe_remote_name(&entry.name).then_some(entry)
            })
            .collect()
    }

    pub fn list(&self, path: &str) -> Result<Vec<RemoteFileEntry>, String> {
        let me = norm(path);
        let (this, rest): (Vec<_>, Vec<_>) = self.propfind(&me, "1")?.into_iter().partition(|e| e.path == me);
        // Listing a file must fail: callers tell files from folders that way.
        if this.iter().any(|e| !e.is_directory) {
            return Err(NOT_A_FOLDER.into());
        }
        Ok(rest)
    }

    pub fn stat(&self, path: &str) -> Result<RemoteFileEntry, String> {
        let me = norm(path);
        self.propfind(&me, "0")?.into_iter().next().ok_or_else(|| status_error(404, ""))
    }

    pub fn mkdir(&self, path: &str) -> Result<(), String> {
        self.call("MKCOL", path, &[])
    }

    pub fn put(&self, path: &str, data: Vec<u8>) -> Result<(), String> {
        let len = data.len().to_string();
        self.send("PUT", path, &[("content-length", len)], SendBody::from_owned_reader(std::io::Cursor::new(data))).map(drop)
    }

    pub fn put_stream(&self, path: &str, reader: &mut dyn Read, len: u64) -> Result<(), String> {
        self.send("PUT", path, &[("content-length", len.to_string())], SendBody::from_reader(reader)).map(drop)
    }

    pub fn get(&self, path: &str) -> Result<(u64, Box<dyn Read + Send>), String> {
        let res = self.send("GET", path, &[], SendBody::none())?;
        let total = res.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(0);
        Ok((total, Box::new(res.into_body().into_reader())))
    }

    pub fn remove(&self, path: &str) -> Result<(), String> {
        self.call("DELETE", path, &[])
    }

    /// MOVE or COPY; never over something already there.
    fn transfer(&self, method: &str, from: &str, to: &str) -> Result<(), String> {
        self.call(method, from, &[("destination", self.url(to)), ("overwrite", "F".into()), ("depth", "infinity".into())])
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        self.transfer("MOVE", from, to)
    }

    pub fn copy(&self, from: &str, to: &str) -> Result<(), String> {
        self.transfer("COPY", from, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_paths_are_relative_to_the_url() {
        let d = Dav::new("https://cloud.example.com/remote.php/dav/files/me%20too/", "me", "pw").unwrap();
        assert_eq!(d.url("/My Docs/a.txt"), "https://cloud.example.com/remote.php/dav/files/me%20too/My%20Docs/a.txt");
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
 <d:response><d:href>/remote.php/dav/files/me%20too/My%20Docs/</d:href>
  <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
 <d:response><d:href>https://cloud.example.com/remote.php/dav/files/me%20too/My%20Docs/a%20b.txt</d:href>
  <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>12</d:getcontentlength>
  <d:getlastmodified>Tue, 01 Dec 2026 10:00:00 GMT</d:getlastmodified></d:prop></d:propstat></d:response>
</d:multistatus>"#;
        let got = d.parse(xml);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].path.as_str(), got[0].is_directory), ("/My Docs", true));
        assert_eq!((got[1].path.as_str(), got[1].name.as_str(), got[1].size_bytes), ("/My Docs/a b.txt", "a b.txt", 12));
        assert!(got[1].modified_unix_seconds > 0);
    }

    #[test]
    fn traversal_hrefs_are_dropped() {
        let d = Dav::new("https://cloud.example.com/dav/", "me", "pw").unwrap();
        // A server (or a man-in-the-middle) returns a final component that
        // decodes to a Windows traversal (%5C = backslash). It must not
        // become a downloadable entry: F-3 regression.
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
 <d:response><d:href>/dav/..%5C..%5CStartup%5Cx.bat</d:href>
  <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>4</d:getcontentlength></d:prop></d:propstat></d:response>
 <d:response><d:href>/dav/ok.txt</d:href>
  <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>4</d:getcontentlength></d:prop></d:propstat></d:response>
</d:multistatus>"#;
        let got = d.parse(xml);
        let names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["ok.txt"], "only the safe name survives");
    }
}

