use crate::{
    AdapterInfo, ResourcePath,
    catalog::{Catalog, Shape},
};
use linqr::entity::{ColType, ColumnDef, Schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDescriptor {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    pub is_key: bool,
    pub synthetic: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub variants: Vec<String>,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubCollectionDescriptor {
    pub name: String,
    pub usage: String,
    pub description: String,
    pub fields: Vec<FieldDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerbDescriptor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cardinality: Option<crate::catalog::TargetCardinality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<crate::catalog::SelectionRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_supported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_permitted: Option<bool>,
    pub verb: String,
    pub supports_dry_run: bool,
    pub convergence_watch: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleDescriptor {
    pub intent: String,
    pub cli: String,
    pub web: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainDescriptor {
    pub domain: String,
    pub node_kind: crate::NamespaceKind,
    pub sensitivity: crate::NamespaceSensitivity,
    pub access: crate::NamespaceAccess,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<crate::catalog::OperationDescriptor>,
    pub aliases: Vec<String>,
    pub archetype: String,
    pub summary: String,
    pub adapter: String,
    pub elevation_state: String,
    pub active_capabilities: Vec<String>,
    pub supports_point_lookup: bool,
    pub supports_watch: bool,
    pub fields: Vec<FieldDescriptor>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sub_collections: Vec<SubCollectionDescriptor>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub verbs: Vec<VerbDescriptor>,
    pub examples: Vec<ExampleDescriptor>,
    pub json_schema: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainOverviewItem {
    pub domain: String,
    pub aliases: Vec<String>,
    pub archetype: String,
    pub queryable_fields: usize,
    pub supports_watch: bool,
    pub verbs: Vec<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateOverview {
    pub target: String,
    pub adapter: String,
    pub os_family: String,
    pub caller_user: String,
    pub elevation: String,
    pub capabilities: Vec<String>,
    pub grammar_hint: String,
    pub domains: Vec<DomainOverviewItem>,
}

fn format_col_type(col: &ColumnDef) -> String {
    let base = match col.ty {
        ColType::I64 => "i64",
        ColType::U64 => "u64",
        ColType::F64 => "f64",
        ColType::Bool => "bool",
        ColType::Text => "str",
        ColType::Sym => "enum",
        ColType::Bytes => "bytes",
        ColType::Date => "date",
        ColType::Timestamp => "timestamp",
        ColType::Uuid => "uuid",
        ColType::Decimal => "decimal",
        _ => "scalar",
    };
    if col.nullable {
        format!("{base}?")
    } else {
        base.to_owned()
    }
}

fn build_fields(
    schema: &Schema,
    meta_fn: impl Fn(&str) -> (bool, &'static str),
) -> Vec<FieldDescriptor> {
    schema
        .columns
        .iter()
        .map(|col| {
            let name = col.path.join(".");
            let (synthetic, desc) = meta_fn(&name);
            let variants = col
                .variants
                .unwrap_or(&[])
                .iter()
                .map(|v| (*v).to_owned())
                .collect();
            FieldDescriptor {
                is_key: schema.key.iter().any(|&k| std::ptr::eq(schema.col(k), col)),
                ty: format_col_type(col),
                nullable: col.nullable,
                synthetic,
                variants,
                description: desc.to_owned(),
                name,
            }
        })
        .collect()
}

pub fn describe_overview(adapter: &AdapterInfo) -> SubstrateOverview {
    let domains = ResourcePath::all()
        .map(|d| {
            let desc = describe_domain(d, adapter);
            DomainOverviewItem {
                domain: desc.domain,
                aliases: desc.aliases,
                archetype: desc.archetype,
                queryable_fields: desc.fields.len(),
                supports_watch: desc.supports_watch,
                verbs: desc.verbs.into_iter().map(|v| v.verb).collect(),
                summary: desc.summary,
            }
        })
        .collect();
    SubstrateOverview {
        target: "this".into(),
        adapter: adapter.adapter_id.clone(),
        os_family: adapter.os_family.clone(),
        caller_user: adapter.caller_user.clone(),
        elevation: format!("{:?}", adapter.elevation),
        capabilities: adapter.capabilities.clone(),
        grammar_hint: "s2 [this|fleet/<host>] <resource>[/key] [having <subcol>] [where <field> <op> <val> [and|or ...]] [orderby <field> [asc|desc]] [take <n>] [select <f1,f2>]".into(),
        domains,
    }
}

fn example(intent: &str, command: &str) -> ExampleDescriptor {
    let web = format!("GET /api/v1/s2?c={}", command.replace(' ', "%20"));
    ExampleDescriptor {
        intent: intent.into(),
        cli: format!("s2 {command}"),
        web,
    }
}

/// Static column metadata only. The engine supplies the caller's permitted schema.
fn base_schema(schema: &Schema) -> Value {
    use serde_json::json;
    let mut properties = serde_json::Map::new();
    for col in &schema.columns {
        let mut field = match col.ty {
            ColType::U64 => json!({"type":"integer","format":"uint64","minimum":0}),
            ColType::I64 => json!({"type":"integer","format":"int64"}),
            ColType::F64 => json!({"type":"number"}),
            ColType::Bool => json!({"type":"boolean"}),
            ColType::Array(_) => json!({"type":"array"}),
            _ => json!({"type":"string"}),
        };
        if let Some(variants) = col.variants {
            field["enum"] = json!(variants);
        }
        if col.nullable {
            field = json!({"anyOf":[field, {"type":"null"}]});
        }
        properties.insert(col.path.join("."), field);
    }
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "title":schema.entity, "type":"object", "additionalProperties":false,
        "required":properties.keys().collect::<Vec<_>>(), "properties":properties})
}

pub fn declared_actions(subject: &str, keyed: bool) -> Vec<VerbDescriptor> {
    use crate::catalog::TargetCardinality;
    Catalog::bindings()
        .filter(|b| {
            b.subject == subject && (b.cardinality == TargetCardinality::KeyedItem) == keyed
        })
        .map(|b| {
            let action = Catalog::lookup(b.action).expect("checked catalog binding");
            VerbDescriptor {
                verb: b.verb.into(),
                action: Some(b.action.into()),
                cardinality: Some(b.cardinality),
                selection: b.selection,
                provider_supported: None,
                caller_permitted: None,
                supports_dry_run: true,
                convergence_watch: if b.cardinality == TargetCardinality::Selection
                    && Catalog::lookup(subject).is_some_and(|n| n.watch.is_some())
                {
                    format!("watch {subject}")
                } else {
                    String::new()
                },
                description: action.summary.into(),
            }
        })
        .collect()
}
pub fn describe_domain(resource: ResourcePath, adapter: &AdapterInfo) -> DomainDescriptor {
    let n = resource.node();
    let path = n.path;
    let schema = n.schema.map(|f| f());
    let aliases = Catalog::MODULES
        .iter()
        .flat_map(|m| m.monikers)
        .filter_map(|m| {
            path.strip_prefix(m.canonical_prefix)
                .filter(|s| s.is_empty() || s.starts_with(['.', '/']))
                .map(|s| format!("{}{s}", m.alias))
        })
        .collect();
    let sub_collections = path
        .strip_suffix(".inventory")
        .into_iter()
        .flat_map(|base| {
            Catalog::nodes().filter_map(move |child| {
                let name = child.path.strip_prefix(base)?.strip_prefix("/k.")?;
                let schema = child.schema?();
                Some(SubCollectionDescriptor {
                    name: name.into(),
                    usage: format!("{base}/<key>.{name}"),
                    description: child.summary.into(),
                    fields: build_fields(schema, child.field_info),
                })
            })
        })
        .collect();
    let resource = crate::context::meta::resource_descriptor(path, &adapter.adapter_id);
    DomainDescriptor {
        domain: path.into(),
        node_kind: resource.kind,
        sensitivity: resource.sensitivity,
        access: resource.access,
        backend: resource.backend,
        ops: resource.ops,
        aliases,
        archetype: format!("{:?}", n.shape),
        summary: n.summary.into(),
        adapter: adapter.adapter_id.clone(),
        elevation_state: format!("{:?}", adapter.elevation),
        active_capabilities: adapter.capabilities.clone(),
        supports_point_lookup: n.shape == Shape::Inventory,
        supports_watch: n.verbs.contains(&crate::PolicyVerb::Stream),
        fields: schema
            .map(|s| build_fields(s, n.field_info))
            .unwrap_or_default(),
        sub_collections,
        verbs: declared_actions(path, false),
        examples: vec![example(n.summary, &format!("describe {path}"))],
        json_schema: schema
            .map(base_schema)
            .unwrap_or_else(|| serde_json::json!({"title":path})),
    }
}

/// The four canonical structural archetypes of S².
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Archetype {
    pool_and_claims,
    topology_and_bindings,
    lifecycle_entities,
    signals_and_streams,
}

impl Archetype {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::pool_and_claims => "Pool & Claims",
            Self::topology_and_bindings => "Topology & Bindings",
            Self::lifecycle_entities => "Lifecycle Entities",
            Self::signals_and_streams => "Signals & Streams",
        }
    }
}
