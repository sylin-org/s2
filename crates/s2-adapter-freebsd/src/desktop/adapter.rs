use crate::*;

impl DesktopAdapter for FreeBsdAdapter {
    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let host = self.host_label();
        if crate::clipboard::owns(&path.canonical) {
            return crate::clipboard::read(&host, &path.canonical, mime_hint);
        }
        crate::desktop::namespace_get(&self.ns_cache, &self.tty_appearance, &host, path)
    }

    fn recording_active(&self) -> Option<bool> {
        crate::audio::recording_active()
    }
    fn namespace_clipboard_mimes(&self) -> Result<Vec<s2_spec::ClipboardMimeEntry>, S2Error> {
        crate::clipboard::formats(&self.host_label())
    }
    fn namespace_console_vts(&self) -> Result<Vec<s2_spec::ConsoleVtRecord>, S2Error> {
        crate::console::inventory(&self.host_label())
    }
    fn namespace_display_monitors(&self) -> Result<Vec<s2_spec::DisplayMonitorRecord>, S2Error> {
        crate::display::monitors()
    }
    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let host = self.host_label();
        crate::audio::namespace_audio_devices(&self.ns_cache, &host)
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        _blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        crate::desktop::namespace_set(
            &self.ns_cache,
            &self.tty_appearance,
            &host,
            path,
            args,
            dry_run,
        )
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        crate::desktop::namespace_run(&self.ns_cache, &host, path, args, dry_run)
    }
}
