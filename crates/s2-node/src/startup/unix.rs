//! Protect the entire path before handing it to a privileged supervisor.
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const TARGET: &str = "/usr/local/libexec/s2/s2";

fn denied(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "Unsafe machine executable path {}. Use a root-owned regular executable and directories without symlinks or group/other write access.",
            path.display()
        ),
    )
}

// Check from the root down. Missing components are allowed only in a
// staging plan. Create them one at a time beneath an already trusted parent.
fn inspect(path: &Path, destination: bool, create: bool) -> io::Result<bool> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(denied(path));
    }
    let mut safe = true;
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let leaf = part == path;
        let meta = match part.symlink_metadata() {
            Ok(m) => m,
            Err(e) if destination && e.kind() == io::ErrorKind::NotFound => {
                if !create || leaf {
                    return Ok(true);
                }
                fs::DirBuilder::new().mode(0o755).create(part)?;
                part.symlink_metadata()?
            }
            Err(e) => return Err(e),
        };
        if (leaf && !meta.is_file()) || (!leaf && !meta.is_dir()) {
            return Err(denied(part));
        }
        if meta.uid() != 0 || meta.mode() & 0o022 != 0 || (leaf && meta.mode() & 0o111 == 0) {
            if destination {
                return Err(denied(part));
            }
            safe = false;
        }
    }
    Ok(safe)
}

fn choose(path: &Path, protected: bool) -> io::Result<PathBuf> {
    if protected {
        return Ok(path.into());
    }
    let target = Path::new(TARGET);
    inspect(target, true, false)?;
    Ok(target.into())
}

pub(super) fn select(path: &Path) -> io::Result<PathBuf> {
    let protected = inspect(path, false, false)?;
    #[cfg(target_os = "linux")]
    if super::steamos::detected() {
        let target = Path::new(super::steamos::BIN);
        inspect(target, true, false)?;
        return Ok(target.into());
    }
    choose(path, protected)
}

// Never reopen a replaceable upload by name when a running image is available.
#[cfg(target_os = "linux")]
fn running_image(_: &Path) -> io::Result<File> {
    File::open("/proc/self/exe")
}

#[cfg(target_os = "freebsd")]
fn running_image(source: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    // procfs is optional on FreeBSD. Compare the pinned open descriptor
    // against the process text vnode, including its mount, before copying.
    let input = File::open(source)?;
    let report = std::process::Command::new("/usr/bin/fstat")
        .args(["-p", &std::process::id().to_string()])
        .output()?;
    let text = String::from_utf8_lossy(&report.stdout);
    let vnode = |fd: &str| {
        text.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            if fields.nth(3)? != fd {
                return None;
            }
            let mount = fields.next()?;
            let inode = fields.next()?.parse::<u64>().ok()?;
            Some((mount, inode))
        })
    };
    let running = vnode("text");
    if !report.status.success()
        || running.is_none()
        || running != vnode(&input.as_raw_fd().to_string())
    {
        return Err(denied(source));
    }
    Ok(input)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn running_image(source: &Path) -> io::Result<File> {
    Err(denied(source))
}

fn replace(mut image: File, target: &Path) -> io::Result<()> {
    let dir = target.parent().ok_or_else(|| denied(target))?;
    let tmp = dir.join(format!(".s2-{}.new", std::process::id()));
    let mut out = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        let length = image.metadata()?.len();
        if length == 0 || io::copy(&mut image, &mut out)? != length {
            return Err(io::Error::other("Incomplete executable copy"));
        }
        out.set_permissions(fs::Permissions::from_mode(0o755))?;
        out.sync_all()?;
        drop(out);
        fs::rename(&tmp, target)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(super) fn prepare(source: &Path, target: &Path) -> io::Result<()> {
    if select(source)? != target {
        return Err(denied(target));
    }
    if source != target {
        let image = running_image(source)?;
        let actual = image.metadata()?;
        let named = source.symlink_metadata()?;
        if !named.is_file() || (named.dev(), named.ino()) != (actual.dev(), actual.ino()) {
            return Err(denied(source));
        }
        inspect(target, true, true)?;
        replace(image, target)?;
    }
    if !inspect(target, false, false)? {
        return Err(denied(target));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn protected_locations_are_used_in_place() {
        for name in [
            "/usr/local/bin/s2",
            "/nix/store/hash-s2/bin/s2",
            "/gnu/store/hash-s2/bin/s2",
        ] {
            let path = Path::new(name);
            assert_eq!(choose(path, true).unwrap(), path);
        }
        #[cfg(target_os = "linux")]
        {
            let path = Path::new("/usr/bin/true").canonicalize().unwrap();
            assert_eq!(select(&path).unwrap(), path);
        }
    }

    #[test]
    fn writable_parents_and_symlinks_are_never_registered() {
        let d = std::env::temp_dir().join(format!("s2-installer-{}", std::process::id()));
        fs::create_dir(&d).unwrap();
        let exe = d.join("upload");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        for mode in [0o775, 0o777] {
            fs::set_permissions(&d, fs::Permissions::from_mode(mode)).unwrap();
            assert!(!inspect(&exe, false, false).unwrap());
            assert!(inspect(&exe, true, false).is_err());
            if let Ok(target) = select(&exe) {
                assert_eq!(target, Path::new(TARGET));
            }
        }
        let link = d.join("alias");
        symlink(&exe, &link).unwrap();
        assert!(select(&link).is_err());
        fs::remove_file(link).unwrap();
        fs::remove_file(exe).unwrap();
        fs::remove_dir(d).unwrap();
    }

    #[test]
    fn replacing_a_running_image_changes_inode_without_truncation() {
        let d = std::env::temp_dir().join(format!("s2-atomic-{}", std::process::id()));
        fs::create_dir(&d).unwrap();
        // Keep the basename `sleep` so multicall coreutils/busybox dispatches it.
        let exe = d.join("sleep");
        fs::copy("/bin/sleep", &exe).unwrap();
        let original = exe.metadata().unwrap().ino();
        let mut child = std::process::Command::new(&exe).arg("30").spawn().unwrap();
        let result = replace(File::open("/bin/sh").unwrap(), &exe);
        let running = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        child.wait().unwrap();
        result.unwrap();
        assert!(running);
        let m = exe.metadata().unwrap();
        assert_ne!(m.ino(), original);
        assert_eq!(m.mode() & 0o777, 0o755);
        assert_eq!(fs::read(&exe).unwrap(), fs::read("/bin/sh").unwrap());
        fs::remove_file(exe).unwrap();
        fs::remove_dir(d).unwrap();
    }
}
