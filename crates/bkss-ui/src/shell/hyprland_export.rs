use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

mod include_file;
mod lua;

/// Handles `export-hyprland --output /absolute/path.lua`.
///
/// Pass arguments without the executable name. The optional registration form is
/// `export-hyprland --output PATH --include-in CONFIG`. With `--include-in`,
/// the explicitly named config is updated and its original bytes are saved to
/// the adjacent `.bkss.bak` file. No reload is requested; a config watcher may
/// observe the edit. Callers must avoid concurrent edits during a run.
pub fn export_hyprland_command(
    args: &[OsString],
    generate: impl FnOnce() -> Result<String, Box<dyn Error>>,
) -> Result<bool, Box<dyn Error>> {
    let Some(command) = args.first() else {
        return Ok(false);
    };
    if command != OsStr::new("export-hyprland") {
        return Ok(false);
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: export-hyprland --output /absolute/path.lua [--include-in /absolute/hyprland.lua]",
        )
    };
    let (output, include) = match args {
        [_, flag, output] if flag == OsStr::new("--output") => (PathBuf::from(output), None),
        [_, flag, output, include_flag, include]
            if flag == OsStr::new("--output") && include_flag == OsStr::new("--include-in") =>
        {
            (PathBuf::from(output), Some(PathBuf::from(include)))
        }
        _ => return Err(invalid().into()),
    };
    if !output.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--output must be an absolute path",
        )
        .into());
    }
    if let Some(config) = &include
        && !config.is_absolute()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--include-in must be an absolute path",
        )
        .into());
    }
    if let Some(config) = &include {
        include_file::register(config, &output, generate, include_file::Mode::New)?;
    } else {
        let config = generate()?;
        write_new_file(&output, config.as_bytes())?;
    }
    Ok(true)
}

/// Generates and registers a Hyprland fragment at the explicitly supplied paths.
///
/// Unlike [`export_hyprland_command`], this opts into replacing an existing
/// regular generated fragment. The config must already exist as a regular file.
/// The caller must prevent concurrent edits to the output and config paths.
/// Newly created output directories may remain after an error.
/// If registration is necessary, the original config is backed up and the
/// fragment is published before replacing the config. A late error can leave
/// the backup or new fragment in place; the backup does not cover the fragment.
pub fn install_hyprland_config(
    output: &Path,
    config: &Path,
    generate: impl FnOnce() -> Result<String, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    if !output.is_absolute() || !config.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "output and config paths must be absolute",
        )
        .into());
    }
    include_file::register(config, output, generate, include_file::Mode::Replace)
}

fn write_new_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| output_error("create", path, error))?;
    file.write_all(contents)
        .map_err(|error| output_error("write", path, error))
}

fn output_error(operation: &'static str, path: &Path, cause: io::Error) -> io::Error {
    let kind = cause.kind();
    io::Error::new(
        kind,
        OutputIoError {
            operation,
            path: path.to_owned(),
            cause,
        },
    )
}

#[derive(Debug)]
struct OutputIoError {
    operation: &'static str,
    path: PathBuf,
    cause: io::Error,
}

impl std::fmt::Display for OutputIoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "failed to {} output {}: {}",
            self.operation,
            self.path.display(),
            self.cause
        )
    }
}

impl Error for OutputIoError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.cause)
    }
}

static SCRATCH_ID: AtomicU64 = AtomicU64::new(0);

struct StagedFile {
    path: PathBuf,
    file: Option<File>,
    cleanup: bool,
}

impl StagedFile {
    fn stage(
        destination: &Path,
        contents: &[u8],
        mode: Option<u32>,
        avoid: &[&Path],
    ) -> io::Result<Self> {
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = fs::canonicalize(parent)?;
        for _ in 0..100 {
            let id = SCRATCH_ID.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".bkss-{}-{id}.tmp", std::process::id()));
            if path == destination || avoid.contains(&path.as_path()) {
                continue;
            }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = match options.open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            if let Err(error) = file.write_all(contents) {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(error);
            }
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                if let Err(error) = file.set_permissions(fs::Permissions::from_mode(mode)) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
            }
            return Ok(Self {
                path,
                file: Some(file),
                cleanup: true,
            });
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "unable to allocate private scratch file",
        ))
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
            drop(file);
        }
        Ok(())
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.cleanup = false;
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        self.file.take();
        if self.cleanup {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "bkss-{name}-{}-{}.lua",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos()
        ))
    }

    #[test]
    fn command_parsing_keeps_ordinary_behavior_and_rejects_bad_order_or_duplicates() {
        let called = Cell::new(false);
        assert!(
            !export_hyprland_command(&[], || {
                called.set(true);
                Ok(String::new())
            })
            .unwrap()
        );
        for args in [
            vec!["export-hyprland".into()],
            vec![
                "export-hyprland".into(),
                "--output".into(),
                "relative.lua".into(),
            ],
            vec![
                "export-hyprland".into(),
                "--include-in".into(),
                "/tmp/c.lua".into(),
                "--output".into(),
                "/tmp/o.lua".into(),
            ],
            vec![
                "export-hyprland".into(),
                "--output".into(),
                "/tmp/o".into(),
                "--output".into(),
                "/tmp/o2".into(),
            ],
        ] {
            assert!(
                export_hyprland_command(&args, || {
                    called.set(true);
                    Ok(String::new())
                })
                .is_err()
            );
        }
        assert!(!called.get());
    }

    #[test]
    fn ordinary_export_creates_only_unused_destination() {
        let path = temp_path("export");
        let args = ["export-hyprland", "--output"]
            .into_iter()
            .map(Into::into)
            .chain([path.as_os_str().to_owned()])
            .collect::<Vec<_>>();
        assert!(export_hyprland_command(&args, || Ok("config".to_owned())).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"config");
        assert!(export_hyprland_command(&args, || Ok("replacement".to_owned())).is_err());
        fs::remove_file(path).unwrap();
    }
}
