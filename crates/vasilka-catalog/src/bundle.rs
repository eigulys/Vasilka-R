//! Fixed, redistributable CLAP assets. No network activity except explicit repair.
use crate::{Result, invalid};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    time::Duration,
};

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    sha256: String,
}
#[derive(Deserialize)]
struct Manifest {
    revision: String,
    files: [Asset; 6],
    runtime: Asset,
    wheel: Asset,
    wheel_url: String,
}
static ASSETS: LazyLock<Manifest> = LazyLock::new(|| {
    serde_json::from_str(include_str!("clap-assets.json")).expect("embedded CLAP manifest")
});
pub const FOLDER: &str = "models/clap-htsat-unfused";

pub fn root() -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .parent()
        .ok_or_else(|| invalid("missing executable directory"))?
        .to_owned())
}
pub fn model_size(folder: &Path) -> u64 {
    ASSETS
        .files
        .iter()
        .filter_map(|f| fs::metadata(folder.join(&f.name)).ok())
        .map(|m| m.len())
        .sum()
}

impl Asset {
    fn check(&self, path: &Path) -> Result<()> {
        let mut file = File::open(path).map_err(|e| invalid(format!("{} · {e}", self.name)))?;
        if file.metadata()?.len() != self.size {
            return Err(invalid(format!("{} · wrong file size", self.name)));
        }
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        if format!("{:x}", hash.finalize()) != self.sha256 {
            return Err(invalid(format!("{} · SHA-256 mismatch", self.name)));
        }
        Ok(())
    }
}

pub(crate) fn fingerprint(folder: &Path, pinned: bool) -> Result<String> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    for asset in &ASSETS.files {
        let path = folder.join(&asset.name);
        let mut file = File::open(&path).map_err(|e| invalid(format!("{} · {e}", asset.name)))?;
        digest.update(asset.name.as_bytes());
        digest.update(file.metadata()?.len().to_le_bytes());
        let mut hash = Sha256::new();
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
            if pinned {
                hash.update(&buffer[..count]);
            }
        }
        if pinned && format!("{:x}", hash.finalize()) != asset.sha256 {
            return Err(invalid(format!("{} · SHA-256 mismatch", asset.name)));
        }
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub(crate) fn check_runtime(runtime: &Path) -> Result<()> {
    if cfg!(windows) && runtime == root()?.join("runtime/onnxruntime.dll") {
        ASSETS.runtime.check(runtime)?;
    }
    Ok(())
}

fn tool(name: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join("System32")
                .join(format!("{name}.exe")),
        );
        cmd.creation_flags(0x08000000);
        cmd
    }
    #[cfg(not(windows))]
    Command::new(name)
}

type Progress<'a> = dyn Fn(&str, u64, u64) -> bool + 'a;

fn download(
    asset: &Asset,
    url: &str,
    dest: &Path,
    offset: u64,
    total: u64,
    progress: &Progress<'_>,
) -> Result<()> {
    if asset.check(dest).is_ok() {
        return Ok(());
    }
    if dest.metadata().is_ok_and(|m| m.len() >= asset.size) {
        fs::remove_file(dest)?;
    }
    fs::create_dir_all(dest.parent().unwrap())?;
    for attempt in 0..2 {
        let resumed = dest.metadata().is_ok_and(|m| m.len() > 0);
        let mut cmd = tool("curl");
        cmd.args([
            "--disable",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--speed-limit",
            "1024",
            "--speed-time",
            "45",
            "--max-filesize",
            &asset.size.to_string(),
        ]);
        if resumed {
            cmd.args(["--continue-at", "-"]);
        }
        let mut child = cmd
            .arg("--output")
            .arg(dest)
            .arg(url)
            .stdin(Stdio::null())
            .spawn()?;
        let status = loop {
            let bytes = dest.metadata().map_or(0, |m| m.len());
            if !progress(&asset.name, offset + bytes, total) || bytes > asset.size {
                let _ = child.kill();
                let _ = child.wait();
                return Err(invalid("Download stopped"));
            }
            if let Some(s) = child.try_wait()? {
                break s;
            }
            std::thread::sleep(Duration::from_millis(150));
        };
        if !status.success() && !(resumed && matches!(status.code(), Some(33 | 36))) {
            return Err(invalid(format!(
                "{} · download interrupted ({status}). Retry to resume.",
                asset.name
            )));
        }
        if status.success() && asset.check(dest).is_ok() {
            return Ok(());
        }
        if dest.exists() {
            fs::remove_file(dest)?;
        }
        if !resumed || attempt == 1 {
            break;
        }
    }
    Err(invalid(format!(
        "{} · SHA-256 mismatch. File rejected.",
        asset.name
    )))
}

/// Reuse verified files. A bad or interrupted download cannot replace an active model.
pub fn repair(
    base: &Path,
    progress: &Progress<'_>,
    validate: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let live = base.join(FOLDER);
    let work = base
        .join("models")
        .join(format!(".repair-{}", ASSETS.revision));
    fs::create_dir_all(work.join("onnx"))?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(work.join("repair.lock"))?;
    lock.try_lock()
        .map_err(|_| invalid("Another repair is running"))?;
    let runtime = base.join("runtime/onnxruntime.dll");
    let need_runtime = cfg!(windows) && ASSETS.runtime.check(&runtime).is_err();
    let mut total = ASSETS.files.iter().map(|f| f.size).sum::<u64>();
    if need_runtime {
        total += ASSETS.wheel.size;
    }
    let mut done = 0;
    let mut changes = Vec::new();
    for file in &ASSETS.files {
        let path = live.join(&file.name);
        let staged = work.join(&file.name);
        if file.check(&path).is_ok() {
            if file.check(&staged).is_err() {
                fs::copy(&path, &staged)?;
            }
        } else {
            let url = format!(
                "https://huggingface.co/Xenova/clap-htsat-unfused/resolve/{}/{}",
                ASSETS.revision, file.name
            );
            download(file, &url, &staged, done, total, progress)?;
            changes.push((staged, path));
        }
        done += file.size;
        if !progress(&file.name, done, total) {
            return Err(invalid("Repair stopped"));
        }
    }
    if need_runtime {
        let wheel = work.join(&ASSETS.wheel.name);
        download(
            &ASSETS.wheel,
            &ASSETS.wheel_url,
            &wheel,
            done,
            total,
            progress,
        )?;
        let status = tool("tar")
            .arg("-xf")
            .arg(&wheel)
            .arg("-C")
            .arg(&work)
            .arg("onnxruntime/capi/onnxruntime.dll")
            .status()?;
        if !status.success() {
            return Err(invalid("Could not extract ONNX Runtime"));
        }
        let dll = work.join("onnxruntime/capi/onnxruntime.dll");
        ASSETS.runtime.check(&dll)?;
        fs::create_dir_all(runtime.parent().unwrap())?;
        fs::rename(dll, runtime)?;
        let _ = fs::remove_file(wheel);
    }
    if !progress("Validating CLAP", total, total) {
        return Err(invalid("Repair stopped"));
    }
    fingerprint(&work, true)?;
    validate(&work)?;
    fs::create_dir_all(live.join("onnx"))?;
    for (src, dst) in changes {
        fs::rename(src, dst)?;
    }
    for asset in &ASSETS.files {
        let _ = fs::remove_file(work.join(&asset.name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_same_size_damage() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test");
        let a = Asset {
            name: "test".into(),
            size: 3,
            sha256: format!("{:x}", Sha256::digest(b"abc")),
        };
        fs::write(&p, b"abc").unwrap();
        a.check(&p).unwrap();
        fs::write(&p, b"abd").unwrap();
        assert!(a.check(&p).is_err());
        assert_eq!(
            ASSETS.files.iter().map(|f| f.size).sum::<u64>(),
            621_153_591
        );
    }
}
