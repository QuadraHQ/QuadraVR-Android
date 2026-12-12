use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::{device, log};

const SESSION_COOKIE: &str = ".ROBLOSECURITY";
const ROBLOX_DOMAIN: &str = "roblox.com";
const AUTHENTICATED_USER_URL: &str = "https://users.roblox.com/v1/users/authenticated";
const COOKIES_FILE_OVERRIDE: &str = "QUADRAHQ_VR_COOKIES_FILE";

pub struct Account {
    pub cookie_header: String,
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
}

static ACCOUNT: OnceLock<Option<Account>> = OnceLock::new();

fn quadra_prefix_users() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("quadra/prefix/root/Users")
}

fn quadra_cookie_files() -> Vec<PathBuf> {
    if let Some(file) = std::env::var_os(COOKIES_FILE_OVERRIDE) {
        return vec![PathBuf::from(file)];
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(quadra_prefix_users())
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|user| std::fs::read_dir(user.path().join("Library/Cookies")).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("com.roblox.") && n.ends_with(".cookies.tsv"))
        })
        .collect();
    files.sort();
    files
}

fn cookie_header(file: &Path) -> Option<String> {
    let contents = std::fs::read_to_string(file).ok()?;
    let cookies: Vec<String> = contents
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let (name, value, domain) = (*fields.first()?, *fields.get(1)?, *fields.get(2)?);
            (domain.trim_start_matches('.').ends_with(ROBLOX_DOMAIN) && !name.is_empty()).then(|| format!("{name}={value}"))
        })
        .collect();
    cookies.iter().any(|c| c.starts_with(&format!("{SESSION_COOKIE}="))).then(|| cookies.join("; "))
}

fn authenticated_user(cookie_header: &str) -> Result<(i64, String, String)> {
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().new_agent();
    let mut response = agent.get(AUTHENTICATED_USER_URL).header("Cookie", cookie_header).header("User-Agent", device::user_agent()).call()?;
    if response.status() != 200 {
        bail!("Roblox answered {} for the saved sign-in", response.status());
    }
    let user: serde_json::Value = serde_json::from_str(&response.body_mut().read_to_string()?)?;
    let id = user.get("id").and_then(|v| v.as_i64()).context("no user id in Roblox's answer")?;
    let text = |key: &str| user.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok((id, text("name"), text("displayName")))
}

fn load() -> Option<Account> {
    let Some(cookie_header) = quadra_cookie_files().iter().find_map(|file| cookie_header(file)) else {
        log!("account: no saved Quadra sign-in found; starting signed out");
        return None;
    };
    match authenticated_user(&cookie_header) {
        Ok((user_id, username, display_name)) => {
            log!("account: signed in as {username} ({user_id}) from Quadra's saved sign-in");
            Some(Account { cookie_header, user_id, username, display_name })
        }
        Err(error) => {
            log!("account: Quadra's saved sign-in did not work ({error}); starting signed out");
            None
        }
    }
}

pub fn get() -> Option<&'static Account> {
    ACCOUNT.get_or_init(load).as_ref()
}
