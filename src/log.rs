//! A log file of our own (`%LOCALAPPDATA%\horizon\horizon-asi.log`): what the mod did, from a mod that
//! has no console. Lines are written as they are made (a menu that fails to draw leaves a trace even if
//! the process dies).

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Opens the log beside the game (`<vodka>\horizon-asi.log`), else in `%LOCALAPPDATA%\horizon`.
pub fn init() {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("horizon-asi.log"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push(local.join("horizon").join("horizon-asi.log"));
    }
    for path in candidates {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
                return;
            }
            Err(_) => continue,
        }
    }
}

/// Writes one line to the log, if it is open.
pub fn line(args: Arguments<'_>) {
    let Ok(mut guard) = FILE.lock() else { return };
    let Some(file) = guard.as_mut() else { return };
    let text = format!("{args}");
    let _ = writeln!(file, "{text}");
    let _ = file.flush();
}

/// Writes raw bytes (a formatter's own line) to the log, if it is open.
pub fn bytes(data: &[u8]) {
    let Ok(mut guard) = FILE.lock() else { return };
    let Some(file) = guard.as_mut() else { return };
    let _ = file.write_all(data);
    let _ = file.flush();
}

/// `say!("...")`: one line of our own logging.
#[macro_export]
macro_rules! say {
    ($($t:tt)*) => {
        $crate::log::line(format_args!($($t)*))
    };
}
