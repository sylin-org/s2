use super::*;
use args::{ParseResult, option_value};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader},
    path::PathBuf,
    sync::Mutex,
};

pub const USAGE: &str = "s2 logs [--tail N] [--follow] [--log-dir DIR]";
const MAX: u64 = 5 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    pub dir: Option<PathBuf>,
    pub disabled: bool,
    pub history: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    dir: Option<PathBuf>,
    tail: usize,
    follow: bool,
}

pub fn parse(args: &[String]) -> ParseResult<Options> {
    let mut options = Options {
        dir: None,
        tail: 50,
        follow: false,
    };
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--log-dir" => options.dir = Some(option_value(args.next(), flag)?.into()),
            f if f.starts_with("--log-dir=") && f.len() > 10 => options.dir = Some(f[10..].into()),
            "--tail" => {
                options.tail = option_value(args.next(), flag)?
                    .parse()
                    .map_err(|_| ("Expected a nonnegative line count".into(), None))?
            }
            "--follow" => options.follow = true,
            _ => return Err((USAGE.into(), None)),
        }
    }
    Ok(options)
}

pub struct Log {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

fn open(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::Error::other("Expected a regular log file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if file.metadata()?.nlink() != 1 {
            return Err(io::Error::other("Refusing a shared log file"));
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

impl Log {
    pub fn start(files: &Files) -> io::Result<Option<Arc<Self>>> {
        if files.disabled {
            return Ok(None);
        }
        let dir = files.dir.clone().unwrap_or_else(s2_spec::directories::logs);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&dir)?;
        let path = dir.join("s2.log");
        let file = Mutex::new(Some(open(&path)?));
        let log = Arc::new(Self { path, file });
        log.event("started", None)?;
        Ok(Some(log))
    }

    fn event(&self, event: &'static str, status: Option<u16>) -> io::Result<()> {
        let mut slot = self
            .file
            .lock()
            .map_err(|_| io::Error::other("log unavailable"))?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let line = format!(
            "{}\n",
            json!({"timestamp_ns":timestamp.as_nanos() as u64,"event":event,"status":status})
        );
        let file = slot
            .as_mut()
            .ok_or_else(|| io::Error::other("log unavailable"))?;
        if file.metadata()?.len() + line.len() as u64 > MAX {
            slot.take();
            fs::rename(&self.path, self.path.with_extension("log.1"))?;
            *slot = Some(open(&self.path)?);
        }
        slot.as_mut().unwrap().write_all(line.as_bytes())
    }

    pub fn observer(self: &Arc<Self>) -> s2_web::StatusObserver {
        let log = self.clone();
        Arc::new(move |status| {
            if log.event("response", Some(status)).is_err() {
                eprintln!("s2 could not append to the server log");
            }
        })
    }

    pub fn stopped(&self, success: bool) {
        let _ = self.event(if success { "stopped" } else { "failed" }, None);
    }
}

// Hold the old file open until its last complete record is drained. Reopen the
// watched name on each invalidation, including coalesced rename/create pairs.
#[derive(Default)]
struct Cursor {
    current: Option<(File, Vec<u8>)>,
}

fn complete_lines(file: &mut File) -> io::Result<Vec<u8>> {
    let mut data = vec![];
    file.take(MAX).read_to_end(&mut data)?;
    let end = data.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    file.seek(SeekFrom::Current(-((data.len() - end) as i64)))?;
    data.truncate(end);
    Ok(data)
}

impl Cursor {
    fn drain(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        let mut data = vec![];
        let mut next = match File::open(path) {
            Ok(file) => Some(file),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some((old, _)) = &mut self.current {
            data = complete_lines(old)?;
        }
        let Some(file) = next.as_mut() else {
            return Ok(data);
        };
        let mut first = vec![];
        BufReader::new(file.take(512)).read_until(b'\n', &mut first)?;
        if !first.ends_with(b"\n") || self.current.as_ref().is_some_and(|(_, key)| *key == first) {
            return Ok(data);
        }
        file.rewind()?;
        data.extend(complete_lines(file)?);
        self.current = Some((next.unwrap(), first));
        Ok(data)
    }
}

fn tail(bytes: &[u8], n: usize) -> &[u8] {
    let start = bytes
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, b)| **b == b'\n')
        .nth(n)
        .map_or(0, |(i, _)| i + 1);
    &bytes[start..]
}

pub async fn show(opts: Options, json: bool) -> io::Result<()> {
    let mut path = opts
        .dir
        .clone()
        .unwrap_or_else(s2_spec::directories::logs)
        .join("s2.log");
    if opts.dir.is_none()
        && ["S2_LOG_DIR", "LOGS_DIRECTORY"]
            .iter()
            .all(|key| std::env::var_os(key).is_none())
        && !path.try_exists()?
    {
        let machine = if cfg!(windows) {
            PathBuf::from(
                std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()),
            )
            .join("s2")
        } else {
            PathBuf::from("/var/log/s2")
        }
        .join("s2.log");
        if machine.try_exists()? {
            path = machine;
        }
    }
    if !opts.follow && !path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No S² service log found. Check the service scope or specify --log-dir.",
        ));
    }
    let mut signals = if opts.follow {
        Some(linqr_fs::fs.file_signals(&path).map_err(io::Error::other)?)
    } else {
        None
    };
    let mut cursor = Cursor::default();
    let mut out = io::stdout();
    let initial = cursor.drain(&path)?;
    let selected = tail(&initial, opts.tail);
    if json && !opts.follow {
        let entries = serde_json::Deserializer::from_slice(selected)
            .into_iter::<serde_json::Value>()
            .collect::<Result<Vec<_>, _>>()?;
        writeln!(out, "{}", serde_json::to_string(&entries)?)?;
    } else {
        // Follow is a stream of complete newline-delimited JSON events.
        out.write_all(selected)?;
    }
    out.flush()?;
    if let Some(ref mut signals) = signals {
        while signals.next().await.is_some() {
            out.write_all(&cursor.drain(&path)?)?;
            out.flush()?;
        }
    }
    Ok(())
}

#[test]
fn inaccessible_log_destination_is_reported_to_serve() {
    let files = Files {
        dir: Some(std::env::current_exe().unwrap()),
        ..Files::default()
    };
    assert!(Log::start(&files).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn tail_and_signals_drain_across_rotation_without_secrets() {
        let dir = crate::test_support::unique_path("logs");
        fs::create_dir(&dir).unwrap();
        let log = Log::start(&Files {
            dir: Some(dir.clone()),
            ..Default::default()
        })
        .unwrap()
        .unwrap();
        let path = log.path.clone();
        let mut cursor = Cursor::default();
        let mut signals = linqr_fs::fs.file_signals(&path).unwrap();
        let header = cursor.drain(&path).unwrap();
        assert!(tail(&header, 0).is_empty());
        let request = json!({"authorization":"Bearer NEVER_LOG_ME","status":403});
        log.observer()(request["status"].as_u64().unwrap() as u16);
        let next = cursor.drain(&path).unwrap();
        assert!(String::from_utf8_lossy(&next).contains("403"));
        assert!(!String::from_utf8_lossy(&next).contains("NEVER_LOG_ME"));
        assert_eq!(tail(&[header, next.clone()].concat(), 1), next);
        let size = path.metadata().unwrap().len();
        let mut padding = vec![b' '; (MAX - size) as usize];
        *padding.last_mut().unwrap() = b'\n';
        open(&path).unwrap().write_all(&padding).unwrap();
        cursor.drain(&path).unwrap();
        log.observer()(200);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                signals.next().await.unwrap();
                let data = cursor.drain(&path).unwrap();
                if !data.is_empty() {
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&data).unwrap()["status"],
                        200
                    );
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(cursor.drain(&path).unwrap().is_empty());
        assert!(path.metadata().unwrap().len() < MAX);
        assert_eq!(path.with_extension("log.1").metadata().unwrap().len(), MAX);
        drop((signals, cursor, log));
        fs::remove_file(&path).unwrap();
        fs::remove_file(path.with_extension("log.1")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
