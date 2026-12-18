//! One exclusive run lease per resident project. The control connection owns the lease
//! in the adapter; PHP connections own individual contexts, including isolated tests.
use crate::pool::PoolConfig;
use ptest_core::problem::{Problem, ProblemKind};
use ptest_core::xxh64::xxh64;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const ADAPTER: &str = include_str!("../../../browser/adapter.cjs");
const DIRECTORY: &str = ".ptest/browser";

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

pub fn stop(root: &Path) -> Result<(), Problem> {
    let _guard = lock(root).map_err(problem)?;
    if let Some(mut stream) =
        connect(Path::new(DIRECTORY).join("resident.sock").as_path()).map_err(problem)?
    {
        request(&mut stream, &json!({"command":"stop"})).map_err(problem)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Session {
    guard: Option<File>,
    child: Option<Child>,
    control: Option<UnixStream>,
}

impl Session {
    pub fn resident(root: &Path) -> Result<Self, Problem> {
        Ok(Self {
            guard: Some(lock(root).map_err(problem)?),
            child: None,
            control: None,
        })
    }

    fn start(&mut self, path: &Path) -> io::Result<()> {
        if self.control.is_some() {
            return Ok(());
        }
        let mut stream = if let Some(stream) = connect(path)? {
            stream
        } else {
            let mut child = Command::new("node")
                .args(["-e", ADAPTER])
                .arg(path)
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
            UnixStream::connect(path)?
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
        directory(root).map_err(problem)?;
        if !root.join(&b.public).is_dir()
            || b.router.as_ref().is_some_and(|p| !root.join(p).is_file())
        {
            return Err(problem(io::Error::other(
                "check browser.public and browser.router paths",
            )));
        }
        let name = if self.guard.is_some() {
            "resident.sock".into()
        } else {
            format!("run-{}.sock", std::process::id())
        };
        let path = Path::new(DIRECTORY).join(name);
        self.start(&path).map_err(problem)?;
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
            browser: Some(Endpoint {
                path: if root.join(&path).as_os_str().len() < 104 {
                    root.join(path)
                } else {
                    PathBuf::from(format!("/proc/{}/cwd", std::process::id())).join(path)
                },
                prefix,
            }),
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
