use crate::*;

impl DesktopAdapter for LinuxAdapter {
    fn wait_namespace_event(&self, namespace: &str, timeout: Duration) -> bool {
        if !events::is_audio_namespace(namespace) {
            std::thread::sleep(timeout);
            return false;
        }
        events::LinuxEventHub::global().wait_namespace_event(namespace, timeout)
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let host = self.host_label();
        crate::dispatch::namespace_get(&self.ns_cache, &self.tty_appearance, &host, path, mime_hint)
    }

    fn recording_active(&self) -> Option<bool> {
        use crate::command::PROBE_TIMEOUT;
        let result = crate::audio::session::Session::current()
            .run("pactl", &["list", "short", "sources"], PROBE_TIMEOUT)
            .ok()?;
        if !result.success || result.stdout.len() >= 64 * 1024 {
            return None;
        }
        crate::audio::recording_active(std::str::from_utf8(&result.stdout).ok()?)
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let host = self.host_label();
        crate::audio::namespace_audio_devices(&self.ns_cache, &host)
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        let host = self.host_label();
        crate::clipboard::namespace_clipboard_mimes(&self.ns_cache, &host)
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        crate::dispatch::namespace_set(
            &self.ns_cache,
            &self.tty_appearance,
            &host,
            path,
            args,
            blob,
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
        crate::dispatch::namespace_run(&self.ns_cache, &host, path, args, dry_run)
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        #[cfg(target_os = "linux")]
        if super::inventory::machine() {
            return super::inventory::monitors().map_err(|reason| {
                crate::capabilities::capability_unavailable(
                    &crate::probe::resolve_probe(&self.ns_cache),
                    &self.host_label(),
                    "system.display.inventory",
                    reason,
                )
            });
        }
        desktop::namespace_display_monitors(&self.ns_cache)
    }

    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        let host = self.host_label();
        console::list_console_vts_from(Path::new("/dev"), Path::new("/sys"))
            .map_err(|e| console::attach_host(e, &host))
    }

    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let host = self.host_label();
        console::read_console_screen_from(Path::new("/dev"), Path::new("/sys"), vt_key)
            .map_err(|e| console::attach_host(e, &host))
    }
}
