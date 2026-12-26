use super::*;

pub trait NetworkAdapter: HostAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error>;

    fn wol_nics(&self) -> Result<Vec<s2_spec::WolNicInfo>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.wake_on_lan.inventory".into(),
            host: self.info().adapter_id,
            reason: "This observation is unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }
}
