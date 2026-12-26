//! Projection-independent scalar predicates for display frames.
use linqr::entity::Queryable;
use linqr_wire::{AuthorizedRule, Questions, WireQuery};
use s2_spec::{ResourcePath, CapabilityPolicy, S2Error, TrustRing, permits::permit_for_ring};

fn query_error(domain: &str, error: impl std::fmt::Display) -> S2Error {
    S2Error::Query {
        domain: domain.into(),
        message: error.to_string(),
        hint: format!(
            "Check fields with s2 describe {domain}. Watches require a complete selection."
        ),
    }
}

pub(crate) fn frame_filter<T: Queryable>(
    query: Option<&WireQuery>,
) -> Result<Option<AuthorizedRule<T>>, S2Error> {
    frame_filter_for_ring(query, TrustRing::Local)
}

pub fn frame_filter_for_ring<T: Queryable>(
    query: Option<&WireQuery>,
    ring: TrustRing,
) -> Result<Option<AuthorizedRule<T>>, S2Error> {
    let Some(query) = query else { return Ok(None) };
    let predicate = WireQuery {
        select: None,
        ..query.clone()
    };
    if predicate == WireQuery::default() {
        return Ok(None);
    }
    permit_for_ring::<T>(
        ResourcePath::CAPABILITY_INVENTORY,
        ring,
        &CapabilityPolicy::default(),
    )
    .compile(&predicate)
    .map(Some)
    .map_err(|e| query_error(T::NAME, e))
}

pub fn matches_frame<T: Queryable>(
    filter: Option<&AuthorizedRule<T>>,
    scalar: impl FnOnce() -> T,
) -> Result<bool, S2Error> {
    match filter {
        None => Ok(true),
        Some(rule) => rule.matches(&scalar()).map_err(|e| query_error(T::NAME, e)),
    }
}
