use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

pub const SESSION_COOKIE: &str = ".ROBLOSECURITY";
const SIGN_IN_COOKIES: &[&str] = &[SESSION_COOKIE, "rbxas"];
const STORED_DOMAIN: &str = "roblox.com";
const STORED_PATH: &str = "/";
const SECURE: &str = "1";
const NEW_COOKIE_LIFETIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);
const BACKUP_SUFFIX: &str = ".quadrahq-vr-backup";

static PUSHED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

fn expires_now(attributes: &str) -> bool {
    attributes.split(';').any(|attribute| {
        let attribute = attribute.trim().to_ascii_lowercase();
        attribute == "max-age=0" || attribute.starts_with("max-age=-")
    })
}

pub fn observe_set_cookie(set_cookie: &str) {
    let (pair, attributes) = set_cookie.split_once(';').unwrap_or((set_cookie, ""));
    let Some((name, value)) = pair.trim().split_once('=') else { return };
    let mut pushed = PUSHED.lock().unwrap_or_else(|e| e.into_inner());
    pushed.retain(|(n, _)| n != name);
    if !value.is_empty() && !expires_now(attributes) {
        pushed.push((name.to_string(), value.to_string()));
    }
}

pub fn with_pushed(mut cookies: Vec<(String, String)>) -> Vec<(String, String)> {
    for (name, value) in PUSHED.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cookies.retain(|(n, _)| n != name);
        cookies.push((name.clone(), value.clone()));
    }
    cookies
}

pub fn parse_header(header: &str) -> Vec<(String, String)> {
    header
        .split(';')
        .filter_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (!name.is_empty()).then(|| (name.to_string(), value.to_string()))
        })
        .collect()
}

fn expiry() -> String {
    (SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default() + NEW_COOKIE_LIFETIME).as_secs().to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    SignedIn,
    SignedOut,
}

pub fn merge(file: &str, engine: &[(String, String)], change: Change) -> String {
    let engine_value = |name: &str| engine.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let signed_in = change == Change::SignedIn;
    let mut kept_session = false;
    let mut lines: Vec<String> = file
        .lines()
        .filter_map(|line| {
            let mut fields: Vec<String> = line.split('\t').map(str::to_string).collect();
            let name = fields.first()?.clone();
            if name == SESSION_COOKIE && !signed_in {
                return None;
            }
            if let (true, Some(value), Some(stored)) = (SIGN_IN_COOKIES.contains(&name.as_str()), engine_value(&name), fields.get_mut(1)) {
                *stored = value.to_string();
            }
            kept_session |= name == SESSION_COOKIE;
            Some(fields.join("\t"))
        })
        .collect();
    if let Some(value) = engine_value(SESSION_COOKIE).filter(|_| !kept_session) {
        lines.push([SESSION_COOKIE, value, STORED_DOMAIN, STORED_PATH, SECURE, &expiry()].join("\t"));
    }
    let mut merged = lines.join("\n");
    if !merged.is_empty() && (file.ends_with('\n') || file.is_empty()) {
        merged.push('\n');
    }
    merged
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(BACKUP_SUFFIX);
    PathBuf::from(name)
}

pub fn save(file: &Path, engine: &[(String, String)], change: Change) -> Result<bool> {
    let current = std::fs::read_to_string(file).unwrap_or_default();
    let merged = merge(&current, engine, change);
    if merged == current {
        return Ok(false);
    }
    let backup = backup_path(file);
    if file.exists() && !backup.exists() {
        std::fs::copy(file, &backup).with_context(|| format!("could not back up {}", file.display()))?;
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staging = file.with_extension("tsv.quadrahq-vr-new");
    std::fs::write(&staging, &merged).with_context(|| format!("could not write {}", staging.display()))?;
    std::fs::rename(&staging, file).with_context(|| format!("could not replace {}", file.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORED: &str = "GuestData\tUserID=-1\troblox.com\t/\t0\t2658720764\n.ROBLOSECURITY\told\troblox.com\t/\t1\t1831599792\nrbxas\tx\troblox.com\t/\t1\t1831599792\n";

    #[test]
    fn replaces_the_session_and_keeps_everything_else() {
        let merged = merge(STORED, &parse_header(".ROBLOSECURITY=new; rbxas=y; Unrelated=1"), Change::SignedIn);
        assert_eq!(merged, STORED.replace("\told\t", "\tnew\t").replace("\tx\t", "\ty\t"));
    }

    #[test]
    fn tracking_cookies_are_never_rewritten() {
        assert_eq!(merge(STORED, &parse_header(".ROBLOSECURITY=old; rbxas=x; GuestData=UserID=-2"), Change::SignedIn), STORED);
    }

    #[test]
    fn unchanged_sessions_produce_identical_files() {
        assert_eq!(merge(STORED, &parse_header(".ROBLOSECURITY=old; rbxas=x"), Change::SignedIn), STORED);
    }

    #[test]
    fn signing_out_removes_only_the_session_line() {
        let merged = merge(STORED, &parse_header("rbxas=x"), Change::SignedOut);
        assert!(!merged.contains(SESSION_COOKIE));
        assert!(merged.contains("GuestData") && merged.contains("rbxas"));
    }

    #[test]
    fn a_sign_in_without_a_session_cookie_never_removes_the_saved_one() {
        assert_eq!(merge(STORED, &parse_header("rbxas=x"), Change::SignedIn), STORED);
    }

    #[test]
    fn pushed_set_cookie_headers_override_and_clear() {
        observe_set_cookie(".ROBLOSECURITY=pushed; domain=.roblox.com; path=/; secure; HttpOnly");
        let cookies = with_pushed(parse_header(".ROBLOSECURITY=stale; rbxas=x"));
        assert!(cookies.contains(&(SESSION_COOKIE.to_string(), "pushed".to_string())));
        observe_set_cookie(".ROBLOSECURITY=; max-age=0");
        assert!(!with_pushed(Vec::new()).iter().any(|(n, _)| n == SESSION_COOKIE));
    }

    #[test]
    fn signing_in_fresh_adds_a_session_line() {
        let merged = merge("", &parse_header(".ROBLOSECURITY=new"), Change::SignedIn);
        let fields: Vec<&str> = merged.trim_end().split('\t').collect();
        assert_eq!(&fields[..5], &[SESSION_COOKIE, "new", "roblox.com", "/", "1"]);
    }
}
