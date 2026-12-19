use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::log;
use crate::splash::Splash;

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/QuadraHQ/QuadraVR-Android/releases/latest";
const BINARY_ASSET: &str = "quadrahq-vr-x86_64-linux";
const CHECKSUM_ASSET: &str = "quadrahq-vr-x86_64-linux.sha256";
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const SKIP_VARIABLE: &str = "QUADRAHQ_VR_NO_UPDATE";
const UPDATED_VARIABLE: &str = "QUADRAHQ_VR_UPDATED";

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
pub struct Version(Vec<u64>);

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let numbers: Option<Vec<u64>> = text.trim().trim_start_matches('v').split('.').map(|part| part.parse().ok()).collect();
        numbers.filter(|numbers| !numbers.is_empty()).map(Version)
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is numeric")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u64::to_string).collect();
        write!(formatter, "{}", parts.join("."))
    }
}

pub struct Release {
    pub version: Version,
    binary_url: String,
    checksum_url: String,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(format!("quadrahq-vr/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

fn asset_url(release: &serde_json::Value, name: &str) -> Option<String> {
    release["assets"]
        .as_array()?
        .iter()
        .find(|asset| asset["name"].as_str() == Some(name))
        .and_then(|asset| asset["browser_download_url"].as_str())
        .map(str::to_string)
}

fn parse_release(body: &str) -> Result<Release> {
    let release: serde_json::Value = serde_json::from_str(body).context("the release answer is not JSON")?;
    let tag = release["tag_name"].as_str().context("the release has no tag")?;
    let version = Version::parse(tag).with_context(|| format!("the release tag {tag} is not a version"))?;
    Ok(Release {
        version,
        binary_url: asset_url(&release, BINARY_ASSET).with_context(|| format!("the release has no {BINARY_ASSET}"))?,
        checksum_url: asset_url(&release, CHECKSUM_ASSET).with_context(|| format!("the release has no {CHECKSUM_ASSET}"))?,
    })
}

pub fn latest() -> Result<Release> {
    let response = match agent(CHECK_TIMEOUT).get(LATEST_RELEASE_URL).header("Accept", "application/vnd.github+json").call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => bail!("no release has been published yet"),
        Err(error) => return Err(error).context("could not reach GitHub"),
    };
    let body = response.into_body().read_to_string()?;
    parse_release(&body)
}

pub fn newer() -> Result<Option<Release>> {
    Ok(Some(latest()?).filter(|release| release.version > Version::current()))
}

fn expected_digest(checksum: &str) -> Result<String> {
    let digest = checksum.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    ensure!(digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()), "the checksum file is not a SHA-256 digest");
    Ok(digest)
}

fn digest_of(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn copy_reporting(reader: &mut impl Read, writer: &mut impl Write, total: Option<u64>, progress: &dyn Fn(f32)) -> io::Result<u64> {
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

struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn install(release: &Release, progress: &dyn Fn(f32)) -> Result<()> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let staged = Staged(executable.with_extension("update"));
    let agent = agent(DOWNLOAD_TIMEOUT);
    let checksum = agent.get(&release.checksum_url).call()?.body_mut().read_to_string()?;
    let expected = expected_digest(&checksum)?;
    let mut response = agent.get(&release.binary_url).call().context("downloading the update")?;
    let mut file = File::create(&staged.0).with_context(|| format!("cannot write next to {}", executable.display()))?;
    let total = response.body().content_length();
    copy_reporting(&mut response.body_mut().as_reader(), &mut file, total, progress).context("saving the update")?;
    drop(file);
    ensure!(digest_of(&staged.0)? == expected, "the downloaded update does not match its SHA-256");
    fs::set_permissions(&staged.0, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged.0, &executable).context("replacing the running program")?;
    Ok(())
}

pub fn apply(release: &Release, progress: &dyn Fn(f32)) -> Result<()> {
    log!("update: installing {}", release.version);
    install(release, progress)
}

pub fn run_command(check_only: bool) -> Result<()> {
    let current = Version::current();
    let Some(release) = newer()? else {
        println!("quadrahq-vr {current} is the latest version");
        return Ok(());
    };
    println!("quadrahq-vr {} is available (you have {current})", release.version);
    if check_only {
        return Ok(());
    }
    apply(&release, &|_| {})?;
    println!("updated to quadrahq-vr {}", release.version);
    Ok(())
}

fn disabled() -> bool {
    std::env::var_os(SKIP_VARIABLE).is_some() || std::env::var_os(UPDATED_VARIABLE).is_some()
}

pub fn at_launch(splash: &Splash) -> bool {
    if disabled() {
        return false;
    }
    splash.set_status("checking for updates");
    let release = match newer() {
        Ok(Some(release)) => release,
        Ok(None) => {
            log!("update: {} is the latest version", Version::current());
            return false;
        }
        Err(error) => {
            log!("update: check failed ({error:#})");
            return false;
        }
    };
    splash.set_status(&format!("updating to {}", release.version));
    match apply(&release, &|fraction| splash.set_progress(fraction)) {
        Ok(()) => true,
        Err(error) => {
            log!("update: could not install {} ({error:#})", release.version);
            false
        }
    }
}

pub fn restart() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(UPDATED_VARIABLE, "1")
        .exec();
    bail!("could not restart after updating: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_versions_numerically() {
        let parse = |text| Version::parse(text).unwrap();
        assert!(parse("v0.10.0") > parse("0.9.9"));
        assert!(parse("1.0") > parse("0.99.99"));
        assert_eq!(parse("v0.1.0"), parse("0.1.0"));
        assert!(Version::parse("nightly").is_none());
        assert!(Version::parse("v1.x").is_none());
        assert_eq!(parse("v1.2.3").to_string(), "1.2.3");
    }

    #[test]
    fn finds_the_assets_of_a_release() {
        let body = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [
                {"name": CHECKSUM_ASSET, "browser_download_url": "https://example.test/sum"},
                {"name": BINARY_ASSET, "browser_download_url": "https://example.test/bin"},
            ],
        })
        .to_string();
        let release = parse_release(&body).unwrap();
        assert_eq!(release.version, Version::parse("0.2.0").unwrap());
        assert_eq!(release.binary_url, "https://example.test/bin");
        assert_eq!(release.checksum_url, "https://example.test/sum");
        assert!(parse_release(r#"{"tag_name":"v0.2.0","assets":[]}"#).is_err());
    }

    #[test]
    fn reads_checksum_files() {
        let digest = "a".repeat(64);
        assert_eq!(expected_digest(&format!("{digest}  quadrahq-vr-x86_64-linux\n")).unwrap(), digest);
        assert!(expected_digest("not a digest").is_err());
    }
}
