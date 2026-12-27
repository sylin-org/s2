use crate::{
    HOST_LABEL, WindowsAdapter, appearance, audio, clipboard, clock, display, events, system_name,
};
use s2_engine::{DesktopAdapter, S2Error};
use s2_spec::{
    AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, DisplayMonitorRecord, NamespaceAccess,
    NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue,
};
use std::collections::BTreeMap;
use std::time::Duration;

pub fn namespace_get(
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    // Slash-keyed collection item reads: `system.audio.inventory[.playback|.recording]/<id>[.<member>]`
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return audio::get_audio_device_item(path, col, item_key);
    }

    match path.canonical.as_str() {
        // ---- system.host.name ----
        "system.host.name" => Ok(system_name::get_system_name_report()),

        // ---- system.audio ----
        "system.audio" => audio::get_audio_subtree(),
        "system.audio.playback.volume" => audio::get_default_volume(),
        "system.audio.playback.muted" => audio::get_default_muted(),
        "system.audio.playback.default" => audio::get_default_device(AudioDirection::Playback),
        "system.audio.recording.default" => audio::get_default_device(AudioDirection::Recording),

        // ---- system.appearance ----
        "system.appearance" => appearance::get_appearance_subtree(),
        "system.appearance.theme" => appearance::get_theme_report(),
        "system.appearance.background.image" => appearance::get_wallpaper_report(),
        "system.appearance.background.color" => appearance::get_background_color_report(),
        "system.appearance.foreground.color" => appearance::get_foreground_color_report(),

        // ---- system.clock ----
        "system.clock" => clock::get_clock_subtree(),
        "system.clock.utc" => clock::get_utc_report(),
        "system.clock.local" => clock::get_local_report(),
        "system.clock.timezone" => clock::get_timezone_report(),
        "system.clock.ntp.synced" => clock::get_ntp_synced_report(),
        "system.clock.ntp.server" => clock::get_ntp_server_report(),

        // ---- system.clipboard ----
        "system.clipboard" => clipboard::get_clipboard_report(mime_hint),
        "system.clipboard.formats" => clipboard::get_clipboard_mime_report(),

        // ---- system.display.virtual ----
        "system.display.virtual" => Ok(build_virtual_display_read_report(
            &crate::display::probe_virtual_display_status(),
        )),

        other => Err(S2Error::CapabilityUnavailable {
            namespace: other.to_owned(),
            host: HOST_LABEL.into(),
            reason: format!("capability `{other}` is not available on this Windows host"),
            siblings: Vec::new(),
        }),
    }
}

pub fn namespace_set(
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    // Slash-keyed audio device item mutations
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return audio::set_audio_device_item(path, col, item_key, args, dry_run);
    }

    match path.canonical.as_str() {
        // ---- system.host.name ----
        "system.host.name" => system_name::set_system_name(args, dry_run),

        // ---- system.audio ----
        "system.audio.playback.volume" => audio::set_default_volume(args, dry_run),
        "system.audio.playback.muted" => audio::set_default_muted(args, dry_run),
        "system.audio.playback.default" => {
            audio::set_default_device(AudioDirection::Playback, args, dry_run)
        }
        "system.audio.recording.default" => {
            audio::set_default_device(AudioDirection::Recording, args, dry_run)
        }

        // ---- system.appearance ----
        "system.appearance.theme" => appearance::set_theme(args, dry_run),
        "system.appearance.background.image" => appearance::set_wallpaper(args, dry_run),
        "system.appearance.background.color" => appearance::set_background_color(args, dry_run),
        "system.appearance.foreground.color" => appearance::set_foreground_color(args, dry_run),

        // ---- system.clock ----
        "system.clock.timezone" => clock::set_timezone(args, dry_run),

        // ---- system.clipboard ----
        "system.clipboard" => clipboard::set_clipboard(args, blob, dry_run),

        // ---- explicitly read-only capabilities ----
        "system.audio"
        | "system.audio.inventory"
        | "system.audio.playback"
        | "system.audio.recording"
        | "system.appearance"
        | "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp.synced"
        | "system.clock.ntp.server"
        | "system.clipboard.formats"
        | "system.display"
        | "system.display.inventory"
        | "system.display.capture"
        | "system.display.preview"
        | "system.display.virtual"
        | "system.events" => Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
            hint: format!("Read it with `s2 get {}`.", path.canonical),
        }),

        other => Err(S2Error::CapabilityUnavailable {
            namespace: other.to_owned(),
            host: HOST_LABEL.into(),
            reason: format!("capability `{other}` is not writable on this Windows host"),
            siblings: Vec::new(),
        }),
    }
}

pub fn namespace_run(
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    match path.canonical.as_str() {
        "system.clock.sync" => clock::run_clock_sync(args, dry_run),
        "system.clipboard.clear" => clipboard::run_clipboard_clear(dry_run),
        other => {
            if crate::meta::capabilities()
                .iter()
                .any(|d| d.namespace.eq_ignore_ascii_case(other))
            {
                Err(S2Error::Query {
                    domain: other.to_owned(),
                    message: format!(
                        "capability `{other}` is not an executable action (`access=exec`)"
                    ),
                    hint: format!("Inspect it with `s2 describe {other}`."),
                })
            } else {
                Err(S2Error::CapabilityUnavailable {
                    namespace: other.to_owned(),
                    host: HOST_LABEL.into(),
                    reason: format!("action `{other}` is not available on this Windows host"),
                    siblings: Vec::new(),
                })
            }
        }
    }
}

pub(crate) fn build_virtual_display_read_report(
    status: &crate::display::WindowsVirtualDisplayStatus,
) -> NamespaceReadReport {
    let mut entries = BTreeMap::new();
    entries.insert("active".into(), serde_json::json!(status.active));
    entries.insert("demand_activated".into(), serde_json::json!(true));
    entries.insert("available".into(), serde_json::json!(status.available));
    entries.insert(
        "physical_monitors".into(),
        serde_json::json!(status.physical_monitors),
    );
    entries.insert(
        "virtual_drivers".into(),
        serde_json::json!(status.virtual_drivers),
    );
    entries.insert("backend".into(), serde_json::json!(status.backend));

    NamespaceReadReport {
        namespace: "system.display.virtual".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: status.backend.to_owned(),
        value: NamespaceValue::Subtree { entries },
    }
}

impl DesktopAdapter for WindowsAdapter {
    fn wait_namespace_event(&self, namespace: &str, timeout: Duration) -> bool {
        events::wait_namespace_event(namespace, timeout)
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        namespace_get(path, mime_hint)
    }

    fn recording_active(&self) -> Option<bool> {
        audio::recording_active()
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        audio::collect_audio_devices()
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        clipboard::collect_clipboard_mimes()
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        namespace_set(path, args, blob, dry_run)
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        namespace_run(path, args, dry_run)
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        display::collect_display_monitors()
    }
}

#[cfg(test)]
mod tests;
