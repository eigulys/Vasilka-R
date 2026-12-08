use std::{io, path::Path};

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn rename_new(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let (source, target) = (wide(source), wide(target));
    // Both paths are terminated UTF-16. Zero flags disallow replacement and cross-volume copy.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn rename_new(source: &Path, target: &Path) -> io::Result<()> {
    // The catalog journal completes the unlink after verifying that the new link is ours.
    std::fs::hard_link(source, target)
}
