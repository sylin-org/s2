use super::{WindowsAdapter, events};
use crate::appearance::APPEARANCE_BACKEND;
use crate::audio::AUDIO_BACKEND;
use crate::clipboard::CLIPBOARD_BACKEND;
use crate::clock::CLOCK_BACKEND;
use crate::system_name::HOSTNAME_BACKEND;
use s2_engine::{MetaAdapter, S2Error};
use s2_spec::{
    MetricSample, NamespaceDescriptor, SystemEventRecord, display_namespace_descriptors,
    power_namespace_descriptors, session_namespace_descriptors, substrate_namespace_descriptors,
    system_events_descriptor, system_name_descriptor, wave1_namespace_descriptors,
};
use tokio::sync::broadcast;

pub const DISPLAY_BACKEND: &str = "windows/gdi";

pub const EVENTS_BACKEND: &str = "windows/mmdevice+registry";

pub(crate) fn capabilities() -> Vec<NamespaceDescriptor> {
    let mut caps = wave1_namespace_descriptors(
        AUDIO_BACKEND,
        APPEARANCE_BACKEND,
        CLOCK_BACKEND,
        CLIPBOARD_BACKEND,
    );
    caps.extend(display_namespace_descriptors(DISPLAY_BACKEND));
    let vd = crate::display::probe_virtual_display_status();
    caps.push(s2_spec::virtual_display_descriptor(
        vd.backend,
        true,
        vd.available,
        Some(crate::display::VIRTUAL_DISPLAY_SETUP_ITEM_ID),
        vd.reason.as_deref(),
    ));
    caps.push(system_name_descriptor(HOSTNAME_BACKEND));
    caps.extend(power_namespace_descriptors(
        crate::power::POWER_BACKEND,
        crate::power::supports_suspend(),
    ));
    caps.extend(session_namespace_descriptors(
        crate::session::SESSION_BACKEND,
        crate::session::read_session_overview().lock_supported,
    ));
    let (_, restart_supported) = crate::substrate::detect_substrate_supervisor();
    caps.extend(substrate_namespace_descriptors(
        crate::substrate::SUBSTRATE_BACKEND,
        restart_supported,
    ));
    let has_winget = crate::packages::find_winget_exe().is_some();
    caps.extend(s2_spec::packages_namespace_descriptors(
        crate::packages::PACKAGES_BACKEND,
        has_winget,
        has_winget,
        Some("windows/wua"),
    ));
    caps.extend(s2_spec::update_namespace_descriptors(
        crate::packages::UPDATE_BACKEND,
        true,
    ));
    caps.push(system_events_descriptor(EVENTS_BACKEND));
    caps
}

impl MetaAdapter for WindowsAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        s2_engine::adapter::standard_metrics(self)
    }

    fn subscribe_system_events(&self) -> Option<broadcast::Receiver<SystemEventRecord>> {
        Some(events::subscribe_system_events())
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        capabilities()
    }
}
