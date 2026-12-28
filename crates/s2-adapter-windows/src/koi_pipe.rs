//! Authenticate the local Koi pipe owner before writing any protocol bytes.
use std::{io, os::windows::io::AsRawHandle, time::Duration};
#[cfg(test)]
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::net::windows::named_pipe::NamedPipeClient;
use windows::Win32::{
    Foundation::HANDLE,
    Security::{
        GetKernelObjectSecurity, GetSecurityDescriptorOwner, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, WinLocalSystemSid,
    },
    System::Pipes::{GetNamedPipeServerProcessId, GetNamedPipeServerSessionId},
};

// Read the owner of the connected kernel object. Scheduled tasks cannot
// necessarily open a SYSTEM process token. No debug privilege is needed.
fn verify(pipe: &NamedPipeClient) -> windows::core::Result<bool> {
    let handle = HANDLE(pipe.as_raw_handle());
    let (mut pid, mut session, mut used) = (0, 0, 0);
    let mut buf = [0usize; 512];
    let descriptor = PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast());
    // SAFETY: the borrowed pipe handle stays open throughout. The security
    // descriptor and the SID it owns remain in aligned storage until checked.
    unsafe {
        GetNamedPipeServerProcessId(handle, &mut pid)?;
        GetNamedPipeServerSessionId(handle, &mut session)?;
        GetKernelObjectSecurity(
            handle,
            OWNER_SECURITY_INFORMATION.0,
            Some(descriptor),
            size_of_val(&buf) as u32,
            &mut used,
        )?;
        let mut owner = PSID::default();
        let mut defaulted = windows::core::BOOL::default();
        GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted)?;
        if session != 0 || owner.0.is_null() || !IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
        {
            return Ok(false);
        }
        let known = crate::processes::pid_name_map()
            .get(&pid)
            .is_some_and(|name| name.eq_ignore_ascii_case("koi.exe"));
        let mut live = 0;
        GetNamedPipeServerProcessId(handle, &mut live)?;
        Ok(known && pid == live)
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a local SYSTEM Koi service"]
async fn live_koi_pipe_identity() {
    let pipe = ClientOptions::new()
        .write(false)
        .open(r"\\.\pipe\koi-mesh-v1")
        .unwrap();
    assert!(verify(&pipe).unwrap());
}

/// Callers apply their connect deadline. Keep Tokio's identification-only
/// security quality of service, including on a failed authentication attempt.
pub async fn open() -> io::Result<NamedPipeClient> {
    authenticated(r"\\.\pipe\koi-mesh-v1").await
}
pub async fn open_member() -> io::Result<NamedPipeClient> {
    authenticated(r"\\.\pipe\koi-member-v1").await
}
async fn authenticated(path: &str) -> io::Result<NamedPipeClient> {
    use std::os::windows::{fs::OpenOptionsExt, io::IntoRawHandle};
    loop {
        // Generic write includes FILE_CREATE_PIPE_INSTANCE. Request data access only.
        let result = std::fs::OpenOptions::new()
            .access_mode(0x12019b)
            .custom_flags(0x40000000)
            .security_qos_flags(0x10000)
            .open(path)
            .and_then(|f| {
                // SAFETY: the owned overlapped handle opened above is transferred once to Tokio.
                unsafe { NamedPipeClient::from_raw_handle(f.into_raw_handle()) }
            });
        match result {
            Ok(pipe) => match verify(&pipe) {
                Ok(true) => return Ok(pipe),
                Ok(false) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Koi pipe server identity mismatch",
                    ));
                }
                Err(e) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("Koi pipe owner check: {e}"),
                    ));
                }
            },
            Err(e) if e.raw_os_error() == Some(231) => {
                tokio::time::sleep(Duration::from_millis(30)).await
            }
            Err(e) => return Err(e),
        }
    }
}
