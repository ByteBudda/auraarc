use super::next_temp_name;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::{Component, Path, PathBuf};
use std::ptr::{copy_nonoverlapping, null};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF,
    FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT,
    FileRenameInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    GENERIC_WRITE, HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileDispositionInfo,
    SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const DIR_ACCESS: u32 = FILE_LIST_DIRECTORY
    | FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_TRAVERSE
    | FILE_READ_ATTRIBUTES
    | SYNCHRONIZE;
const DIR_TRAVERSE_ACCESS: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const DIR_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const DIR_OPTIONS: u32 =
    FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
const FILE_OPTIONS: u32 =
    FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;

pub(super) fn open_root(path: &Path) -> io::Result<File> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(invalid_path("root anchor path is missing a Windows prefix"));
    };
    let Some(Component::RootDir) = components.next() else {
        return Err(invalid_path("root anchor path is not absolute"));
    };
    let remaining = components.collect::<Vec<_>>();
    let last_normal = remaining
        .iter()
        .rposition(|component| matches!(component, Component::Normal(_)));

    let mut root_path = PathBuf::from(prefix.as_os_str());
    root_path.push("\\");
    let root_access = if last_normal.is_some() {
        DIR_TRAVERSE_ACCESS
    } else {
        DIR_ACCESS
    };
    let mut current = open_directory_path(&root_path, root_access)?;
    verify_directory(&current)?;

    for (index, component) in remaining.into_iter().enumerate() {
        match component {
            Component::Normal(name) => {
                let is_last_normal = Some(index) == last_normal;
                let desired_access = if is_last_normal {
                    DIR_ACCESS
                } else {
                    DIR_TRAVERSE_ACCESS
                };
                let child = match open_relative(
                    &current,
                    name,
                    desired_access,
                    DIR_SHARE,
                    FILE_OPEN,
                    DIR_OPTIONS,
                    FILE_ATTRIBUTE_DIRECTORY,
                ) {
                    Ok(child) => child,
                    // Existing ancestors need only traversal rights. Prefer a
                    // writable final ancestor for creating a missing root, but
                    // still allow an already-existing writable root beneath a
                    // parent that is intentionally read-only.
                    Err(error)
                        if is_last_normal && error.kind() == io::ErrorKind::PermissionDenied =>
                    {
                        open_relative(
                            &current,
                            name,
                            DIR_TRAVERSE_ACCESS,
                            DIR_SHARE,
                            FILE_OPEN,
                            DIR_OPTIONS,
                            FILE_ATTRIBUTE_DIRECTORY,
                        )?
                    }
                    Err(error) => return Err(error),
                };
                verify_directory(&child)?;
                current = child;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(invalid_path("root anchor path is not canonical"));
            }
        }
    }
    Ok(current)
}

fn open_directory_path(path: &Path, access: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .share_mode(DIR_SHARE)
        .access_mode(access)
        .custom_flags(
            windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS
                | windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
        );
    options.open(path)
}

pub(super) fn create_dir_all(root: &File, components: &[OsString]) -> io::Result<()> {
    let _parent = open_parent(root, components)?;
    Ok(())
}

pub(super) fn open_parent(root: &File, components: &[OsString]) -> io::Result<File> {
    let mut current = root.try_clone()?;
    for component in components {
        let child = open_relative(
            &current,
            component,
            DIR_ACCESS,
            DIR_SHARE,
            FILE_OPEN_IF,
            DIR_OPTIONS,
            FILE_ATTRIBUTE_DIRECTORY,
        )?;
        verify_directory(&child)?;
        current = child;
    }
    Ok(current)
}

pub(super) fn entry_exists(parent: &File, name: &OsStr) -> io::Result<bool> {
    match open_relative(
        parent,
        name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_NORMAL,
    ) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn ensure_regular_or_absent(parent: &File, name: &OsStr) -> io::Result<()> {
    let file = match open_relative(
        parent,
        name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        FILE_ATTRIBUTE_NORMAL,
    ) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_file() {
        return Err(invalid_target());
    }
    Ok(())
}

/// Раунд 58 (81): создать конечный файл сразу. FILE_CREATE атомарно
/// гарантирует отсутствие цели и не следует за репарсером; при AlreadyExists
/// вызывающий откатывается на временный файл и атомарную замену.
pub(super) fn create_new_file(parent: &File, name: &OsStr) -> io::Result<File> {
    open_relative(
        parent,
        name,
        GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_CREATE,
        FILE_OPTIONS,
        FILE_ATTRIBUTE_NORMAL,
    )
}

pub(super) fn create_temp_file(parent: &File) -> io::Result<(OsString, File)> {
    for _ in 0..128 {
        let name = next_temp_name();
        match open_relative(
            parent,
            &name,
            GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            0,
            FILE_CREATE,
            FILE_OPTIONS,
            FILE_ATTRIBUTE_NORMAL,
        ) {
            Ok(file) => return Ok((name, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to allocate a unique extraction temporary file",
    ))
}

/// Раунд 58 (50): аудит A-1 ч.2 — перезаписываемый файл сохраняется как
/// `<имя>.bak` (при коллизии — суффикс). Возвращает имя бэкапа, если он
/// был создан. Открытие с DELETE — rename требует его на исходнике.
pub(super) fn backup_existing(parent: &File, name: &OsStr) -> io::Result<Option<OsString>> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let stem = name.to_string_lossy().into_owned();
        let backup_name: OsString = if attempt == 1 {
            format!("{stem}.bak").into()
        } else {
            format!("{stem}.bak ({attempt})").into()
        };
        let wide_backup = encode_component(&backup_name)?;
        let _ = wide_backup;
        let existing = match open_relative(
            parent,
            name,
            DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            FILE_ATTRIBUTE_NORMAL,
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // Раунд 58 (81): эта же проверка теперь заменяет повторный
        // ensure_regular_or_absent в commit. Каталог/репарсер не уводим в
        // бэкап и не перезаписываем.
        let metadata = existing.metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_file() {
            return Err(invalid_target());
        }
        match rename_no_replace(&existing, parent, &backup_name) {
            Ok(()) => return Ok(Some(backup_name)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Переименование с ReplaceIfExists = false — коллизия даёт AlreadyExists.
fn rename_no_replace(file: &File, parent: &File, destination_name: &OsStr) -> io::Result<()> {
    let wide_name = encode_component(destination_name)?;
    let name_bytes = wide_name
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|len| u32::try_from(len).ok())
        .ok_or_else(|| invalid_path("destination name is too long"))?;
    let header_size = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let total_size = header_size
        .checked_add(name_bytes as usize)
        .ok_or_else(|| invalid_path("destination name is too long"))?;
    let allocation_size = total_size.max(size_of::<FILE_RENAME_INFORMATION>());
    let word_count = allocation_size.div_ceil(size_of::<usize>());
    let mut buffer = vec![0usize; word_count];
    let rename_info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*rename_info).Anonymous.ReplaceIfExists = false;
        (*rename_info).RootDirectory = parent.as_raw_handle() as HANDLE;
        (*rename_info).FileNameLength = name_bytes;
        copy_nonoverlapping(
            wide_name.as_ptr(),
            (*rename_info).FileName.as_mut_ptr(),
            wide_name.len(),
        );
    }
    let mut io_status = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle() as HANDLE,
            &mut io_status,
            rename_info.cast(),
            u32::try_from(word_count * size_of::<usize>())
                .map_err(|_| invalid_path("rename buffer is too long"))?,
            FileRenameInformation,
        )
    };
    if status < 0 {
        return Err(status_to_io_error(status, "rename extraction backup"));
    }
    Ok(())
}

pub(super) fn rename(file: &File, parent: &File, destination_name: &OsStr) -> io::Result<()> {
    let wide_name = encode_component(destination_name)?;
    let name_bytes = wide_name
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|len| u32::try_from(len).ok())
        .ok_or_else(|| invalid_path("destination name is too long"))?;
    let header_size = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let total_size = header_size
        .checked_add(name_bytes as usize)
        .ok_or_else(|| invalid_path("destination name is too long"))?;
    // Keep the allocation large enough for the fixed Rust struct too; the NT
    // API receives the exact variable-length header + filename byte count.
    let allocation_size = total_size.max(size_of::<FILE_RENAME_INFORMATION>());
    let word_count = allocation_size.div_ceil(size_of::<usize>());
    let mut buffer = vec![0usize; word_count];
    let rename_info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();

    // SAFETY: `buffer` is word-aligned and large enough for the fixed header
    // and complete UTF-16 filename. `parent` is an open directory handle, and
    // the validated destination name contains exactly one path component.
    unsafe {
        (*rename_info).Anonymous.ReplaceIfExists = true;
        (*rename_info).RootDirectory = parent.as_raw_handle() as HANDLE;
        (*rename_info).FileNameLength = name_bytes;
        copy_nonoverlapping(
            wide_name.as_ptr(),
            (*rename_info).FileName.as_mut_ptr(),
            wide_name.len(),
        );
    }

    // The Win32 SetFileInformationByHandle wrapper rejects a non-NULL
    // RootDirectory on some Windows systems with ERROR_INVALID_PARAMETER (87).
    // NtSetInformationFile accepts the native handle-relative rename form; its
    // FileRenameInformation class is 10 (not the Win32 wrapper's value 3).
    let mut io_status = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle() as HANDLE,
            &mut io_status,
            rename_info.cast(),
            // Раунд 58: NtSetInformationFile требует Length >= минимума NT
            // (sizeof(FILE_RENAME_INFORMATION) без имени-массива). Раньше
            // передавалось header+имя, и односимвольные имена давали
            // ERROR_BAD_LENGTH (24). Передаём фактическую длину буфера —
            // она всегда покрывает и заголовок, и имя.
            u32::try_from(word_count * size_of::<usize>())
                .map_err(|_| invalid_path("rename buffer is too large"))?,
            FileRenameInformation,
        )
    };
    if status < 0 {
        Err(status_to_io_error(
            status,
            "NtSetInformationFile(FileRenameInformation)",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn cleanup(file: &File) {
    let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    let _ = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            (&mut disposition as *mut FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
}

fn verify_directory(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    let attributes = metadata.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(invalid_path("path component is not a plain directory"));
    }
    Ok(())
}

fn open_relative(
    parent: &File,
    component: &OsStr,
    desired_access: u32,
    share_access: u32,
    disposition: u32,
    create_options: u32,
    file_attributes: u32,
) -> io::Result<File> {
    let mut wide = encode_component(component)?;
    let byte_len = wide
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|len| u16::try_from(len).ok())
        .ok_or_else(|| invalid_path("path component is too long"))?;
    let name = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle() as HANDLE,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };

    let mut io_status = IO_STATUS_BLOCK::default();
    let mut handle = std::ptr::null_mut();
    // SAFETY: `name`, `attributes`, `io_status`, and `wide` stay alive for the
    // synchronous NtCreateFile call. `RootDirectory` is an open directory
    // handle, and `component` was split from a relative Path and contains no
    // separators, prefix, `.` or `..` component.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            desired_access,
            &attributes,
            &mut io_status,
            null(),
            file_attributes,
            share_access,
            disposition,
            create_options,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(status_to_io_error(status, "NtCreateFile"));
    }
    if handle.is_null() {
        return Err(io::Error::other(
            "NtCreateFile succeeded without returning a handle",
        ));
    }

    // SAFETY: NtCreateFile returned a valid, owned handle on NT_SUCCESS.
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

fn encode_component(component: &OsStr) -> io::Result<Vec<u16>> {
    let wide = component.encode_wide().collect::<Vec<_>>();
    if wide.is_empty() || wide.contains(&0) {
        return Err(invalid_path("empty or NUL-containing path component"));
    }
    Ok(wide)
}

fn status_to_io_error(status: NTSTATUS, operation: &'static str) -> io::Error {
    let code = unsafe { RtlNtStatusToDosError(status) };
    super::with_io_context(io::Error::from_raw_os_error(code as i32), operation)
}

pub(super) fn invalid_target() -> io::Error {
    invalid_path("output target is not a regular file")
}

fn invalid_path(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
