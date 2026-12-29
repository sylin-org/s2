//! Compare local VuXML findings with cached package catalog versions.
//! Leave version ordering and vulnerability matching to pkg itself.
use super::{PKG_QUERY_TIMEOUT, run_cmd_capture, validate_package_name};
mod backports;
use s2_engine::SecurityReview;
use s2_spec::NamespaceReceipt;
use serde::Deserialize;
const PKG: &str = "/usr/local/sbin/pkg";
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

type Versions = BTreeMap<String, String>;

fn version_ok(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v.as_bytes()[0].is_ascii_alphanumeric()
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+,-".contains(&c))
}

#[derive(Deserialize)]
struct Audit {
    pkg_count: usize,
    #[serde(default)]
    packages: BTreeMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    version: String,
    issue_count: usize,
    issues: Vec<Issue>,
}

#[derive(Deserialize)]
struct Issue {
    #[serde(default)]
    cve: Vec<String>,
}

fn findings(exit: i32, raw: &str) -> Option<BTreeMap<String, Package>> {
    let data: Audit = serde_json::from_str(raw).ok()?;
    if exit != i32::from(data.pkg_count > 0) || data.pkg_count != data.packages.len() {
        return None;
    }
    for (name, row) in &data.packages {
        if validate_package_name(name).ok()? != *name
            || !version_ok(&row.version)
            || row.issue_count == 0
            || row.issue_count != row.issues.len()
        {
            return None;
        }
    }
    Some(data.packages)
}

fn run_native(start: Instant, program: &str, args: &[&str]) -> Option<(i32, String)> {
    let out = run_cmd_capture(
        program,
        args,
        PKG_QUERY_TIMEOUT.checked_sub(start.elapsed())?,
    )
    .ok()?;
    Some((out.exit_code?, String::from_utf8(out.stdout).ok()?))
}

pub(super) fn preview(start: Instant) -> Option<NamespaceReceipt> {
    let review = collect(
        |args| run_native(start, PKG, args),
        backports::Manifest::load,
        start,
    )?;
    let e = &review.evidence;
    let summary = format!(
        "Local VuXML found {} package issue(s). Verified backports cover {}. {} remain outstanding.",
        e["raw_findings"], e["verified_backport_findings"], e["outstanding_findings"]
    );
    let mut receipt = review.preview(start);
    receipt.message = format!("{summary} {}", receipt.message);
    Some(receipt)
}

// A package proof is all-or-nothing for its files, but applies only to
// issues for which every CVE is explicitly covered. Never suppress a row.
fn classify<'a>(
    affected: &BTreeMap<String, Package>,
    verify: impl Fn(&str, &str) -> Result<&'a [String], &'static str>,
) -> Value {
    let mut rows = Vec::new();
    let mut raw = 0;
    let mut covered = 0;
    let mut verified_packages = 0;
    for (name, pkg) in affected {
        let proof = verify(name, &pkg.version);
        let mut complete = true;
        for issue in &pkg.issues {
            raw += 1;
            let verdict = if issue.cve.is_empty() || !issue.cve.iter().all(|id| backports::cve(id))
            {
                Err("unidentified_issue")
            } else {
                proof.and_then(|ids| {
                    if issue.cve.iter().all(|id| ids.contains(id)) {
                        Ok("package_and_digests_match")
                    } else {
                        Err("cve_not_covered")
                    }
                })
            };
            complete &= verdict.is_ok();
            covered += usize::from(verdict.is_ok());
            if rows.len() < 128 {
                let ids: Vec<_> = issue
                    .cve
                    .iter()
                    .filter(|id| backports::cve(id))
                    .take(64)
                    .collect();
                rows.push(json!({"package":name,"version":pkg.version,"cves":ids,
                    "cves_incomplete":ids.len()!=issue.cve.len(),
                    "status":if verdict.is_ok() {"verified_backport"} else {"outstanding"},
                    "reason":verdict.unwrap_or_else(|reason|reason)}));
            }
        }
        verified_packages += usize::from(complete);
    }
    json!({"affected_packages":affected.len(), "raw_findings":raw,
        "verified_backport_packages":verified_packages,"outstanding_packages":affected.len()-verified_packages,
        "verified_backport_findings":covered,"outstanding_findings":raw-covered,
        "findings_truncated":rows.len()<raw,"findings":rows})
}

fn collect(
    run: impl Fn(&[&str]) -> Option<(i32, String)>,
    load: impl FnOnce() -> Result<backports::Manifest, &'static str>,
    start: Instant,
) -> Option<SecurityReview> {
    let audit = |specs: &[String]| {
        let mut args = vec!["audit", "--raw=json"];
        args.extend(specs.iter().map(String::as_str));
        let (exit, out) = run(&args)?;
        findings(exit, &out)
    };
    let affected = audit(&[])?;
    let mut candidates = Versions::new();
    // Bound native comparisons and receipt size. Never choose a repository
    // when configured catalogs disagree about its version.
    let checked = !affected.is_empty() && affected.len() <= 32;
    if checked {
        let (exit, rows) = run(&["rquery", "-U", "%n %v"])?;
        if exit != 0 || rows.is_empty() {
            return None;
        }
        let mut catalog = BTreeMap::new();
        for line in rows.lines() {
            let (name, v) = line.split_once(' ')?;
            if affected.contains_key(name) && version_ok(v) {
                let entry = catalog.entry(name).or_insert(Some(v));
                if *entry != Some(v) {
                    *entry = None
                }
            }
        }
        for (name, v) in catalog {
            let Some(v) = v else { continue };
            let installed = &affected[name].version;
            if v != installed {
                let (status, order) = run(&["version", "-t", installed, v])?;
                if status != 0 || !matches!(order.trim(), "<" | "=" | ">") {
                    return None;
                }
                if order.trim() == "<" {
                    candidates.insert(name.to_owned(), v.to_owned());
                }
            }
        }
        if !candidates.is_empty() {
            let specs: Vec<_> = candidates.iter().map(|(n, v)| format!("{n}-{v}")).collect();
            for (name, version) in audit(&specs)? {
                if candidates.remove(&name)? != version.version {
                    return None;
                }
            }
        }
    }
    let manifest = if affected.is_empty() {
        Err("no_findings")
    } else {
        load()
    };
    let mut evidence = classify(&affected, |name, v| match &manifest {
        Ok(m) => m.verified(name, v, start),
        Err(reason) => Err(*reason),
    });
    evidence["catalog_checked"] = json!(checked);
    evidence["newer_versions_without_local_findings"] = json!(candidates);
    evidence["base_system_checked"] = json!(false);
    Some(SecurityReview {
        backend: "freebsd/pkg",
        coverage: "local_vuxml_packages_only",
        evidence,
        steps: &[
            "Check VuXML and catalog freshness. Review pkg audit findings and dependencies for each proposed replacement.",
            "Review FreeBSD base system advisories separately. The local package audit excludes base updates.",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const HIT: &str = r#"{"pkg_count":1,"packages":{"liba":{"version":"1_1","issue_count":1,"issues":[{"cve":["CVE-2025-1000"]}]}}}"#;
    #[test]
    fn requires_consistent_audit_and_safe_arguments() {
        assert!(findings(0, HIT).is_none());
        assert!(findings(1, &HIT.replace("liba", "-F")).is_none());
        assert!(findings(1, &HIT.replace("1_1", "-v")).is_none());
        assert!(findings(1, r#"{"pkg_count":1}"#).is_none());
        assert!(findings(0, r#"{"pkg_count":0}"#).unwrap().is_empty());
    }

    #[test]
    fn catalog_must_be_unambiguous_newer_and_reaudited() {
        for (catalog, clean, expected) in [
            ("liba 2", true, 1),
            ("liba 2", false, 0),
            ("liba 2\nliba 3", true, 0),
        ] {
            let review = collect(
                |args| {
                    Some(match args {
                        ["audit", "--raw=json"] => (1, HIT.into()),
                        ["rquery", "-U", "%n %v"] => (0, catalog.into()),
                        ["version", "-t", "1_1", "2"] => (0, "<".into()),
                        ["audit", "--raw=json", "liba-2"] if clean => {
                            (0, r#"{"pkg_count":0}"#.into())
                        }
                        ["audit", "--raw=json", "liba-2"] => (1, HIT.replace("1_1", "2")),
                        _ => panic!("unexpected command"),
                    })
                },
                || Err("no_manifest"),
                Instant::now(),
            )
            .unwrap();
            assert_eq!(review.evidence["outstanding_findings"], 1);
            assert_eq!(
                review.evidence["newer_versions_without_local_findings"]
                    .as_object()
                    .unwrap()
                    .len(),
                expected
            );
        }
    }

    #[test]
    fn proof_never_clears_a_whole_package_or_partial_issue() {
        let data = json!({"pkg_count":1,"packages":{"liba":{"version":"1_1","issue_count":4,
            "issues":[{"cve":["CVE-2025-1000"]},{"cve":["CVE-2025-1001"]},
                {"cve":["CVE-2025-1000","CVE-2025-1001"]},{}]}}});
        let hit = findings(1, &data.to_string()).unwrap();
        let ids = ["CVE-2025-1000".into()];
        let e = classify(&hit, |_, _| Ok(&ids));
        assert_eq!(e["outstanding_packages"], 1);
        assert_eq!(e["verified_backport_packages"], 0);
        assert_eq!(e["raw_findings"], 4);
        assert_eq!(e["outstanding_findings"], 3);
        assert_eq!(e["verified_backport_findings"], 1);
        assert_eq!(e["findings"][0]["status"], "verified_backport");
        assert_eq!(e["findings"][2]["reason"], "cve_not_covered");
        assert_eq!(e["findings"][3]["reason"], "unidentified_issue");
        let drift = classify(&hit, |_, _| Err("digest_mismatch"));
        assert_eq!(drift["outstanding_findings"], 4);
        assert_eq!(drift["findings"][0]["reason"], "digest_mismatch");
    }

    #[test]
    fn empty_audit_needs_no_proof_and_malformed_counts_are_unavailable() {
        let review = collect(
            |_| Some((0, r#"{"pkg_count":0}"#.into())),
            || panic!(),
            Instant::now(),
        )
        .unwrap();
        assert_eq!(review.evidence["raw_findings"], 0);
        let mismatch = HIT.replace("issue_count\":1", "issue_count\":2");
        assert!(findings(1, &mismatch).is_none());
    }
}
