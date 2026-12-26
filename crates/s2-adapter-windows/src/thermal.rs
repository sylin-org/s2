// WDDM documents tenths of a degree. Some drivers return implausible
// limits in those units. Never guess a different scale or use the live
// temperature as a lower bound (a real critical reading must still trip).
fn gpu_limit(raw: u32) -> Option<f64> {
    (300..=1600).contains(&raw).then(|| f64::from(raw) / 10.0)
}

#[test]
fn gpu_limits_must_be_plausible_in_declared_units() {
    assert_eq!(gpu_limit(110), None);
    assert_eq!(gpu_limit(0), None);
    assert_eq!(gpu_limit(u32::MAX), None);
    assert_eq!(gpu_limit(950), Some(95.));
    let reading = s2_spec::ThermalReading::sample(
        "gpu",
        "gpu-0",
        "windows/wddm",
        33.,
        gpu_limit(0),
        gpu_limit(110),
        None,
    )
    .unwrap();
    assert_eq!(reading.state, "observed");
    let hot = s2_spec::ThermalReading::sample(
        "gpu",
        "gpu-0",
        "windows/wddm",
        99.,
        None,
        gpu_limit(950),
        None,
    )
    .unwrap();
    assert_eq!(hot.state, "critical");
}

mod ffi {
    use super::*;
    pub(super) fn gpu_thermal(gpu: &crate::memory::DxgiGpuInfo) -> Option<s2_spec::ThermalReading> {
        use windows::Wdk::Graphics::Direct3D::*;
        use windows::Win32::Foundation::LUID;
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: gpu.luid_low,
                HighPart: gpu.luid_high,
            },
            hAdapter: 0,
        };
        // SAFETY: open takes a valid LUID and writes the adapter handle. Both queries
        // receive the matching initialized WDDM record and its exact byte size.
        // Close once on every successful open, even if either query fails.
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
        let (sample, limits) = unsafe {
            D3DKMTOpenAdapterFromLuid(&mut open).ok().ok()?;
            let sample = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: open.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA,
                pPrivateDriverData: std::ptr::addr_of_mut!(data).cast(),
                PrivateDriverDataSize: std::mem::size_of_val(&data) as u32,
            });
            let limits = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: open.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA_CAPS,
                pPrivateDriverData: std::ptr::addr_of_mut!(caps).cast(),
                PrivateDriverDataSize: std::mem::size_of_val(&caps) as u32,
            });
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: open.hAdapter,
            });
            (sample, limits)
        };
        sample.ok().ok()?;
        s2_spec::ThermalReading::sample(
            "gpu",
            &format!("gpu-{}", gpu.index),
            "windows/wddm",
            f64::from(data.Temperature) / 10.0,
            limits
                .is_ok()
                .then(|| gpu_limit(caps.TemperatureWarning))
                .flatten(),
            limits
                .is_ok()
                .then(|| gpu_limit(caps.TemperatureMax))
                .flatten(),
            None,
        )
    }
}

pub fn thermal() -> Vec<s2_spec::ThermalReading> {
    crate::memory::enumerate_dxgi_gpus()
        .iter()
        .filter_map(ffi::gpu_thermal)
        .collect()
}
