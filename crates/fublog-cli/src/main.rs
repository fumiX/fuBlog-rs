//! `fublog-cli`: write posts of a fuBlog as local markdown files.
//!
//! A post is a markdown file with TOML front matter (see [`article`]); images next to it are
//! referenced by relative paths and uploaded on `push`. See `fublog-cli --help`.

mod article;
mod client;
mod config;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};

use crate::{
    article::{Article, ImageRef, image_refs, is_local_path, replace_refs},
    client::{Attachment, Client, Post, PostRequest, Warnings},
    config::Config,
};

/// Write posts of a fuBlog as local markdown files: push drafts, publish, pull existing posts.
///
/// Configuration: FUBLOG_URL / FUBLOG_TOKEN, or `url`, `token` or `token_command` in `.fublog.toml`
/// (current directory or a parent) or `~/.config/fublog/config.toml`.
/// Access tokens are created on <blog>/profile/tokens.
#[derive(Parser)]
#[command(version, max_term_width = 100)]
struct Cli {
    /// URL of the blog, e.g. https://blog.example.com
    #[arg(long, env = "FUBLOG_URL", global = true)]
    url: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Upload new images and save the post (as draft unless the front matter says `draft = false`).
    /// A new post's id is written into the front matter.
    Push {
        file: PathBuf,
        /// Overwrite the post even if it was changed on the blog since the last push/pull
        #[arg(long)]
        force: bool,
    },
    /// Like push, but publishes the post (sets `draft = false`)
    Publish {
        file: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Check a post without saving: front matter, local images, diagrams (rendered by the blog)
    Check { file: PathBuf },
    /// Download a post into a directory: `index.md` and its attachments
    Pull {
        id: i64,
        /// Target directory (default: post-<id>)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Overwrite existing local files
        #[arg(long)]
        force: bool,
    },
    /// List the posts visible to you, newest first (including your drafts)
    List {
        #[arg(long, default_value_t = 1)]
        page: i64,
        #[arg(long, default_value_t = 20)]
        per_page: i64,
    },
    /// Show existing tags (most used first), or tags matching a search term
    Tags { query: Option<String> },
    /// Generate an image with the blog's AI provider and save it locally
    Image {
        prompt: String,
        /// File to write, e.g. keyvisual.png (the extension is adjusted to the image type)
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Show the user of the access token and their permissions
    Whoami,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let client = Client::new(Config::load(cli.url)?)?;
    match cli.command {
        Command::Push { file, force } => push(&client, &file, false, force)?,
        Command::Publish { file, force } => push(&client, &file, true, force)?,
        Command::Check { file } => return check(&client, &file),
        Command::Pull { id, dir, force } => pull(&client, id, dir, force)?,
        Command::List { page, per_page } => list(&client, page, per_page)?,
        Command::Tags { query } => {
            for tag in client.tags(query.as_deref())? {
                println!("{} ({})", tag.name, tag.count);
            }
        }
        Command::Image { prompt, output, force } => image(&client, &prompt, &output, force)?,
        Command::Whoami => {
            let me = client.me()?;
            println!("{} ({}) on {}", me.username, me.full_name.unwrap_or_default(), client.base_url());
            println!("permissions: {}", me.permissions);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn kb(bytes: i64) -> i64 {
    (bytes + 1023) / 1024
}

fn sha256(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(data))
}

/// A local image of the article.
struct LocalImage<'a> {
    reference: &'a ImageRef,
    path: PathBuf,
    data: Vec<u8>,
    sha256: String,
}

fn local_images<'a>(article: &Article, refs: &'a [ImageRef]) -> anyhow::Result<Vec<LocalImage<'a>>> {
    let mut images = Vec::new();
    let mut missing = Vec::new();
    for reference in refs.iter().filter(|r| is_local_path(&r.url)) {
        let path = article.dir().join(&reference.url);
        match std::fs::read(&path) {
            Ok(data) => images.push(LocalImage { reference, sha256: sha256(&data), path, data }),
            Err(_) => missing.push(reference.url.clone()),
        }
    }
    if !missing.is_empty() {
        bail!("{}: image files not found: {}", article.path.display(), missing.join(", "));
    }
    Ok(images)
}

fn print_warnings(warnings: &Warnings, ignore_files: &[String]) -> bool {
    let mut any = false;
    for d in &warnings.diagram_errors {
        eprintln!("warning: diagram {} ({}) failed: {}", d.index + 1, d.kind, d.message);
        any = true;
    }
    for f in warnings.unknown_files.iter().filter(|f| !ignore_files.contains(f)) {
        eprintln!("warning: no file with hash {f} on the blog (image will be broken)");
        any = true;
    }
    any
}

fn push(client: &Client, file: &Path, publish: bool, force: bool) -> anyhow::Result<()> {
    let mut article = Article::load(file)?;
    if publish {
        article.set_draft(false);
    }
    let (title, description, tags, draft, id) =
        (article.title()?, article.description()?, article.tags()?, article.draft()?, article.id()?);

    if let Some(id) = id
        && !force
    {
        let Some(current) = client.get(id)? else {
            bail!(
                "post #{id} does not exist on the blog (or you may not see it); remove `id` and `synced_at` from the \
                 front matter to create it as a new post"
            );
        };
        if article.synced_at()?.as_deref() != Some(current.summary.version()) {
            bail!(
                "post #{id} was changed on the blog since the last push/pull (at {}). Use `fublog-cli pull {id} --force` \
                 to get the blog's version, or push with --force to overwrite it",
                current.summary.version()
            );
        }
    }

    let refs = image_refs(&article.body);
    let images = local_images(&article, &refs)?;
    let mut checked: HashMap<&str, bool> = HashMap::new();
    let mut attachments: Vec<Attachment> = Vec::new();
    for image in &images {
        if !checked.contains_key(image.sha256.as_str()) {
            if !client.file_exists(&image.sha256)? {
                let info = client
                    .upload(image.data.clone())
                    .with_context(|| format!("upload of {} failed", image.path.display()))?;
                println!("uploaded {} ({}, {} KB)", image.reference.url, info.mime_type, kb(info.size));
            }
            checked.insert(&image.sha256, true);
        }
        if !attachments.iter().any(|a| a.sha256 == image.sha256) {
            let filename = image.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            attachments.push(Attachment { sha256: image.sha256.clone(), filename });
        }
    }
    let replacements: Vec<(&ImageRef, String)> = images.iter().map(|i| (i.reference, i.sha256.clone())).collect();
    let markdown = replace_refs(&article.body, &replacements);

    let request = PostRequest {
        title: &title,
        description: &description,
        markdown: &markdown,
        draft,
        tags: &tags,
        attachments: &attachments,
    };
    let post = client.save(id, &request)?;
    article.set_synced(post.summary.id, post.summary.version());
    article.save()?;

    let state = if post.summary.draft { "draft" } else { "published" };
    let action = if id.is_none() { "created" } else { "updated" };
    println!("#{} {action} ({state}): {}", post.summary.id, post.summary.url);
    if !post.summary.draft {
        println!("share image: {}", post.summary.og_image_url);
    }
    print_warnings(&post.warnings, &[]);
    Ok(())
}

fn check(client: &Client, file: &Path) -> anyhow::Result<ExitCode> {
    let article = Article::load(file)?;
    let (title, _, tags, draft, id) =
        (article.title()?, article.description()?, article.tags()?, article.draft()?, article.id()?);
    let refs = image_refs(&article.body);
    let images = local_images(&article, &refs)?;
    let replacements: Vec<(&ImageRef, String)> = images.iter().map(|i| (i.reference, i.sha256.clone())).collect();
    let markdown = replace_refs(&article.body, &replacements);
    // local images are not uploaded yet, the blog does not know them
    let local: Vec<String> = images.iter().map(|i| i.sha256.clone()).collect();
    let warnings = client.render(&markdown)?;
    let has_warnings = print_warnings(&warnings, &local);

    let id = id.map(|id| format!("#{id}")).unwrap_or_else(|| "new post".into());
    let state = if draft { "draft" } else { "published" };
    println!("{id} ({state}): {title:?}, {} tags, {} local images", tags.len(), images.len());
    if has_warnings {
        println!("check found problems");
        Ok(ExitCode::FAILURE)
    } else {
        println!("ok");
        Ok(ExitCode::SUCCESS)
    }
}

fn write_new(path: &Path, data: &[u8], force: bool) -> anyhow::Result<()> {
    if !force && path.exists() {
        if std::fs::read(path).is_ok_and(|existing| existing == data) {
            return Ok(());
        }
        bail!("{} exists already (use --force to overwrite)", path.display());
    }
    std::fs::write(path, data).with_context(|| format!("cannot write {}", path.display()))
}

/// A file name for an attachment that is unique among the given names.
fn unique_name(filename: &str, sha256: &str, taken: &[String]) -> String {
    let name = Path::new(filename).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if name.is_empty() || name.starts_with('.') { format!("{}.bin", &sha256[..10]) } else { name };
    if taken.contains(&name) { format!("{}-{name}", &sha256[..10]) } else { name }
}

fn pull(client: &Client, id: i64, dir: Option<PathBuf>, force: bool) -> anyhow::Result<()> {
    let post: Post = client.get(id)?.with_context(|| format!("post #{id} not found"))?;
    let dir = dir.unwrap_or_else(|| PathBuf::from(format!("post-{id}")));
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join("index.md");
    if path.exists() && !force {
        bail!("{} exists already (use --force to overwrite)", path.display());
    }

    let mut names: Vec<String> = Vec::new();
    let mut by_hash: Vec<(&str, String)> = Vec::new();
    for a in &post.attachments {
        let name = unique_name(&a.filename, &a.sha256, &names);
        write_new(&dir.join(&name), &client.download(&a.sha256)?, force)?;
        names.push(name.clone());
        by_hash.push((&a.sha256, name));
    }
    // references to attachments (by hash or hash prefix) become relative file names
    let refs = image_refs(&post.markdown);
    let replacements: Vec<(&ImageRef, String)> = refs
        .iter()
        .filter(|r| !is_local_path(&r.url) && r.url.len() >= 10)
        .filter_map(|r| by_hash.iter().find(|(sha, _)| sha.starts_with(&r.url)).map(|(_, name)| (r, name.clone())))
        .collect();
    let body = replace_refs(&post.markdown, &replacements);

    let mut article = Article::new(
        path.clone(),
        &post.summary.title,
        &post.description,
        &post.summary.tags,
        post.summary.draft,
        body,
    );
    article.set_synced(id, post.summary.version());
    article.save()?;
    println!("#{id} → {} ({} attachments)", path.display(), post.attachments.len());
    Ok(())
}

fn list(client: &Client, page: i64, per_page: i64) -> anyhow::Result<()> {
    let list = client.list(page, per_page)?;
    for p in &list.posts {
        let date = p.created_at.get(..10).unwrap_or(&p.created_at);
        let state = if p.draft { "draft " } else { "      " };
        let tags = if p.tags.is_empty() { String::new() } else { format!("  [{}]", p.tags.join(", ")) };
        println!("#{:<5} {state} {date}  {}{tags}", p.id, p.title);
    }
    let pages = (list.total + per_page - 1) / per_page.max(1);
    if pages > 1 {
        println!("page {page} of {pages} ({} posts)", list.total);
    }
    Ok(())
}

fn image(client: &Client, prompt: &str, output: &Path, force: bool) -> anyhow::Result<()> {
    eprintln!("generating image (this can take a minute)…");
    let info = client.generate_image(prompt)?;
    let extension = match info.mime_type.as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "img",
    };
    let output = output.with_extension(extension);
    write_new(&output, &client.download(&info.sha256)?, force)?;
    println!("{} ({}, {} KB)", output.display(), info.mime_type, kb(info.size));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names() {
        let sha = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
        assert_eq!(unique_name("bild.png", sha, &[]), "bild.png");
        assert_eq!(unique_name("bild.png", sha, &["bild.png".into()]), "abcdefghij-bild.png");
        assert_eq!(unique_name("../../etc/passwd", sha, &[]), "passwd", "only the file name is used");
        assert_eq!(unique_name("", sha, &[]), "abcdefghij.bin");
        assert_eq!(unique_name("..", sha, &[]), "abcdefghij.bin");
    }

    #[test]
    fn hashes_like_the_blog() {
        // the blog stores files under the base64url encoded SHA-256 without padding (43 characters)
        assert_eq!(sha256(b""), "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU");
    }
}
