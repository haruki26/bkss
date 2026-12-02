use super::{command::output_error, lua};
use std::error::Error;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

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

#[derive(Clone, Copy)]
pub(super) enum Mode {
    New,
    Replace,
}

pub(super) fn register(
    config_path: &Path,
    output_path: &Path,
    generate: impl FnOnce() -> Result<String, Box<dyn Error>>,
    publish_mode: Mode,
) -> Result<(), Box<dyn Error>> {
    let config_metadata = fs::symlink_metadata(config_path)
        .map_err(|error| output_error("inspect include-in config", config_path, error))?;
    if !config_metadata.file_type().is_file() {
        return Err(output_error(
            "validate include-in config",
            config_path,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "must be an existing regular file, not a symlink",
            ),
        )
        .into());
    }
    let normalized_config = fs::canonicalize(config_path)
        .map_err(|error| output_error("resolve include-in config", config_path, error))?;
    let output_name = output_path
        .file_name()
        .filter(|_| output_is_file_path(output_path))
        .ok_or_else(|| {
            output_error(
                "validate output",
                output_path,
                io::Error::new(io::ErrorKind::InvalidInput, "output must name a file"),
            )
        })?;
    let output_parent_path = output_path.parent().unwrap_or(Path::new("/"));
    if matches!(publish_mode, Mode::Replace) && !output_parent_path.exists() {
        fs::create_dir_all(output_parent_path)
            .map_err(|error| output_error("create output directory", output_path, error))?;
    }
    let output_parent = fs::canonicalize(output_parent_path)
        .map_err(|error| output_error("resolve output directory", output_path, error))?;
    let normalized_output = output_parent.join(output_name);
    let backup = backup_path(config_path);
    let normalized_backup = normalize_destination(&backup)
        .map_err(|error| output_error("resolve backup path", &backup, error))?;
    if normalized_output == normalized_config || normalized_output == normalized_backup {
        return Err(output_error(
            "validate output",
            output_path,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "output aliases the config or its backup",
            ),
        )
        .into());
    }
    let existing_output = match fs::symlink_metadata(output_path) {
        Ok(metadata) if matches!(publish_mode, Mode::Replace) && metadata.file_type().is_file() => {
            Some((
                metadata,
                fs::read(output_path)
                    .map_err(|error| output_error("read existing output", output_path, error))?,
            ))
        }
        Ok(_) if matches!(publish_mode, Mode::Replace) => {
            return Err(output_error(
                "validate output",
                output_path,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "must be a regular file, not a symlink",
                ),
            )
            .into());
        }
        Ok(_) => {
            return Err(output_error(
                "create",
                output_path,
                io::Error::new(io::ErrorKind::AlreadyExists, "destination already exists"),
            )
            .into());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(output_error("inspect output", output_path, error).into()),
    };
    let original = fs::read(config_path)
        .map_err(|error| output_error("read include-in config", config_path, error))?;
    let candidate = lua::include_candidate(&original, output_path, &normalized_output)
        .map_err(|error| output_error("prepare include-in config", config_path, error))?;
    lua::check_lua(candidate.as_deref().unwrap_or(&original))
        .map_err(|error| output_error("validate include-in config", config_path, error))?;

    let fragment = generate()?;
    lua::check_lua(fragment.as_bytes())
        .map_err(|error| output_error("validate generated fragment", output_path, error))?;

    // Nothing is published until both Lua inputs and all staged bytes are complete.
    let mut staged_output = StagedFile::stage(
        output_path,
        fragment.as_bytes(),
        existing_output
            .as_ref()
            .and_then(|(metadata, _)| mode(metadata)),
        &[&normalized_output, &normalized_config, &normalized_backup],
    )
    .map_err(|error| output_error("stage output", output_path, error))?;
    staged_output
        .finish()
        .map_err(|error| output_error("flush staged output", output_path, error))?;
    let changed = candidate.is_some();
    let mut staged_config = if changed {
        Some(
            StagedFile::stage(
                config_path,
                candidate.as_deref().unwrap_or(&original),
                mode(&config_metadata),
                &[&normalized_output, &normalized_config, &normalized_backup],
            )
            .map_err(|error| output_error("stage include-in config", config_path, error))?,
        )
    } else {
        None
    };
    if let Some(staged) = &mut staged_config {
        staged
            .finish()
            .map_err(|error| output_error("flush staged config", config_path, error))?;
    }
    if changed {
        match fs::symlink_metadata(&backup) {
            Ok(_) => {
                return Err(output_error(
                    "create backup",
                    &backup,
                    io::Error::new(io::ErrorKind::AlreadyExists, "backup already exists"),
                )
                .into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(output_error("inspect backup", &backup, error).into()),
        }
    }
    if changed
        && !same_original(config_path, &original, &config_metadata)
            .map_err(|error| output_error("recheck include-in config", config_path, error))?
    {
        return Err(output_error(
            "replace include-in config",
            config_path,
            io::Error::new(io::ErrorKind::WouldBlock, "config changed during export"),
        )
        .into());
    }
    if changed {
        let mut staged_backup = StagedFile::stage(
            &backup,
            &original,
            Some(0o600),
            &[&normalized_output, &normalized_config, &normalized_backup],
        )
        .map_err(|error| output_error("stage backup", &backup, error))?;
        staged_backup
            .finish()
            .map_err(|error| output_error("flush backup", &backup, error))?;
        fs::hard_link(staged_backup.path(), &backup)
            .map_err(|error| output_error("publish backup", &backup, error))?;
        if !same_original(config_path, &original, &config_metadata)
            .map_err(|error| output_error("recheck include-in config", config_path, error))?
        {
            return Err(output_error(
                "replace include-in config",
                config_path,
                io::Error::new(io::ErrorKind::WouldBlock, "config changed during export"),
            )
            .into());
        }
        publish_output(&mut staged_output, output_path, existing_output.as_ref())
            .map_err(|error| output_error("publish output", output_path, error))?;
        let Some(mut staged_config) = staged_config else {
            return Err(output_error(
                "replace include-in config",
                config_path,
                io::Error::other("staged config missing"),
            )
            .into());
        };
        fs::rename(staged_config.path(), config_path)
            .map_err(|error| output_error("replace include-in config", config_path, error))?;
        staged_config.disarm();
    } else {
        publish_output(&mut staged_output, output_path, existing_output.as_ref())
            .map_err(|error| output_error("publish output", output_path, error))?;
    }
    Ok(())
}

fn publish_output(
    staged: &mut StagedFile,
    output: &Path,
    existing: Option<&(fs::Metadata, Vec<u8>)>,
) -> io::Result<()> {
    match existing {
        Some((metadata, original)) => {
            if !same_original(output, original, metadata)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "output changed during export",
                ));
            }
            fs::rename(staged.path(), output)?;
            staged.disarm();
            Ok(())
        }
        None => fs::hard_link(staged.path(), output),
    }
}

fn backup_path(config: &Path) -> PathBuf {
    let mut path = config.as_os_str().to_owned();
    path.push(".bkss.bak");
    PathBuf::from(path)
}

fn normalize_destination(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path must name a file"))?;
    let parent = path.parent().unwrap_or(Path::new("/"));
    Ok(fs::canonicalize(parent)?.join(name))
}

fn output_is_file_path(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        !bytes.ends_with(b"/") && !bytes.ends_with(b"/.") && !bytes.ends_with(b"/..")
    }
    #[cfg(not(unix))]
    {
        !path
            .as_os_str()
            .to_string_lossy()
            .ends_with(['/', '\\', '.'])
    }
}

#[cfg(unix)]
fn mode(metadata: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode(_: &fs::Metadata) -> Option<u32> {
    None
}

fn same_original(path: &Path, bytes: &[u8], metadata: &fs::Metadata) -> io::Result<bool> {
    let current = fs::symlink_metadata(path)?;
    if !current.file_type().is_file() || fs::read(path)? != bytes {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(current.dev() == metadata.dev() && current.ino() == metadata.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, process::Command, time::SystemTime};

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "bkss-{label}-{}-{}.lua",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos()
        ))
    }

    fn args(output: &Path, config: &Path) -> Vec<OsString> {
        [
            OsString::from("export-hyprland"),
            OsString::from("--output"),
            output.as_os_str().to_owned(),
            OsString::from("--include-in"),
            config.as_os_str().to_owned(),
        ]
        .into()
    }

    #[test]
    fn install_creates_and_refreshes_output_without_rewriting_existing_include() {
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let config = temp_path("install-config");
        let output = config.with_extension("newdir").join("nested/fragment.lua");
        let original = format!("dofile(\"{}\")\r\n", output.display()).into_bytes();
        fs::write(&config, &original).unwrap();

        super::super::install_hyprland_config(&output, &config, || Ok("return true\n".into()))
            .unwrap();
        let first_output = fs::read(&output).unwrap();
        let backup = backup_path(&config);
        assert_eq!(first_output, b"return true\n");
        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!backup.exists());

        super::super::install_hyprland_config(&output, &config, || Ok("return false\n".into()))
            .unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"return false\n");
        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!backup.exists());
        fs::remove_file(&output).unwrap();
        fs::remove_dir_all(output.parent().unwrap().parent().unwrap()).unwrap();
        fs::remove_file(config).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn install_rejects_nonregular_or_symlink_output_and_preserves_invalid_lua_targets() {
        use std::os::unix::fs::symlink;
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let config = temp_path("install-invalid-config");
        let output = temp_path("install-invalid-output");
        fs::write(&config, b"local value = true\n").unwrap();
        fs::write(&output, b"old fragment\n").unwrap();
        let backup = backup_path(&config);

        assert!(
            super::super::install_hyprland_config(&output, &config, || Ok("function (".into()))
                .is_err()
        );
        assert_eq!(fs::read(&output).unwrap(), b"old fragment\n");
        assert_eq!(fs::read(&config).unwrap(), b"local value = true\n");
        assert!(!backup.exists());

        let directory = temp_path("install-directory");
        fs::create_dir(&directory).unwrap();
        assert!(
            super::super::install_hyprland_config(&directory, &config, || {
                Ok("return true\n".into())
            })
            .is_err()
        );
        fs::remove_dir(directory).unwrap();

        let link = temp_path("install-symlink");
        symlink(&output, &link).unwrap();
        assert!(
            super::super::install_hyprland_config(&link, &config, || Ok("return true\n".into()))
                .is_err()
        );
        assert_eq!(fs::read(&output).unwrap(), b"old fragment\n");
        fs::remove_file(link).unwrap();
        fs::remove_file(output).unwrap();
        fs::remove_file(config).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn include_export_keeps_original_backup_mode_and_publishes_fragment() {
        use std::os::unix::fs::PermissionsExt;
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let config = temp_path("include-config");
        let output = temp_path("include-output");
        let backup = backup_path(&config);
        let original = b"local enabled = true\r\n";
        fs::write(&config, original).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();

        assert!(
            super::super::export_hyprland_command(&args(&output, &config), || Ok(
                "return false\n".to_owned()
            ))
            .unwrap()
        );

        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let updated = fs::read(&config).unwrap();
        assert!(updated.starts_with(original));
        assert!(updated.ends_with(format!("dofile(\"{}\")\n", output.display()).as_bytes()));
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read(&output).unwrap(), b"return false\n");
        fs::remove_file(output).unwrap();
        fs::remove_file(config).unwrap();
        fs::remove_file(backup).unwrap();
    }

    #[test]
    fn already_included_config_is_not_replaced_or_backed_up() {
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let output = temp_path("already-included-output");
        let config = temp_path("already-included-config");
        let original = format!("dofile(\"{}\")\r\n", output.display()).into_bytes();
        fs::write(&config, &original).unwrap();

        super::super::export_hyprland_command(&args(&output, &config), || {
            Ok("return true\n".to_owned())
        })
        .unwrap();

        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!backup_path(&config).exists());
        assert_eq!(fs::read(&output).unwrap(), b"return true\n");
        fs::remove_file(output).unwrap();
        fs::remove_file(config).unwrap();
    }

    #[test]
    fn backup_alias_and_invalid_lua_leave_no_published_artifacts() {
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let config = temp_path("rejected-config");
        let original = b"local value = true\n";
        fs::write(&config, original).unwrap();
        let backup = backup_path(&config);
        let backup_args = args(&backup, &config);
        assert!(
            super::super::export_hyprland_command(&backup_args, || {
                Ok("return true\n".to_owned())
            })
            .is_err()
        );
        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!backup.exists());

        let output = temp_path("invalid-fragment");
        let args = args(&output, &config);
        assert!(
            super::super::export_hyprland_command(&args, || { Ok("function (".to_owned()) })
                .is_err()
        );
        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!output.exists());
        assert!(!backup.exists());
        fs::remove_file(config).unwrap();
    }

    #[test]
    fn invalid_candidate_with_top_level_return_does_not_create_files() {
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let config = temp_path("terminal-return");
        let output = temp_path("terminal-return-output");
        fs::write(&config, b"return true\n").unwrap();
        assert!(
            super::super::export_hyprland_command(&args(&output, &config), || {
                Ok("local generated = true\n".to_owned())
            })
            .is_err()
        );
        assert_eq!(fs::read(&config).unwrap(), b"return true\n");
        assert!(!output.exists());
        assert!(!backup_path(&config).exists());
        fs::remove_file(config).unwrap();
    }

    #[test]
    fn rejects_trailing_separator_before_path_normalization() {
        let config = temp_path("trailing-output-config");
        fs::write(&config, b"local x = true\n").unwrap();
        let output = temp_path("trailing-output");
        let output = PathBuf::from(format!("{}/", output.display()));
        let called = std::cell::Cell::new(false);
        assert!(
            super::super::export_hyprland_command(&args(&output, &config), || {
                called.set(true);
                Ok(String::new())
            })
            .is_err()
        );
        assert!(!called.get());
        fs::remove_file(config).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_duplicate_matches_normalized_output() {
        use std::os::unix::fs::symlink;
        if Command::new("luac").arg("-v").output().is_err() {
            return;
        }
        let real_dir = temp_path("real-dir");
        let alias_dir = temp_path("alias-dir");
        fs::create_dir(&real_dir).unwrap();
        symlink(&real_dir, &alias_dir).unwrap();
        let output = alias_dir.join("fragment.lua");
        let normalized_output = real_dir.join("fragment.lua");
        let config = real_dir.join("hyprland.lua");
        let original = format!("dofile(\"{}\")\n", normalized_output.display()).into_bytes();
        fs::write(&config, &original).unwrap();

        super::super::export_hyprland_command(&args(&output, &config), || {
            Ok("return true\n".to_owned())
        })
        .unwrap();

        assert_eq!(fs::read(&config).unwrap(), original);
        assert!(!backup_path(&config).exists());
        assert_eq!(fs::read(&output).unwrap(), b"return true\n");
        fs::remove_file(output).unwrap();
        fs::remove_file(config).unwrap();
        fs::remove_file(alias_dir).unwrap();
        fs::remove_dir(real_dir).unwrap();
    }
}
