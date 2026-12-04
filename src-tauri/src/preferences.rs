use std::{fs, io, path::Path};

use agent_usage::{AppearancePreferences, UsageStore};

use crate::{CommandResult, error};

pub(super) fn read(path: &Path) -> CommandResult<AppearancePreferences> {
    match fs::read(path) {
        Ok(contents) => serde_json::from_slice(&contents).map_err(error),
        Err(issue) if issue.kind() == io::ErrorKind::NotFound => {
            Ok(AppearancePreferences::default())
        }
        Err(issue) => Err(error(issue)),
    }
}

fn write(path: &Path, value: &AppearancePreferences) -> CommandResult<tempfile::NamedTempFile> {
    value.validate().map_err(error)?;
    let directory = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory).map_err(error)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(error)?;
    serde_json::to_writer_pretty(staged.as_file_mut(), value).map_err(error)?;
    staged.as_file().sync_all().map_err(error)?;
    Ok(staged)
}

pub(super) fn save(path: &Path, value: &AppearancePreferences) -> CommandResult<()> {
    write(path, value)?.persist(path).map_err(error)?;
    Ok(())
}

pub(super) fn migrate(path: &Path, legacy: &UsageStore) -> CommandResult<()> {
    if path.try_exists().map_err(error)? {
        return Ok(());
    }
    let value = legacy.appearance().map_err(error)?;
    if value != AppearancePreferences::default()
        && let Err(issue) = write(path, &value)?.persist_noclobber(path)
        && issue.error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error(issue));
    }
    Ok(())
}
