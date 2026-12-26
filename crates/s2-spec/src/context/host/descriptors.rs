use crate::context::meta::resource_descriptor;
use crate::*;
/// Validates a host name against strict RFC-1123 DNS label rules (`1..=63` ASCII `[A-Za-z0-9-]`,
/// no leading or trailing `-`, no dots, whitespace, or shell metacharacters).
pub fn validate_hostname(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hostname cannot be empty (expected an RFC-1123 label like `node-01`)".into());
    }
    if trimmed.len() > 63 {
        return Err(format!(
            "hostname `{trimmed}` exceeds 63-character RFC-1123 label limit ({} chars)",
            trimmed.len()
        ));
    }
    if trimmed.starts_with('-') || trimmed.ends_with('-') {
        return Err(format!(
            "invalid hostname `{trimmed}`: must not start or end with `-`"
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!(
            "invalid hostname `{trimmed}`: only ASCII letters, digits, and `-` are permitted (no dots, spaces, or shell metacharacters)"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Builds the canonical `system.host.name` (host name) Tier-0 capability descriptor.
pub fn system_name_descriptor(backend: &str) -> NamespaceDescriptor {
    NamespaceDescriptor {
        value_type: ValueType::Host.label(),
        elevation_required: true,
        params: vec![ParamSpec {
            position: 0,
            name: "hostname".into(),
            value_type: ValueType::Host,
            required: true,
            default: None,
            description: "RFC-1123 hostname label (1..=63 ASCII letters, digits, and hyphens)"
                .into(),
        }],
        ..resource_descriptor("system.host.name", backend)
    }
}
