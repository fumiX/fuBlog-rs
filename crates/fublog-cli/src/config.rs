//! Where the blog is and how to authenticate.
//!
//! Sources, the first one that has a value wins:
//! 1. `--url` / environment variables `FUBLOG_URL`, `FUBLOG_TOKEN`
//! 2. `.fublog.toml` in the current directory or one of its parents (e.g. in the repository of the articles)
//! 3. `~/.config/fublog/config.toml` (or `$XDG_CONFIG_HOME/fublog/config.toml`)
//!
//! Config files may contain `url`, `token` or `token_command` (a shell command printing the token,
//! e.g. `pass show fublog/token`), so the token does not need to be stored in plain text.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

pub struct Config {
    pub url: String,
    pub token: String,
}

#[derive(Default)]
struct File {
    url: Option<String>,
    token: Option<String>,
    token_command: Option<String>,
}

fn config_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(mut dir) = std::env::current_dir() {
        loop {
            files.push(dir.join(".fublog.toml"));
            if !dir.pop() {
                break;
            }
        }
    }
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")));
    if let Some(home) = config_home {
        files.push(home.join("fublog").join("config.toml"));
    }
    files
}

fn read(path: &Path) -> anyhow::Result<Option<File>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("invalid TOML in {}", path.display()))?;
    let mut file = File::default();
    for (key, item) in doc.iter() {
        let value = item.as_str().map(str::to_string);
        let field = match key {
            "url" => &mut file.url,
            "token" => &mut file.token,
            "token_command" => &mut file.token_command,
            _ => bail!("{}: unknown setting `{key}` (allowed: url, token, token_command)", path.display()),
        };
        *field = Some(value.with_context(|| format!("{}: `{key}` must be a string", path.display()))?);
    }
    Ok(Some(file))
}

fn run_token_command(command: &str) -> anyhow::Result<String> {
    let output = std::process::Command::new("sh")
        .args(["-c", command])
        .stderr(std::process::Stdio::inherit())
        .output()
        .with_context(|| format!("cannot run token_command `{command}`"))?;
    if !output.status.success() {
        bail!("token_command `{command}` failed ({})", output.status);
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or_default().trim().to_string())
}

impl Config {
    pub fn load(url: Option<String>) -> anyhow::Result<Config> {
        let mut url = url.filter(|u| !u.is_empty());
        let mut token = std::env::var("FUBLOG_TOKEN").ok().filter(|t| !t.is_empty());
        let mut token_command = None;
        for path in config_files() {
            if url.is_some() && (token.is_some() || token_command.is_some()) {
                break;
            }
            let Some(file) = read(&path)? else { continue };
            url = url.or(file.url);
            if token.is_none() && token_command.is_none() {
                token = file.token;
                token_command = file.token_command;
            }
        }
        let url = url.context(
            "the blog's URL is not configured: use --url, FUBLOG_URL or `url = \"https://…\"` in .fublog.toml",
        )?;
        let token = match (token, token_command) {
            (Some(token), _) => token,
            (None, Some(command)) => run_token_command(&command)?,
            (None, None) => bail!(
                "no access token: create one on {}/profile/tokens and set FUBLOG_TOKEN, or `token_command` in \
                 ~/.config/fublog/config.toml",
                url.trim_end_matches('/')
            ),
        };
        if token.is_empty() {
            bail!("the access token is empty");
        }
        Ok(Config { url: url.trim_end_matches('/').to_string(), token })
    }
}
