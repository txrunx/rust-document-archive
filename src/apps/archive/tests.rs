use super::read::{find_date, read_next, take_from_folder};
use super::*;
use crate::eyes::{fetch_models, Eyes, Word};
use crate::tests::{listen, server_with, Server};
use image::{ImageFormat, RgbImage};
use reqwest::multipart::{Form, Part};
use reqwest::Method;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// A PDF with one page for each text.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 4 + i * 2)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    for (i, text) in pages.iter().enumerate() {
        let drawing = format!("BT /F1 12 Tf 20 150 Td ({text}) Tj ET");
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + i * 2));
        objects.push(format!("<< /Length {} >>\nstream\n{drawing}\nendstream", drawing.len()));
    }
    let (mut out, mut places) = ("%PDF-1.4\n".to_owned(), Vec::new());
    for (i, object) in objects.iter().enumerate() {
        places.push(out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let start = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    places.iter().for_each(|p| out += &format!("{p:010} 00000 n \n"));
    out += &format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", objects.len() + 1);
    out.into_bytes()
}

fn photo(shade: u8) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::from_pixel(60, 80, image::Rgb([shade; 3])).write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

const LETTER: &str = "Telekom invoice from 14 December 2026, total 49.90 for the office line";

struct Setup { s: Server, admin: String }

impl Setup {
    async fn new() -> Self {
        let s = server_with("").await;
        let admin = s.setup().await;
        Self { s, admin }
    }

    /// Adds a file and reads it.
    async fn add(&self, name: &str, bytes: Vec<u8>) -> Value {
        let answer = self.s.request(&self.admin, Method::POST, &format!("/api/archive?file={name}")).body(bytes).send().await.unwrap();
        assert_eq!(answer.status(), 200);
        while read_next(&self.s.app).await.unwrap() {}
        answer.json().await.unwrap()
    }

    async fn show(&self, id: u64) -> Value {
        self.s.call(&self.admin, Method::GET, &format!("/api/archive/{id}"), Value::Null).await.1["document"].clone()
    }

    async fn find(&self, who: &str, filter: &str) -> usize {
        self.s.call(who, Method::GET, &format!("/api/archive?{filter}"), Value::Null).await.1.as_array().unwrap().len()
    }

    async fn edit(&self, details: Value) -> u16 {
        self.s.call(&self.admin, Method::PUT, "/api/archive/1", details).await.0
    }

    async fn rule(&self, rule: Value) {
        assert_eq!(self.s.call(&self.admin, Method::POST, "/api/archive/rules", rule).await.0, 200);
    }

    fn switch_on_scans(&self) {
        let eyes: Eyes = Arc::new(|_| Ok(vec![vec![Word { text: "Warranty for the washing machine".into(), ..Word::default() }]]));
        self.s.app.apps.archive.sight.set(eyes);
    }
}

#[tokio::test]
async fn a_word_inside_finds_the_document() {
    let t = Setup::new().await;
    t.add("scan_01.pdf", pdf(&[LETTER])).await;
    assert_eq!((t.find(&t.admin, "q=office+TELE").await, t.find(&t.admin, "q=office+garage").await), (1, 0));
}

#[tokio::test]
async fn words_on_later_pages_are_found() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER, "The second page has the cancellation period of three months"])).await;
    assert_eq!(t.find(&t.admin, "q=cancellation").await, 1);
}

#[tokio::test]
async fn the_date_on_the_paper_is_filled_in() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    assert_eq!(t.show(1).await["details"]["dated"], "2026-12-14");
}

#[tokio::test]
async fn the_same_file_is_added_once() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    assert_eq!(t.add("b.pdf", pdf(&[LETTER])).await["known"], 1);
}

#[tokio::test]
async fn other_files_are_refused() {
    let t = Setup::new().await;
    let answer = t.s.request(&t.admin, Method::POST, "/api/archive?file=a.pdf").body("<script>").send().await.unwrap();
    assert_eq!(answer.status(), 422);
}

#[tokio::test]
async fn a_damaged_pdf_says_so() {
    let t = Setup::new().await;
    t.add("a.pdf", b"%PDF-1.4 nothing else".to_vec()).await;
    assert_eq!(t.show(1).await["stage"], "failed");
}

#[tokio::test]
async fn a_file_that_stops_the_program_is_given_up() {
    let t = Setup::new().await;
    add(&t.s.app, "Ann", "a.pdf", &pdf(&[LETTER])).unwrap();
    change(&t.s.app, 1, |_, doc| { doc.tries = 2; Ok(()) }).unwrap();
    read_next(&t.s.app).await.unwrap();
    assert_eq!(t.show(1).await["stage"], "failed");
}

#[tokio::test]
async fn photos_are_read_when_scans_are_on() {
    let t = Setup::new().await;
    t.switch_on_scans();
    t.add("photo.png", photo(200)).await;
    assert_eq!(t.find(&t.admin, "q=washing").await, 1);
}

#[tokio::test]
async fn pages_without_words_are_read_as_pictures() {
    let t = Setup::new().await;
    t.switch_on_scans();
    t.add("a.pdf", pdf(&[LETTER, ""])).await;
    assert_eq!(t.find(&t.admin, "q=office+washing").await, 1);
}

#[tokio::test]
async fn scans_wait_until_reading_is_on() {
    let t = Setup::new().await;
    t.add("photo.png", photo(200)).await;
    assert_eq!(t.show(1).await["stage"], "scan");
}

#[tokio::test]
async fn a_changed_download_is_not_used() {
    let t = Setup::new().await;
    let other = listen(Router::new().route("/{name}", get(|| async { "something else" }))).await;
    let error = fetch_models(&t.s.app, &format!("http://{other}")).await.unwrap_err();
    assert!(error.message.contains("isn't the file") && t.s.app.apps.archive.sight.eyes(&t.s.app).is_none());
}

#[tokio::test]
async fn rules_fill_in_new_documents() {
    let t = Setup::new().await;
    t.rule(json!({ "words": "telekom invoice", "from": "Telekom", "sort": "Invoice", "tags": ["Office"] })).await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    assert_eq!(t.find(&t.admin, "from=Telekom&sort=Invoice&tag=Office").await, 1);
}

#[tokio::test]
async fn rules_need_all_their_words() {
    let t = Setup::new().await;
    t.rule(json!({ "words": "telekom contract", "sort": "Contract" })).await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    assert_eq!(t.show(1).await["details"]["sort"], "");
}

#[tokio::test]
async fn rules_keep_what_people_entered() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    t.edit(json!({ "title": "Phone", "sort": "Bill" })).await;
    t.rule(json!({ "words": "telekom", "from": "Telekom", "sort": "Invoice" })).await;
    t.s.call(&t.admin, Method::POST, "/api/archive/rules/use", Value::Null).await;
    let details = t.show(1).await["details"].clone();
    assert_eq!((&details["from"], &details["sort"]), (&json!("Telekom"), &json!("Bill")));
}

#[tokio::test]
async fn an_old_title_is_not_found_any_more() {
    let t = Setup::new().await;
    t.add("holiday.pdf", pdf(&[LETTER])).await;
    change(&t.s.app, 1, |_, doc| { doc.file = "a.pdf".into(); Ok(()) }).unwrap();
    t.edit(json!({ "title": "Phone bill" })).await;
    assert_eq!((t.find(&t.admin, "q=phone").await, t.find(&t.admin, "q=holiday").await), (1, 0));
}

#[tokio::test]
async fn editing_keeps_the_words_inside() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    t.edit(json!({ "title": "Phone bill" })).await;
    assert_eq!(t.find(&t.admin, "q=office").await, 1);
}

#[tokio::test]
async fn viewers_never_see_private_documents() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    t.edit(json!({ "title": "Salary", "private": true })).await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    assert_eq!(t.find(&viewer, "q=office").await, 0);
    for path in ["/archive/1", "/archive/1/file", "/archive/1/picture", "/archive/1/thumb"] {
        assert_eq!(t.s.page(&viewer, path).await.0, 404, "{path}");
    }
}

#[tokio::test]
async fn viewers_see_a_document_once_it_is_checked() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    assert_eq!(t.find(&viewer, "q=office").await, 0);
    t.s.send_form(&t.admin, "/archive/1/check", "").await;
    assert_eq!(t.find(&viewer, "q=office").await, 1);
}

#[tokio::test]
async fn viewers_cannot_add_documents() {
    let t = Setup::new().await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    let answer = t.s.request(&viewer, Method::POST, "/api/archive").body(pdf(&[LETTER])).send().await.unwrap();
    assert_eq!(answer.status(), 403);
}

#[tokio::test]
async fn only_admins_delete() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    assert_eq!(t.s.call(&editor, Method::DELETE, "/api/archive/1", Value::Null).await.0, 403);
}

#[tokio::test]
async fn a_deleted_document_leaves_nothing() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    t.s.call(&t.admin, Method::DELETE, "/api/archive/1", Value::Null).await;
    let left = t.s.app.db.read(|r| Ok(r.0.open_table(search::WORDS)?.iter()?.count() + r.0.open_table(FILES)?.iter()?.count() + r.0.open_table(TEXTS)?.iter()?.count())).unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn several_files_can_be_uploaded_at_once() {
    let t = Setup::new().await;
    let part = |bytes, name: &'static str| Part::bytes(bytes).file_name(name);
    let form = Form::new().part("files", part(pdf(&[LETTER]), "a.pdf")).part("files", part(photo(9), "b.png")).part("files", part(vec![1, 2], "c.pdf"));
    let answer = t.s.request(&t.admin, Method::POST, "/archive/new").multipart(form).send().await.unwrap();
    assert!(answer.status() == 422 && answer.text().await.unwrap().contains("Added: 2"));
}

#[tokio::test]
async fn the_folder_is_emptied_into_the_archive() {
    let folder = std::env::temp_dir().join(format!("archive-folder-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("scan.pdf"), pdf(&[LETTER])).unwrap();
    let t = Setup { s: server_with(&format!("[archive]\nfolder = {:?}", folder.display().to_string())).await, admin: String::new() };
    let taken = take_from_folder(&t.s.app, SystemTime::now()).unwrap();
    let later = take_from_folder(&t.s.app, SystemTime::now() + Duration::from_secs(60)).unwrap();
    let moved = folder.join("added/scan.pdf").exists();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!((taken, later, moved), (0, 1, true));
}

#[test]
fn dates_are_found_in_many_forms() {
    let latest = Date::parse("2027-12-31").unwrap();
    for (text, date) in [
        ("Date: 2026-12-14.", Some("2026-12-14")), ("Hamburg, den 14.12.2026", Some("2026-12-14")), ("14. Dec 2026", Some("2026-12-14")), ("December 3rd, 2026", Some("2026-12-03")),
        ("12/14/2026", Some("2026-12-14")), ("14/12/2026", Some("2026-12-14")), ("03/04/2026", None), ("31.02.2026", None), ("paid 12 of 2026 items", None), ("born 1 May 1890, sent 2 May 1990", Some("1990-05-02")),
    ] {
        assert_eq!(find_date(text, latest).map(Date::iso).as_deref(), date, "{text}");
    }
}

#[test]
fn accents_do_not_matter() {
    assert_eq!(search::words("Müller, Straße 5 a"), ["muller", "strase"]);
}

#[test]
fn the_piece_shows_the_found_word() {
    let piece = search::piece("An die\nHerrn Müller in Hamburg", "muller").unwrap();
    assert_eq!(piece, ("An die Herrn ".into(), "Müller".into(), " in Hamburg".into()));
}

#[tokio::test]
async fn every_page_opens() {
    let t = Setup::new().await;
    t.add("a.pdf", pdf(&[LETTER])).await;
    for path in ["/archive", "/archive?q=office", "/archive?show=new", "/archive/new", "/archive/1", "/archive/1/edit", "/archive/1/delete", "/archive/1/file", "/archive/1/picture",
        "/archive/1/thumb", "/archive/export.csv", "/archive/rules", "/archive/scans"] {
        assert_eq!(t.s.page(&t.admin, path).await.0, 200, "{path}");
    }
}
