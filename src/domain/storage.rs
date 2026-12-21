//! Cloud storage connections (S3-compatible and WebDAV) opened in the Files
//! window, and the rules for a valid one. The secret (S3 secret key, WebDAV
//! password) never lives here.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Kind {
    /// AWS S3 or a compatible service (MinIO, Cloudflare R2, Wasabi, ...).
    #[serde(rename_all = "camelCase")]
    S3 {
        /// Empty: AWS, `https://s3.<region>.amazonaws.com`.
        #[serde(default)]
        endpoint: String,
        region: String,
        /// Empty: every bucket the key can list, one folder each.
        #[serde(default)]
        bucket: String,
        access_key_id: String,
        /// `endpoint/bucket/key` instead of `bucket.endpoint/key`; most non-AWS services want it.
        #[serde(default)]
        path_style: bool,
    },
    #[serde(rename_all = "camelCase")]
    WebDav { url: String, #[serde(default)] username: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conn {
    pub id: String,
    pub name: String,
    /// Shown with the SSH profiles, so it shares their group, color and tags.
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(flatten)]
    pub kind: Kind,
}

pub const MAX_NAME: usize = 60;

impl Kind {
    pub fn label(&self) -> &'static str {
        match self {
            Kind::S3 { .. } => "S3",
            Kind::WebDav { .. } => "WebDAV",
        }
    }
}

impl Conn {
    /// How the connection shows in the profile list, next to the SSH profiles.
    pub fn as_profile(&self) -> crate::domain::ssh::profiles::Profile {
        crate::domain::ssh::profiles::Profile {
            id: self.id.clone(),
            name: self.name.clone(),
            group: if self.group.is_empty() { "Production".into() } else { self.group.clone() },
            color: self.color.clone(),
            tags: self.tags.clone(),
            storage: Some(self.kind.clone()),
            ..Default::default()
        }
    }
}

/// The S3 endpoint to call: the one set, else AWS's for the region. No trailing slash.
pub fn s3_endpoint(endpoint: &str, region: &str) -> String {
    let e = endpoint.trim().trim_end_matches('/');
    if e.is_empty() { format!("https://s3.{region}.amazonaws.com") } else { e.to_owned() }
}

/// `scheme://host[:port]/rest` split into (scheme, host with port, rest without the leading `/`).
pub fn split_url(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    (!host.is_empty() && matches!(scheme, "http" | "https")).then_some((scheme, host, path))
}

/// Plain http is allowed only to this computer or a private network (a NAS at
/// home); anywhere else the secret would cross the internet in the clear.
pub fn plain_http_ok(host_port: &str) -> bool {
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host_port.rsplit_once(':').map_or(host_port, |(h, _)| h),
    };
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".lan") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => false,
    }
}

fn check_url(url: &str, what: &str) -> Result<(), String> {
    let Some((scheme, host, _)) = split_url(url.trim()) else {
        return Err(format!("{what} must start with https:// and name a server."));
    };
    if scheme == "http" && !plain_http_ok(host) {
        return Err(format!("{what} must use https://. Plain http is allowed only on this computer or a local network."));
    }
    Ok(())
}

/// A user-facing message for the first problem with `conn`; `others` are the
/// saved connections (the one being edited is skipped by id).
pub fn validate(conn: &Conn, others: &[Conn]) -> Result<(), String> {
    let name = conn.name.trim();
    if name.is_empty() {
        return Err("Name is required.".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("Name must be {MAX_NAME} characters or fewer."));
    }
    if others.iter().any(|o| o.id != conn.id && o.name.trim().to_lowercase() == name.to_lowercase()) {
        return Err("Another connection already has this name.".into());
    }
    match &conn.kind {
        Kind::S3 { endpoint, region, bucket, access_key_id, .. } => {
            if !endpoint.trim().is_empty() {
                check_url(endpoint, "Endpoint")?;
            }
            if region.trim().is_empty() {
                return Err("Region is required (us-east-1 for most non-AWS services).".into());
            }
            if bucket.trim().contains(['/', ' ']) {
                return Err("Bucket is a single name, without / or spaces.".into());
            }
            if access_key_id.trim().is_empty() {
                return Err("Access key ID is required.".into());
            }
        }
        Kind::WebDav { url, .. } => check_url(url, "URL")?,
    }
    Ok(())
}

/// A Files path made absolute and plain: `~`, `.` and `..` resolved, no
/// trailing slash, `/` for the root. Storage has no home folder, so `~` is the root.
pub fn norm(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." | "~" => {}
            ".." => drop(parts.pop()),
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// A Files path such as `/a/b/` without its leading and trailing slashes: `a/b`.
pub fn trim_path(path: &str) -> &str {
    path.trim_matches('/')
}

/// One remote entry name that can safely become a single local path component.
/// Backslashes and drive separators are rejected on every platform so the
/// same storage listing stays safe when copied on Windows.
pub fn safe_entry_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0', ':'])
}

/// `/bucket/key/…` split for an S3 connection: with a fixed bucket every path
/// is a key in it; without one the first part names the bucket.
pub fn s3_locate<'a>(fixed_bucket: &'a str, path: &'a str) -> (&'a str, &'a str) {
    let p = trim_path(path);
    if !fixed_bucket.is_empty() {
        return (fixed_bucket, p);
    }
    p.split_once('/').unwrap_or((p, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_entry_names_are_refused() {
        assert!(safe_entry_name("report.pdf"));
        for bad in ["", ".", "..", "a/b", "..\\..\\Startup\\x.bat", "C:x.dll", "x\0y"] {
            assert!(!safe_entry_name(bad), "{bad:?}");
        }
    }

    fn s3(endpoint: &str) -> Conn {
        Conn { id: "a".into(), name: "Backups".into(), group: String::new(), color: String::new(), tags: Vec::new(), kind: Kind::S3 { endpoint: endpoint.into(), region: "us-east-1".into(), bucket: String::new(), access_key_id: "AK".into(), path_style: true } }
    }

    #[test]
    fn urls_must_be_safe() {
        assert_eq!(validate(&s3(""), &[]), Ok(()), "AWS default");
        assert_eq!(validate(&s3("https://minio.example.com"), &[]), Ok(()));
        assert_eq!(validate(&s3("http://192.168.1.10:9000"), &[]), Ok(()), "home NAS");
        assert_eq!(validate(&s3("http://localhost:9000"), &[]), Ok(()));
        assert!(validate(&s3("http://minio.example.com"), &[]).unwrap_err().contains("https"));
        assert!(validate(&s3("ftp://x"), &[]).is_err());
        assert!(validate(&s3("minio.example.com"), &[]).is_err());
        let dav = |u: &str| Conn { id: "d".into(), name: "Cloud".into(), group: String::new(), color: String::new(), tags: Vec::new(), kind: Kind::WebDav { url: u.into(), username: "me".into() } };
        assert_eq!(validate(&dav("https://cloud.example.com/remote.php/dav/files/me"), &[]), Ok(()));
        assert!(validate(&dav("http://8.8.8.8/dav"), &[]).is_err());
        assert!(plain_http_ok("[::1]:8080") && plain_http_ok("10.0.0.5") && plain_http_ok("nas.local"));
        assert!(!plain_http_ok("example.com") && !plain_http_ok("100.64.0.1:80"));
    }

    #[test]
    fn rules() {
        assert_eq!(validate(&s3(""), &[s3("")]), Ok(()), "editing itself");
        let mut other = s3("");
        other.id = "b".into();
        assert_eq!(validate(&other, &[s3("")]), Err("Another connection already has this name.".into()));
        let mut c = s3("");
        if let Kind::S3 { bucket, .. } = &mut c.kind {
            *bucket = "a/b".into();
        }
        assert!(validate(&c, &[]).is_err());
    }

    #[test]
    fn paths() {
        assert_eq!(s3_endpoint("", "eu-west-1"), "https://s3.eu-west-1.amazonaws.com");
        assert_eq!(s3_endpoint("https://r2.example.com/", "auto"), "https://r2.example.com");
        assert_eq!(s3_locate("data", "/logs/a.txt"), ("data", "logs/a.txt"));
        assert_eq!(s3_locate("", "/data/logs/a.txt"), ("data", "logs/a.txt"));
        assert_eq!(s3_locate("", "/"), ("", ""));
        assert_eq!(norm("~"), "/");
        assert_eq!(norm("/a/./b/../c/"), "/a/c");
        assert_eq!(norm("/../x"), "/x");
        assert_eq!(split_url("https://h:9000/x/y"), Some(("https", "h:9000", "x/y")));
    }

    #[test]
    fn json_shape() {
        let j = serde_json::to_value(s3("")).unwrap();
        assert_eq!(j["kind"], "s3");
        assert!(j.get("accessKeyId").is_some() && j.get("pathStyle").is_some());
    }
}
