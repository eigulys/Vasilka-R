use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub fn encode(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(windows)]
pub fn decode(bytes: &[u8]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let units: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    PathBuf::from(OsString::from_wide(&units))
}

#[cfg(unix)]
pub fn encode(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
pub fn decode(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes.to_vec()))
}

pub fn key(path: &Path) -> Vec<u8> {
    #[cfg(windows)]
    {
        // Win32 and extended-length spellings refer to the same path. Preserve the
        // case of actual components so case-sensitive NTFS directories work too.
        use std::{
            os::windows::ffi::{OsStrExt, OsStringExt},
            path::{Component, Prefix},
        };
        let mut components = path.components();
        if let Some(Component::Prefix(prefix)) = components.next() {
            let (mut normalized, owns_root) = match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => (
                    PathBuf::from(format!("{}:", letter.to_ascii_uppercase() as char)),
                    false,
                ),
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    let mut wide = vec![92, 92];
                    wide.extend(server.encode_wide().map(ascii_lower));
                    wide.push(92);
                    wide.extend(share.encode_wide().map(ascii_lower));
                    wide.push(92);
                    (PathBuf::from(OsString::from_wide(&wide)), true)
                }
                _ => (PathBuf::from(prefix.as_os_str()), false),
            };
            normalized.extend(components.filter(|part| !owns_root || *part != Component::RootDir));
            return encode(&normalized);
        }
    }
    encode(&path.components().collect::<PathBuf>())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn normalizes_unc_prefix_and_implicit_root_without_folding_directories() {
        let spelling = Path::new(r"\\Server\Share");
        let verbatim = Path::new(r"\\?\UNC\server\SHARE\");
        assert_eq!(key(spelling), key(verbatim));
        assert_eq!(key(spelling), key(&std::path::absolute(spelling).unwrap()));
        assert_eq!(display(spelling), r"\\server\share\");
        let other_case = Path::new(r"\\SERVER\share\Case");
        assert_ne!(key(other_case), key(Path::new(r"\\server\share\case")));
    }
}

#[cfg(windows)]
fn ascii_lower(value: u16) -> u16 {
    if (65..=90).contains(&value) {
        value + 32
    } else {
        value
    }
}

pub fn display(path: &Path) -> String {
    #[cfg(windows)]
    return decode(&key(path)).to_string_lossy().into_owned();
    #[cfg(unix)]
    return path.to_string_lossy().into_owned();
}

pub fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stamp {
    pub size: i64,
    pub mtime: i64,
    pub identity: Option<Vec<u8>>,
}

impl Stamp {
    pub fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other("source is no longer a file"));
        }
        let size = i64::try_from(metadata.len()).map_err(io::Error::other)?;
        Ok(Self {
            size,
            mtime: crate::ns(metadata.modified()?),
            identity: identity(path, &metadata),
        })
    }
}

#[cfg(unix)]
fn identity(_: &Path, metadata: &fs::Metadata) -> Option<Vec<u8>> {
    use std::os::unix::fs::MetadataExt;
    Some([metadata.dev().to_le_bytes(), metadata.ino().to_le_bytes()].concat())
}

#[cfg(windows)]
fn identity(path: &Path, _: &fs::Metadata) -> Option<Vec<u8>> {
    let handle = winapi_util::Handle::from_path_any(path).ok()?;
    let info = winapi_util::file::information(&handle).ok()?;
    Some(
        [
            info.volume_serial_number().to_le_bytes().as_slice(),
            info.file_index().to_le_bytes().as_slice(),
        ]
        .concat(),
    )
}
