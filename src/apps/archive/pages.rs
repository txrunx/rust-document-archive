//! Pages for the archive.

use super::*;
use crate::clock::time;
use crate::eyes::{fetch_models, MODELS_FROM};
use crate::export::{csv_file, Cell::{Plain, Text}};
use crate::input::date;
use crate::ui::{badge, checkbox, confirm, error_text, field, heading, textarea, Page, PageResult, Visitor};
use axum::extract::multipart::{Multipart, MultipartError};
use axum::http::header;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};
use std::collections::BTreeMap;

pub const MENU: (&str, &str, Role) = ("/archive", "Archive", Role::Viewer);
const MOST_SHOWN: usize = 100;

fn page<'a>(title: &'a str, refresh_secs: Option<u32>) -> Page<'a> {
    Page { title, current: "/archive", refresh_secs }
}

/// The address of the list with this filter.
fn address(filter: &Filter, change: impl FnOnce(&mut Filter)) -> String {
    let mut f = filter.clone();
    change(&mut f);
    let mut pairs = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in [("q", &f.q), ("from", &f.from), ("sort", &f.sort), ("tag", &f.tag), ("show", &f.show)] {
        if !value.is_empty() { pairs.append_pair(name, value); }
    }
    let pairs = pairs.finish();
    if pairs.is_empty() { "/archive".into() } else { format!("/archive?{pairs}") }
}

fn size(bytes: usize) -> String {
    if bytes < 1_000_000 { format!("{} KB", bytes.div_ceil(1000)) } else { format!("{:.1} MB", bytes as f64 / 1e6) }
}

fn stage_badge(doc: &Doc) -> Markup {
    match doc.stage {
        Stage::Waiting => badge("retry", "…", "Being read"),
        Stage::Failed => badge("down", "!", "Not readable"),
        Stage::Scan => badge("retry", "!", "Scan without text"),
        Stage::Read if !doc.checked => badge("", "■", "To check"),
        Stage::Read => html! {},
    }
}

/// The names in use and how often, for the filters and as suggestions.
fn names<'a>(docs: &'a [Doc], of: impl Fn(&'a Doc) -> &'a str) -> BTreeMap<&'a str, usize> {
    let mut all = BTreeMap::new();
    for name in docs.iter().map(of).filter(|n| !n.is_empty()) {
        *all.entry(name).or_default() += 1;
    }
    all
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor, Query(filter): Query<Filter>) -> PageResult {
    let (all, docs, texts) = app.db.read(|r| {
        let mut all: Vec<Doc> = r.list(DOCS)?;
        all.retain(|d| may_see(&user, d));
        let docs = find(&app, r, &user, &filter)?;
        let texts = docs.iter().take(MOST_SHOWN).map(|d| if filter.q.is_empty() { Ok(String::new()) } else { text_of(r, d.id) }).collect::<Result<Vec<_>>>()?;
        Ok((all, docs, texts))
    })?;
    let edits = user.role >= Role::Editor;
    let unchecked = all.iter().filter(|d| !d.checked).count();
    let waiting = all.iter().any(|d| d.stage == Stage::Waiting);
    let mut tags: BTreeMap<&str, usize> = BTreeMap::new();
    all.iter().flat_map(|d| &d.details.tags).for_each(|t| *tags.entry(t).or_default() += 1);
    let actions = html! { @if edits { div class="row" { a class="btn" href="/archive/rules" { "Rules" } a class="btn primary" href="/archive/new" { "Add documents" } } } };
    let choice = |title: &str, names: &BTreeMap<&str, usize>, chosen: &str, link: &dyn Fn(&str) -> String| html! { @if !names.is_empty() {
        details open[!chosen.is_empty()] { summary { (title) } @for (name, count) in names { p { @if *name == chosen { b { (name) } " " a href=(link("")) { "Show all" } } @else { a href=(link(name)) { (name) } span class="muted small" { " " (count) } } } } }
    } };
    Ok(page("Archive", (waiting && filter.q.is_empty()).then_some(5)).show(&app, &user, html! {
        (heading("Archive", "Find any paper by the words in it", actions))
        @if edits && !app.apps.archive.sight.is_on(&app) && all.iter().any(|d| d.stage == Stage::Scan) {
            div class="card" { b { "Some documents are scans, and reading scans is off." } p class="muted" { @if user.role == Role::Admin { a href="/archive/scans" { "Switch it on" } " to find them by their words." } @else { "An admin can switch it on." } } }
        }
        @if all.is_empty() {
            div class="card empty" { h2 { "Nothing here yet" } p class="muted" { "Add PDFs, or take photos of papers with your phone. Their words are read, so you can search for them." }
                @if edits { a class="btn primary" href="/archive/new" { "Add documents" } } }
        } @else {
            form class="row between" role="search" {
                input class="grow" type="search" name="q" value=(filter.q) placeholder="A name, number or any word inside" aria-label="Search";
                @for (name, value) in [("from", &filter.from), ("sort", &filter.sort), ("tag", &filter.tag), ("show", &filter.show)] { @if !value.is_empty() { input type="hidden" name=(name) value=(value); } }
                button class="btn" { "Search" }
            }
            div class="row between" {
                @if edits { div class="tabs" role="group" aria-label="Which documents" {
                    a href=(address(&filter, |f| f.show.clear())) aria-current=[(filter.show != "new").then_some("true")] { "All" }
                    a href=(address(&filter, |f| f.show = "new".into())) aria-current=[(filter.show == "new").then_some("true")] { "To check" @if unchecked > 0 { " (" (unchecked) ")" } }
                } }
                a class="btn" href={ "/archive/export.csv" (address(&filter, |_| {}).trim_start_matches("/archive")) } { "Download the list (CSV)" }
            }
            div class="beside" {
                div {
                    @if docs.is_empty() { div class="card" { p class="muted" { "Nothing found." } } }
                    @for (d, text) in docs.iter().zip(&texts) { div class="card paper-row" {
                        a href={ "/archive/" (d.id) } tabindex="-1" aria-hidden="true" { @if d.pages > 0 { img src={ "/archive/" (d.id) "/thumb" } alt="" loading="lazy"; } @else { span {} } }
                        div {
                            div class="row between" { h2 { a href={ "/archive/" (d.id) } { (d.details.title) } } (stage_badge(d)) }
                            p class="muted small" { @if let Some(date) = d.details.dated { (date) } @else { "Added " (time(&app.config, d.added)) }
                                @for part in [&d.details.sort, &d.details.from] { @if !part.is_empty() { ", " (part) } } @if d.details.private { ", private" } }
                            @if let Some((before, word, after)) = search::piece(text, &filter.q) { p class="small" { "…" (before) mark { (word) } (after) "…" } }
                            @if !d.details.tags.is_empty() { p class="small" { @for tag in &d.details.tags { span class="tag" { (tag) } " " } } }
                        }
                    } }
                    @if docs.len() > MOST_SHOWN { p class="muted small" { "These are the newest " (MOST_SHOWN) " of " (docs.len()) ". Search to see the others." } }
                }
                @if names(&all, |d| &d.details.from).len() + names(&all, |d| &d.details.sort).len() + tags.len() > 0 { div class="card filters" {
                    (choice("Type", &names(&all, |d| &d.details.sort), &filter.sort, &|n| address(&filter, |f| f.sort = n.into())))
                    (choice("From", &names(&all, |d| &d.details.from), &filter.from, &|n| address(&filter, |f| f.from = n.into())))
                    (choice("Tags", &tags, &filter.tag, &|n| address(&filter, |f| f.tag = n.into())))
                } }
            }
        }
    }))
}

fn upload_form(app: &App, user: &User, status: StatusCode, notes: &[String]) -> Response {
    (status, page("Add documents", None).show(app, user, html! {
        (heading("Add documents", "", html! {}))
        form method="post" enctype="multipart/form-data" class="card narrow" {
            label { "Files" span class="muted small" { "PDF, JPG or PNG, up to " (MOST_BYTES / 1024 / 1024) " MB each and " (MOST_AT_ONCE / 1024 / 1024) " MB together. On a phone you can take a photo." }
                input type="file" name="files" accept="application/pdf,image/jpeg,image/png" multiple required; }
            @for note in notes { (error_text(note)) }
            div class="row" { button class="btn primary" { "Add" } a class="btn" href="/archive" { "Back to the archive" } }
        }
        @if !app.config.archive.folder.as_os_str().is_empty() { p class="muted pre" { "Or let your scanner save them in " b { (app.config.archive.folder.display()) } ". They are added by themselves." } }
    })).into_response()
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Response> {
    user.need(Role::Editor)?;
    Ok(upload_form(&app, &user, StatusCode::OK, &[]))
}

fn upload_error(e: MultipartError) -> AppError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::invalid(format!("Together the files are larger than {} MB. Add fewer at once", MOST_AT_ONCE / 1024 / 1024))
    } else {
        AppError::invalid("The upload was interrupted. Please try again")
    }
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, mut form: Multipart) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let (mut added, mut notes) = (0, Vec::new());
    let read = async {
        while let Some(part) = form.next_field().await.map_err(upload_error)? {
            let name = part.file_name().unwrap_or("").to_owned();
            let bytes = part.bytes().await.map_err(upload_error)?;
            if name.is_empty() && bytes.is_empty() { continue }
            match add(&app, &user.name, &name, &bytes) {
                Ok(Added::New(_)) => added += 1,
                Ok(Added::Known(doc)) if may_see(&user, &doc) => notes.push(format!("{name} is already here as \"{}\"", doc.details.title)),
                Ok(Added::Known(_)) => notes.push(format!("{name} is already here")),
                Err(e) => notes.push(format!("{name}: {}", e.message)),
            }
        }
        Ok::<_, AppError>(())
    }.await;
    if let Err(e) = read { notes.push(e.message); }
    if added == 0 && notes.is_empty() { notes.push("Choose at least one file".into()); }
    if notes.is_empty() { return Ok(Redirect::to("/archive").into_response()) }
    if added > 0 { notes.insert(0, format!("Added: {added}. These were not:")); }
    Ok(upload_form(&app, &user, StatusCode::UNPROCESSABLE_ENTITY, &notes))
}

async fn show_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let (doc, text) = app.db.read(|r| Ok((load(r, &user, id)?, text_of(r, id)?)))?;
    let (here, d) = (format!("/archive/{id}"), &doc.details);
    let edits = user.role >= Role::Editor;
    let actions = html! { div class="row" { a class="btn primary" href={ (here) "/file" } { "Open the file" } @if edits { a class="btn" href={ (here) "/edit" } { "Edit" } } } };
    Ok(page(&d.title, (doc.stage == Stage::Waiting).then_some(3)).show(&app, &user, html! {
        (heading(&d.title, &doc.file, actions))
        div class="beside" {
            div {
                @if doc.pages > 0 { a href={ (here) "/file" } { img class="first-page" src={ (here) "/picture" } alt="The first page. Opens the file"; } }
                @if !text.is_empty() { details class="card" { summary { "The words that were read" } br; p class="pre small" { (text) } } }
            }
            div {
                div class="card" {
                    @if doc.stage == Stage::Waiting { p { (stage_badge(&doc)) } p class="muted small" { "This page updates by itself." } }
                    @if doc.stage == Stage::Failed { p { (stage_badge(&doc)) } p class="error" { (doc.problem) } }
                    @if doc.stage == Stage::Scan { p { (stage_badge(&doc)) } p class="muted small" { "Some pages are pictures, so their words can't be found." } }
                    @if edits && !doc.checked && doc.stage != Stage::Waiting { form method="post" action={ (here) "/check" } { p { "Are these details right?" } p class="muted small" { "Viewers see the document after that." } br;
                        div class="row" { button class="btn primary" { "Yes" } a class="btn" href={ (here) "/edit" } { "Change them" } } br; } }
                    dl class="facts" {
                        dt { "Date" } dd { @if let Some(date) = d.dated { (date) } @else { span class="muted" { "Unknown" } } }
                        @for (name, value) in [("From", &d.from), ("Type", &d.sort)] { @if !value.is_empty() { dt { (name) } dd { (value) } } }
                        @if !d.tags.is_empty() { dt { "Tags" } dd { @for tag in &d.tags { span class="tag" { (tag) } " " } } }
                        @if d.private { dt { "Private" } dd { "Hidden from viewers" } }
                        @if doc.pages > 0 { dt { "Pages" } dd { (doc.pages) } }
                        dt { "Size" } dd { (size(doc.size)) }
                        dt { "Added" } dd { (time(&app.config, doc.added)) div class="muted small" { "by " (doc.by) } }
                    }
                    @if !d.note.is_empty() { br; p class="pre" { (d.note) } }
                }
                @if edits && doc.stage != Stage::Waiting { form method="post" action={ (here) "/again" } { button class="btn" { "Read it again" } } br; }
                @if user.role == Role::Admin { a class="btn danger" href={ (here) "/delete" } { "Delete" } }
            }
        }
    }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DetailsForm {
    title: String,
    dated: String,
    from: String,
    sort: String,
    tags: String,
    note: String,
    private: Option<String>,
}

impl DetailsForm {
    fn of(d: &Details) -> Self {
        Self {
            title: d.title.clone(), dated: d.dated.map_or_else(String::new, Date::iso), from: d.from.clone(), sort: d.sort.clone(), tags: d.tags.join(", "), note: d.note.clone(),
            private: d.private.then(String::new),
        }
    }

    fn read(&self) -> Result<Details> {
        Ok(Details {
            title: self.title.clone(), dated: date(&self.dated, "Date")?, from: self.from.clone(), sort: self.sort.clone(), tags: split_tags(&self.tags), note: self.note.clone(),
            private: self.private.is_some(),
        })
    }
}

fn split_tags(tags: &str) -> Vec<String> {
    tags.split(',').map(str::to_owned).collect()
}

/// A field that offers the names that are already in use.
fn known(label: &str, name: &str, value: &str, names: &BTreeMap<&str, usize>) -> Markup {
    html! { label { (label) input name=(name) value=(value) list={ "known-" (name) } autocomplete="off";
        datalist id={ "known-" (name) } { @for name in names.keys() { option value=(name) {} } } } }
}

fn edit_form(app: &App, user: &User, id: u64, typed: &DetailsForm, error: &str) -> PageResult {
    user.need(Role::Editor)?;
    let docs: Vec<Doc> = app.db.read(|r| { load(r, user, id)?; r.list(DOCS) })?;
    Ok(page("Edit document", None).show(app, user, html! {
        (heading("Edit document", "", html! { a class="btn" href={ "/archive/" (id) "/file" } target="_blank" { "Open the file" } }))
        form method="post" class="card narrow" {
            (field("Title", "title", &typed.title))
            (field("Date on the paper", "dated", &typed.dated).date().optional())
            (known("From", "from", &typed.from, &names(&docs, |d| &d.details.from)))
            (known("Type", "sort", &typed.sort, &names(&docs, |d| &d.details.sort)))
            (field("Tags", "tags", &typed.tags).hint("With commas between them").optional())
            (textarea("Note", "note", &typed.note, ""))
            (checkbox("Private: only editors and admins see it", "private", typed.private.is_some()))
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href={ "/archive/" (id) } { "Cancel" } }
        }
    }))
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let doc = app.db.read(|r| load(r, &user, id))?;
    edit_form(&app, &user, id, &DetailsForm::of(&doc.details), "")
}

async fn edit_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<DetailsForm>) -> PageResult<Response> {
    Ok(match form.read().and_then(|d| update(&app, &user, id, d)) {
        Ok(_) => Redirect::to(&format!("/archive/{id}")).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, edit_form(&app, &user, id, &form, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn check_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    check(&app, &user, id)?;
    // On to the next one, so a pile is done quickly.
    let next = app.db.read(|r| Ok(r.list::<Doc>(DOCS)?.into_iter().find(|d| !d.checked && d.stage != Stage::Waiting)))?;
    Ok(Redirect::to(&next.map_or_else(|| "/archive".to_owned(), |d| format!("/archive/{}", d.id))))
}

async fn again_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    read_again(&app, &user, id)?;
    Ok(Redirect::to(&format!("/archive/{id}")))
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Admin)?;
    let doc = app.db.read(|r| load(r, &user, id))?;
    Ok(page("Delete document", None).show(&app, &user, confirm(&format!("Delete {}?", doc.details.title), "The file is deleted from the archive. Some papers must be kept for years by law. This can't be undone.", "Delete", &format!("/archive/{id}"))))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove(&app, &user, id)?;
    Ok(Redirect::to("/archive"))
}

async fn open_file(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    let (doc, bytes) = app.db.read(|r| Ok((load(r, &user, id)?, file(r, id, ORIGINAL)?)))?;
    let name: String = doc.details.title.chars().map(|c| if c.is_ascii_alphanumeric() || "-_ ".contains(c) { c } else { '-' }).collect();
    Ok(([
        (header::CONTENT_TYPE, doc.format.content_type().to_owned()),
        (header::CONTENT_DISPOSITION, format!("inline; filename=\"{}.{}\"", name.trim(), doc.format.ending())),
        // The browser's PDF viewer needs its own styles.
        (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'".to_owned()),
    ], bytes).into_response())
}

fn picture_file(app: &App, user: &User, id: u64, which: u8) -> PageResult<Response> {
    let bytes = app.db.read(|r| { load(r, user, id)?; file(r, id, which) })?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

async fn picture(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    picture_file(&app, &user, id, PICTURE)
}

async fn thumb(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    picture_file(&app, &user, id, THUMB)
}

async fn export(State(app): State<App>, Visitor(user): Visitor, Query(filter): Query<Filter>) -> PageResult<Response> {
    let docs = app.db.read(|r| find(&app, r, &user, &filter))?;
    let tags: Vec<String> = docs.iter().map(|d| d.details.tags.join(", ")).collect();
    let rows = docs.iter().zip(&tags).map(|(d, tags)| {
        let dated = Plain(d.details.dated.map_or_else(String::new, Date::iso));
        vec![Text(&d.details.title), dated, Text(&d.details.from), Text(&d.details.sort), Text(tags), Text(&d.file), Plain(d.pages.to_string()), Plain(Date::at(&app.config, d.added).iso()), Text(&d.details.note)]
    });
    Ok(csv_file("archive.csv", "Title,Date,From,Type,Tags,File,Pages,Added,Note", rows))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RuleForm {
    words: String,
    from: String,
    sort: String,
    tags: String,
    private: Option<String>,
}

fn rules_list(app: &App, user: &User, typed: &RuleForm, error: &str) -> PageResult {
    user.need(Role::Editor)?;
    let (rules, docs) = app.db.read(|r| Ok((r.list::<Rule>(RULES)?, r.list::<Doc>(DOCS)?)))?;
    Ok(page("Rules", None).show(app, user, html! {
        (heading("Rules", "Fill in the details of new documents by the words in them", html! { a class="btn" href="/archive" { "Back to the archive" } }))
        @for rule in &rules { form method="post" action={ "/archive/rules/" (rule.id) "/delete" } class="card row between" {
            div { p { "With " b { (rule.words) } } p class="muted small" {
                @for (name, value) in [("From", rule.from.clone()), ("Type", rule.sort.clone()), ("Tags", rule.tags.join(", ")), ("Private", if rule.private { "yes".into() } else { String::new() })] { @if !value.is_empty() { (name) ": " (value) ". " } }
            } }
            button class="btn" { "Delete" }
        } }
        form method="post" class="card narrow" { h2 { "New rule" }
            (field("Words", "words", &typed.words).hint("All of them must be in the document, like: telekom invoice"))
            (known("From", "from", &typed.from, &names(&docs, |d| &d.details.from)))
            (known("Type", "sort", &typed.sort, &names(&docs, |d| &d.details.sort)))
            (field("Tags", "tags", &typed.tags).hint("With commas between them").optional())
            (checkbox("Private: only editors and admins see it", "private", typed.private.is_some()))
            (error_text(error))
            button class="btn primary" { "Add" }
        }
        @if !rules.is_empty() { form method="post" action="/archive/rules/use" { p class="muted small" { "Rules only fill in what is empty. New documents use them by themselves." } br; button class="btn" { "Use them on everything that is already here" } } }
    }))
}

async fn rules_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    rules_list(&app, &user, &RuleForm::default(), "")
}

async fn rule_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<RuleForm>) -> PageResult<Response> {
    let rule = Rule { id: 0, words: form.words.clone(), from: form.from.clone(), sort: form.sort.clone(), tags: split_tags(&form.tags), private: form.private.is_some() };
    Ok(match add_rule(&app, &user, &rule) {
        Ok(_) => Redirect::to("/archive/rules").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, rules_list(&app, &user, &form, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn rule_delete(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove_rule(&app, &user, id)?;
    Ok(Redirect::to("/archive/rules"))
}

async fn rules_use(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Redirect> {
    use_rules_on_all(&app, &user)?;
    Ok(Redirect::to("/archive"))
}

fn scans_view(app: &App, user: &User, error: &str) -> PageResult {
    user.need(Role::Admin)?;
    Ok(page("Reading scans", None).show(app, user, html! {
        (heading("Reading scans", "Find photos and scanned papers by their words", html! { a class="btn" href="/archive" { "Back to the archive" } }))
        div class="card narrow" {
            @if app.apps.archive.sight.is_on(app) { p { (badge("up", "✓", "On")) } p class="muted" { "Scans are read on this computer. Nothing is sent to anyone." } }
            @else {
                p { "This needs two files, 12 MB together. They are downloaded once from the ocrs project. After that, scans are read on this computer, and nothing is sent to anyone." } br;
                p class="muted small" { "It reads the Latin alphabet, best in English. Letters with accents often lose them, and handwriting mostly doesn't work." } br;
                (error_text(error))
                form method="post" { button class="btn primary" { "Download and switch on" } }
            }
        }
    }))
}

async fn scans_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    scans_view(&app, &user, "")
}

async fn scans_send(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Response> {
    user.need(Role::Admin)?;
    Ok(match fetch_models(&app, MODELS_FROM).await {
        Ok(()) => { read::read_scans(&app)?; Redirect::to("/archive/scans").into_response() }
        Err(e) if e.status == StatusCode::BAD_GATEWAY => (e.status, scans_view(&app, &user, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/archive", get(list_page))
        .route("/archive/new", get(new_page).post(new_send))
        .route("/archive/export.csv", get(export))
        .route("/archive/scans", get(scans_page).post(scans_send))
        .route("/archive/rules", get(rules_page).post(rule_send))
        .route("/archive/rules/use", post(rules_use))
        .route("/archive/rules/{id}/delete", post(rule_delete))
        .route("/archive/{id}", get(show_page))
        .route("/archive/{id}/edit", get(edit_page).post(edit_send))
        .route("/archive/{id}/check", post(check_send))
        .route("/archive/{id}/again", post(again_send))
        .route("/archive/{id}/delete", get(delete_page).post(delete_send))
        .route("/archive/{id}/file", get(open_file))
        .route("/archive/{id}/picture", get(picture))
        .route("/archive/{id}/thumb", get(thumb))
}
