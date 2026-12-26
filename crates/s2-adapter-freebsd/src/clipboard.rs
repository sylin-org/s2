//! No native clipboard provider is available on FreeBSD. Never probe an
//! interactive session or return caller-supplied bytes in a refusal.
use crate::probe::FreeBsdNamespaceProbe;
use s2_engine::S2Error;

pub(crate) const BACKEND: &str = "none";

pub(crate) fn owns(path: &str) -> bool {
    path == "system.clipboard" || path.starts_with("system.clipboard.")
}

pub(crate) fn unavailable(probe: &FreeBsdNamespaceProbe, host: &str, path: &str) -> S2Error {
    crate::capabilities::capability_unavailable(
        probe,
        host,
        path,
        "No clipboard provider is available on this FreeBSD host",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FreeBsdAdapter;
    use s2_engine::{DesktopAdapter, MetaAdapter};
    use s2_spec::NamespacePath;

    #[test]
    fn clipboard_is_neither_advertised_nor_accessible() {
        let adapter =
            FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::headless_no_audio());
        assert!(
            !adapter
                .namespace_capabilities()
                .iter()
                .any(|d| owns(&d.namespace))
        );
        let path = NamespacePath::parse("system.clipboard").unwrap();
        let clear = NamespacePath::parse("system.clipboard.clear").unwrap();
        let secret = "clipboard-test-payload";
        for error in [
            adapter.namespace_clipboard_mimes().unwrap_err(),
            adapter.namespace_get(&path, None).unwrap_err(),
            adapter
                .namespace_set(&path, &[], Some(("text/plain", secret.as_bytes())), false)
                .unwrap_err(),
            adapter.namespace_run(&clear, &[], true).unwrap_err(),
        ] {
            assert!(matches!(error, S2Error::CapabilityUnavailable { .. }));
            assert!(!format!("{error:?}").contains(secret));
        }
    }
}
