use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::{device, log};

const VERSION: &str = "2.748.1527";
const RELEASE: &str =
    "https://github.com/Roblox-DeployHistory-Updates/android-runner/releases/download/22294";
const BASE_APK: Apk = Apk {
    name: "com.roblox.client-22294.apk",
    sha256: "2badef75db6f27724ed2c667fa5d5a4ab91c40fa425826bb00c5bfbd41de4f17",
};
const X86_64_APK: Apk = Apk {
    name: "com.roblox.client-config.x86_64-22294.apk",
    sha256: "7e63861d8dff3963996660de7bd3f4c720e37fd91f60cd745cd297ac679a6161",
};

const DOWNLOAD_SHARE: f32 = 0.85;
const EXTRACT_ASSETS_SHARE: f32 = 0.9;

struct Apk {
    name: &'static str,
    sha256: &'static str,
}

pub fn copy_reporting(reader: &mut impl Read, writer: &mut impl Write, total: Option<u64>, progress: &dyn Fn(f32)) -> io::Result<u64> {
    let mut buffer = [0; 64 * 1024];
    let mut copied = 0u64;
    let mut reported = 0.0f32;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            progress(1.0);
            return Ok(copied);
        }
        writer.write_all(&buffer[..count])?;
        copied += count as u64;
        if let Some(total) = total.filter(|&total| total > 0) {
            let fraction = (copied as f32 / total as f32).min(1.0);
            if fraction - reported >= 0.005 {
                reported = fraction;
                progress(fraction);
            }
        }
    }
}

impl Apk {
    fn download(&self, agent: &ureq::Agent, directory: &Path, progress: &dyn Fn(f32)) -> Result<PathBuf> {
        log!("payload: downloading {}", self.name);
        let url = format!("{RELEASE}/{}", self.name);
        let mut response = agent.get(&url).call().with_context(|| format!("downloading {url}"))?;
        let path = directory.join(self.name);
        let total = response.body().content_length();
        copy_reporting(&mut response.body_mut().as_reader(), &mut File::create(&path)?, total, progress)
            .with_context(|| format!("saving {}", self.name))?;
        Ok(path)
    }

    fn open_verified(&self, path: &Path) -> Result<ZipArchive<File>> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        let digest: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        ensure!(digest == self.sha256, "SHA-256 mismatch for {}", self.name);
        file.rewind()?;
        ZipArchive::new(file).with_context(|| format!("opening {} as an APK", self.name))
    }
}

fn extract(
    apk: &Apk,
    path: &Path,
    destination: &Path,
    output_path: fn(&Path) -> Option<&Path>,
    progress: &dyn Fn(f32),
) -> Result<()> {
    let mut archive = apk.open_verified(path)?;
    let entries = archive.len().max(1);
    for index in 0..archive.len() {
        if index % 32 == 0 {
            progress(index as f32 / entries as f32);
        }
        let mut file = archive.by_index(index)?;
        if !file.is_file() {
            continue;
        }
        let name = file.enclosed_name().context("invalid path in APK")?;
        let Some(relative) = output_path(&name) else { continue };
        let output = destination.join(relative);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        io::copy(&mut file, &mut File::create(&output)?)
            .with_context(|| format!("extracting {}", relative.display()))?;
    }
    Ok(())
}

fn install(base: &Path, x86_64: &Path, destination: &Path, progress: &dyn Fn(f32)) -> Result<()> {
    log!("payload: extracting Roblox Android {VERSION}");
    extract(&BASE_APK, base, destination, |name| name.starts_with("assets").then_some(name), &|fraction| progress(fraction * EXTRACT_ASSETS_SHARE))?;
    extract(&X86_64_APK, x86_64, destination, |name| {
        let library = name.strip_prefix("lib/x86_64").ok()?;
        (library.components().count() == 1 && library.extension().is_some_and(|ext| ext == "so"))
            .then_some(library)
    }, &|fraction| progress(EXTRACT_ASSETS_SHARE + fraction * (1.0 - EXTRACT_ASSETS_SHARE)))?;
    ensure!(
        has_runtime_files(destination),
        "the Android payload is missing required runtime files"
    );
    fs::write(
        destination.join("roblox_payload.json"),
        serde_json::json!({"version_name": VERSION}).to_string(),
    )
    .context("writing the Android payload manifest")
}

fn has_runtime_files(directory: &Path) -> bool {
    directory.join("libroblox.so").is_file()
        && directory.join("assets/content").is_dir()
        && directory.join("assets/ExtraContent/places/Mobile.rbxl").is_file()
}

fn is_installed(directory: &Path) -> bool {
    has_runtime_files(directory)
        && fs::read_to_string(directory.join("roblox_payload.json"))
            .ok()
            .and_then(|contents| serde_json::from_str::<serde_json::Value>(&contents).ok())
            .is_some_and(|manifest| manifest["version_name"].as_str() == Some(VERSION))
}

struct StagingDirectory(PathBuf);

impl StagingDirectory {
    fn create(parent: &Path) -> io::Result<Self> {
        let mut attempt = 0;
        loop {
            let directory = parent.join(format!(".{VERSION}-{}-{attempt}", std::process::id()));
            match fs::create_dir(&directory) {
                Ok(()) => return Ok(Self(directory)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for StagingDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn lock_installation(parent: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".install.lock"))?;
    loop {
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(lock);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error).context("locking the Roblox Android installation");
        }
    }
}

pub fn prepare(status: impl Fn(&str), progress: impl Fn(f32)) -> Result<PathBuf> {
    prepare_managed(false, status, progress)
}

pub fn reinstall(status: impl Fn(&str), progress: impl Fn(f32)) -> Result<PathBuf> {
    prepare_managed(true, status, progress)
}

fn prepare_managed(force: bool, status: impl Fn(&str), progress: impl Fn(f32)) -> Result<PathBuf> {
    let parent = device::data_dir().join("payloads");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .build()
        .new_agent();
    prepare_in(&parent, force, |apk, directory, report| apk.download(&agent, directory, report), status, progress)
}

fn prepare_in(
    parent: &Path,
    force: bool,
    fetch: impl Fn(&Apk, &Path, &dyn Fn(f32)) -> Result<PathBuf>,
    status: impl Fn(&str),
    progress: impl Fn(f32),
) -> Result<PathBuf> {
    let destination = parent.join(VERSION);
    let library = destination.join("libroblox.so");
    if !force && is_installed(&destination) {
        return Ok(library);
    }
    fs::create_dir_all(parent)?;
    let _lock = lock_installation(parent)?;
    if !force && is_installed(&destination) {
        return Ok(library);
    }
    let staging = StagingDirectory::create(parent)
        .context("creating a temporary directory for Roblox Android")?;
    status("downloading Roblox Android assets (1 of 2)");
    let base = fetch(&BASE_APK, &staging.0, &|fraction| progress(fraction * DOWNLOAD_SHARE / 2.0)).context("downloading Roblox Android assets")?;
    status("downloading Roblox Android libraries (2 of 2)");
    let x86_64 = fetch(&X86_64_APK, &staging.0, &|fraction| progress((1.0 + fraction) * DOWNLOAD_SHARE / 2.0)).context("downloading Roblox Android libraries")?;
    status("verifying and unpacking Roblox Android");
    let extracted = staging.0.join("payload");
    install(&base, &x86_64, &extracted, &|fraction| progress(DOWNLOAD_SHARE + fraction * (1.0 - DOWNLOAD_SHARE)))?;
    let previous = staging.0.join("previous");
    let replacing = match fs::rename(&destination, &previous) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).context("moving the existing Roblox Android installation");
        }
    };
    if let Err(error) = fs::rename(&extracted, &destination) {
        if replacing && fs::rename(&previous, &destination).is_err() {
            let previous = previous.display().to_string();
            std::mem::forget(staging);
            bail!(
                "could not install Roblox Android at {} ({error}). The previous files are at {previous}",
                destination.display()
            );
        }
        return Err(error)
            .with_context(|| format!("installing Roblox Android at {}", destination.display()));
    }
    Ok(library)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinstall_downloads_a_replacement_before_touching_a_valid_installation() -> Result<()> {
        let temporary = StagingDirectory::create(&std::env::temp_dir())?;
        let destination = temporary.0.join(VERSION);
        fs::create_dir_all(destination.join("assets/content"))?;
        fs::create_dir_all(destination.join("assets/ExtraContent/places"))?;
        fs::write(destination.join("assets/ExtraContent/places/Mobile.rbxl"), "")?;
        fs::write(destination.join("libroblox.so"), "installed")?;
        fs::write(destination.join("roblox_payload.json"), serde_json::json!({"version_name": VERSION}).to_string())?;
        assert!(is_installed(&destination));

        let result = prepare_in(&temporary.0, true, |_, _, _| bail!("download attempted"), |_| {}, |_| {});
        assert!(format!("{:#}", result.unwrap_err()).contains("download attempted"));
        assert!(is_installed(&destination));
        assert_eq!(fs::read_to_string(destination.join("libroblox.so"))?, "installed");
        Ok(())
    }

    #[test]
    fn a_failed_download_keeps_the_previous_installation_and_cleans_staging() -> Result<()> {
        let temporary = StagingDirectory::create(&std::env::temp_dir())?;
        let destination = temporary.0.join(VERSION);
        fs::create_dir_all(&destination)?;
        fs::write(destination.join("libroblox.so"), "existing incomplete payload")?;

        let result = prepare_in(
            &temporary.0,
            false,
            |_, staging, _| {
                fs::write(staging.join("incomplete.apk"), "partial download")?;
                bail!("connection lost")
            },
            |_| {},
            |_| {},
        );

        assert!(format!("{:#}", result.unwrap_err()).contains("connection lost"));
        assert_eq!(
            fs::read_to_string(destination.join("libroblox.so"))?,
            "existing incomplete payload"
        );
        assert_eq!(fs::read_dir(&temporary.0)?.count(), 2);
        Ok(())
    }
}
