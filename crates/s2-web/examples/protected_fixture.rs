//! Disposable Linux consumer for testing Koi v1 without any native OS adapter.
//! Run under a dedicated UID with a disposable HOME and runtime directory.
#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> std::io::Result<()> {
    use s2_engine::{FixtureAdapter, PlatformAdapter, S2Engine};
    use std::sync::Arc;
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [socket, fqdn, uid, options @ ..] = args.as_slice() else {
        return Err(std::io::Error::other(
            "expected <socket> <fqdn> <koi-uid> [--second]",
        ));
    };
    let adapter: Arc<dyn PlatformAdapter> = match options {
        [] => Arc::new(FixtureAdapter),
        [flag] if flag == "--second" => Arc::new(second::Peer),
        _ => return Err(std::io::Error::other("unknown fixture option")),
    };
    s2_web::protected::serve(
        Arc::new(S2Engine::new(adapter)),
        s2_web::ServeOptions::default(),
        std::path::Path::new(socket),
        fqdn,
        uid.parse().map_err(std::io::Error::other)?,
    )
    .await
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This Koi fixture requires Linux peer credentials.");
    std::process::exit(1);
}

// Keep two test consumers distinguishable without enrolling a real machine.
// A marker inside this fixture's disposable HOME lets the harness withdraw
// one viewer after its query has entered the adapter.
#[cfg(target_os = "linux")]
mod second {
    use s2_engine::{FixtureAdapter, HostFacts, PlatformAdapter, RawDisplayImage, S2Error};
    use s2_spec::*;

    pub struct Peer;
    impl PlatformAdapter for Peer {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }
        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            let mut facts = FixtureAdapter.host_facts()?;
            facts.hostname = "node-one".into();
            facts.cpu_usage_ratio = 0.27;
            Ok(facts)
        }
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            if let Some(home) = std::env::var_os("HOME") {
                let marker = std::path::Path::new(&home).join("hold-metrics");
                if marker.exists() {
                    println!("fixture waiting for metrics release");
                    for _ in 0..150 {
                        if !marker.exists() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            }
            Ok(vec![MetricSample::new(
                "cpu.total",
                "compute",
                0.27,
                27.0,
                100.0,
                "%",
                "Second synthetic host",
            )])
        }
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
        fn services(&self, key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(key)
        }
        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
        fn service_verb(
            &self,
            id: &str,
            verb: ServiceVerb,
            dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            FixtureAdapter.service_verb(id, verb, dry_run)
        }
        fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
            FixtureAdapter.namespace_capabilities()
        }
        fn namespace_get(
            &self,
            path: &NamespacePath,
            mime: Option<&str>,
        ) -> Result<NamespaceReadReport, S2Error> {
            FixtureAdapter.namespace_get(path, mime)
        }
        fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
            FixtureAdapter.namespace_display_monitors()
        }
        fn capture_display_screenshot(
            &self,
            key: Option<&str>,
            opts: DisplayCaptureOptions,
        ) -> Result<RawDisplayImage, S2Error> {
            FixtureAdapter.capture_display_screenshot(key, opts)
        }
    }
}
