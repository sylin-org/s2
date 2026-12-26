use super::*;

// ============================================================================
// Discovery & Orientation Renderers
// ============================================================================

pub(super) fn render_help(guide: &HelpGuide) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} -- {}", guide.name, guide.summary);
    out.push('\n');

    let _ = writeln!(out, "DISCOVERY (cold, zero hardware I/O):");
    let _ = writeln!(out, "  s2 this                        1-turn host triage card (OS, CPU, RAM, VRAM, anomalies)");
    let _ = writeln!(out, "  s2 card                        Pull-out hardware & capability spec tag (mDNS card)");
    let _ = writeln!(out, "  s2 doctor                      Cross-domain policy & bottleneck anomaly audit");
    let _ = writeln!(out, "  s2 describe                    List all domains, archetypes, capabilities & verbs");
    let _ = writeln!(out, "  s2 describe <domain>           Typed fields, enum variants, verbs & examples");
    let _ = writeln!(out, "  s2 ask \"<intent>\"              Resolve natural-language goal to CLI & Web commands");
    out.push('\n');

    let _ = writeln!(out, "QUERY GRAMMAR:");
    let _ = writeln!(
        out,
        "  s2 [this|lan/<host>] <domain> [key] [having <subcol>] [where <field> <op> <val> [and|or ...]]"
    );
    let _ = writeln!(
        out,
        "          [orderby <f> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists] [details] [as <fmt>]"
    );
    let _ = writeln!(out, "  domains   : {}", guide.domains.join(", "));
    let _ = writeln!(
        out,
        "  relations : having exports (devices) | having dependencies (services) | having pools (memory)"
    );
    let _ = writeln!(
        out,
        "  operators : eq/=  ne  gt  ge  lt  le  in  contains  startswith  endswith  ieq  isnull  isnotnull  and  or  not"
    );
    out.push('\n');

    let _ = writeln!(out, "BATCHING, MUTATIONS, FLEET, DRIFT & WATCH:");
    let _ = writeln!(
        out,
        "  batch     : then (sequential / mutate-then-watch) | also (concurrent scatter-gather)"
    );
    let _ = writeln!(
        out,
        "  mutate    : s2 service <id> start|stop|restart|enable|disable [--dry-run]"
    );
    let _ = writeln!(
        out,
        "  fleet     : s2 lan cards | s2 lan/all doctor | s2 lan/<host> <cmd>"
    );
    let _ = writeln!(
        out,
        "  drift     : s2 snapshot [path] | s2 diff <path>"
    );
    let _ = writeln!(
        out,
        "  watch     : s2 watch <domain> [key] [where ...] [take <n>] [within <dur>] [every <dur>] [--changes-only|--no-initial]"
    );
    let _ = writeln!(
        out,
        "  pipelines : s2 watch <src1> [+ <src2> ...] [take <n>] [within <dur>] as wav|aac|mp3|mp4|mjpeg [--out <file>]"
    );
    out.push('\n');

    let _ = writeln!(out, "WEB SERVER & OUTPUT FLAGS:");
    let _ = writeln!(
        out,
        "  web       : s2 serve [--bind 0.0.0.0:7722] [--read-only] [--no-mdns]"
    );
    let _ = writeln!(
        out,
        "  mcp       : s2 mcp  (2-tool stdio JSON-RPC 2.0 server: s2_discover, s2_exec)"
    );
    let _ = writeln!(
        out,
        "  flags     : --json (deterministic JSON / NDJSON), --compact (single-line JSON), --in <path>, --out <path>, --raw"
    );
    let _ = writeln!(
        out,
        "  formats   : as json | ndjson | cbor | cbor-seq | protobuf | proto | multipart/x-mixed-replace (mjpeg) | image/jpeg | image/png | wav | aac | mp3 | mp4"
    );

    if !guide.examples.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "EXAMPLES:");
        for ex in &guide.examples {
            let _ = writeln!(out, "  {ex}");
        }
        if !guide.examples.iter().any(|e| e.contains(" also ")) {
            let _ = writeln!(out, "  s2 memory also storage");
        }
        if !guide.examples.iter().any(|e| e.contains(" as wav")) {
            let _ = writeln!(out, "  s2 watch audio as wav --out clip.wav");
        }
        if !guide.examples.iter().any(|e| e.contains(" as mp4")) {
            let _ = writeln!(out, "  s2 watch screen.capture + audio as mp4 --out clip.mp4");
        }
    }

    trim_trailing_newline(out)
}

pub(super) fn render_describe_overview(ov: &SubstrateOverview) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "S2 SUBSTRATE OVERVIEW");
    let _ = writeln!(out, "  target       : {}", ov.target);
    let _ = writeln!(out, "  adapter      : {} ({})", ov.adapter, ov.os_family);
    let _ = writeln!(out, "  caller       : {} ({})", ov.caller_user, ov.elevation);
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if ov.capabilities.is_empty() {
            "-".to_owned()
        } else {
            ov.capabilities.join(", ")
        }
    );
    out.push('\n');

    let headers = ["DOMAIN", "ARCHETYPE", "FIELDS", "WATCH", "VERBS", "SUMMARY"];
    let right_align = [false, false, true, false, false, false];
    let table_rows: Vec<Vec<String>> = ov
        .domains
        .iter()
        .map(|d| {
            let verbs = if d.verbs.is_empty() {
                "-".to_owned()
            } else {
                d.verbs.join(",")
            };
            vec![
                d.domain.clone(),
                d.archetype.clone(),
                d.queryable_fields.to_string(),
                if d.supports_watch { "yes" } else { "-" }.to_owned(),
                verbs,
                truncate_cell(&d.summary, 76),
            ]
        })
        .collect();

    out.push_str(&render_table(&headers, &table_rows, &right_align));
    out.push('\n');
    out.push('\n');
    let _ = writeln!(out, "grammar: {}", ov.grammar_hint);
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 this",
        "s2 describe <domain>",
        "s2 ask \"<goal>\"",
    ]));

    out
}

pub(super) fn render_describe_domain(desc: &DomainDescriptor) -> String {
    let mut out = String::new();
    let aliases = if desc.aliases.is_empty() {
        String::new()
    } else {
        format!(" (aliases: {})", desc.aliases.join(", "))
    };
    let _ = writeln!(out, "DOMAIN: {}{aliases}", desc.domain);
    let _ = writeln!(out, "  archetype    : {}", desc.archetype);
    let _ = writeln!(out, "  summary      : {}", desc.summary);
    let _ = writeln!(
        out,
        "  adapter      : {} | elevation: {}",
        desc.adapter, desc.elevation_state
    );
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if desc.active_capabilities.is_empty() {
            "-".to_owned()
        } else {
            desc.active_capabilities.join(", ")
        }
    );
    let _ = writeln!(
        out,
        "  features     : point_lookup={} | watch={}",
        yes_no(desc.supports_point_lookup),
        yes_no(desc.supports_watch)
    );

    if !desc.fields.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "FIELDS ({}):", desc.fields.len());
        let headers = ["FIELD", "TYPE", "TAGS", "VARIANTS / DESCRIPTION"];
        let right_align = [false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .fields
            .iter()
            .map(|f| {
                let mut tags = Vec::new();
                if f.is_key {
                    tags.push("[key]");
                }
                if f.synthetic {
                    tags.push("[synthetic]");
                }
                let tag_str = if tags.is_empty() {
                    "-".to_owned()
                } else {
                    tags.join(" ")
                };
                let desc_col = if f.variants.is_empty() {
                    clean_single_line(&f.description)
                } else {
                    format!(
                        "{} -- {}",
                        f.variants.join("|"),
                        clean_single_line(&f.description)
                    )
                };
                vec![f.name.clone(), f.ty.clone(), tag_str, desc_col]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    if !desc.sub_collections.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "SUB-COLLECTIONS (having):");
        for sub in &desc.sub_collections {
            let field_names: Vec<&str> = sub.fields.iter().map(|f| f.name.as_str()).collect();
            let _ = writeln!(out, "  {} -- {}", sub.name, sub.description);
            let _ = writeln!(out, "    usage : {}", sub.usage);
            if !field_names.is_empty() {
                let _ = writeln!(out, "    fields: {}", field_names.join(", "));
            }
        }
    }

    if !desc.verbs.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "VERBS:");
        for v in &desc.verbs {
            let dry = if v.supports_dry_run { " [--dry-run]" } else { "" };
            let _ = writeln!(out, "  {}{dry} -- {}", v.verb, v.description);
            let _ = writeln!(out, "    converge: {}", v.convergence_watch);
        }
    }

    if !desc.examples.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "EXAMPLES:");
        for ex in &desc.examples {
            let _ = writeln!(out, "  - {}", ex.intent);
            let _ = writeln!(out, "    cli: {}", ex.cli);
            let _ = writeln!(out, "    web: {}", ex.web);
        }
    }

    let next_line = match desc.domain.as_str() {
        "lan" => format_next(&["s2 lan cards", "s2 lan/all doctor", "s2 watch lan"]),
        "doctor" => format_next(&["s2 doctor", "s2 this", "s2 snapshot"]),
        "this" | "card" => {
            let self_cmd = format!("s2 {}", desc.domain);
            format_next(&[&self_cmd, "s2 doctor", "s2 snapshot"])
        }
        domain => {
            let self_cmd = format!("s2 {domain}");
            let watch_cmd = format!("s2 watch {domain}");
            format_next(&[&self_cmd, &watch_cmd, "s2 doctor"])
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

pub(super) fn render_ask(ask: &AskResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "ASK CATALOG: \"{}\" (target: {})", ask.query, ask.target);
    let _ = writeln!(
        out,
        "  Command directions only — run one of the commands below for live host data."
    );

    if ask.matches.is_empty() {
        let _ = writeln!(out, "  (no matches)");
    } else {
        for m in &ask.matches {
            out.push('\n');
            let perm_label = if m.auth_status.eq_ignore_ascii_case("ok") {
                "ready"
            } else {
                m.auth_status.as_str()
            };
            let _ = writeln!(
                out,
                "#{} [{:.2}] {} (permissions: {})",
                m.rank, m.score, m.domain, perm_label
            );
            let _ = writeln!(out, "  what   : {}", m.intent);
            let _ = writeln!(out, "  run    : {}", m.cli);
            let _ = writeln!(out, "  web    : {}", m.web);
            let _ = writeln!(out, "  schema : {}", m.schema_cmd);
        }
    }

    out.push('\n');
    if !ask.tip.is_empty() {
        let _ = writeln!(out, "tip: {}", ask.tip);
    }
    let next_line = match ask.matches.first() {
        Some(first) => {
            let desc_cmd = format!("s2 describe {}", first.domain);
            format_next(&["run a command above", "s2 doctor", &desc_cmd])
        }
        None => format_next(&["run a command above", "s2 doctor", "s2 describe"]),
    };
    out.push_str(&next_line);

    out
}

// ============================================================================
// Host Rollup (`s2 this`) & Doctor Audit Renderers
// ============================================================================

pub(super) fn render_host_rollup(r: &ThisRollup) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "HOST TRIAGE: {} ({})", r.hostname, r.target);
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
        "  caller       : {} ({:?})",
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
                if r.coverage.degraded_domains == 1 { "" } else { "s" }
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
                    if r.coverage.degraded_domains == 1 { "" } else { "s" }
                );
            }
            for f in &r.top_anomalies {
                write_anomaly_line(&mut out, f, "    ");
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
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 card",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

pub fn render_setup(report: &SetupReport) -> String {
    let mut out = String::new();
    let elev_str = if report.caller_elevated {
        "elevated"
    } else {
        "standard"
    };
    let _ = writeln!(out, "S² HOST SETUP & READINESS: {}", report.host);
    let _ = writeln!(
        out,
        "  os / init    : {} ({}, init: {})",
        report.distro, report.os_family, report.init_system
    );
    let _ = writeln!(
        out,
        "  adapter      : {} | caller: {} ({})",
        report.adapter_id, report.caller, elev_str
    );
    let fleet_state = if report.ready_for_fleet {
        "ready"
    } else {
        "firewall/network action needed"
    };
    let _ = writeln!(
        out,
        "  status       : core=ready | fleet={fleet_state} | needed={} config={} optional={} ok={}",
        report.action_needed_count,
        report.manual_declarative_count,
        report.optional_count,
        report.satisfied_count
    );

    if let Some(n) = report.suggested_package_count.filter(|n| *n > 0) {
        let _ = writeln!(out, "  suggested      {n} optional packages · s2 package.suggestion.inventory");
    }

    if report.items.is_empty() {
        out.push_str("\n  No setup items reported by this host adapter.\n");
    } else {
        for &cat in SetupCategory::ALL {
            let group: Vec<_> = report.items.iter().filter(|i| i.category == cat).collect();
            if group.is_empty() {
                continue;
            }
            let _ = writeln!(out, "\n[{}]", cat.label());
            for item in group {
                let elev_tag = if item.requires_elevation {
                    if item.elevation_tool.is_empty() {
                        " [elevated]"
                    } else {
                        // Use format below to avoid lifetime mismatch
                        " [elev]"
                    }
                } else {
                    ""
                };
                if elev_tag == " [elev]" {
                    let _ = writeln!(
                        out,
                        "  [{}] {} [requires {}]  ({})",
                        item.status.badge(),
                        item.title,
                        item.elevation_tool,
                        item.id
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "  [{}] {}{}  ({})",
                        item.status.badge(),
                        item.title,
                        elev_tag,
                        item.id
                    );
                }
                let _ = writeln!(out, "    observed     : {}", item.detected_detail);
                if item.status != SetupItemStatus::satisfied {
                    let _ = writeln!(out, "    without this : {}", item.impact_without);
                    let _ = writeln!(out, "    unlocks      : {}", item.unlocks);
                    if let Some(ref snippet) = item.config_snippet {
                        out.push_str("    config       :\n");
                        for line in snippet.lines() {
                            let _ = writeln!(out, "      {line}");
                        }
                    }
                    if !item.native_commands.is_empty() {
                        out.push_str("    commands     :\n");
                        for cmd in &item.native_commands {
                            let _ = writeln!(out, "      $ {cmd}");
                        }
                    }
                }
            }
        }
    }

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 setup --check",
        "s2 setup --apply",
        "s2 setup --json",
        "s2 doctor",
    ]));
    out
}

pub(super) fn render_card(card: &MachineCard) -> String {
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
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 lan cards",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

pub(super) fn render_snapshot(snapshot: &HostSnapshot, saved_to: Option<&str>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "HOST SNAPSHOT: {}", snapshot.hostname);
    if let Some(path) = saved_to {
        let _ = writeln!(out, "  saved_to  : {path}");
    }
    let _ = writeln!(out, "  timestamp : {} ms", snapshot.timestamp_ms);
    let _ = writeln!(
        out,
        "  memory    : {} MiB DRAM used | {} MiB VRAM used",
        snapshot.dram_used_mb, snapshot.vram_used_mb
    );
    let _ = writeln!(
        out,
        "  counts    : {} sockets | {} services | {} processes | {} anomalies",
        snapshot.sockets.len(),
        snapshot.services.len(),
        snapshot.process_names.len(),
        snapshot.anomaly_keys.len()
    );
    out.push('\n');
    let next_line = match saved_to {
        Some(path) => {
            let diff_cmd = format!("s2 diff {path}");
            format_next(&[&diff_cmd, "s2 doctor", "s2 watch services"])
        }
        None => format_next(&["s2 doctor", "s2 watch services"]),
    };
    out.push_str(&next_line);
    out
}

pub(super) fn render_diff(diff: &HostDiff) -> String {
    let mut out = String::new();
    let status_tag = if diff.clean {
        "CLEAN"
    } else {
        "DRIFT DETECTED"
    };
    let _ = writeln!(out, "HOST DIFF: {} [{status_tag}]", diff.baseline_hostname);
    let _ = writeln!(
        out,
        "  memory    : DRAM {} | VRAM {}",
        format_signed_mib(diff.dram_delta_mb),
        format_signed_mib(diff.vram_delta_mb)
    );

    if diff.clean {
        let _ = writeln!(out, "  status    : no structural drift detected since baseline");
    } else {
        if !diff.sockets_added.is_empty() || !diff.sockets_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "SOCKETS (+{} / -{}):",
                diff.sockets_added.len(),
                diff.sockets_removed.len()
            );
            for s in &diff.sockets_added {
                let _ = writeln!(out, "  + {s}");
            }
            for s in &diff.sockets_removed {
                let _ = writeln!(out, "  - {s}");
            }
        }

        if !diff.services_changed.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "SERVICES CHANGED ({}):", diff.services_changed.len());
            for svc in &diff.services_changed {
                let _ = writeln!(out, "  ~ {}: {} -> {}", svc.id, svc.before, svc.after);
            }
        }

        if !diff.processes_added.is_empty() || !diff.processes_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "PROCESSES (+{} / -{}):",
                diff.processes_added.len(),
                diff.processes_removed.len()
            );
            for p in &diff.processes_added {
                let _ = writeln!(out, "  + {p}");
            }
            for p in &diff.processes_removed {
                let _ = writeln!(out, "  - {p}");
            }
        }

        if !diff.anomalies_added.is_empty() || !diff.anomalies_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "ANOMALIES (+{} / -{}):",
                diff.anomalies_added.len(),
                diff.anomalies_removed.len()
            );
            for a in &diff.anomalies_added {
                let _ = writeln!(out, "  + {a}");
            }
            for a in &diff.anomalies_removed {
                let _ = writeln!(out, "  - {a}");
            }
        }
    }

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_fleet_result(
    target: &str,
    scope: FleetOrderScope,
    queried_hosts: &[String],
    skipped_hosts: &[String],
    failures: &[FleetHostFailure],
    results: &[FleetHostResponse],
    peer_outcomes: &[FleetPeerOutcome],
    aggregation: Option<&FleetAggregation>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "FLEET RESULT: lan/{target} (queried: {}, skipped: {}, failures: {})",
        queried_hosts.len(),
        skipped_hosts.len(),
        failures.len()
    );
    if scope != FleetOrderScope::PerHost {
        let _ = writeln!(out, "  scope   : {}", scope.as_str());
    }

    if !skipped_hosts.is_empty() {
        let _ = writeln!(
            out,
            "  skipped : {} (pruned by capability card)",
            skipped_hosts.join(", ")
        );
        for outcome in peer_outcomes
            .iter()
            .filter(|o| o.status == FleetPeerStatus::SkippedByCapability)
        {
            if let Some(ref reason) = outcome.skip_reason {
                let _ = writeln!(out, "    - {}: {reason}", outcome.host);
            }
        }
    }

    if let Some(agg) = aggregation {
        out.push('\n');
        let _ = writeln!(
            out,
            "GLOBAL AGGREGATION (scope={}, returned: {}, total: {}):",
            agg.scope.as_str(),
            agg.returned_rows,
            agg.total_rows
        );
        if let Some(count) = agg.count {
            let _ = writeln!(out, "  count  : {count}");
        }
        if let Some(exists) = agg.exists {
            let _ = writeln!(out, "  exists : {exists}");
        }
        if !agg.rows.is_empty() {
            let domain_hint = results
                .iter()
                .find_map(|r| match &r.response {
                    S2Response::QueryResult { domain, .. } => Some(domain.as_str()),
                    _ => None,
                })
                .unwrap_or("fleet");
            out.push_str(&render_query_result(
                domain_hint,
                "Global Fleet Aggregation",
                agg.returned_rows,
                agg.total_rows,
                &agg.rows,
                false,
                None,
            ));
            out.push('\n');
        }
    }

    if results.is_empty() && failures.is_empty() {
        let _ = writeln!(out, "  (no peers responded)");
        return trim_trailing_newline(out);
    }

    for item in results {
        let _ = writeln!(out, "--- {} ---", item.host);
        out.push_str(&render_response(&item.response));
        out.push('\n');
    }

    if !failures.is_empty() {
        let _ = writeln!(out, "FAILURES ({}):", failures.len());
        for f in failures {
            let _ = writeln!(out, "  - {}: {} [{}]", f.host, f.error, f.kind.as_str());
        }
    }

    trim_trailing_newline(out)
}

pub(super) fn render_workload_recommendation(report: &WorkloadRecommendationReport) -> String {
    let mut out = String::new();
    let mode_label = if report.read_only {
        "read-only"
    } else {
        "read-write"
    };
    let _ = writeln!(
        out,
        "WORKLOAD RECOMMENDATION ({}, target={}, {mode_label})",
        report.spec.profile.as_str(),
        report.target,
    );

    match &report.recommended_host {
        Some(host) => {
            let _ = writeln!(out, "RECOMMENDED: {host}");
        }
        None => {
            let _ = writeln!(out, "RECOMMENDED: NONE (no eligible candidate)");
        }
    }

    let mut reqs = Vec::new();
    if let Some(vram) = report.spec.min_vram_mb {
        reqs.push(format!("vram={}", format_mib(vram)));
    }
    if let Some(ram) = report.spec.min_ram_mb {
        reqs.push(format!("ram={}", format_mib(ram)));
    }
    if let Some(cores) = report.spec.min_cpu_cores {
        reqs.push(format!("cores={cores}"));
    }
    if let Some(disk) = report.spec.min_disk_mb {
        reqs.push(format!("disk={}", format_mib(disk)));
    }
    if let Some(seconds) = report.spec.duration_secs {
        reqs.push(format!("duration={seconds}s"));
    }
    reqs.push(format!("max_age={}s", report.spec.max_evidence_age_secs));
    reqs.push(format!("verified={}", report.spec.require_verified));
    reqs.push(format!("split={}", report.spec.allow_multi_gpu_split));
    let _ = writeln!(out, "  requirements : {}", reqs.join(" | "));

    let _ = writeln!(
        out,
        "  coverage     : {} ({}/{} complete) | observed_at_ms={}",
        report.fleet_coverage.state.as_str(),
        report.fleet_coverage.completed_domains,
        report.fleet_coverage.sources.len(),
        report.observed_at_ms,
    );

    if report.candidates.is_empty() {
        out.push_str("\n  (no candidate hosts evaluated)\n");
        return trim_trailing_newline(out);
    }

    out.push('\n');
    let headers = [
        "HOST",
        "DECISION",
        "RANK",
        "POWER",
        "THERMAL",
        "BATTERY",
        "BEST GPU",
        "DRAM",
        "REASONS",
        "EXPLANATION",
    ];
    let right_align = [false, false, true, false, false, false, false, false, false, false];
    let rows: Vec<Vec<String>> = report
        .candidates
        .iter()
        .map(|c| {
            let rank = c.rank.map_or_else(|| "-".to_owned(), |r| format!("#{r}"));
            let best_gpu = match &c.best_gpu_adapter {
                Some(adapter) => match (c.best_gpu_available_mb, c.best_gpu_total_mb) {
                    (Some(avail), Some(total)) => {
                        format!("{adapter} ({}/{} free)", format_mib(avail), format_mib(total))
                    }
                    (None, Some(total)) => format!("{adapter} ({} unmeasured)", format_mib(total)),
                    _ => adapter.clone(),
                },
                None => "-".to_owned(),
            };
            let dram = match (c.dram_available_mb, c.dram_total_mb) {
                (Some(avail), Some(total)) => {
                    format!("{}/{}", format_mib(avail), format_mib(total))
                }
                (None, Some(total)) => format_mib(total),
                _ => "-".to_owned(),
            };
            let reasons = if c.reason_codes.is_empty() {
                "-".to_owned()
            } else {
                c.reason_codes
                    .iter()
                    .map(|r| r.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            vec![
                c.host.clone(),
                c.decision.as_str().to_owned(),
                rank,
                c.power.as_ref().map_or("-", |p| p.workload.as_str()).to_owned(),
                c.thermal.as_ref().map_or_else(|| "-".into(), |t| {
                    format!("{} {:.1}°C {}", t.component, t.temperature_c, t.state)
                }),
                c.power.as_ref().map_or_else(|| "-".into(), |p| match p.battery_present {
                    Some(false) => "none".into(),
                    Some(true) => format!("{} {}", p.battery_percent.map_or_else(|| "?".into(), |v| format!("{v:.1}%")), p.battery_state.as_deref().unwrap_or("")),
                    None => "-".into(),
                }),
                best_gpu,
                dram,
                reasons,
                clean_single_line(&c.explanation),
            ]
        })
        .collect();

    out.push_str(&render_table(&headers, &rows, &right_align));

    let warnings: Vec<(&str, &str)> = report
        .candidates
        .iter()
        .flat_map(|c| {
            c.unrelated_warnings
                .iter()
                .map(move |w| (c.host.as_str(), w.as_str()))
        })
        .collect();
    if !warnings.is_empty() {
        out.push_str("\n\nWARNINGS:\n");
        for (host, warning) in warnings {
            let _ = writeln!(out, "  [{host}] {warning}");
        }
    }

    trim_trailing_newline(out)
}

pub(super) fn render_doctor(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "DOCTOR AUDIT: {}", report.hostname);
    let status = match report.health {
        CardHealth::Ok => "OK (0 anomalies)".to_owned(),
        CardHealth::Indeterminate => format!(
            "INDETERMINATE (coverage={}, {} gap{})",
            report.coverage.state.as_str(),
            report.coverage.degraded_domains,
            if report.coverage.degraded_domains == 1 {
                ""
            } else {
                "s"
            }
        ),
        CardHealth::Attention => {
            let noun = if report.anomaly_count == 1 {
                "anomaly"
            } else {
                "anomalies"
            };
            if report.coverage.is_complete() {
                format!("ATTENTION ({} {noun})", report.anomaly_count)
            } else {
                format!(
                    "ATTENTION ({} {noun}; coverage={}, {} gap{})",
                    report.anomaly_count,
                    report.coverage.state.as_str(),
                    report.coverage.degraded_domains,
                    if report.coverage.degraded_domains == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            }
        }
    };
    let _ = writeln!(out, "  health   : {status}");
    let _ = writeln!(
        out,
        "  coverage : {} ({}/{} domains complete, observed_at_ms={})",
        report.coverage.state.as_str(),
        report.coverage.completed_domains,
        report.coverage.sources.len(),
        report.coverage.observed_at_ms
    );
    let _ = writeln!(
        out,
        "  checked  : {} entities across completed domains",
        report.total_checks_evaluated
    );

    if report.findings.is_empty() && report.coverage.is_complete() {
        out.push('\n');
        let _ = writeln!(out, "  No policy violations or synthetic anomalies detected.");
    } else if !report.findings.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "FINDINGS ({}):", report.findings.len());
        for f in &report.findings {
            write_anomaly_line(&mut out, f, "  ");
        }
    }

    let gaps: Vec<_> = report.coverage.gaps().collect();
    if !gaps.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "COVERAGE GAPS ({}):", gaps.len());
        for gap in gaps {
            let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
            let _ = writeln!(
                out,
                "  [{}] {} (source={}, observed_at_ms={}): {}",
                gap.state.as_str().to_ascii_uppercase(),
                gap.domain,
                gap.source,
                gap.observed_at_ms,
                reason
            );
        }
    }

    let next_line = match report
        .findings
        .first()
        .map(|f| f.inspect_cmd.trim())
        .filter(|cmd| !cmd.is_empty())
    {
        Some(inspect_cmd) => format_next(&[inspect_cmd, "s2 snapshot", "s2 watch services"]),
        None => format_next(&["s2 this", "s2 card", "s2 snapshot", "s2 watch services"]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}

fn write_anomaly_line(out: &mut String, f: &AnomalyFinding, indent: &str) {
    let sev = match f.severity {
        AnomalySeverity::advisory => "ADVISORY",
        AnomalySeverity::warning => "WARNING",
        AnomalySeverity::critical => "CRITICAL",
    };
    let _ = writeln!(
        out,
        "{indent}[{sev}] [{}] {}/{}",
        f.code, f.domain, f.entity_id
    );
    let _ = writeln!(out, "{indent}  summary: {}", f.summary);
    let _ = writeln!(out, "{indent}  inspect: {}", f.inspect_cmd);
}

// ============================================================================
// QueryResult, Scalars, Mutations & Batch Renderers
// ============================================================================

pub(super) fn render_query_result(
    domain: &str,
    archetype: &str,
    count: usize,
    total_unfiltered: usize,
    rows: &[Value],
    details: bool,
    explicit_select: Option<&[String]>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} ({archetype})", domain.to_ascii_uppercase());

    if rows.is_empty() {
        let _ = writeln!(out, "  (no matching rows)");
    } else if rows.len() == 1 && rows[0].is_object() {
        // Single-row vertical key-value card: show EVERY field untruncated!
        let flat = flatten_object_ordered(&rows[0], domain, explicit_select);
        let key_width = flat
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(0);
        for (k, v) in flat {
            let formatted = format_card_value(&k, &v);
            let _ = writeln!(out, "  {k:<key_width$} : {formatted}");
        }
    } else {
        // Multi-row aligned table view.
        let flattened_rows: Vec<HashMap<String, Value>> = rows
            .iter()
            .map(|row| {
                let mut map = HashMap::new();
                collect_flat_map(row, None, &mut map);
                map
            })
            .collect();

        let columns = choose_table_columns(domain, &flattened_rows, details, explicit_select);
        if columns.is_empty() {
            for r in rows {
                let _ = writeln!(out, "  {}", format_scalar_value(r));
            }
        } else {
            let headers: Vec<&str> = columns.iter().map(String::as_str).collect();
            let right_align: Vec<bool> = columns
                .iter()
                .map(|col| is_numeric_column(col, &flattened_rows))
                .collect();

            let truncate_long = !details && explicit_select.is_none();
            let table_rows: Vec<Vec<String>> = flattened_rows
                .iter()
                .map(|row_map| {
                    columns
                        .iter()
                        .map(|col| {
                            let val = row_map.get(col).unwrap_or(&Value::Null);
                            format_table_cell(col, val, truncate_long)
                        })
                        .collect()
                })
                .collect();

            out.push_str(&render_table(&headers, &table_rows, &right_align));
            out.push('\n');
        }
    }

    let _ = writeln!(out, "rows: {count} (of {total_unfiltered} total)");
    out.push_str(&query_result_next_line(domain, rows));
    out
}

fn query_result_next_line(domain: &str, rows: &[Value]) -> String {
    if domain == "lan" {
        let first_id = rows
            .first()
            .and_then(|row| row.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = first_id {
            let peer_doctor = format!("s2 lan/{id} doctor");
            format_next(&[&peer_doctor, "s2 lan/all doctor", "s2 watch lan"])
        } else {
            format_next(&["s2 lan/all doctor", "s2 watch lan"])
        }
    } else if domain == "capabilities" {
        format_next(&["s2 describe <namespace>", "s2 describe", "s2 this"])
    } else if domain.starts_with("system.") {
        let desc_cmd = format!("s2 describe {domain}");
        format_next(&[&desc_cmd, "s2 capabilities"])
    } else {
        let desc_cmd = format!("s2 describe {domain}");
        let watch_cmd = format!("s2 watch {domain}");
        format_next(&[&desc_cmd, &watch_cmd, "s2 doctor"])
    }
}

pub(super) fn render_explain(report: &ExplainReport) -> String {
    let mut out = String::new();
    let axis_label = if report.koi_connected {
        "mesh + host"
    } else {
        "host only"
    };
    let _ = writeln!(out, "EXPLAIN: {} [{axis_label}]", report.target);
    let _ = writeln!(out, "  verdict : {}", report.verdict);

    let horizontal: Vec<_> = report
        .steps
        .iter()
        .filter(|s| s.axis.eq_ignore_ascii_case("horizontal"))
        .collect();
    let vertical: Vec<_> = report
        .steps
        .iter()
        .filter(|s| s.axis.eq_ignore_ascii_case("vertical"))
        .collect();
    let other: Vec<_> = report
        .steps
        .iter()
        .filter(|s| {
            !s.axis.eq_ignore_ascii_case("horizontal") && !s.axis.eq_ignore_ascii_case("vertical")
        })
        .collect();

    if !horizontal.is_empty() {
        out.push_str("\n[NETWORK & ROUTING]\n");
        for step in horizontal {
            let status_tag = format!("[{}]", step.status);
            let _ = writeln!(out, "  {status_tag:<10} {:<18} {}", step.layer, step.detail);
        }
    }

    if !vertical.is_empty() {
        out.push_str("\n[HOST & SUBSTRATE]\n");
        for step in vertical {
            let status_tag = format!("[{}]", step.status);
            let _ = writeln!(out, "  {status_tag:<10} {:<18} {}", step.layer, step.detail);
        }
    }

    if !other.is_empty() {
        out.push_str("\n[OTHER]\n");
        for step in other {
            let status_tag = format!("[{}/{}]", step.axis, step.status);
            let _ = writeln!(out, "  {status_tag:<16} {:<18} {}", step.layer, step.detail);
        }
    }

    let first_inspect = report
        .inspect_cmds
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let next_line = match first_inspect {
        Some(cmd) if cmd.eq_ignore_ascii_case("s2 doctor") => format_next(&["s2 doctor"]),
        Some(cmd) => format_next(&[cmd, "s2 doctor"]),
        None => format_next(&["s2 doctor"]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}

pub(super) fn render_mutation(r: &MutationReceipt) -> String {
    let mut out = String::new();
    let mode_tag = if r.dry_run { "DRY-RUN" } else { "LIVE" };
    let _ = writeln!(
        out,
        "MUTATION RECEIPT: {}/{} {} [{mode_tag}]",
        r.domain, r.entity_id, r.verb
    );
    let _ = writeln!(
        out,
        "  outcome       : {} (converged: {})",
        format_receipt_outcome(r.outcome),
        r.converged
    );
    let _ = writeln!(
        out,
        "  transition    : {} -> {} (expected: {})",
        r.pre_status, r.post_status, r.expected_status
    );
    let _ = writeln!(
        out,
        "  backend       : {} | elevation_required: {} | elapsed: {}ms",
        r.backend, r.elevation_required, r.elapsed_ms
    );
    if r.blast_radius_count > 0 {
        let noun = if r.verb.eq_ignore_ascii_case("disable") {
            if r.blast_radius_count == 1 {
                "autostart dependent service"
            } else {
                "autostart dependent services"
            }
        } else if r.blast_radius_count == 1 {
            "running dependent service"
        } else {
            "running dependent services"
        };
        let preview = format_blast_radius_preview(r.blast_radius_count, &r.blast_radius, 10);
        if preview.is_empty() {
            let _ = writeln!(out, "  blast_radius  : {} {noun}", r.blast_radius_count);
        } else {
            let _ = writeln!(
                out,
                "  blast_radius  : {} {noun} [{preview}]",
                r.blast_radius_count
            );
        }
    }
    if let Some(impact) = &r.impact {
        if impact.coverage != CoverageState::Available {
            let reason = impact
                .coverage_reason
                .as_deref()
                .unwrap_or("dependency lookup unavailable");
            let _ = writeln!(
                out,
                "  impact        : UNKNOWN (coverage={}: {reason})",
                impact.coverage.as_str()
            );
        } else {
            let mut immediate_parts = Vec::new();
            if !impact.immediate_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_confirmed.len(),
                    &impact.immediate_confirmed,
                    10,
                );
                immediate_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.immediate_confirmed.len()
                ));
            }
            if !impact.immediate_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_potential.len(),
                    &impact.immediate_potential,
                    10,
                );
                immediate_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.immediate_potential.len()
                ));
            }
            if !immediate_parts.is_empty() {
                let _ = writeln!(out, "  impact (now)  : {}", immediate_parts.join(" | "));
            }

            let mut next_boot_parts = Vec::new();
            if !impact.next_boot_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_confirmed.len(),
                    &impact.next_boot_confirmed,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.next_boot_confirmed.len()
                ));
            }
            if !impact.next_boot_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_potential.len(),
                    &impact.next_boot_potential,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.next_boot_potential.len()
                ));
            }
            if !next_boot_parts.is_empty() {
                let _ = writeln!(out, "  impact (boot) : {}", next_boot_parts.join(" | "));
            }
        }
    }
    if !r.horizontal_routes.is_empty() {
        let _ = writeln!(
            out,
            "  horizontal_routes : {}",
            r.horizontal_routes.join(", ")
        );
    }
    let _ = writeln!(out, "  message       : {}", r.message);
    if !r.native_action.is_empty() {
        let _ = writeln!(out, "  native_action : {}", r.native_action);
    }
    if !r.inspect_native.is_empty() {
        let _ = writeln!(out, "  inspect       : {}", r.inspect_native);
    }
    out.push('\n');
    let watch_cmd = format!("s2 watch services {}", r.entity_id);
    let next_line = if r.dry_run {
        format_next(&["drop --dry-run to apply", &watch_cmd])
    } else {
        let service_cmd = format!("s2 service {}", r.entity_id);
        format_next(&[&service_cmd, &watch_cmd, "s2 doctor"])
    };
    out.push_str(&next_line);
    out
}

pub(super) fn render_batch(mode: BatchMode, results: &[S2Response]) -> String {
    let mode_label = match mode {
        BatchMode::Sequential => "sequential",
        BatchMode::Concurrent => "concurrent",
    };
    let mut out = String::new();
    let total = results.len();
    let _ = writeln!(out, "BATCH ({mode_label}, {total} steps)");
    for (idx, step) in results.iter().enumerate() {
        let _ = writeln!(out, "--- step {}/{total} ---", idx + 1);
        out.push_str(&render_response(step));
        out.push('\n');
    }
    trim_trailing_newline(out)
}

fn format_pipeline_source(src: &PipelineSource) -> String {
    match src {
        PipelineSource::ScreenCapture { monitor_key, .. } => match monitor_key {
            Some(k) => format!("screen.capture/{k}"),
            None => "screen.capture".to_owned(),
        },
        PipelineSource::FileImage { path, .. } | PipelineSource::FileMedia { path, .. } => {
            path.clone()
        }
        PipelineSource::Audio {
            device_key,
            direction,
            ..
        } => match (direction, device_key) {
            (AudioDirection::Recording, Some(k)) => format!("audio/mic/{k}"),
            (AudioDirection::Recording, None) => "audio/mic".to_owned(),
            (AudioDirection::Playback, Some(k)) => format!("audio/{k}"),
            (AudioDirection::Playback, None) => "audio".to_owned(),
        },
    }
}

pub(super) fn render_watch_summary(spec: &WatchSpec) -> String {
    if let Some(ref pipeline) = spec.pipeline {
        let target = pipeline
            .sources
            .iter()
            .map(format_pipeline_source)
            .collect::<Vec<_>>()
            .join(" + ");
        let mut parts = vec![format!("as: {}", pipeline.output.as_mime())];
        if let Some(take) = pipeline.take.or(spec.take) {
            parts.push(format!("take: {take}"));
        }
        if let Some(within) = pipeline.within.or(spec.within) {
            parts.push(format!("within: {}ms", within.as_millis()));
        }
        return format!("WATCH PIPELINE: {target} ({})", parts.join(", "));
    }

    let mut parts = vec![format!("interval: {}ms", spec.interval.as_millis())];
    if let Some(take) = spec.take {
        parts.push(format!("take: {take}"));
    }
    if let Some(within) = spec.within {
        parts.push(format!("within: {}ms", within.as_millis()));
    }
    if spec.no_initial {
        parts.push("no_initial: true".to_owned());
    }
    if let Some(fmt) = spec.output_format {
        parts.push(format!("as: {}", fmt.as_mime()));
    }
    let target = if let Some(ref console) = spec.console {
        console.policy_namespace()
    } else {
        match &spec.point_key {
            Some(k) => format!("{}/{k}", spec.domain.name()),
            None => spec.domain.name().to_owned(),
        }
    };
    format!("WATCH: {target} ({})", parts.join(", "))
}
