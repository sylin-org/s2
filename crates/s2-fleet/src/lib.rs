#![forbid(unsafe_code)]

pub mod advertise;
pub mod http_client;
pub mod koi;
mod member;
#[cfg(unix)]
pub use member::member_runtime_dir;
pub use member::open_member;
#[cfg(windows)]
pub use member::open_pinned;
#[cfg(windows)]
pub use member::{suggestion_read, workload_read};

pub use advertise::MdnsAdvertiser;
pub use koi::{KoiBridge, KoiRegistrar, KoiSpaceContext, PeerSignals, TransportAssurance};

mod card;
mod discovery;
mod fanout;
mod relay;
mod trust;
pub use fanout::MdnsFleetProvider;
pub use relay::{KoiVerifiedTransport, VerifiedHttpsTransport};
pub use trust::is_mutating_remote_cmd;
#[cfg(test)]
mod tests;
/// Canonical mDNS service type advertised and browsed by S² LAN nodes.
pub const S2_MDNS_SERVICE_TYPE: &str = "_s2._tcp.local.";

/// Default mDNS browse window in milliseconds when `S2_MDNS_TIMEOUT_MS` is unset.
pub const DEFAULT_MDNS_TIMEOUT_MS: u64 = 500;

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;
