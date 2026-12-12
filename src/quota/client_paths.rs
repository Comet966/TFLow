use std::{env, path::PathBuf, process::Command};

#[cfg(unix)]
use std::path::Path;

pub(super) fn commands(name: &str, args: &[&str]) -> Vec<Command> {
    let home = env::home_dir();
    let path = env::var_os("PATH");
    #[cfg(unix)]
    {
        let apps = cfg!(target_os = "macos").then_some(Path::new("/Applications"));
        let commands = unix_commands(name, args, path.as_deref(), home.as_deref(), apps);
        #[cfg(target_os = "linux")]
        let commands = linux::host_commands(commands);
        commands
    }
    #[cfg(windows)]
    {
        let mut dirs: Vec<_> = path.iter().flat_map(env::split_paths).collect();
        if let Some(home) = home {
            dirs.extend(
                [
                    ".local/bin",
                    ".cargo/bin",
                    ".antigravity/bin",
                    ".volta/bin",
                    "scoop/shims",
                    ".npm-global",
                ]
                .map(|p| home.join(p)),
            );
        }
        if let Some(roaming) = env::var_os("APPDATA") {
            dirs.push(PathBuf::from(roaming).join("npm"));
        }
        if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.extend(
                [
                    "Microsoft/WindowsApps",
                    "Programs/Antigravity/bin",
                    "Programs/Antigravity/resources/app/bin",
                    "Volta/bin",
                ]
                .map(|p| local.join(p)),
            );
        }
        windows_commands(name, args, dirs)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::ffi::OsStr;

    fn outside_bundle(paths: &OsStr, bundle: &Path) -> Option<std::ffi::OsString> {
        env::join_paths(
            env::split_paths(paths).filter(|p| !p.as_os_str().is_empty() && !p.starts_with(bundle)),
        )
        .ok()
    }

    pub(super) fn host_commands(mut commands: Vec<Command>) -> Vec<Command> {
        // AppRun prepends its own runtime to PATH and library search paths.
        // Also detect extracted AppImages, where APPDIR may be absent.
        let Ok(exe) = env::current_exe() else {
            return commands;
        };
        let Some(bundle) = exe
            .ancestors()
            .nth(3)
            .filter(|root| exe.starts_with(root.join("usr/bin")) && root.join("AppRun").is_file())
        else {
            return commands;
        };
        commands.retain(|cmd| !Path::new(cmd.get_program()).starts_with(bundle));
        for cmd in &mut commands {
            let path = cmd.get_envs().find_map(|(key, value)| {
                if key == "PATH" {
                    outside_bundle(value?, bundle)
                } else {
                    None
                }
            });
            if let Some(path) = path {
                cmd.env("PATH", path);
            }
            for key in ["LD_LIBRARY_PATH", "PYTHONPATH", "XDG_DATA_DIRS", "PERLLIB"] {
                if let Some(value) = env::var_os(key) {
                    match outside_bundle(&value, bundle) {
                        Some(rest) if !rest.is_empty() => {
                            cmd.env(key, rest);
                        }
                        _ => {
                            cmd.env_remove(key);
                        }
                    }
                }
            }
            for key in [
                "PYTHONHOME",
                "APPDIR",
                "APPIMAGE",
                "GSETTINGS_SCHEMA_DIR",
                "GDK_PIXBUF_MODULE_FILE",
                "GTK_PATH",
            ] {
                if env::var_os(key).is_some_and(|v| Path::new(&v).starts_with(bundle)) {
                    cmd.env_remove(key);
                }
            }
        }
        commands
    }

    #[test]
    fn appimage_does_not_replace_host_library_paths() {
        let paths = OsStr::new(
            "/tmp/App Dir/usr/lib:/opt/node/lib:/tmp/App Dir/lib:/tmp/App Directory/lib:",
        );
        assert_eq!(
            outside_bundle(paths, Path::new("/tmp/App Dir")).unwrap(),
            "/opt/node/lib:/tmp/App Directory/lib"
        );
    }
}

#[cfg(windows)]
fn windows_commands(name: &str, args: &[&str], mut dirs: Vec<PathBuf>) -> Vec<Command> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|p| p.is_absolute() && seen.insert(p.clone()));
    let mut commands = Vec::new();
    for dir in &dirs {
        for extension in ["exe", "cmd", "bat"] {
            let exe = dir.join(name).with_extension(extension);
            if !exe.is_file() {
                continue;
            }
            // npm creates a .cmd shim. All arguments come from fixed quota commands.
            let mut cmd = Command::new(exe);
            cmd.args(args).creation_flags(CREATE_NO_WINDOW);
            if let Ok(path) = env::join_paths(std::iter::once(dir).chain(&dirs)) {
                cmd.env("PATH", path);
            }
            commands.push(cmd);
        }
    }
    commands
}

#[cfg(all(test, windows))]
#[test]
fn windows_finds_npm_shims_without_a_console() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let npm = dir.path().join("用户 npm");
    std::fs::create_dir(&npm)?;
    std::fs::write(npm.join("codex.cmd"), "@echo off\r\necho %~1\r\n")?;
    let mut commands = windows_commands("codex", &["app-server"], vec![npm.clone(), npm]);
    assert_eq!(commands.len(), 1);
    let result = commands[0].output()?;
    assert!(result.status.success());
    assert_eq!(String::from_utf8(result.stdout)?.trim(), "app-server");
    Ok(())
}

#[cfg(unix)]
fn unix_commands(
    name: &str,
    args: &[&str],
    inherited: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    system_apps: Option<&Path>,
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
                ".cargo/bin",
                ".npm/bin",
                ".antigravity/bin",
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
            "/snap/bin",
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
    directories.retain(|directory| directory.is_absolute() && seen.insert(directory.clone()));

    let mut executables: Vec<_> = directories
        .iter()
        .map(|directory| directory.join(name))
        .collect();
    if let Some(system_apps) = system_apps.filter(|_| name == "codex") {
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

#[cfg(unix)]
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn desktop_can_find_node_managed_and_bundled_codex() -> anyhow::Result<()> {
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
        let candidates = unix_commands(
            "codex",
            &["app-server"],
            Some(home.as_os_str()),
            Some(home),
            Some(&apps),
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
