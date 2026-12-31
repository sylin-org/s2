//! Admission inspects the entire command before any source or worker is opened.
//! Policy is still enforced at execution time, since grants may have changed.
#[cfg(feature = "media")]
use crate::pipeline::PipelineSpec;
use crate::{BatchMode, S2Command, S2Engine, S2Error, WatchSpec, parse_command_str};
use s2_spec::{PolicyDenial, PolicyVerb, TrustRing};

pub(crate) const MAX_CLAUSES: usize = 128;
pub(crate) const MAX_WORKERS: usize = 8;

fn invalid(message: &str) -> S2Error {
    S2Error::Parse {
        message: message.into(),
        hint: "Use a point batch or a single terminal watch on a streaming connection.".into(),
    }
}

enum Effect {
    Resource(String, PolicyVerb),
    SaveSnapshot,
    #[cfg(feature = "media")]
    Media(String),
}

/// Transport decisions derived from the same ordered effects used for policy checks.
#[derive(Default)]
pub struct CommandPlan {
    effects: Vec<Effect>,
    leaves: usize,
    stream: bool,
}

impl CommandPlan {
    pub fn mutates(&self) -> bool {
        self.effects.iter().any(|e| {
            matches!(
                e,
                Effect::SaveSnapshot | Effect::Resource(_, PolicyVerb::Write | PolicyVerb::Run)
            )
        })
    }

    pub fn streams(&self) -> bool {
        self.stream
    }

    pub fn authorize(
        &self,
        engine: &S2Engine,
        ring: TrustRing,
        read_only: bool,
    ) -> Result<(), S2Error> {
        for effect in &self.effects {
            match effect {
                Effect::Resource(name, verb @ (PolicyVerb::Write | PolicyVerb::Run)) => {
                    check_mutation_policy(engine, name, *verb, ring, read_only)?
                }
                Effect::Resource(name, verb) => {
                    engine.check_policy(name, *verb, ring, read_only)?
                }
                Effect::SaveSnapshot => {
                    if ring != TrustRing::Local {
                        return Err(S2Error::Adapter(
                            "Saving a snapshot requires a writable local caller".into(),
                        ));
                    }
                }
                #[cfg(feature = "media")]
                Effect::Media(target) => engine
                    .for_caller(ring, read_only)
                    .authorize_media_target(target)?,
            }
        }
        if read_only && self.mutates() {
            return Err(S2Error::Adapter(
                "Live effects require a writable caller".into(),
            ));
        }
        Ok(())
    }

    fn visit(
        &mut self,
        cmd: &S2Command,
        parent: Option<BatchMode>,
        terminal: bool,
        remote: bool,
    ) -> Result<(), S2Error> {
        use S2Command::*;
        let read = |name: &str| Effect::Resource(name.to_owned(), PolicyVerb::Read);
        cmd.validate_format(
            cmd.output_format()
                .and_then(crate::S2OutputFormat::as_wire_format),
        )?;
        let effect = match cmd {
            Batch { mode, clauses } => {
                if remote
                    || clauses.is_empty()
                    || clauses.len() > MAX_CLAUSES
                    || parent.is_some()
                        && (parent != Some(BatchMode::Sequential) || *mode != BatchMode::Concurrent)
                {
                    return Err(invalid(
                        "Unsupported or oversized batch. Use at most 128 clauses.",
                    ));
                }
                for (index, child) in clauses.iter().enumerate() {
                    let last =
                        terminal && *mode == BatchMode::Sequential && index + 1 == clauses.len();
                    self.visit(child, Some(*mode), last, false)?;
                }
                return Ok(());
            }
            #[cfg(feature = "fleet")]
            FleetExec { inner_cmd, .. } => {
                if remote {
                    return Err(invalid("Nested fleet scopes are unsupported"));
                }
                let (scope, text) = crate::parse_fleet_scope_prefix(inner_cmd);
                let parsed = parse_command_str(text)?;
                if scope == s2_spec::FleetOrderScope::Global
                    && matches!(
                        parsed,
                        ActionInvoke { .. } | SelectAction { .. } | NamespaceSet { .. }
                    )
                {
                    return Err(invalid("Global selection cannot invoke actions"));
                }
                return self.visit(&parsed, parent, false, true);
            }
            #[cfg(not(feature = "fleet"))]
            FleetExec { .. } | WorkloadRecommend { .. } => {
                return Err(S2Error::Adapter(
                    "Fleet execution requires the fleet feature".into(),
                ));
            }
            #[cfg(feature = "fleet")]
            WorkloadRecommend { .. } => Some(read("system.host.suitable")),
            Help | DescribeOverview | DescribeDomain(_) | DescribeNamespace(_) | Ask(_) => None,
            HostRollup => Some(read("system.host")),
            Card => Some(read("system.host.card")),
            Doctor => Some(read("system.host.audit")),
            Setup { .. } => Some(read("system.host.setup")),
            Explain(_) => Some(read("system.host.explain")),
            Snapshot { path } => {
                if path.is_some() {
                    if remote {
                        return Err(invalid("Snapshot files require a local destination"));
                    }
                    self.effects.push(Effect::SaveSnapshot);
                }
                Some(read("system.host.snapshot"))
            }
            Diff { .. } => {
                self.effects.push(read("system.file.read"));
                Some(read("system.host.diff"))
            }
            Query(query) => Some(read(query.domain.name())),
            NamespaceGet { path, .. } => {
                crate::context::validate_resource(path, PolicyVerb::Read, &[], false)?;
                Some(read(&path.canonical))
            }
            NamespaceSet {
                path,
                args,
                dry_run,
            } => {
                crate::context::validate_intent(path, PolicyVerb::Write, args, *dry_run)?;
                Some(Effect::Resource(
                    path.canonical.clone(),
                    if *dry_run {
                        PolicyVerb::Read
                    } else {
                        PolicyVerb::Write
                    },
                ))
            }
            ActionInvoke { steps, mode, .. } | SelectAction { steps, mode, .. } => {
                match cmd {
                    ActionInvoke { subject, .. } => {
                        crate::linq_parser::actions::validate(subject, None, steps, *mode)?
                    }
                    SelectAction {
                        source, wire_query, ..
                    } => {
                        let path = s2_spec::NamespacePath::parse(source.name())
                            .map_err(|_| invalid("Invalid selection source"))?;
                        crate::linq_parser::actions::validate(
                            &path,
                            Some(wire_query),
                            steps,
                            *mode,
                        )?;
                        self.effects.push(read(source.name()));
                    }
                    _ => unreachable!(),
                }
                self.leaves += steps.len() - 1;
                for step in steps {
                    self.effects.push(Effect::Resource(
                        step.action_path.canonical.clone(),
                        if *mode == crate::ActionMode::Plan {
                            PolicyVerb::Read
                        } else {
                            PolicyVerb::Run
                        },
                    ));
                }
                None
            }
            Watch(spec) => {
                if !terminal {
                    return Err(invalid(
                        "A watch must be the last sequential clause and cannot run through fleet or also",
                    ));
                }
                self.stream = true;
                match spec.target()? {
                    Target::Stream(name) => {
                        Some(Effect::Resource(name.into_owned(), PolicyVerb::Stream))
                    }
                    #[cfg(feature = "media")]
                    Target::Pipeline(pipeline) => {
                        self.effects.extend(
                            pipeline
                                .to_graph()?
                                .policy_targets()
                                .into_iter()
                                .map(Effect::Media),
                        );
                        None
                    }
                }
            }
        };
        self.leaves += 1;
        if self.leaves > MAX_CLAUSES {
            return Err(invalid("A batch can have at most 128 clauses"));
        }
        if let Some(effect) = effect {
            self.effects.push(effect);
        }
        Ok(())
    }
}

impl S2Command {
    #[cfg(feature = "fleet")]
    pub(crate) fn plan_member(&self) -> Result<CommandPlan, S2Error> {
        let mut plan = CommandPlan::default();
        plan.visit(self, None, false, true)?;
        Ok(plan)
    }

    pub fn plan(&self) -> Result<CommandPlan, S2Error> {
        let mut plan = CommandPlan::default();
        plan.visit(self, None, true, false)?;
        Ok(plan)
    }

    /// Request a preview without retaining any file effect or explicit commit.
    pub fn preview(&mut self) -> Result<(), S2Error> {
        match self {
            Self::NamespaceSet { dry_run, .. } => *dry_run = true,
            Self::ActionInvoke { mode, .. } | Self::SelectAction { mode, .. } => {
                *mode = crate::ActionMode::Plan
            }
            Self::Batch { clauses, .. } => {
                for clause in clauses {
                    clause.preview()?;
                }
            }
            #[cfg(feature = "fleet")]
            Self::FleetExec { inner_cmd, .. } => {
                let (scope, text) = crate::parse_fleet_scope_prefix(inner_cmd);
                let mut inner = parse_command_str(text)?;
                if inner.plan_member()?.mutates() {
                    if scope == s2_spec::FleetOrderScope::Global {
                        return Err(invalid("No global action preview"));
                    }
                    inner.preview()?;
                    let candidate = crate::linq_parser::actions::preview_text(&inner, text)?;
                    if parse_command_str(&candidate)? != inner {
                        return Err(invalid("Cannot preserve the requested fleet preview"));
                    }
                    *inner_cmd = candidate;
                }
            }
            Self::Snapshot { path: Some(_) } => {
                return Err(invalid(
                    "A snapshot file has no preview. Omit the destination.",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// A link is safe to offer only for an exact standalone query. Never put
    /// media paths, clipboard, device identifiers or other batch clauses in a URL.
    pub fn watch_url(&self, text: &str) -> Option<String> {
        let Self::Watch(spec) = self else { return None };
        if spec.namespace.is_some()
            || spec.console.is_some()
            || spec.display.is_some()
            || spec.spectrum.is_some()
            || spec.point_key.is_some()
            || text.chars().any(char::is_control)
        {
            return None;
        }
        #[cfg(feature = "media")]
        if spec.pipeline.is_some() {
            return None;
        }
        (parse_command_str(text).ok().as_ref() == Some(self))
            .then(|| format!("/api/v1/s2?c={}", percent_encode_query_component(text)))
    }
}

enum Target<'a> {
    Stream(std::borrow::Cow<'a, str>),
    #[cfg(feature = "media")]
    Pipeline(&'a PipelineSpec),
}

impl WatchSpec {
    fn target(&self) -> Result<Target<'_>, S2Error> {
        let mut sources = [
            self.spectrum.is_some(),
            self.display.is_some(),
            self.console.is_some(),
            self.namespace.is_some(),
            self.point_key.is_some(),
            #[cfg(feature = "media")]
            self.pipeline.is_some(),
        ]
        .into_iter()
        .filter(|present| *present);
        if sources.nth(1).is_some() {
            return Err(invalid("A watch must have a single target"));
        }
        #[cfg(feature = "media")]
        if let Some(pipeline) = &self.pipeline {
            return Ok(Target::Pipeline(pipeline));
        }
        let name = if let Some(sp) = &self.spectrum {
            sp.policy_namespace().into()
        } else if let Some(disp) = &self.display {
            disp.policy_namespace().into()
        } else if let Some(con) = &self.console {
            con.policy_namespace().into()
        } else if let Some(ns) = &self.namespace {
            ns.policy_namespace().into()
        } else {
            self.domain.name().into()
        };
        Ok(Target::Stream(name))
    }
}

#[cfg(feature = "media")]
pub fn check_pipeline_policy(
    engine: &S2Engine,
    pipeline: &PipelineSpec,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    let scoped = engine.for_caller(caller_ring, read_only);
    for target in pipeline.to_graph()?.policy_targets() {
        scoped.authorize_media_target(&target)?;
    }
    Ok(())
}

pub(crate) fn check_mutation_policy(
    engine: &S2Engine,
    namespace: &str,
    verb: PolicyVerb,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    if caller_ring == TrustRing::Lan {
        return Err(S2Error::PolicyDenied(Box::new(PolicyDenial {
            namespace: namespace.to_owned(),
            verb: verb.as_str().to_owned(),
            required_ring: TrustRing::Mesh.as_str().to_owned(),
            caller_ring: caller_ring.as_str().to_owned(),
            message: format!(
                "remote mutation `{verb}` on `{namespace}` requires verified Koi mesh identity and explicit authorization (unverified `lan` callers are rejected)"
            ),
            hint: "Authenticate through a verified Koi mesh HTTPS route and explicitly grant policy authorization for this namespace, or use plan to preview."
                .to_owned(),
        })));
    }
    engine.check_policy(namespace, verb, caller_ring, read_only)
}

pub fn percent_encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl S2Engine {
    /// Authorize the destination and local source before even probing the file.
    pub fn authorize_local_input(&self, command: &S2Command, file: bool) -> Result<(), S2Error> {
        if self.caller_ring != TrustRing::Local {
            return Err(S2Error::Adapter(
                "Local input requires a local caller".into(),
            ));
        }
        command
            .plan()?
            .authorize(self, self.caller_ring, self.caller_read_only)?;
        if file {
            self.check_policy(
                "system.file.read",
                PolicyVerb::Read,
                self.caller_ring,
                self.caller_read_only,
            )?;
        }
        Ok(())
    }
}
