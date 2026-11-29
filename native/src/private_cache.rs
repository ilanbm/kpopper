//! A reusable per-user fallback for disposable native caches in restricted hosts.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Existing,
    Inspect,
    Create,
}

pub(crate) fn fallback(access: Access) -> Option<PathBuf> {
    if env::var_os("KPOPPER_NATIVE_CACHE").is_some() {
        return None;
    }
    #[cfg(unix)]
    let first = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    #[cfg(unix)]
    let bases = first
        .into_iter()
        .chain([crate::session_activity::temporary_directory()]);
    #[cfg(windows)]
    let bases = std::iter::once(crate::session_activity::temporary_directory())
        .chain(env::var_os("LOCALAPPDATA").map(PathBuf::from));
    let selected = bases
        .filter(|base| base.is_absolute())
        .filter_map(|base| base.canonicalize().ok())
        .find_map(|base| private_child(&base, access));
    if env::var_os("KPOPPER_PROFILE_CACHE").is_some() {
        eprintln!("Private native cache ({access:?}): {selected:?}");
    }
    selected
}

#[cfg(unix)]
fn private_child(base: &Path, access: Access) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = rustix::process::geteuid().as_raw();
    for parent in base.ancestors() {
        let m = fs::metadata(parent).ok()?;
        if !m.is_dir()
            || (m.uid() != uid && m.uid() != 0)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return None;
        }
    }
    let dir = base.join(format!("kpopper-native-{uid}"));
    if access == Access::Create {
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    match fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() && m.uid() == uid && m.mode() & 0o777 == 0o700 => {}
        Err(e) if access == Access::Inspect && e.kind() == io::ErrorKind::NotFound => {
            return Some(dir);
        }
        _ => return None,
    }
    if access == Access::Create {
        tempfile::tempfile_in(&dir).ok()?;
    }
    Some(dir)
}

#[cfg(windows)]
fn framework_path(path: &Path) -> Option<PathBuf> {
    use std::{
        ffi::OsString,
        path::{Component, Prefix},
    };

    let mut components = path.components();
    let Component::Prefix(prefix) = components.next()? else {
        return None;
    };
    let mut plain = match prefix.kind() {
        Prefix::Disk(_) | Prefix::UNC(_, _) => return Some(path.to_owned()),
        Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:\\", char::from(letter))),
        Prefix::VerbatimUNC(server, share) => {
            let mut root = OsString::from(r"\\");
            root.push(server);
            root.push(r"\");
            root.push(share);
            PathBuf::from(root)
        }
        _ => return None,
    };
    for component in components {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => plain.push(name),
            _ => return None,
        }
    }
    // DOS normalization can change the meaning of a verbatim path. Check
    // the directory identity before passing the spelling to .NET Framework.
    same_file::is_same_file(path, &plain).ok()?.then_some(plain)
}

#[cfg(windows)]
fn private_child(base: &Path, access: Access) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let anchor = ["USERPROFILE", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .filter_map(|p| p.canonicalize().ok())
        .find(|p| base.starts_with(p))?;
    let dir = base.join("kpopper-native");
    match fs::symlink_metadata(&dir) {
        Ok(m) if !m.is_dir() || m.file_attributes() & 0x400 != 0 => return None,
        Err(e) if e.kind() != io::ErrorKind::NotFound || access == Access::Existing => return None,
        _ => {}
    }
    let system = PathBuf::from(env::var_os("SystemRoot")?);
    if !system.is_absolute() {
        return None;
    }
    let mut command =
        std::process::Command::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("private_cache_windows.ps1"),
        ])
        .env("KPOPPER_CACHE_PARENT", framework_path(base)?)
        .env("KPOPPER_CACHE_ANCHOR", framework_path(&anchor)?)
        .env(
            "KPOPPER_CACHE_CREATE",
            if access == Access::Create { "1" } else { "0" },
        );
    let checked = crate::reasoning_runtime::run_command_capture(
        &mut command,
        Vec::new(),
        std::time::Duration::from_secs(8),
        16 * 1024,
    );
    match checked {
        Ok(result) if result.status.success() => {}
        result => {
            if env::var_os("KPOPPER_PROFILE_CACHE").is_some() {
                let reason = match result {
                    Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                    Err(error) => error.to_string(),
                };
                eprintln!("Private cache unavailable: {reason}");
            }
            return None;
        }
    }
    if access == Access::Create {
        tempfile::tempfile_in(&dir).ok()?;
    }
    Some(dir)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn inspect_is_read_only_and_reuse_requires_a_private_owned_directory() {
        let base = tempfile::tempdir().unwrap();
        let path = private_child(base.path(), Access::Inspect).unwrap();
        assert!(!path.exists());
        let other = tempfile::tempdir().unwrap();
        symlink(other.path(), &path).unwrap();
        assert!(private_child(base.path(), Access::Create).is_none());
        fs::remove_file(&path).unwrap();
        assert_eq!(
            private_child(base.path(), Access::Create),
            Some(path.clone())
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_child(base.path(), Access::Existing).is_none());
        assert!(private_child(base.path(), Access::Create).is_none());
    }
}

#[cfg(all(test, windows))]
#[test]
fn owner_rights_on_the_parent_allows_reuse_but_an_extra_reader_does_not() {
    let personal = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
    let base = tempfile::tempdir_in(personal).unwrap();
    let base = base.path().canonicalize().unwrap();
    let shell = PathBuf::from(env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = r#"
        $ErrorActionPreference = 'Stop'
        $dir = [IO.DirectoryInfo]::new($env:KPOPPER_TEST_CACHE_ACL)
        $acl = $dir.GetAccessControl()
        $principal = [Security.Principal.SecurityIdentifier]::new($env:KPOPPER_TEST_TRUSTEE)
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($principal, $env:KPOPPER_TEST_RIGHTS, 'Allow'))
        $dir.SetAccessControl($acl)
    "#;
    let grant = |target: &Path, trustee: &str, rights: &str| {
        assert!(
            std::process::Command::new(&shell)
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .env("KPOPPER_TEST_CACHE_ACL", framework_path(target).unwrap())
                .env("KPOPPER_TEST_TRUSTEE", trustee)
                .env("KPOPPER_TEST_RIGHTS", rights)
                .status()
                .unwrap()
                .success()
        );
    };
    grant(&base, "S-1-3-4", "FullControl");
    let private = private_child(&base, Access::Create).expect("create a protected user-only cache");
    assert_eq!(
        private_child(&base, Access::Existing),
        Some(private.clone())
    );
    grant(&private, "S-1-1-0", "Read");
    assert!(private_child(&base, Access::Existing).is_none());
    assert!(private_child(&base, Access::Create).is_none());
}
