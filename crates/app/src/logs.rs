//! Mansio's own log, and what to put in a bug report.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use gpui_kit::App;

use crate::settings;

/// A log this long is put aside at the next launch; the one before it is dropped.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

pub fn dir() -> PathBuf {
    settings::data_dir().join("logs")
}

fn open() -> io::Result<File> {
    std::fs::create_dir_all(dir())?;
    let path = dir().join("mansio.log");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        std::fs::rename(&path, dir().join("mansio.old.log"))?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// Writes to the file and to the terminal Mansio was started from, if any.
struct Both(File);

impl Write for Both {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(bytes);
        self.0.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Starts logging. `to_file` is for the app itself; the servers it starts log to it
/// through their standard error.
pub fn init(to_file: bool) {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if to_file && let Ok(file) = open() {
        builder.target(env_logger::Target::Pipe(Box::new(Both(file))));
    }
    builder.init();
    // The usual report goes to the standard error, which an app has not.
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let trace = std::backtrace::Backtrace::force_capture();
        log::error!("{panic}\n{trace}");
        usual(panic);
    }));
}

/// The versions a bug report needs. Nothing personal: no paths, names or messages.
pub fn diagnostics(agents: &[&str], cx: &App) -> String {
    let system = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    let settings = settings::get(cx);
    [
        format!(
            "Mansio {} ({})",
            env!("CARGO_PKG_VERSION"),
            option_env!("MANSIO_COMMIT").unwrap_or("unknown commit")
        ),
        format!("macOS {system}, {}", std::env::consts::ARCH),
        format!(
            "Language: {}",
            settings.language.as_deref().unwrap_or("system")
        ),
        format!("Agents found: {}", agents.join(", ")),
        format!(
            "Chat view: {}, checkpoints: {}",
            settings.chat_view, settings.snapshots
        ),
    ]
    .join("\n")
}
