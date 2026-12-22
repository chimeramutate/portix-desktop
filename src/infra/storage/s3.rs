//! S3 and compatible services over plain HTTPS, signed with AWS Signature V4.

use std::io::Read;

use hmac::{Hmac, Mac};
use portix_ssh::domain::sftp::RemoteFileEntry;
use sha2::{Digest, Sha256};
use ureq::http::Response;
use ureq::{Body, SendBody};

use super::{NOT_A_FOLDER, agent, net_error, enc, file_entry, status_error};
use crate::domain::sftp::files::safe_remote_name;
use crate::domain::storage::{norm, s3_endpoint, s3_locate, split_url};

/// The body is not hashed: it can be a large file read once. TLS guards it.
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";
const PAGE_LIMIT: u64 = 16 << 20;

pub struct S3 {
    scheme: String,
    host: String,
    /// The endpoint's own path, e.g. `/s3` behind a proxy; usually empty.
    base: String,
    region: String,
    bucket: String,
    access: String,
    secret: String,
    path_style: bool,
    agent: ureq::Agent,
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac takes any key");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn sha_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn tag_text<'a>(n: roxmltree::Node<'a, '_>, tag: &str) -> &'a str {
    n.children().find(|c| c.has_tag_name(tag)).and_then(|c| c.text()).unwrap_or("")
}

fn iso_seconds(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s).map_or(0, |t| t.timestamp())
}

/// SigV4: the signed header names and the signature. `headers` are lowercase and sorted.
#[allow(clippy::too_many_arguments)]
fn signature(method: &str, uri: &str, query: &str, headers: &[(String, String)], payload: &str, stamp: &str, region: &str, secret: &str) -> (String, String) {
    let day = &stamp[..8];
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("{method}\n{uri}\n{query}\n{canonical_headers}\n{signed}\n{payload}");
    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}", sha_hex(canonical.as_bytes()));
    let mut key = hmac(format!("AWS4{secret}").as_bytes(), day);
    for part in [region, "s3", "aws4_request"] {
        key = hmac(&key, part);
    }
    (signed, hex::encode(hmac(&key, &to_sign)))
}

impl S3 {
    pub fn new(endpoint: &str, region: &str, bucket: &str, access: &str, secret: &str, path_style: bool) -> Result<Self, String> {
        let url = s3_endpoint(endpoint, region.trim());
        let (scheme, host, base) = split_url(&url).ok_or("The endpoint is not a valid URL.")?;
        let base = base.trim_matches('/');
        Ok(S3 {
            scheme: scheme.into(),
            host: host.into(),
            base: if base.is_empty() { String::new() } else { format!("/{base}") },
            region: region.trim().into(),
            bucket: bucket.trim().into(),
            access: access.trim().into(),
            secret: secret.into(),
            path_style,
            agent: agent(),
        })
    }

    /// Signs and sends one request. `key` may end in `/` (a folder marker).
    fn send(&self, method: &str, bucket: &str, key: &str, query: &[(&str, &str)], extra: &[(&str, String)], body: SendBody) -> Result<Response<Body>, String> {
        let (host, path) = match (bucket.is_empty(), self.path_style) {
            (true, _) => (self.host.clone(), format!("{}/", self.base)),
            (false, true) => (self.host.clone(), format!("{}/{bucket}/{key}", self.base)),
            (false, false) => (format!("{bucket}.{}", self.host), format!("{}/{key}", self.base)),
        };
        let uri = enc(&path, true);
        let mut q: Vec<(String, String)> = query.iter().map(|(k, v)| (enc(k, false), enc(v, false))).collect();
        q.sort();
        let query = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");

        let now = chrono::Utc::now();
        let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
        let day = now.format("%Y%m%d").to_string();
        let mut headers: Vec<(String, String)> = vec![
            ("host".into(), host.clone()),
            ("x-amz-content-sha256".into(), UNSIGNED.into()),
            ("x-amz-date".into(), stamp.clone()),
        ];
        headers.extend(extra.iter().map(|(k, v)| (k.to_lowercase(), v.trim().to_owned())));
        headers.sort();
        let (signed, signature) = signature(method, &uri, &query, &headers, UNSIGNED, &stamp, &self.region, &self.secret);
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let auth = format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", self.access);

        let url = format!("{}://{host}{uri}{}{query}", self.scheme, if query.is_empty() { "" } else { "?" });
        let mut req = ureq::http::Request::builder().method(method).uri(&url).header("authorization", auth);
        for (k, v) in &headers {
            if k != "host" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
        let req = req.body(body).map_err(|e| e.to_string())?;
        self.agent.run(req).map_err(net_error)
    }

    /// The response when it succeeded, else the error, with S3's own message.
    fn ok(mut res: Response<Body>) -> Result<Response<Body>, String> {
        let code = res.status().as_u16();
        if (200..300).contains(&code) {
            return Ok(res);
        }
        let text = res.body_mut().with_config().limit(64 << 10).read_to_string().unwrap_or_default();
        let msg = roxmltree::Document::parse(&text).ok().map(|d| tag_text(d.root_element(), "Message").to_owned()).unwrap_or_default();
        Err(status_error(code, &msg))
    }

    fn call(&self, method: &str, bucket: &str, key: &str, query: &[(&str, &str)], extra: &[(&str, String)]) -> Result<Response<Body>, String> {
        Self::ok(self.send(method, bucket, key, query, extra, SendBody::none())?)
    }

    fn xml(res: Response<Body>) -> Result<String, String> {
        res.into_body().with_config().limit(PAGE_LIMIT).read_to_string().map_err(|e| e.to_string())
    }

    fn locate<'a>(&'a self, path: &'a str) -> (&'a str, &'a str) {
        s3_locate(&self.bucket, path)
    }

    /// Every page of ListObjectsV2 under `prefix`; `delimiter` "/" gives one folder level.
    fn list_pages(&self, bucket: &str, prefix: &str, delimiter: &str, mut each: impl FnMut(roxmltree::Node)) -> Result<(), String> {
        let mut token = String::new();
        loop {
            let mut q = vec![("list-type", "2"), ("prefix", prefix)];
            if !delimiter.is_empty() {
                q.push(("delimiter", delimiter));
            }
            if !token.is_empty() {
                q.push(("continuation-token", token.as_str()));
            }
            let text = Self::xml(self.call("GET", bucket, "", &q, &[])?)?;
            let doc = roxmltree::Document::parse(&text).map_err(|_| "The server sent a listing Portix cannot read.".to_string())?;
            let root = doc.root_element();
            each(root);
            if tag_text(root, "IsTruncated") != "true" {
                return Ok(());
            }
            let next = tag_text(root, "NextContinuationToken");
            if next.is_empty() || next == token {
                return Ok(());
            }
            token = next.to_owned();
        }
    }

    pub fn list(&self, path: &str) -> Result<Vec<RemoteFileEntry>, String> {
        let dir = norm(path);
        let (bucket, key) = self.locate(&dir);
        let join = |name: &str| if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") };
        let mut out = Vec::new();
        if bucket.is_empty() {
            let text = Self::xml(self.call("GET", "", "", &[], &[])?)?;
            let doc = roxmltree::Document::parse(&text).map_err(|_| "The server sent a bucket list Portix cannot read.".to_string())?;
            for b in doc.descendants().filter(|n| n.has_tag_name("Bucket")) {
                out.push(file_entry(&join(tag_text(b, "Name")), true, 0, iso_seconds(tag_text(b, "CreationDate"))));
            }
            return Ok(out);
        }
        let prefix = if key.is_empty() { String::new() } else { format!("{key}/") };
        self.list_pages(bucket, &prefix, "/", |root| {
            for n in root.children() {
                if n.has_tag_name("CommonPrefixes") {
                    let name = tag_text(n, "Prefix").strip_prefix(prefix.as_str()).unwrap_or("").trim_end_matches('/');
                    // A key the server returns is untrusted: a name with `\`,
                    // `:` or `..` would escape the download folder on Windows.
                    if safe_remote_name(name) {
                        out.push(file_entry(&join(name), true, 0, 0));
                    }
                } else if n.has_tag_name("Contents") {
                    let name = tag_text(n, "Key").strip_prefix(prefix.as_str()).unwrap_or("");
                    // The folder's own marker object; and reject unsafe names.
                    if !name.contains('/') && safe_remote_name(name) {
                        let size = tag_text(n, "Size").parse().unwrap_or(0);
                        out.push(file_entry(&join(name), false, size, iso_seconds(tag_text(n, "LastModified"))));
                    }
                }
            }
        })?;
        // Listing a file must fail: callers tell files from folders that way.
        if out.is_empty() && !self.stat(&dir)?.is_directory {
            return Err(NOT_A_FOLDER.into());
        }
        Ok(out)
    }

    pub fn stat(&self, path: &str) -> Result<RemoteFileEntry, String> {
        let p = norm(path);
        let (bucket, key) = self.locate(&p);
        if key.is_empty() {
            return Ok(file_entry(&p, true, 0, 0));
        }
        let res = self.send("HEAD", bucket, key, &[], &[], SendBody::none())?;
        if res.status().is_success() {
            let h = |n: &str| res.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
            let modified = chrono::DateTime::parse_from_rfc2822(&h("last-modified")).map_or(0, |t| t.timestamp());
            return Ok(file_entry(&p, false, h("content-length").parse().unwrap_or(0), modified));
        }
        // No object: a folder exists if anything is under it.
        let mut found = false;
        let prefix = format!("{key}/");
        let text = Self::xml(self.call("GET", bucket, "", &[("list-type", "2"), ("prefix", &prefix), ("max-keys", "1")], &[])?)?;
        if let Ok(doc) = roxmltree::Document::parse(&text) {
            found = doc.descendants().any(|n| n.has_tag_name("Contents"));
        }
        if found { Ok(file_entry(&p, true, 0, 0)) } else { Err(status_error(404, "")) }
    }

    pub fn mkdir(&self, path: &str) -> Result<(), String> {
        let p = norm(path);
        let (bucket, key) = self.locate(&p);
        if key.is_empty() {
            return Err("Create buckets in your storage provider's console.".into());
        }
        Self::ok(self.send("PUT", bucket, &format!("{key}/"), &[], &[("content-length", "0".into())], SendBody::none())?).map(drop)
    }

    fn object<'a>(&'a self, p: &'a str) -> Result<(&'a str, &'a str), String> {
        match self.locate(p) {
            (_, "") => Err("Pick a file inside a bucket.".into()),
            found => Ok(found),
        }
    }

    pub fn put(&self, path: &str, data: Vec<u8>) -> Result<(), String> {
        let p = norm(path);
        let (bucket, key) = self.object(&p)?;
        let len = data.len().to_string();
        Self::ok(self.send("PUT", bucket, key, &[], &[("content-length", len)], SendBody::from_owned_reader(std::io::Cursor::new(data)))?).map(drop)
    }

    // ponytail: one PUT per file, so 5 GB at most; multipart upload if bigger files matter.
    pub fn put_stream(&self, path: &str, reader: &mut dyn Read, len: u64) -> Result<(), String> {
        let p = norm(path);
        let (bucket, key) = self.object(&p)?;
        Self::ok(self.send("PUT", bucket, key, &[], &[("content-length", len.to_string())], SendBody::from_reader(reader))?).map(drop)
    }

    pub fn get(&self, path: &str) -> Result<(u64, Box<dyn Read + Send>), String> {
        let p = norm(path);
        let (bucket, key) = self.object(&p)?;
        let res = self.call("GET", bucket, key, &[], &[])?;
        let total = res.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(0);
        Ok((total, Box::new(res.into_body().into_reader())))
    }

    /// The keys under `key/` (all levels), and `key` itself when it is an object.
    fn keys(&self, bucket: &str, key: &str) -> Result<Vec<String>, String> {
        let prefix = format!("{key}/");
        let mut keys = Vec::new();
        self.list_pages(bucket, &prefix, "", |root| {
            keys.extend(root.children().filter(|n| n.has_tag_name("Contents")).map(|n| tag_text(n, "Key").to_owned()));
        })?;
        if keys.is_empty() {
            keys.push(key.to_owned());
        }
        Ok(keys)
    }

    pub fn remove(&self, path: &str) -> Result<(), String> {
        let p = norm(path);
        let (bucket, key) = self.object(&p)?;
        // ponytail: one DELETE per object; DeleteObjects in batches of 1000 if big folders are slow.
        for k in self.keys(bucket, key)? {
            self.call("DELETE", bucket, &k, &[], &[])?;
        }
        Ok(())
    }

    pub fn copy(&self, from: &str, to: &str) -> Result<(), String> {
        let (f, t) = (norm(from), norm(to));
        let (fb, fk) = self.object(&f)?;
        let (tb, tk) = self.object(&t)?;
        if t.starts_with(&format!("{f}/")) {
            return Err("A folder cannot be copied into itself.".into());
        }
        for k in self.keys(fb, fk)? {
            let dest = format!("{tk}{}", &k[fk.len()..]);
            let source = enc(&format!("/{fb}/{k}"), true);
            self.call("PUT", tb, &dest, &[], &[("x-amz-copy-source", source)])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's published example key derivation (SigV4 docs, "Examples of how to derive a signing key").
    #[test]
    fn signing_key_matches_aws_example() {
        let mut k = hmac(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20120215");
        for part in ["us-east-1", "iam", "aws4_request"] {
            k = hmac(&k, part);
        }
        assert_eq!(hex::encode(k), "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d");
    }

    /// The GET Object example in the S3 SigV4 docs ("Signature Calculations for the Authorization Header").
    #[test]
    fn signature_matches_aws_get_object_example() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let h = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        let headers = [h("host", "examplebucket.s3.amazonaws.com"), h("range", "bytes=0-9"), h("x-amz-content-sha256", empty), h("x-amz-date", "20130524T000000Z")];
        let (signed, sig) = signature("GET", "/test.txt", "", &headers, empty, "20130524T000000Z", "us-east-1", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");
        assert_eq!(signed, "host;range;x-amz-content-sha256;x-amz-date");
        assert_eq!(sig, "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41");
    }

    #[test]
    fn endpoint_parts() {
        let s = S3::new("", "eu-west-1", "", "AK", "SK", false).unwrap();
        assert_eq!((s.scheme.as_str(), s.host.as_str(), s.base.as_str()), ("https", "s3.eu-west-1.amazonaws.com", ""));
        let s = S3::new("http://localhost:9000/s3/", "us-east-1", "b", "AK", "SK", true).unwrap();
        assert_eq!((s.host.as_str(), s.base.as_str()), ("localhost:9000", "/s3"));
    }
}
