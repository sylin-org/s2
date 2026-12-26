//! The complete adapter is composed automatically from the context contracts.
use super::*;

mod host;
pub use host::HostAdapter;
mod compute;
pub use compute::ComputeAdapter;
mod storage;
pub use storage::StorageAdapter;
mod device;
pub use device::DeviceAdapter;
mod runtime;
pub use runtime::RuntimeAdapter;
mod network;
pub use network::NetworkAdapter;
mod power;
pub use power::PowerAdapter;
mod packages;
pub use packages::PackagesAdapter;
mod desktop;
pub use desktop::DesktopAdapter;
mod meta;
pub use meta::MetaAdapter;

pub use s2_spec::context::host::HostFacts;

// The optional bound appears in both the supertrait and the blanket implementation.
macro_rules! system_adapter {
    ($($media:ident)?) => {
        pub trait SystemAdapter:
            HostAdapter + ComputeAdapter + StorageAdapter + DeviceAdapter + RuntimeAdapter
            + NetworkAdapter + PowerAdapter + PackagesAdapter + DesktopAdapter + MetaAdapter
            $(+ $media)? + Send + Sync + 'static
        {}

        impl<T> SystemAdapter for T where
            T: HostAdapter + ComputeAdapter + StorageAdapter + DeviceAdapter + RuntimeAdapter
            + NetworkAdapter + PowerAdapter + PackagesAdapter + DesktopAdapter + MetaAdapter
            $(+ $media)? + Send + Sync + 'static
        {}
    };
}

#[cfg(feature = "media")]
system_adapter!(MediaAdapter);
#[cfg(not(feature = "media"))]
system_adapter!();
