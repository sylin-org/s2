use crate::*;

impl DesktopAdapter for FreeBsdAdapter {
    fn namespace_get(
        &self,
        path: &NamespacePath,
        _mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let host = self.host_label();
        crate::desktop::namespace_get(&self.ns_cache, &self.tty_appearance, &host, path)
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
