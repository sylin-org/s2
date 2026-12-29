//! The trust anchor is a local administrator's independently tested file list.
//! Package annotations alone are self-assertions. Never execute package code.
use super::{run_native, validate_package_name, version_ok};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

const MANIFEST: &str = "/usr/local/etc/s2/security-backports.json";
type Check<T> = Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    schema: u32,
    packages: Vec<Proof>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    name: String,
    version: String,
    origin: String,
    built_by: String,
    base_sha256: String,
    cves: Vec<String>,
    files: Vec<FileProof>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileProof {
    path: String,
    sha256: String,
}

// Check the entire absolute path, including the file itself. A writable
// parent would allow replacing a root-owned file before sha256 opens it.
#[cfg(unix)]
fn trusted_file(path: &str, limit: u64) -> bool {
    use std::{os::unix::fs::MetadataExt, path::Path};
    let file = Path::new(path);
    file.ancestors().all(|part| {
        std::fs::symlink_metadata(part).is_ok_and(|m| {
            m.uid() == 0
                && m.mode() & 0o022 == 0
                && if part == file {
                    m.is_file() && m.len() <= limit
                } else {
                    m.is_dir()
                }
        })
    })
}

#[cfg(not(unix))]
fn trusted_file(_: &str, _: u64) -> bool {
    false
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) fn cve(id: &str) -> bool {
    let Some((year, number)) = id.strip_prefix("CVE-").and_then(|s| s.split_once('-')) else {
        return false;
    };
    year.len() == 4
        && (4..=16).contains(&number.len())
        && year
            .bytes()
            .chain(number.bytes())
            .all(|c| c.is_ascii_digit())
}

impl Manifest {
    pub(super) fn load() -> Check<Self> {
        use std::io::Read;
        const LIMIT: u64 = 65536;
        if !trusted_file(MANIFEST, LIMIT) {
            return Err("manifest_missing_or_untrusted");
        }
        let mut raw = Vec::new();
        std::fs::File::open(MANIFEST)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut raw))
            .map_err(|_| "manifest_unreadable")?;
        Self::parse(&raw).ok_or("invalid_manifest")
    }

    fn parse(raw: &[u8]) -> Option<Self> {
        let m: Self = serde_json::from_slice(raw).ok()?;
        let mut names = BTreeSet::new();
        let mut paths = BTreeSet::new();
        if raw.len() > 65536 || m.schema != 1 || m.packages.len() > 32 {
            return None;
        }
        for p in &m.packages {
            let mut ids = BTreeSet::new();
            if validate_package_name(&p.name).ok()? != p.name
                || !names.insert(&p.name)
                || !version_ok(&p.version)
                || !version_ok(&p.built_by)
                || !p
                    .origin
                    .split_once('/')
                    .is_some_and(|(a, b)| version_ok(a) && version_ok(b))
                || !digest(&p.base_sha256)
                || p.cves.is_empty()
                || p.cves.len() > 64
                || !p.cves.iter().all(|id| cve(id) && ids.insert(id))
                || p.files.is_empty()
            {
                return None;
            }
            for f in &p.files {
                if !digest(&f.sha256)
                    || !paths.insert(&f.path)
                    || paths.len() > 128
                    || !f.path.starts_with("/usr/local/")
                    || f.path.len() > 1024
                    || f.path[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
                    || !f.path.bytes().all(|c| c.is_ascii_graphic())
                {
                    return None;
                }
            }
        }
        Some(m)
    }

    pub(super) fn verified(&self, name: &str, version: &str, start: Instant) -> Check<&[String]> {
        let proof = self
            .packages
            .iter()
            .find(|p| p.name == name)
            .ok_or("no_package_proof")?;
        if proof.version != version {
            return Err("version_mismatch");
        }
        proof.verify(
            |program, args| {
                let (exit, stdout) = run_native(start, program, args)?;
                (exit == 0).then_some(stdout)
            },
            |path| trusted_file(path, 64 * 1024 * 1024),
        )?;
        Ok(&proof.cves)
    }
}

impl Proof {
    fn verify(
        &self,
        run: impl Fn(&str, &[&str]) -> Option<String>,
        trusted: impl Fn(&str) -> bool,
    ) -> Check<()> {
        let query =
            |fmt: &str| run(super::PKG, &["query", fmt, &self.name]).ok_or("package_query_failed");
        let prefix = format!("{} {} {} ", self.name, self.version, self.origin);
        let annotations = query("%n %v %o %At %Av")?;
        let mut tags = BTreeMap::new();
        for line in annotations.lines() {
            let (key, value) = line
                .strip_prefix(&prefix)
                .and_then(|s| s.split_once(' '))
                .ok_or("identity_mismatch")?;
            if tags.insert(key, value).is_some() {
                return Err("duplicate_annotation");
            }
        }
        if tags.get("base_sha256") != Some(&self.base_sha256.as_str())
            || tags.get("built_by") != Some(&self.built_by.as_str())
            || tags.get("security_backports") != Some(&self.cves.join(",").as_str())
        {
            return Err("annotation_mismatch");
        }
        let mut required: BTreeSet<_> = self.files.iter().map(|f| f.path.as_str()).collect();
        let owner = format!("{} {} ", self.name, self.version);
        for line in query("%n %v %Fp")?.lines() {
            required.remove(line.strip_prefix(&owner).ok_or("identity_mismatch")?);
        }
        if !required.is_empty() {
            return Err("file_ownership_mismatch");
        }
        let mut args = vec!["-q"];
        for file in &self.files {
            if !trusted(&file.path) {
                return Err("untrusted_file");
            }
            args.push(&file.path);
        }
        let hashes = run("/sbin/sha256", &args).ok_or("file_check_failed")?;
        if !hashes
            .lines()
            .eq(self.files.iter().map(|f| f.sha256.as_str()))
        {
            return Err("digest_mismatch");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({"schema":1,"packages":[{"name":"liba","version":"1_1","origin":"devel/liba",
        "built_by":"builder","base_sha256":"a".repeat(64),"cves":["CVE-2025-1000"],
        "files":[{"path":"/usr/local/lib/a","sha256":"b".repeat(64)}]}]})
    }

    #[test]
    fn reject_ambiguous_empty_and_unsafe_proofs() {
        for (field, value) in [
            ("files", json!([])),
            ("cves", json!([])),
            ("cves", json!(["*"])),
            ("cves", json!(["CVE-2025-1000", "CVE-2025-1000"])),
            ("base_sha256", json!("invalid")),
            ("unexpected", json!(1)),
        ] {
            let mut m = fixture();
            m["packages"][0][field] = value;
            assert!(Manifest::parse(m.to_string().as_bytes()).is_none());
        }
        for path in [
            "-q",
            "/etc/shadow",
            "/usr/local/../etc/x",
            "/usr/local//x",
            "/usr/local/./x",
        ] {
            let mut m = fixture();
            m["packages"][0]["files"][0]["path"] = json!(path);
            assert!(Manifest::parse(m.to_string().as_bytes()).is_none());
        }
        let mut m = fixture();
        m["packages"] = json!([m["packages"][0], m["packages"][0]]);
        assert!(Manifest::parse(m.to_string().as_bytes()).is_none());
    }

    #[test]
    fn metadata_ownership_and_all_digests_are_required() {
        let manifest = Manifest::parse(fixture().to_string().as_bytes()).unwrap();
        assert_eq!(
            manifest.verified("liba", "2", Instant::now()),
            Err("version_mismatch")
        );
        assert_eq!(
            manifest.verified("libb", "1_1", Instant::now()),
            Err("no_package_proof")
        );
        let tags = format!(
            "liba 1_1 devel/liba base_sha256 {}\nliba 1_1 devel/liba built_by builder\nliba 1_1 devel/liba security_backports CVE-2025-1000\n",
            "a".repeat(64)
        );
        for fault in [
            "none",
            "builder",
            "origin",
            "annotation",
            "ownership",
            "unsafe",
            "digest",
            "extra",
            "timeout",
        ] {
            let result = manifest.packages[0].verify(
                |program, args| match (program, args) {
                    (super::super::PKG, ["query", "%n %v %o %At %Av", "liba"]) => {
                        Some(match fault {
                            "builder" => tags.replace("builder", "different"),
                            "origin" => tags.replace("devel", "other"),
                            "annotation" => tags.replace("1000", "1001"),
                            _ => tags.clone(),
                        })
                    }
                    (super::super::PKG, ["query", "%n %v %Fp", "liba"]) => Some(
                        if fault == "ownership" {
                            "liba 1_1 /usr/local/lib/b"
                        } else {
                            "liba 1_1 /usr/local/lib/a"
                        }
                        .into(),
                    ),
                    ("/sbin/sha256", ["-q", "/usr/local/lib/a"]) => match fault {
                        "digest" => Some("c".repeat(64)),
                        "extra" => Some(format!("{}\n{}", "b".repeat(64), "c".repeat(64))),
                        "timeout" => None,
                        _ => Some("b".repeat(64)),
                    },
                    _ => panic!("unexpected command"),
                },
                |_| fault != "unsafe",
            );
            assert_eq!(result.is_ok(), fault == "none", "{fault}");
        }
    }
}
