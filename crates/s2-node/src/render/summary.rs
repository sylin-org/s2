use super::*;

/// Prefer the most specific declared moniker. Only use it if the
/// resulting spelling resolves back to the exact same catalog resource.
fn resource_heading(path: &str) -> String {
    let short = s2_spec::Catalog::MODULES
        .iter()
        .flat_map(|m| m.monikers)
        .filter_map(|m| {
            let suffix = path.strip_prefix(m.canonical_prefix)?;
            let short = format!("{}{suffix}", m.alias);
            s2_spec::Catalog::resolve_path(&short)
                .filter(|n| n.path == path)
                .map(|_| short)
        })
        .min_by_key(String::len);
    match short {
        Some(name) => format!("{name} (canonical: {path})"),
        None => path.to_owned(),
    }
}

pub(super) fn render_help(guide: &HelpGuide) -> String {
    format!(
        r#"{} — {}

Check This Machine
  s2                       See a quick summary of this machine (s2 this)
  s2 card                  Show hardware and capabilities
  s2 doctor                Check for problems
  s2 explain <target>      Find out why a service or address is failing
  s2 process.inventory     See what is running
  s2 service.inventory     Check service status
  s2 memory.inventory | s2 storage.volume.inventory   Check available space
  s2 socket.inventory | s2 device.inventory  Inspect connections or hardware
  s2 battery.inventory | s2 thermal.readings | s2 condition.inventory | s2 system.diagnostics
  s2 package.inventory | s2 package.updates | s2 package.suggestion.inventory
  s2 describe <resource>     See available fields and examples
  s2 system.process.inventory where id gt 0 orderby id take 5 select id,name --json

Check Your Fleet
  s2 peer.inventory        Find nearby machines
  s2 fleet/all doctor        Check every reachable machine
  s2 fleet/<host> <query>    Run a query on one machine

Watch, Diff & History
  s2 watch <query>         Follow changes
  s2 watch playback.samples as wav --out sound.wav
  s2 watch display.capture + playback.samples as mp4 --out clip.mp4
  s2 snapshot <file>       Save a baseline
  s2 diff <snapshot>       Compare with that baseline
  s2 history               Review recorded observations

Operate & Serve
{}
  s2 service/Spooler plan restart
  s2 service.inventory where status=down plan start and enable
  s2 suggestions where installable=true plan install
  s2 update plan check and install scope=security
  s2 plan set playback.volume 0.4
  Use plan to preview, do to execute actions, and set to assign values.
  s2 launch                Open the web console
  s2 serve                 Run the server here
  s2 install | s2 uninstall   Preview automatic startup changes
  s2 logs                  Read recent server events
  s2 setup                 Check local configuration
  s2 mcp                   Connect an assistant over standard input"#,
        guide.name,
        guide.summary,
        s2_spec::Catalog::nodes()
            .filter(|n| !n.presentation.next_cmds.is_empty())
            .map(|n| {
                let name = n.path.trim_start_matches("system.");
                let summary = n
                    .ops
                    .iter()
                    .find(|op| op.verb == s2_spec::PolicyVerb::Read)
                    .map_or(n.summary, |op| op.summary);
                format!(
                    "  s2 {name:<21} {summary}\n  s2 {name} plan {}   Use do to execute",
                    n.presentation.next_cmds.join(" | ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    )
}

pub(super) fn render_describe_overview(ov: &SubstrateOverview, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "S2 SUBSTRATE OVERVIEW");
    let _ = writeln!(out, "  target       : {}", subject.label(&ov.target));
    let _ = writeln!(out, "  adapter      : {} ({})", ov.adapter, ov.os_family);
    let _ = writeln!(
        out,
        "  {:<12} : {} ({})",
        if matches!(subject, Subject::Local) {
            "caller"
        } else {
            "executor"
        },
        ov.caller_user,
        ov.elevation
    );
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

    let headers = ["RESOURCE", "SHAPE", "FIELDS", "WATCH", "VERBS", "SUMMARY"];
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
    out.push_str(&subject.next(&[
        "s2 doctor",
        "s2 this",
        "s2 describe <resource>",
        "s2 ask \"<goal>\"",
    ]));

    out
}

pub(super) fn render_describe_domain(desc: &DomainDescriptor, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "RESOURCE: {}", resource_heading(&desc.domain));
    let _ = writeln!(out, "  shape        : {}", desc.archetype);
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

    render_operations(&mut out, &desc.ops);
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

    render_actions(&mut out, &desc.verbs);

    if !desc.examples.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "EXAMPLES:");
        for ex in &desc.examples {
            let _ = writeln!(out, "  - {}", ex.intent);
            if let Some(cmd) = subject.command(&ex.cli) {
                let _ = writeln!(out, "    cli: {cmd}");
            }
            if matches!(subject, Subject::Local) {
                let _ = writeln!(out, "    web: {}", ex.web);
            }
        }
    }

    let next_line = match desc.domain.as_str() {
        "system.peer.inventory" => subject.next(&[
            "s2 peer.inventory",
            "s2 fleet/all doctor",
            "s2 watch system.peer.inventory",
        ]),
        "system.host.audit" => subject.next(&["s2 doctor", "s2 this", "s2 snapshot"]),
        "system.host" | "system.host.card" => {
            let self_cmd = if desc.domain == "system.host" {
                "s2 this"
            } else {
                "s2 card"
            };
            subject.next(&[self_cmd, "s2 doctor", "s2 snapshot"])
        }
        domain if !ResourcePath::resolve(domain).is_some_and(|r| r.node().keyed_watch()) => {
            subject.next(&[&format!("s2 {domain}"), "s2 capability.inventory"])
        }
        domain => {
            let self_cmd = format!("s2 {domain}");
            let watch_cmd = format!("s2 watch {domain}");
            subject.next(&[&self_cmd, &watch_cmd, "s2 doctor"])
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

pub(super) fn render_ask(ask: &AskResponse, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "ASK CATALOG: \"{}\" (target: {})",
        ask.query,
        subject.label(&ask.target)
    );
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
            if let Some(cmd) = subject.command(&m.cli) {
                let _ = writeln!(out, "  run    : {cmd}");
            }
            if matches!(subject, Subject::Local) {
                let _ = writeln!(out, "  web    : {}", m.web);
            }
            if let Some(cmd) = subject.command(&m.schema_cmd) {
                let _ = writeln!(out, "  schema : {cmd}");
            }
        }
    }

    out.push('\n');
    if matches!(subject, Subject::Local) && !ask.tip.is_empty() {
        let _ = writeln!(out, "tip: {}", ask.tip);
    }
    let next_line = match ask.matches.first() {
        Some(first) => {
            let desc_cmd = format!("s2 describe {}", first.domain);
            subject.next(&["run a command above", "s2 doctor", &desc_cmd])
        }
        None => subject.next(&["run a command above", "s2 doctor", "s2 describe"]),
    };
    out.push_str(&next_line);

    out
}

pub(super) fn render_describe_namespace(
    desc: &NamespaceDescriptor,
    subject: Subject<'_>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "RESOURCE: {} ({}, {}, sensitivity={}, backend={})",
        resource_heading(&desc.namespace),
        desc.kind.as_str(),
        desc.access.as_str(),
        desc.sensitivity.as_str(),
        desc.backend
    );
    if !desc.monikers.is_empty() {
        let _ = writeln!(out, "  monikers  : {}", desc.monikers);
    }
    let _ = writeln!(out, "  status    : {}", desc.availability.status.as_str());
    if let Some(e) = &desc.availability.evidence {
        let _ = writeln!(
            out,
            "  evidence  : {} · {} confidence · {}",
            e.basis, e.confidence, e.source
        );
        if let Some(g) = &e.gap {
            let _ = writeln!(out, "  gap       : {} · {}", g.code, g.explanation);
            if let Some(next) = &g.remediation {
                let _ = writeln!(out, "  optional  : {next}");
            }
        }
        if let Some(last) = &e.last_known {
            let _ = writeln!(
                out,
                "  previous  : {} · {} · {} ms UTC",
                last.state, last.source, last.observed_at_ms
            );
        }
    }
    if !desc.exposure.is_empty() {
        let _ = writeln!(out, "  exposure  : {}", desc.exposure);
    }
    if let Some(ref item_id) = desc.availability.setup_item_id {
        let _ = writeln!(out, "  setup     : {item_id}");
    }
    if let Some(ref reason) = desc.availability.unavailable_reason {
        let _ = writeln!(out, "  reason    : {reason}");
    }
    let _ = writeln!(out, "  type      : {}", desc.value_type);
    let _ = writeln!(out, "  elevation : {}", yes_no(desc.elevation_required));
    let _ = writeln!(out, "  summary   : {}", desc.summary);
    if let Some(cmd) = subject.command(&desc.example) {
        let _ = writeln!(out, "  example   : {cmd}");
    }

    render_actions(&mut out, &desc.actions);
    render_operations(&mut out, &desc.ops);
    if !desc.params.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "PARAMETERS ({}):", desc.params.len());
        let headers = ["POS", "NAME", "TYPE", "REQ", "DESCRIPTION"];
        let right_align = [true, false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .params
            .iter()
            .map(|p| {
                let req = match (p.required, p.default.as_deref()) {
                    (true, _) => "required".to_owned(),
                    (false, Some(d)) => format!("optional (default={d})"),
                    (false, None) => "optional".to_owned(),
                };
                vec![
                    p.position.to_string(),
                    p.name.clone(),
                    p.value_type.label(),
                    req,
                    clean_single_line(&p.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    if !desc.item_properties.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "ITEM PROPERTIES (/<key>.<member>):");
        let headers = ["MEMBER", "TYPE", "ACCESS", "DESCRIPTION"];
        let right_align = [false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .item_properties
            .iter()
            .map(|ip| {
                vec![
                    format!(".{}", ip.name),
                    ip.value_type.label(),
                    ip.access.as_str().to_owned(),
                    clean_single_line(&ip.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    let example = desc.example.trim();
    let next_line = if matches!(desc.namespace.as_str(), "system.host" | "system.host.card") {
        let cmd = if desc.namespace == "system.host" {
            "s2 this"
        } else {
            "s2 card"
        };
        subject.next(&[cmd, "s2 doctor", "s2 snapshot"])
    } else if desc.namespace == "system.host.audit" {
        subject.next(&["s2 doctor", "s2 this", "s2 snapshot"])
    } else if !example.is_empty() {
        subject.next(&[example, "s2 capability.inventory", "s2 describe"])
    } else {
        let get_cmd = format!("s2 get {}", desc.namespace);
        subject.next(&[&get_cmd, "s2 capability.inventory", "s2 describe"])
    };
    out.push_str(&next_line);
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
        let _ = writeln!(
            out,
            "  suggested      {n} optional packages · s2 package.suggestion.inventory"
        );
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
        "s2 setup plan",
        "s2 setup do",
        "s2 setup --json",
        "s2 doctor",
    ]));
    out
}

fn format_pipeline_source(src: &PipelineSource) -> String {
    match src {
        PipelineSource::ScreenCapture { monitor_key, .. } => match monitor_key {
            Some(k) => format!("display[{k}].capture"),
            None => "display.capture".to_owned(),
        },
        PipelineSource::FileImage { path, .. } | PipelineSource::FileMedia { path, .. } => {
            path.clone()
        }
        PipelineSource::Audio {
            device_key,
            direction,
            ..
        } => match (direction, device_key) {
            (AudioDirection::Recording, Some(k)) => format!("recording[{k}].samples"),
            (AudioDirection::Recording, None) => "recording.samples".to_owned(),
            (AudioDirection::Playback, Some(k)) => format!("playback[{k}].samples"),
            (AudioDirection::Playback, None) => "playback.samples".to_owned(),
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
    let target = if let Some(console) = &spec.console {
        console.vt_key.as_ref().map_or_else(
            || "console.screen".into(),
            |k| format!("console[{k}].screen"),
        )
    } else if let Some(ns) = &spec.namespace {
        ns.canonical.clone()
    } else if let Some(spectrum) = &spec.spectrum {
        let role = match spectrum.direction {
            AudioDirection::Playback => "playback",
            AudioDirection::Recording => "recording",
        };
        spectrum.device_key.as_ref().map_or_else(
            || format!("{role}.spectrum"),
            |k| format!("{role}[{k}].spectrum"),
        )
    } else if let Some(display) = &spec.display {
        let op = if display.is_preview {
            "preview"
        } else {
            "capture"
        };
        display
            .monitor_key
            .as_ref()
            .map_or_else(|| format!("display.{op}"), |k| format!("display[{k}].{op}"))
    } else {
        let resource = spec.domain.name();
        match &spec.point_key {
            Some(k) => format!(
                "{}[{k}]",
                resource.strip_suffix(".inventory").unwrap_or(resource)
            ),
            None => resource.to_owned(),
        }
    };
    format!("WATCH: {target} ({})", parts.join(", "))
}

fn render_operations(out: &mut String, ops: &[s2_spec::catalog::OperationDescriptor]) {
    for op in ops {
        let _ = writeln!(
            out,
            "  {} ({}, {:?})  {}",
            op.name,
            op.verb.as_str(),
            op.elevation,
            op.summary
        );
    }
}

fn render_actions(out: &mut String, actions: &[s2_spec::VerbDescriptor]) {
    if actions.is_empty() {
        return;
    }
    out.push_str("\nACTIONS:\n");
    for v in actions {
        let availability = match (v.provider_supported, v.caller_permitted) {
            (Some(false), _) => " [unsupported]",
            (_, Some(false)) => " [execution restricted]",
            _ => "",
        };
        let _ = writeln!(
            out,
            "  plan|do {}{}  {}",
            v.verb, availability, v.description
        );
        if !v.convergence_watch.is_empty() {
            let _ = writeln!(out, "    converge: {}", v.convergence_watch);
        }
    }
}
