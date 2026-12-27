use super::*;

pub trait DesktopAdapter: HostAdapter {
    /// Blocks up to `timeout` waiting for an OS-pushed state/topology change on a monitored
    /// Tier-0 namespace (e.g. `"system.audio.inventory"`, `"system.display.inventory"`,
    /// `"system.appearance"`, `"system.clipboard"`).
    ///
    /// Returns `true` if an OS notification arrived before `timeout`, or `false` if the wait
    /// timed out (or no native event hook is available on this platform).
    fn wait_namespace_event(&self, _namespace: &str, timeout: Duration) -> bool {
        std::thread::sleep(timeout);
        false
    }

    /// Reads a capability namespace subtree, property, or slash-keyed collection item.
    fn namespace_get(
        &self,
        path: &NamespacePath,
        _mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability namespace is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// OS-observed recording sessions. Device presence alone is insufficient.
    fn recording_active(&self) -> Option<bool> {
        None
    }

    /// Lists audio playback and recording endpoints backing `system.audio.inventory*`.
    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.audio.inventory".into(),
            host: self.info().adapter_id,
            reason: "audio device enumeration is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists MIME formats currently offered by the host clipboard (`system.clipboard.formats`).
    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.clipboard.formats".into(),
            host: self.info().adapter_id,
            reason: "clipboard MIME inspection is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Mutates a writable capability property or slash-keyed collection item property.
    fn namespace_set(
        &self,
        path: &NamespacePath,
        _args: &[String],
        _blob: Option<(&str, &[u8])>,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability mutation is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Invokes an executable capability action (e.g. `system.clock.sync`, `system.clipboard.clear`).
    fn namespace_run(
        &self,
        path: &NamespacePath,
        _args: &[String],
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability action is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists connected display monitors backing `system.display.inventory`.
    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.display.inventory".into(),
            host: self.info().adapter_id,
            reason: "display monitor enumeration is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists discovered kernel virtual consoles backing `system.console.inventory`.
    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.console.inventory".into(),
            host: self.info().adapter_id,
            reason: "kernel virtual consoles are not supported on this host OS".into(),
            siblings: Vec::new(),
        })
    }

    /// Reads the live text-mode screen buffer of the active virtual console (`vt_key == None`)
    /// or a specific VT such as `"tty1"` / `"1"` (`system.console` / `system.console/<id>`).
    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let ns = match vt_key {
            Some(k) => format!("system.console/{k}"),
            None => "system.console".to_owned(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace: ns,
            host: self.info().adapter_id,
            reason: "kernel virtual console screen capture is not supported on this host OS".into(),
            siblings: Vec::new(),
        })
    }
}
