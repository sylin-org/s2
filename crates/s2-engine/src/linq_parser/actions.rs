//! Resource-bound action grammar. LinqR still owns the predicate.
use super::*;
use s2_spec::catalog::{ExecutionStrategy, SelectionRequirement, TargetCardinality as Card};

fn invalid(message: impl Into<String>) -> S2Error {
    S2Error::Parse {
        message: message.into(),
        hint: "Use <subject> plan <verb> to preview or <subject> do <verb> to execute.".into(),
    }
}

pub(crate) fn retired(tokens: &[String]) -> Result<(), S2Error> {
    for token in tokens {
        let hint = match token.to_ascii_lowercase().as_str() {
            "--apply" => {
                "Use power.policy do awake to execute or power.policy plan awake to preview."
            }
            "--dry-run" | "--dryrun" | "--plan" => {
                "Use plan instead of a flag, for example service/nginx plan restart or plan set hostname lab-node. Use do to execute an action."
            }
            _ => continue,
        };
        return Err(S2Error::Parse {
            message: format!("Retired action flag `{token}`"),
            hint: hint.into(),
        });
    }
    Ok(())
}

// The shell lexer preserves quoted operator words through clause splitting.
pub(super) fn literal(s: &str) -> String {
    if quoted_operator(s) {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

// Track slots, not operator spellings. LinqR validates operators and
// literals, including its case-insensitive and shell-specific variants.
fn router(tokens: &[String]) -> Option<usize> {
    let mut depth = 0usize;
    let mut field = None;
    for (i, token) in tokens.iter().enumerate().skip(1) {
        let word = token.to_ascii_lowercase();
        match word.as_str() {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ if depth != 0 => continue,
            "where" | "and" | "or" | "not" | "&&" | "||" | "!" => field = Some(i + 1),
            "do" | "plan" => {
                let prev = tokens[i - 1].to_ascii_lowercase();
                if matches!(prev.as_str(), "select" | "orderby" | "groupby" | "by")
                    || prev.ends_with([',', '='])
                    || field == Some(i)
                {
                    continue;
                }
                // In "where field op value" the third slot belongs to the
                // predicate. Null tests and inline comparisons have no RHS.
                if let Some(start) = field
                    && i == start + 2
                    && !tokens[start].contains(['=', '<', '>', '~'])
                    && !matches!(
                        prev.as_str(),
                        "is_null" | "is_not_null" | "isnull" | "isnotnull"
                    )
                {
                    continue;
                }
                return Some(i);
            }
            _ => {}
        }
    }
    None
}

fn subject_path(text: &str, tail: &[String]) -> Result<NamespacePath, S2Error> {
    parse_namespace_path(text).map_err(|e| {
        if let Some((root, key)) = text.split_once('/')
            && key.contains('.')
        {
            S2Error::Parse {
                message: format!("Unknown member in {text}"),
                hint: format!(
                    "Keys containing dots require brackets: {root}[{key}] {}",
                    tail.iter().take(2).cloned().collect::<Vec<_>>().join(" ")
                ),
            }
        } else {
            e
        }
    })
}

fn step(subject: &NamespacePath, card: Card, tokens: &[String]) -> Result<ActionStep, S2Error> {
    let (verb, args) = tokens
        .split_first()
        .ok_or_else(|| invalid("Missing action verb"))?;
    let name = subject.collection.as_deref().unwrap_or(&subject.canonical);
    let verb = verb.to_ascii_lowercase();
    let binding = Catalog::binding(name, card, &verb)
        .ok_or_else(|| invalid(format!("Unknown {card:?} action `{verb}` on {name}")))?;
    if args.iter().any(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "plan" | "do" | "watch" | "(" | ")"
        )
    }) {
        return Err(invalid(
            "Unexpected action router or stage in action arguments",
        ));
    }
    let action_path = binding.target(subject).map_err(invalid)?;
    Ok(ActionStep {
        verb,
        action_path,
        args: args.iter().map(|s| literal(s)).collect(),
    })
}

// Shared with admission so a constructed or deserialized AST cannot change
// cardinality, target another resource, or bypass a required predicate.
pub(crate) fn validate(
    subject: &NamespacePath,
    query: Option<&WireQuery>,
    steps: &[ActionStep],
    mode: ActionMode,
) -> Result<(), S2Error> {
    if steps.is_empty()
        || steps.len() > crate::admission::MAX_CLAUSES
        || subject.member.is_some()
        || &parse_namespace_path(&subject.canonical)? != subject
    {
        return Err(invalid(
            "Expected a valid action subject and nonempty pipeline",
        ));
    }
    let name = subject.collection.as_deref().unwrap_or(&subject.canonical);
    let card = if let Some(q) = query {
        if subject.item_key.is_some()
            || q != &(WireQuery {
                filter: q.filter.clone(),
                ..Default::default()
            })
        {
            return Err(invalid(
                "Only where predicates may precede a selection action",
            ));
        }
        Card::Selection
    } else if subject.item_key.is_some() {
        Card::KeyedItem
    } else {
        Card::Singleton
    };
    for step in steps {
        let b = Catalog::binding(name, card, &step.verb)
            .ok_or_else(|| invalid("No action binding for subject"))?;
        if b.target(subject).map_err(invalid)? != step.action_path {
            return Err(invalid("Action target disagrees with binding"));
        }
        if let Some(q) = query {
            if b.selection == Some(SelectionRequirement::FilterRequired) && q.filter.is_none() {
                return Err(invalid(
                    "This selection requires an explicit where predicate",
                ));
            }
            if !step.args.is_empty()
                || (steps.len() > 1 && b.strategy != ExecutionStrategy::PerItemSequential)
            {
                return Err(invalid(
                    "Incompatible selection action arguments or pipeline",
                ));
            }
        } else {
            crate::context::validate_intent(
                &step.action_path,
                s2_spec::PolicyVerb::Run,
                &step.args,
                mode == ActionMode::Plan,
            )
            .map_err(|e| invalid(e.to_string()))?;
        }
    }
    Ok(())
}

pub(super) fn parse_action_pipeline(tokens: &[String]) -> Result<Option<S2Command>, S2Error> {
    let Some(at) = router(tokens) else {
        return Ok(None);
    };
    let subject = subject_path(&tokens[0], &tokens[at..])?;
    let node = Catalog::resolve(&subject).ok_or_else(|| invalid("Unknown subject"))?;
    let mode = if tokens[at].eq_ignore_ascii_case("plan") {
        ActionMode::Plan
    } else {
        ActionMode::Do
    };
    let (card, source) =
        if subject.item_key.is_none() && matches!(node.shape, Shape::Inventory | Shape::Table) {
            let source = ResourcePath::resolve(node.path)
                .ok_or_else(|| invalid("Unknown selection source"))?;
            let filter = &tokens[1..at];
            if !filter.is_empty() && !filter[0].eq_ignore_ascii_case("where") {
                return Err(invalid("Only where predicates may precede an action"));
            }
            let q = parse_domain_query(source, filter).map_err(|e| invalid(e.to_string()))?;
            if q.details || q.having.is_some() || q.output_format.is_some() {
                return Err(invalid("Expected a filter-only selection"));
            }
            (Card::Selection, Some((source, q.wire_query)))
        } else {
            if at != 1 || subject.member.is_some() {
                return Err(invalid("Expected a singleton or item without a member"));
            }
            (
                if subject.item_key.is_some() {
                    Card::KeyedItem
                } else {
                    Card::Singleton
                },
                None,
            )
        };
    let mut tail = &tokens[at + 1..];
    let mut output_format = None;
    if let Some(i) = tail.iter().position(|t| t.eq_ignore_ascii_case("as")) {
        let [fmt] = &tail[i + 1..] else {
            return Err(invalid("Expected a single output format"));
        };
        let fmt = S2OutputFormat::parse(fmt)?;
        if !matches!(
            fmt,
            S2OutputFormat::TextPlain | S2OutputFormat::TextAnsi | S2OutputFormat::Wire(_)
        ) {
            return Err(invalid("Actions return receipts, not media"));
        }
        output_format = Some(fmt);
        tail = &tail[..i];
    }
    let steps = split_top_level(tail, "and")?
        .into_iter()
        .map(|args| step(&subject, card, args))
        .collect::<Result<Vec<_>, _>>()?;
    validate(&subject, source.as_ref().map(|(_, q)| q), &steps, mode)?;
    Ok(Some(match source {
        Some((source, wire_query)) => S2Command::SelectAction {
            source,
            wire_query,
            steps,
            mode,
            output_format,
        },
        None => S2Command::ActionInvoke {
            subject,
            steps,
            mode,
            output_format,
        },
    }))
}

#[cfg(feature = "fleet")]
pub(crate) fn preview_text(cmd: &S2Command, original: &str) -> Result<String, S2Error> {
    // Keep the selection spelling (including quoted values) and sink. Only
    // replace the parsed router, then admission proves the AST round trip.
    let mut words = command_tokens(original, true)?;
    match cmd {
        S2Command::NamespaceSet { dry_run: true, .. } => {
            let i = usize::from(
                words
                    .first()
                    .is_some_and(|w| w.eq_ignore_ascii_case("this")),
            );
            words.insert(i, "plan".into());
        }
        S2Command::ActionInvoke {
            mode: ActionMode::Plan,
            ..
        }
        | S2Command::SelectAction {
            mode: ActionMode::Plan,
            ..
        } => {
            let at = router(&words).ok_or_else(|| invalid("Invalid action router"))?;
            words[at] = "plan".into();
        }
        _ => return Err(invalid("A fleet preview requires a single invocation")),
    }
    Ok(join_shell_tokens(&words))
}
