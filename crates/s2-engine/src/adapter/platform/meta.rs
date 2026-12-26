use super::*;

pub trait MetaAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error>;

    /// Subscribes to native OS-pushed system events (e.g. Win32 `IMMNotificationClient`
    /// audio hot-plug, `RegNotifyChangeKeyValue` appearance changes, Linux `pactl subscribe`).
    ///
    /// Returns `None` if this adapter relies solely on S²'s topology/domain diffing.
    fn subscribe_system_events(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<s2_spec::SystemEventRecord>> {
        None
    }

    /// Cold catalog of active Tier-0 `system.*` capability namespace descriptors on this host.
    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        Vec::new()
    }
}
