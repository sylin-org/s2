use super::*;

pub(super) fn render_host_rollup(r: &HostRollup, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let (suffix, caller) = match subject {
        Subject::Local => (" (this)", "caller"),
        Subject::Member(_) => ("", "executor"),
    };
    let _ = writeln!(out, "HOST TRIAGE: {}{suffix}", r.hostname);
    let os_label = if r
        .os_version
        .to_ascii_lowercase()
        .contains(&r.os_family.to_ascii_lowercase())
    {
        r.os_version.clone()
    } else {
        format!("{} {}", r.os_version, r.os_family)
    };
    let _ = writeln!(
        out,
        "  os           : {} (build {}, {})",
        os_label, r.kernel_build, r.arch
    );
    let _ = writeln!(
        out,
        "  cpu          : {} ({}c/{}t) | load: {:.1}%",
        r.cpu_brand,
        r.physical_cores,
        r.logical_cpus,
        r.cpu_usage_ratio * 100.0
    );
    let _ = writeln!(out, "  uptime       : {}", format_uptime(r.uptime_secs));
    let _ = writeln!(
        out,
        "  {caller:<12} : {} ({:?})",
        r.caller_user, r.elevation
    );

    let dram_used_mb = r.dram_total_mb.saturating_sub(r.dram_available_mb);
    let _ = writeln!(
        out,
        "  dram         : {} / {} ({:.1}% used, {} free)",
        format_mib(dram_used_mb),
        format_mib(r.dram_total_mb),
        r.dram_usage_ratio * 100.0,
        format_mib(r.dram_available_mb),
    );

    if r.gpu_count > 0 || r.vram_total_mb > 0 {
        let gpu_label = match (&r.gpu_primary, r.gpu_count) {
            (Some(name), n) if n > 1 => format!("{name} (+{} more)", n - 1),
            (Some(name), _) => name.clone(),
            (None, n) if n > 0 => format!("{n} GPU(s)"),
            (None, _) => "GPU".to_owned(),
        };
        if r.vram_total_mb > 0 {
            let vram_used_mb = r.vram_total_mb.saturating_sub(r.vram_available_mb);
            let vram_pct = (vram_used_mb as f64 / r.vram_total_mb as f64) * 100.0;
            let _ = writeln!(
                out,
                "  gpu / vram   : {} | {} / {} ({:.1}% used, {} free)",
                gpu_label,
                format_mib(vram_used_mb),
                format_mib(r.vram_total_mb),
                vram_pct,
                format_mib(r.vram_available_mb),
            );
        } else {
            let _ = writeln!(out, "  gpu / vram   : {} | 0 MiB dedicated VRAM", gpu_label);
        }
    } else {
        let _ = writeln!(out, "  gpu / vram   : none detected");
    }

    let storage_used_gib = (r.storage_total_gb - r.storage_available_gb).max(0.0);
    let storage_pct = if r.storage_total_gb > 0.0 {
        (storage_used_gib / r.storage_total_gb) * 100.0
    } else {
        0.0
    };
    let _ = writeln!(
        out,
        "  storage      : {} volume(s) | {} / {} ({:.1}% used, {} free)",
        r.storage_volumes,
        format_gib(storage_used_gib),
        format_gib(r.storage_total_gb),
        storage_pct,
        format_gib(r.storage_available_gb),
    );

    let _ = writeln!(
        out,
        "  services     : {}/{} up",
        r.services_up, r.services_total
    );
    let _ = writeln!(out, "  processes    : {} active", r.processes_total);
    let _ = writeln!(
        out,
        "  sockets      : {} listening ({} wildcard)",
        r.listening_sockets, r.wildcard_sockets
    );
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if r.capabilities.is_empty() {
            "-".to_owned()
        } else {
            r.capabilities.join(", ")
        }
    );

    match r.health {
        CardHealth::Ok => {
            let _ = writeln!(out, "  health       : OK (0 anomalies)");
        }
        CardHealth::Indeterminate => {
            let _ = writeln!(
                out,
                "  health       : INDETERMINATE (coverage={}, {} gap{})",
                r.coverage.state.as_str(),
                r.coverage.degraded_domains,
                if r.coverage.degraded_domains == 1 {
                    ""
                } else {
                    "s"
                }
            );
            for gap in r.coverage.gaps() {
                let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
                let _ = writeln!(
                    out,
                    "    [GAP] [{}] {} ({}) — {}",
                    gap.state.as_str(),
                    gap.domain,
                    gap.source,
                    reason
                );
            }
        }
        CardHealth::Attention => {
            let noun = if r.anomaly_count == 1 {
                "anomaly"
            } else {
                "anomalies"
            };
            if r.coverage.is_complete() {
                let _ = writeln!(
                    out,
                    "  health       : ATTENTION ({} {noun})",
                    r.anomaly_count
                );
            } else {
                let _ = writeln!(
                    out,
                    "  health       : ATTENTION ({} {noun}; coverage={}, {} gap{})",
                    r.anomaly_count,
                    r.coverage.state.as_str(),
                    r.coverage.degraded_domains,
                    if r.coverage.degraded_domains == 1 {
                        ""
                    } else {
                        "s"
                    }
                );
            }
            for f in &r.top_anomalies {
                doctor::write_anomaly_line(&mut out, f, "    ", subject);
            }
            if r.anomaly_count > r.top_anomalies.len() {
                let _ = writeln!(
                    out,
                    "    ... {} more",
                    r.anomaly_count - r.top_anomalies.len()
                );
            }
            for gap in r.coverage.gaps() {
                let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
                let _ = writeln!(
                    out,
                    "    [GAP] [{}] {} ({}) — {}",
                    gap.state.as_str(),
                    gap.domain,
                    gap.source,
                    reason
                );
            }
        }
    }

    out.push('\n');
    out.push_str(&subject.next(&[
        "s2 doctor",
        "s2 card",
        "s2 snapshot",
        "s2 watch system.service.inventory",
    ]));
    out
}

pub(super) fn render_card(card: &MachineCard, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "MACHINE CARD: {} ({})", card.id, card.mode.as_str());
    if card.port > 0 && !card.address.trim().is_empty() {
        let _ = writeln!(out, "  endpoint     : {}:{}", card.address, card.port);
    }
    let _ = writeln!(out, "  trust        : {}", card.trust.as_str());
    let https = card.https_url.trim();
    if !https.is_empty() {
        let _ = writeln!(out, "  https_url    : {https}");
    }
    let _ = writeln!(
        out,
        "  os / arch    : {} | {} ({}, init: {})",
        card.os, card.distro, card.arch, card.init
    );
    let _ = writeln!(
        out,
        "  cpu          : {} ({}c/{}t)",
        card.cpu_brand, card.cpu_cores, card.cpu_threads
    );

    let gpu_trimmed = card.gpu.trim();
    let has_gpu = !gpu_trimmed.is_empty() && !gpu_trimmed.eq_ignore_ascii_case("none");
    if card.vram_mb > 0 {
        if has_gpu {
            let _ = writeln!(
                out,
                "  memory       : {} MiB DRAM | {} MiB VRAM ({gpu_trimmed})",
                card.dram_mb, card.vram_mb
            );
        } else {
            let _ = writeln!(
                out,
                "  memory       : {} MiB DRAM | {} MiB VRAM",
                card.dram_mb, card.vram_mb
            );
        }
    } else if has_gpu {
        let _ = writeln!(
            out,
            "  memory       : {} MiB DRAM | 0 MiB VRAM ({gpu_trimmed})",
            card.dram_mb
        );
    } else {
        let _ = writeln!(
            out,
            "  memory       : {} MiB DRAM | no dedicated GPU VRAM",
            card.dram_mb
        );
    }

    let buses_trimmed = card.storage_buses.join(",");
    if buses_trimmed.is_empty() {
        let _ = writeln!(out, "  storage      : {} GB", card.storage_gb);
    } else {
        let _ = writeln!(
            out,
            "  storage      : {} GB ({buses_trimmed})",
            card.storage_gb
        );
    }

    let noun = if card.anomalies == 1 {
        "anomaly"
    } else {
        "anomalies"
    };
    let _ = writeln!(
        out,
        "  health       : {} ({} {noun}, coverage: {})",
        card.health.as_str(),
        card.anomalies,
        card.coverage.as_str()
    );

    let caps = &card.caps;
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if caps.is_empty() {
            "-".to_owned()
        } else {
            caps.join(", ")
        }
    );

    out.push('\n');
    out.push_str(&subject.next(&[
        "s2 doctor",
        "s2 peer.inventory",
        "s2 snapshot",
        "s2 watch system.service.inventory",
    ]));
    out
}
