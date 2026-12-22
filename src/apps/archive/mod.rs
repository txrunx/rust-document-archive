//! An archive for papers: upload or scan them, and find them again by any word inside.

mod pages;
mod read;
mod search;
#[cfg(test)]
mod tests;

pub use pages::MENU;
pub use read::{read_new, Engine};

use crate::auth::{Role, User};
use crate::date::Date;
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::input::{required, text};
use crate::{now_ms, App};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const DOCS: &str = "archive_docs";
const RULES: &str = "archive_rules";
/// (document, which file) -> its bytes
const FILES: TableDefinition<(u64, u8), &[u8]> = TableDefinition::new("archive_files");
/// document -> the words that were read
const TEXTS: TableDefinition<u64, &str> = TableDefinition::new("archive_texts");

const ORIGINAL: u8 = 0;
/// The first page as a picture, and a small one for the list.
const PICTURE: u8 = 1;
const THUMB: u8 = 2;

const MOST_BYTES: usize = 25 * 1024 * 1024;
const MOST_AT_ONCE: usize = 100 * 1024 * 1024;
const MOST_TAGS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Pdf,
    Jpg,
    Png,
}

impl Format {
    /// By what is inside, not by the name.
    fn of(bytes: &[u8]) -> Option<Self> {
        let start = &bytes[..bytes.len().min(1024)];
        if start.windows(5).any(|w| w == b"%PDF-") {
            Some(Self::Pdf)
        } else if start.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpg)
        } else if start.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else {
            None
        }
    }

    fn ending(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Jpg => "jpg",
            Self::Png => "png",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Jpg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Its text wasn't read yet.
    Waiting,
    Read,
    /// It's a scan, and reading scans was switched off.
    Scan,
    Failed,
}

/// What people fill in, or a rule.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    title: String,
    /// The date on the paper.
    dated: Option<Date>,
    /// Who sent it.
    from: String,
    /// "Invoice" or "Contract".
    sort: String,
    tags: Vec<String>,
    note: String,
    /// Viewers don't see it.
    private: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Doc {
    id: u64,
    file: String,
    format: Format,
    size: usize,
    fingerprint: String,
    added: u64,
    by: String,
    stage: Stage,
    /// How often reading was started, so a file that crashes the program isn't tried forever.
    tries: u8,
    pages: usize,
    problem: String,
    /// Someone looked at the details.
    checked: bool,
    details: Details,
}

/// Fills in the details of documents that contain certain words.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    id: u64,
    /// All of these must be in the document.
    words: String,
    from: String,
    sort: String,
    tags: Vec<String>,
    private: bool,
}

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(FILES)?;
    w.0.open_table(TEXTS)?;
    w.0.open_table(search::WORDS)?;
    Ok(())
}

/// The rules may miss that a paper is private, so viewers wait until a person checked it.
fn may_see(user: &User, doc: &Doc) -> bool {
    (doc.checked && !doc.details.private) || user.role >= Role::Editor
}

fn load(r: &Reader, user: &User, id: u64) -> Result<Doc> {
    require(r.get::<Doc>(DOCS, id)?.filter(|d| may_see(user, d)), "Document")
}

fn file(r: &Reader, id: u64, which: u8) -> Result<Vec<u8>> {
    require(r.0.open_table(FILES)?.get((id, which))?.map(|v| v.value().to_vec()), "File")
}

fn text_of(r: &Reader, id: u64) -> Result<String> {
    Ok(r.0.open_table(TEXTS)?.get(id)?.map_or_else(String::new, |v| v.value().to_owned()))
}

/// Saves a document and keeps the search in step with it.
fn store(w: &Writer, doc: &Doc, new_text: Option<&str>) -> Result<()> {
    let mut texts = w.0.open_table(TEXTS)?;
    let old_text = texts.get(doc.id)?.map_or_else(String::new, |v| v.value().to_owned());
    if let Some(old) = w.get::<Doc>(DOCS, doc.id)? {
        search::forget(w, &old, &old_text)?;
    }
    let text = new_text.unwrap_or(&old_text);
    texts.insert(doc.id, text)?;
    search::learn(w, doc, text)?;
    w.put(DOCS, doc.id, doc)
}

fn change<T>(app: &App, id: u64, change: impl FnOnce(&Writer, &mut Doc) -> Result<T>) -> Result<T> {
    app.db.write(|w| {
        let mut doc: Doc = require(w.get(DOCS, id)?, "Document")?;
        let value = change(w, &mut doc)?;
        store(w, &doc, None)?;
        Ok(value)
    })
}

/// "Tax, 2026, tax" -> ["Tax", "2026"]
fn clean_tags(tags: &[String]) -> Result<Vec<String>> {
    let mut clean: Vec<String> = Vec::new();
    for tag in tags {
        let tag = text(tag, "Tag", 40)?.replace(',', " ");
        if !tag.is_empty() && !clean.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            clean.push(tag);
        }
    }
    if clean.len() > MOST_TAGS { Err(AppError::invalid(format!("At most {MOST_TAGS} tags"))) } else { Ok(clean) }
}

enum Added {
    New(Doc),
    /// The same file is already here.
    Known(Doc),
}

/// `by` is a person, or the folder. The text is read later, in the background.
fn add(app: &App, by: &str, name: &str, bytes: &[u8]) -> Result<Added> {
    let format = Format::of(bytes).ok_or_else(|| AppError::invalid("Only PDF, JPG and PNG files can be added"))?;
    if bytes.len() > MOST_BYTES {
        return Err(AppError::invalid(format!("The file is larger than {} MB", MOST_BYTES / 1024 / 1024)));
    }
    let fingerprint: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    let file: String = name.rsplit(['/', '\\']).next().unwrap_or("").chars().filter(|c| !c.is_control()).take(150).collect();
    let title = file.rsplit_once('.').map_or(file.as_str(), |f| f.0).replace('_', " ").trim().to_owned();
    let title = if title.is_empty() { "Document".into() } else { title };
    let added = app.db.write(|w| {
        if let Some(known) = w.list::<Doc>(DOCS)?.into_iter().find(|d| d.fingerprint == fingerprint) {
            return Ok(Added::Known(known));
        }
        let doc = Doc {
            id: w.next_id(DOCS)?, file, format, size: bytes.len(), fingerprint, added: now_ms(), by: by.to_owned(), stage: Stage::Waiting, tries: 0, pages: 0,
            problem: String::new(), checked: false, details: Details { title, ..Details::default() },
        };
        w.0.open_table(FILES)?.insert((doc.id, ORIGINAL), bytes)?;
        store(w, &doc, None)?;
        Ok(Added::New(doc))
    })?;
    app.apps.archive.wake.notify_one();
    Ok(added)
}

/// Saving also means that someone checked it.
fn update(app: &App, user: &User, id: u64, new: Details) -> Result<Doc> {
    user.need(Role::Editor)?;
    let details = Details {
        title: required(&new.title, "Title", 150)?, from: text(&new.from, "From", 100)?, sort: text(&new.sort, "Type", 60)?, tags: clean_tags(&new.tags)?,
        note: text(&new.note, "Note", 2000)?, dated: new.dated, private: new.private,
    };
    change(app, id, |_, doc| {
        (doc.details, doc.checked) = (details, true);
        Ok(doc.clone())
    })
}

fn check(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    change(app, id, |_, doc| { doc.checked = true; Ok(()) })
}

fn read_again(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    change(app, id, |_, doc| { (doc.stage, doc.tries) = (Stage::Waiting, 0); Ok(()) })?;
    app.apps.archive.wake.notify_one();
    Ok(())
}

/// Papers may have to be kept for years, so only admins delete them.
fn remove(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Admin)?;
    app.db.write(|w| {
        let doc: Doc = require(w.get(DOCS, id)?, "Document")?;
        let mut texts = w.0.open_table(TEXTS)?;
        let text = texts.remove(id)?.map_or_else(String::new, |v| v.value().to_owned());
        search::forget(w, &doc, &text)?;
        w.0.open_table(FILES)?.retain_in((id, 0)..=(id, u8::MAX), |_, _| false)?;
        w.delete(DOCS, id)?;
        Ok(())
    })
}

/// Fills in what is still empty.
fn use_rules(rules: &[Rule], doc: &mut Doc, text: &str) {
    let all = search::fold(&format!("{} {text}", doc.details.title));
    for rule in rules.iter().filter(|r| search::words(&r.words).iter().all(|w| search::has_word(&all, w))) {
        let d = &mut doc.details;
        if d.from.is_empty() { d.from.clone_from(&rule.from); }
        if d.sort.is_empty() { d.sort.clone_from(&rule.sort); }
        for tag in &rule.tags {
            if d.tags.len() < MOST_TAGS && !d.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) { d.tags.push(tag.clone()); }
        }
        d.private |= rule.private;
    }
}

fn add_rule(app: &App, user: &User, new: &Rule) -> Result<Rule> {
    user.need(Role::Editor)?;
    let mut rule = Rule {
        id: 0, words: required(&new.words, "Words", 200)?, from: text(&new.from, "From", 100)?, sort: text(&new.sort, "Type", 60)?, tags: clean_tags(&new.tags)?, private: new.private,
    };
    if search::words(&rule.words).is_empty() {
        return Err(AppError::invalid("Enter words with at least two letters or digits"));
    }
    if rule.from.is_empty() && rule.sort.is_empty() && rule.tags.is_empty() && !rule.private {
        return Err(AppError::invalid("Enter what to fill in"));
    }
    app.db.write(|w| {
        rule.id = w.next_id(RULES)?;
        w.put(RULES, rule.id, &rule)?;
        Ok(rule)
    })
}

fn remove_rule(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    app.db.write(|w| require(w.delete(RULES, id)?.then_some(()), "Rule"))
}

/// Uses the rules on everything that is already here. Returns how many documents changed.
fn use_rules_on_all(app: &App, user: &User) -> Result<usize> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let rules: Vec<Rule> = w.list(RULES)?;
        let mut count = 0;
        for doc in w.list::<Doc>(DOCS)? {
            let text = w.0.open_table(TEXTS)?.get(doc.id)?.map_or_else(String::new, |v| v.value().to_owned());
            let mut new = doc.clone();
            use_rules(&rules, &mut new, &text);
            if serde_json::to_value(&new.details)? != serde_json::to_value(&doc.details)? {
                store(w, &new, None)?;
                count += 1;
            }
        }
        Ok(count)
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Filter {
    q: String,
    from: String,
    sort: String,
    tag: String,
    /// "new" for documents nobody checked yet.
    show: String,
}

/// Newest paper first. Without a date on the paper, the day it was added counts.
fn find(app: &App, r: &Reader, user: &User, filter: &Filter) -> Result<Vec<Doc>> {
    let found = search::find(r, &filter.q)?;
    let same = |wanted: &str, value: &str| wanted.is_empty() || wanted == value;
    let mut docs: Vec<Doc> = r.list(DOCS)?;
    docs.retain(|d| {
        may_see(user, d) && found.as_ref().is_none_or(|f| f.contains(&d.id)) && same(&filter.from, &d.details.from) && same(&filter.sort, &d.details.sort)
            && (filter.tag.is_empty() || d.details.tags.contains(&filter.tag)) && (filter.show != "new" || !d.checked)
    });
    docs.sort_by_key(|d| std::cmp::Reverse((d.details.dated.unwrap_or_else(|| Date::at(&app.config, d.added)), d.id)));
    Ok(docs)
}

async fn api_list(State(app): State<App>, user: User, Query(filter): Query<Filter>) -> Result<Json<Vec<Doc>>> {
    app.db.read(|r| find(&app, r, &user, &filter)).map(Json)
}

#[derive(Deserialize)]
struct Upload {
    #[serde(default)]
    file: String,
}

/// The body is the file itself.
async fn api_add(State(app): State<App>, user: User, Query(about): Query<Upload>, body: Bytes) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    Ok(Json(match add(&app, &user.name, &about.file, &body)? {
        Added::New(doc) => json!({ "added": doc }),
        Added::Known(doc) => json!({ "known": doc.id }),
    }))
}

async fn api_show(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    app.db.read(|r| Ok(Json(json!({ "document": load(r, &user, id)?, "text": text_of(r, id)? }))))
}

async fn api_update(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Details>) -> Result<Json<Doc>> {
    update(&app, &user, id, new).map(Json)
}

async fn api_remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

async fn api_rules(State(app): State<App>, user: User) -> Result<Json<Vec<Rule>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| r.list(RULES)).map(Json)
}

async fn api_add_rule(State(app): State<App>, user: User, Json(new): Json<Rule>) -> Result<Json<Rule>> {
    add_rule(&app, &user, &new).map(Json)
}

async fn api_remove_rule(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove_rule(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

async fn api_use_rules(State(app): State<App>, user: User) -> Result<Json<Value>> {
    Ok(Json(json!({ "changed": use_rules_on_all(&app, &user)? })))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/archive", get(api_list).post(api_add))
        .route("/api/archive/{id}", get(api_show).put(api_update).delete(api_remove))
        .route("/api/archive/rules", get(api_rules).post(api_add_rule))
        .route("/api/archive/rules/{id}", axum::routing::delete(api_remove_rule))
        .route("/api/archive/rules/use", post(api_use_rules))
        .merge(pages::routes())
        .layer(DefaultBodyLimit::max(MOST_AT_ONCE))
}
