use super::*;

impl S2Engine {
    pub(super) fn read_compute(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.compute.memory.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let rows = self.adapter.memory_pools()?;
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            "system.compute.gpu.inventory" => {
                let mut d = self.adapter.devices()?.0;
                d.retain(|r| r.class == s2_spec::DeviceClass::gpu);
                rows(self.caller_ring, path, &d, q, details)
            }
            "system.compute.gpu.acceleration" => self.health_read(path, q, details),
            "system.compute.cpu" | "system.compute.cpu.usage" => {
                let r = assemble_this_rollup(self.adapter.as_ref())?;
                if name.ends_with(".usage") {
                    return self.value(path, json!(r.cpu_usage_ratio));
                }
                let cpu = Cpu {
                    brand: r.cpu_brand,
                    physical_cores: r.physical_cores,
                    logical_cpus: r.logical_cpus,
                    usage: r.cpu_usage_ratio,
                };
                if q.is_some() {
                    rows(self.caller_ring, path, &[cpu], q, details)
                } else {
                    self.value(path, json!(cpu))
                }
            }

            _ => Err(err(path, "Unsupported read")),
        }
    }

    pub(crate) fn health_read(
        &self,
        path: &NamespacePath,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let name = path.canonical.as_str();
        let gpu = name == "system.compute.gpu.acceleration";
        let d = if gpu {
            self.adapter.gpu_acceleration()?
        } else {
            self.adapter.drive_health()?
        };
        let usable = d.iter().any(|r| {
            r.value.is_some()
                || r.state
                    .as_deref()
                    .is_some_and(|v| !matches!(v, "unknown" | "unavailable"))
        });
        let evidence = if !usable {
            evidence::signal("unavailable", "diagnostics", "unknown")
        } else if gpu {
            evidence::signal("driver_advertised", "diagnostics/profiles", "medium")
        } else {
            evidence::signal("device_reported", "diagnostics/storage", "high")
        };
        let result = rows(self.caller_ring, path, &d, q, details)?;
        Ok(self.annotate(path, result, details, Some(evidence)))
    }
}
