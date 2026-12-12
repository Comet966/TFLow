use std::path::PathBuf;
use std::process::Command;
#[cfg(target_os = "macos")]
use std::{ffi::OsStr, path::Path};

pub(super) fn commands(name: &str, args: &[&str]) -> Vec<Command> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    {
        let path = std::env::var_os("PATH");
        macos_commands(
            name,
            args,
            path.as_deref(),
            home.as_deref(),
            Path::new("/Applications"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::iter::once(PathBuf::from(name))
            .chain(home.map(|home| home.join(".local/bin").join(name)))
            .map(|path| {
                let mut command = Command::new(path);
                command.args(args);
                command
            })
            .collect()
    }
}

#[cfg(target_os = "macos")]
fn macos_commands(
    name: &str,
    args: &[&str],
    inherited: Option<&OsStr>,
    home: Option<&Path>,
    system_apps: &Path,
) -> Vec<Command> {
    use std::collections::HashSet;
    use std::os::unix::fs::PermissionsExt;

    // Finder does not load the user's shell startup files. Resolve executable
    // paths ourselves so both the CLI and any Node shim work with the GUI environment.
    let mut directories: Vec<_> = inherited
        .into_iter()
        .flat_map(std::env::split_paths)
        .collect();
    if let Some(home) = home {
        directories.extend(
            [
                ".local/bin",
                ".npm-global/bin",
                ".volta/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
            ]
            .map(|directory| home.join(directory)),
        );
    }
    directories.extend(
        [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ]
        .map(PathBuf::from),
    );
    if let Some(home) = home {
        for (versions, bin) in [
            (".nvm/versions/node", "bin"),
            (".local/share/fnm/node-versions", "installation/bin"),
            (
                "Library/Application Support/fnm/node-versions",
                "installation/bin",
            ),
            (".asdf/installs/nodejs", "bin"),
            (".local/share/mise/installs/node", "bin"),
        ] {
            directories.extend(versioned_bins(&home.join(versions), bin));
        }
    }
    let mut seen = HashSet::new();
    directories.retain(|directory| seen.insert(directory.clone()));

    let mut executables: Vec<_> = directories
        .iter()
        .map(|directory| {
            if directory.as_os_str().is_empty() {
                Path::new(".").join(name)
            } else {
                directory.join(name)
            }
        })
        .collect();
    if name == "codex" {
        for root in home
            .map(|home| home.join("Applications"))
            .into_iter()
            .chain([system_apps.to_owned()])
        {
            executables.extend(
                [
                    "Codex.app/Contents/Resources/codex",
                    "ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
                ]
                .map(|entry| root.join(entry)),
            );
        }
    }

    executables
        .into_iter()
        .filter(|exe| {
            exe.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .map(|exe| {
            let mut command = Command::new(&exe);
            command.args(args);
            // A Node-managed shim should use the Node next to that installation first.
            let path = exe
                .parent()
                .into_iter()
                .chain(directories.iter().map(PathBuf::as_path));
            if let Ok(path) = std::env::join_paths(path) {
                command.env("PATH", path);
            }
            command
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn versioned_bins(root: &Path, bin: &str) -> Vec<PathBuf> {
    let mut versions: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version: Vec<u32> = name
                .to_str()?
                .trim_start_matches('v')
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            Some((version, entry.path().join(bin)))
        })
        .collect();
    versions.sort_unstable_by(|left, right| right.cmp(left));
    versions.into_iter().map(|(_, path)| path).collect()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn finder_can_find_node_managed_and_bundled_codex() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let home = directory.path();
        let apps = home.join("System Applications");
        let older = home.join(".nvm/versions/node/v9.9.10/bin/codex");
        let newer = home.join(".nvm/versions/node/v24.1.0/bin/codex");
        let bundled = apps.join("ChatGPT.app/Contents/Resources/codex-cli/bin/codex");
        for executable in [&older, &newer, &bundled] {
            std::fs::create_dir_all(executable.parent().unwrap())?;
            std::fs::write(executable, b"#!/bin/sh\nexit 0\n")?;
            std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700))?;
        }
        let candidates = macos_commands(
            "codex",
            &["app-server"],
            Some(home.as_os_str()),
            Some(home),
            &apps,
        );
        // Other installed CLIs may be available in system paths. Match this fixture only.
        let fixture: Vec<_> = candidates
            .iter()
            .filter(|cmd| Path::new(cmd.get_program()).starts_with(home))
            .collect();
        assert_eq!(
            fixture
                .iter()
                .map(|cmd| Path::new(cmd.get_program()))
                .collect::<Vec<_>>(),
            [&newer, &older, &bundled]
        );
        let (_, path) = fixture[0]
            .get_envs()
            .find(|(name, _)| *name == "PATH")
            .unwrap();
        assert_eq!(
            std::env::split_paths(path.unwrap()).next().as_deref(),
            newer.parent()
        );
        Ok(())
    }
}
