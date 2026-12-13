use super::next_temp_name;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, mkdirat, open, openat, renameat, statat, unlinkat,
};
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "watchos",
    target_os = "visionos",
    target_os = "redox"
))]
use rustix::fs::{RenameFlags, renameat_with};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

fn open_dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

fn create_file_flags() -> OFlags {
    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

pub(super) fn open_root(path: &Path) -> io::Result<File> {
    let mut current = File::from(open(Path::new("/"), open_dir_flags(), Mode::empty())?);
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                let child = openat(&current, name, open_dir_flags(), Mode::empty())
                    .map_err(io::Error::from)?;
                current = File::from(child);
            }
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "root anchor path is not canonical",
                ));
            }
        }
    }
    Ok(current)
}

pub(super) fn create_dir_all(root: &File, components: &[OsString]) -> io::Result<()> {
    let _parent = open_parent(root, components)?;
    Ok(())
}

pub(super) fn open_parent(root: &File, components: &[OsString]) -> io::Result<File> {
    let mut current = root.try_clone()?;
    for component in components {
        match mkdirat(&current, component.as_os_str(), Mode::from_raw_mode(0o777)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let child = openat(
            &current,
            component.as_os_str(),
            open_dir_flags(),
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        current = File::from(child);
    }
    Ok(current)
}

pub(super) fn entry_exists(parent: &File, name: &OsStr) -> io::Result<bool> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn ensure_regular_or_absent(parent: &File, name: &OsStr) -> io::Result<()> {
    let stat = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let file_type = FileType::from_raw_mode(stat.st_mode);
    if file_type.is_symlink() || !file_type.is_file() {
        return Err(invalid_target());
    }
    Ok(())
}

pub(super) fn create_temp_file(parent: &File) -> io::Result<(OsString, File)> {
    for _ in 0..128 {
        let name = next_temp_name();
        match openat(
            parent,
            name.as_os_str(),
            create_file_flags(),
            Mode::from_raw_mode(0o600),
        ) {
            Ok(fd) => return Ok((name, File::from(fd))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to allocate a unique extraction temporary file",
    ))
}

/// Раунд 58 (50): аудит A-1 ч.2 — бэкап перезаписываемого файла.
pub(super) fn backup_existing(parent: &File, name: &OsStr) -> io::Result<Option<OsString>> {
    if !entry_exists(parent, name)? {
        return Ok(None);
    }
    let stem = name.to_string_lossy().into_owned();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let backup_name: OsString = if attempt == 1 {
            format!("{stem}.bak").into()
        } else {
            format!("{stem}.bak ({attempt})").into()
        };
        // POSIX renameat молча перезаписывает существующий .bak: без
        // NOREPLACE вторая перезапись затирала первую версию. На платформах
        // с renameat2/renameatx_np используем NOREPLACE; иначе проверяем
        // занятость имени перед обычным renameat.
        let rename_result: io::Result<()> = {
            #[cfg(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "ios",
                target_os = "tvos",
                target_os = "watchos",
                target_os = "visionos",
                target_os = "redox"
            ))]
            {
                renameat_with(
                    parent,
                    name,
                    parent,
                    backup_name.as_os_str(),
                    RenameFlags::NOREPLACE,
                )
                .map_err(io::Error::from)
            }
            #[cfg(not(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "ios",
                target_os = "tvos",
                target_os = "watchos",
                target_os = "visionos",
                target_os = "redox"
            )))]
            {
                if entry_exists(parent, backup_name.as_os_str())? {
                    Err(io::Error::from(io::ErrorKind::AlreadyExists))
                } else {
                    renameat(parent, name, parent, backup_name.as_os_str())
                }
            }
        };
        match rename_result {
            Ok(()) => return Ok(Some(backup_name)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

pub(super) fn rename(
    file: &File,
    parent: &File,
    temp_name: &OsStr,
    destination_name: &OsStr,
) -> io::Result<()> {
    // Fail closed if the temporary name was replaced after creation. A race
    // after this check cannot redirect the rename through a symlink: renameat
    // operates on the two names relative to the held directory descriptor.
    let source_stat =
        statat(parent, temp_name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
    let opened = file.metadata()?;
    let source_type = FileType::from_raw_mode(source_stat.st_mode);
    let source_device = u64::try_from(source_stat.st_dev).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid extraction temporary device id",
        )
    })?;
    let source_inode = u64::try_from(source_stat.st_ino).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid extraction temporary inode id",
        )
    })?;
    if !source_type.is_file() || source_device != opened.dev() || source_inode != opened.ino() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "extraction temporary file was replaced",
        ));
    }
    renameat(parent, temp_name, parent, destination_name).map_err(io::Error::from)
}

pub(super) fn cleanup(parent: &File, temp_name: &OsStr) {
    let _ = unlinkat(parent, temp_name, AtFlags::empty());
}

fn invalid_target() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "output target is not a regular file",
    )
}
