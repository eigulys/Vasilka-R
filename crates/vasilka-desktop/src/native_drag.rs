use std::{io, path::PathBuf};

#[cfg(windows)]
pub fn files(paths: &[PathBuf]) -> Result<(), Box<dyn std::error::Error>> {
    use windows::{
        Win32::{
            Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS},
            System::{
                Ole::{DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, IDropSource_Impl},
                SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
            },
        },
        core::{BOOL, HRESULT, implement},
    };

    #[implement(IDropSource)]
    struct DropSource;

    impl IDropSource_Impl for DropSource_Impl {
        fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if escape.as_bool() {
                DRAGDROP_S_CANCEL
            } else if !keys.contains(MK_LBUTTON) {
                DRAGDROP_S_DROP
            } else {
                HRESULT(0)
            }
        }

        fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    let _apartment = OleApartment::open()?;
    let data = file_object(paths)?;
    let source: IDropSource = DropSource.into();
    let mut effect = DROPEFFECT::default();
    // The paths and interfaces are owned through the synchronous OLE drag operation.
    unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect).ok()? };
    Ok(())
}

#[cfg(windows)]
struct OleApartment;

#[cfg(windows)]
impl OleApartment {
    fn open() -> windows::core::Result<Self> {
        // A successful call is balanced on this UI thread when the guard drops.
        unsafe {
            windows::Win32::System::Ole::OleInitialize(None)?;
        }
        Ok(Self)
    }
}

#[cfg(windows)]
impl Drop for OleApartment {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Ole::OleUninitialize() };
    }
}

#[cfg(windows)]
fn shell_path(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<_> = path.as_os_str().encode_wide().collect();
    match wide.as_slice() {
        [92, 92, 63, 92, 85, 78, 67, 92, tail @ ..] => [92, 92]
            .into_iter()
            .chain(tail.iter().copied())
            .chain([0])
            .collect(),
        [92, 92, 63, 92, tail @ ..] => tail.iter().copied().chain([0]).collect(),
        _ => wide.into_iter().chain([0]).collect(),
    }
}

#[cfg(windows)]
fn file_object(
    paths: &[PathBuf],
) -> Result<windows::Win32::System::Com::IDataObject, Box<dyn std::error::Error>> {
    use std::ptr;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, Common::ITEMIDLIST, ILFree, SHCreateShellItemArrayFromIDLists,
        SHParseDisplayName,
    };
    use windows::core::PCWSTR;
    if paths.is_empty() {
        return Err(io::Error::other("Select a sample to drag").into());
    }
    struct Pidl(*const ITEMIDLIST);
    impl Drop for Pidl {
        fn drop(&mut self) {
            // The PIDL was allocated by SHParseDisplayName.
            unsafe { ILFree(Some(self.0)) };
        }
    }

    let mut list = Vec::new();
    for path in paths {
        let path = std::path::absolute(path)?;
        if !path.is_file() {
            return Err(io::Error::other(format!("Missing file: {}", path.display())).into());
        }
        let normal = shell_path(&path);
        let mut pidl = ptr::null_mut();
        // The UTF-16 buffer stays live for the complete Shell call.
        unsafe { SHParseDisplayName(PCWSTR(normal.as_ptr()), None, &mut pidl, 0, None)? };
        list.push(Pidl(pidl));
    }
    let raw: Vec<_> = list.iter().map(|pidl| pidl.0).collect();
    // The PIDLs stay live until the Shell item array is constructed.
    unsafe { Ok(SHCreateShellItemArrayFromIDLists(&raw)?.BindToHandler(None, &BHID_DataObject)?) }
}

#[cfg(not(windows))]
pub fn files(_: &[PathBuf]) -> Result<(), Box<dyn std::error::Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "External file drag is available on Windows",
    )
    .into())
}

pub fn reveal(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy();
        let normal = path
            .strip_prefix(r"\\?\UNC\")
            .map(|tail| format!(r"\\{tail}"))
            .unwrap_or_else(|| path.strip_prefix(r"\\?\").unwrap_or(&path).to_string());
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{normal}"))
            .spawn()?;
    }
    #[cfg(not(windows))]
    std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn()?;
    Ok(())
}

#[cfg(windows)]
pub fn trash(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // The calling catalog worker owns this COM apartment until the operation returns.
    use windows::Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Shell::{
            FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOFX_RECYCLEONDELETE, FileOperation,
            IFileOperation, IShellItem, SHCreateItemFromParsingName,
        },
    };
    use windows::core::PCWSTR;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _com = Com;
    let normal = shell_path(path);
    // OLE receives a terminated UTF-16 path and retains the Shell item through PerformOperations.
    unsafe {
        let file: IShellItem = SHCreateItemFromParsingName(PCWSTR(normal.as_ptr()), None)?;
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOperationFlags(
            FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI,
        )?;
        operation.DeleteItem(&file, None)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() || path.exists() {
            return Err(
                io::Error::other("Windows did not move the audio file to the Recycle Bin").into(),
            );
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn trash(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let output = std::process::Command::new("gio")
        .arg("trash")
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim()).into());
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{fs, os::windows::ffi::OsStringExt};
    use windows::Win32::{
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
            Ole::{CF_HDROP, ReleaseStgMedium},
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };

    #[test]
    fn drag_exports_lossless_original_edited_and_selection_paths() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ["original.wav", "redaguotas žodis.wav", "selection.wav"]
            .map(|name| temp.path().join(name));
        for file in &paths {
            fs::write(file, b"fixture").unwrap();
        }
        let _apartment = OleApartment::open().unwrap();
        let data = file_object(&paths).unwrap();
        let format = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        // This is the same native clipboard format the destination reads after a copy drop.
        unsafe {
            let mut medium = data.GetData(&format).unwrap();
            let drop = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let mut received = Vec::new();
            for index in 0..count {
                let length = DragQueryFileW(drop, index, None) as usize;
                let mut wide = vec![0; length + 1];
                DragQueryFileW(drop, index, Some(&mut wide));
                received.push(PathBuf::from(std::ffi::OsString::from_wide(
                    &wide[..length],
                )));
            }
            ReleaseStgMedium(&mut medium);
            assert_eq!(received.len(), paths.len());
            assert_eq!(
                received
                    .into_iter()
                    .map(|path| path.canonicalize().unwrap())
                    .collect::<Vec<_>>(),
                paths
                    .iter()
                    .map(|path| path.canonicalize().unwrap())
                    .collect::<Vec<_>>()
            );
        }
    }
}
