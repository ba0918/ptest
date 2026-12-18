//! One exclusive run lease per resident project. The control connection owns the lease
//! in the adapter; PHP connections own individual contexts, including isolated tests.
use crate::pool::PoolConfig;
use ptest_core::problem::{Problem, ProblemKind};
use ptest_core::xxh64::xxh64;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const ADAPTER: &str = include_str!("../../../browser/adapter.cjs");
const DIRECTORY: &str = ".ptest/browser";

/// Node が強制終了しても専用サーバーを残さない。設定前に親が終了した場合も起動しない。
#[cfg(target_os = "linux")]
pub fn exec_server(args: &[std::ffi::OsString]) -> std::process::ExitCode {
    use rustix::process::{Signal, getppid, set_parent_process_death_signal};
    use std::os::unix::process::CommandExt;
    if let [parent, php, args @ ..] = args
        && set_parent_process_death_signal(Some(Signal::KILL)).is_ok()
        && getppid().is_some_and(|pid| parent == &pid.as_raw_nonzero().to_string().as_str())
    {
        let _ = Command::new(php).args(args).exec();
    }
    std::process::ExitCode::FAILURE
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    path: PathBuf,
    prefix: String,
}

impl Endpoint {
    pub fn id(&self, worker: usize) -> String {
        format!("{}_{worker}", self.prefix)
    }
    pub fn socket(&self) -> &Path {
        &self.path
    }
}

fn problem(error: impl std::fmt::Display) -> Problem {
    Problem::new(ProblemKind::Config, format!("Browser: {error}"), vec![])
}

fn request(stream: &mut UnixStream, message: &Value) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(45)))?;
    writeln!(stream, "{message}")?;
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line)? == 0 {
        return Err(io::Error::other("adapter disconnected"));
    }
    if line.trim() == "ok" {
        Ok(())
    } else {
        Err(io::Error::other(line))
    }
}

fn directory(root: &Path) -> io::Result<PathBuf> {
    let dir = root.join(DIRECTORY);
    crate::library::reject_link(&root.join(".ptest"))?;
    crate::library::reject_link(&dir)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    if dir.metadata()?.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other(
            ".ptest/browser must be private to its owner",
        ));
    }
    Ok(dir)
}

fn lock(root: &Path) -> io::Result<File> {
    let path = directory(root)?.join("lock");
    crate::library::reject_link(&path)?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    file.try_lock()
        .map_err(|_| io::Error::other("resident browser is busy"))?;
    Ok(file)
}

fn connect(path: &Path) -> io::Result<Option<UnixStream>> {
    crate::library::reject_link(path)?;
    match UnixStream::connect(path) {
        Ok(stream) => Ok(Some(stream)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            if !fs::symlink_metadata(path)?.file_type().is_socket() {
                return Err(e);
            }
            fs::remove_file(path)?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn socket_path(dir: &File, name: &str) -> PathBuf {
    PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        dir.as_raw_fd()
    ))
    .join(name)
}

pub fn stop(root: &Path) -> Result<(), Problem> {
    let _guard = lock(root).map_err(problem)?;
    let dir = File::open(root.join(DIRECTORY)).map_err(problem)?;
    if let Some(mut stream) = connect(&socket_path(&dir, "resident.sock")).map_err(problem)? {
        request(&mut stream, &json!({"command":"stop"})).map_err(problem)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Session {
    directory: Option<File>,
    guard: Option<File>,
    child: Option<Child>,
    control: Option<UnixStream>,
}

impl Session {
    pub fn resident(root: &Path) -> Result<Self, Problem> {
        Ok(Self {
            guard: Some(lock(root).map_err(problem)?),
            directory: None,
            child: None,
            control: None,
        })
    }

    fn start(&mut self, root: &Path, name: &str, path: &Path) -> io::Result<()> {
        if self.control.is_some() {
            return Ok(());
        }
        let mut stream = if let Some(stream) = connect(path)? {
            stream
        } else {
            let mut child = Command::new("node")
                .args(["-e", ADAPTER])
                .current_dir(root)
                .arg(Path::new(DIRECTORY).join(name))
                .arg(std::env::current_exe()?)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| io::Error::other(format!("cannot launch Node.js ({e})")))?;
            let mut line = String::new();
            if let Some(out) = child.stdout.take() {
                BufReader::new(out).read_line(&mut line)?;
            }
            if line.trim() != "ready" {
                let _ = child.wait();
                return Err(io::Error::other(format!(
                    "cannot start browser adapter: {line}"
                )));
            }
            self.child = Some(child);
            connect(path)?.ok_or_else(|| io::Error::other("adapter disconnected"))?
        };
        request(
            &mut stream,
            &json!({"command":"lease","resident":self.guard.is_some()}),
        )?;
        self.control = Some(stream);
        Ok(())
    }

    pub(crate) fn configure(
        &mut self,
        pool: &mut PoolConfig,
        options: &crate::run::RunOptions<'_>,
        count: usize,
    ) -> Result<(), Problem> {
        let Some(b) = &options.config.browser else {
            return Ok(());
        };
        let root = options.root;
        let dir = File::open(directory(root).map_err(problem)?).map_err(problem)?;
        let name = if self.guard.is_some() {
            "resident.sock".into()
        } else {
            format!("run-{}.sock", std::process::id())
        };
        let path = socket_path(&dir, &name);
        self.directory = Some(dir);
        self.start(root, &name, &path).map_err(problem)?;
        let prefix = format!(
            "{:016x}",
            xxh64(
                root.canonicalize()
                    .map_err(problem)?
                    .as_os_str()
                    .as_encoded_bytes()
            )
        );
        let settings = json!({
            "passthrough":pool.worker.library.join("src/passthrough.php"),
            "php":options.config.php,"public":root.join(&b.public),"router":b.router.as_ref().map(|p|root.join(p)),
            "origins":b.allow_origins,"prefix":prefix,"coverage":options.coverage.is_some(),
            "extension":options.load_extension.map(|p|p.to_string_lossy()),
            "adapter":format!("{:x}",xxh64(ADAPTER.as_bytes()))
        });
        if let Some(control) = self.control.as_mut() {
            request(
                control,
                &json!({"command":"configure","settings":settings,"count":count}),
            )
            .map_err(problem)?;
        }
        pool.worker.processes = std::sync::Arc::new(crate::share::ProcessSettings {
            browser: Some(Endpoint { path, prefix }),
            ..(*pool.worker.processes).clone()
        });
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut stream) = self.control.take() {
            let _ = request(&mut stream, &json!({"command":"release"}));
        }
        if self.guard.is_none()
            && let Some(mut child) = self.child.take()
        {
            let _ = child.wait();
        }
    }
}
