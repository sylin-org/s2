//! Local evidence for managers without a verified security transaction.
//! No remote indexes, profile changes, refreshes or executable update steps.
use super::parse_xbps_updates;
use s2_engine::SecurityReview;
use serde_json::{Value, json};

#[cfg(unix)]
pub(super) fn review(
    init: super::InitSystem,
    managers: &[super::PackageManagerInfo],
    host: &str,
) -> Option<Result<super::NamespaceReceipt, super::S2Error>> {
    use super::{Duration, InitSystem, Instant, Path, S2Error, run_pkg_cmd};
    let manager = match managers.first().map(|p| p.name.as_str()) {
        Some(m @ ("apk" | "pacman" | "xbps" | "rpm-ostree" | "nix" | "guix")) => m,
        None | Some("flatpak")
            if init == InitSystem::Shepherd
                && Path::new("/run/current-system/profile/bin/guix").is_file() =>
        {
            "guix"
        }
        _ => return None,
    };
    let started = Instant::now();
    let query = |program: &str, args: &[&str]| {
        let timeout = Duration::from_secs(15).checked_sub(started.elapsed())?;
        let out = run_pkg_cmd(program, args, &[("LC_ALL", "C")], timeout, 8 * 1024 * 1024).ok()?;
        let empty = program == "pacman"
            && args == ["-Qu"]
            && out.exit_code == Some(1)
            && out.stdout.is_empty()
            && out.stderr.is_empty();
        (out.success || empty)
            .then(|| String::from_utf8(out.stdout).ok())
            .flatten()
    };
    Some(collect(manager,query).map(|plan|plan.preview(started)).ok_or_else(|| S2Error::CapabilityUnavailable {
        namespace:"system.update.install".into(),host:host.into(),
        reason:format!("Cannot read complete local {manager} metadata for security review. Check installed tools and local indexes."),
        siblings:vec!["system.update.check".into()],
    }))
}

fn collect(
    manager: &str,
    query: impl Fn(&str, &[&str]) -> Option<String>,
) -> Option<SecurityReview> {
    let count = |program: &str, args: &[&str]| {
        let n = query(program, args)?
            .lines()
            .filter(|s| !s.trim().is_empty())
            .count();
        (n > 0).then_some(n)
    };
    let packages = |backend, installed, pending, steps| SecurityReview {
        backend,
        coverage: "unclassified_local_packages",
        evidence: json!({"installed_packages":installed,"unclassified_changes":pending}),
        steps,
    };
    match manager {
        "apk" => {
            let installed = count("apk", &["--no-network", "list", "--installed"])?;
            let pending = query("apk", &["--no-network", "list", "--upgradable"])?;
            Some(packages(
                "linux/apk",
                installed,
                pending.lines().count(),
                &[
                    "Match installed origins and repository branches against Alpine SecDB.",
                    "Check fixed versions and review the complete apk dependency transaction before installation.",
                ],
            ))
        }
        "pacman" => {
            let installed = count("pacman", &["-Qq"])?;
            let pending = query("pacman", &["-Qu"])?;
            Some(packages(
                "linux/pacman",
                installed,
                pending.lines().count(),
                &[
                    "Match installed versions against Arch and derivative security advisories.",
                    "Review a separately authorized full system upgrade. Partial upgrades are unsupported.",
                ],
            ))
        }
        "xbps" => {
            let installed = count("xbps-query", &["-l"])?;
            let pending = query("xbps-install", &["-un"])?;
            let changes = parse_xbps_updates(&pending);
            if changes.len() != pending.lines().filter(|s| !s.trim().is_empty()).count() {
                return None;
            }
            Some(packages(
                "linux/xbps",
                installed,
                changes.len(),
                &[
                    "Compare installed revisions with Void security notices and package changes.",
                    "Review the complete XBPS transaction including library transitions.",
                ],
            ))
        }
        "nix" => Some(SecurityReview {
            backend: "linux/nix",
            coverage: "system_closure",
            evidence: json!({"active_store_paths":count("nix-store",&["-qR","/run/current-system"])?}),
            steps: &[
                "Review the active NixOS closure and pinned inputs against security advisories.",
                "Evaluate the patched inputs with nixos-rebuild dry-build and review the generation diff before switching.",
            ],
        }),
        "guix" => Some(SecurityReview {
            backend: "linux/guix",
            coverage: "system_profile",
            evidence: json!({"system_profile_entries":count("/run/current-system/profile/bin/guix",&["package","-p","/run/current-system/profile","-I"])?}),
            steps: &[
                "Inspect guix system describe and compare system packages with Guix security fixes and grafts.",
                "Review a new system generation separately. User profile upgrades do not replace the system generation.",
            ],
        }),
        "rpm-ostree" => {
            let status: Value =
                serde_json::from_str(&query("rpm-ostree", &["status", "--json"])?).ok()?;
            let mut booted = status["deployments"]
                .as_array()?
                .iter()
                .filter(|d| d["booted"] == true);
            let version = booted.next()?["version"].as_str()?;
            if booted.next().is_some() || version.is_empty() {
                return None;
            }
            let update = &status["cached-update"];
            Some(SecurityReview {
                backend: "linux/rpm-ostree",
                coverage: "atomic_image",
                evidence: json!({"booted_version":version,"cached_version":update["version"].as_str(),
                    "cached_image_advisories":update["advisories"].as_array().map(Vec::len)}),
                steps: &[
                    "Review the image publisher's security advisories and the rpm-ostree deployment diff.",
                    "Authorize any whole-image change separately. Image advisories do not classify each changed RPM.",
                ],
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviews_cannot_schedule_install_or_reboot() {
        for m in ["apk", "pacman", "xbps", "nix", "guix", "rpm-ostree"] {
            assert!(collect(m, |_, _| None).is_none());
            let review = collect(m, |program, args| {
                Some(
                    match program {
                        "rpm-ostree" => r#"{"deployments":[{"booted":true,"version":"1"}]}"#,
                        "xbps-install" => "pkg-1_2 update x86_64 repo",
                        _ if args.contains(&"-Qu") || args.contains(&"--upgradable") => "",
                        _ => "entry",
                    }
                    .into(),
                )
            })
            .unwrap()
            .preview(std::time::Instant::now());
            assert!(review.dry_run && review.native_action.is_none());
            let p = review.current.unwrap();
            assert_eq!(p["commands"], json!([]));
            assert_eq!(p["auto_reboot"], false);
            assert_eq!(p["executable"], false);
            assert!(p["security_candidate_count"].is_null());
        }
        assert!(collect("apt", |_, _| panic!()).is_none());
        assert!(collect("xbps", |_, _| Some("unexpected".into())).is_none());
        assert!(collect("rpm-ostree", |_, _| Some("{}".into())).is_none());
    }
}
