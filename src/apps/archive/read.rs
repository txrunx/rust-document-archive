//! Reads the words in PDFs and pictures, in the background and one file at a time.

use super::*;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage};
use ocrs::{ImageSource, OcrEngine, OcrEngineParams};
use std::io::Cursor;
use std::path::{Path as FilePath, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};
use tokio::sync::Notify;

/// Reads the words in a picture.
pub type Eyes = Arc<dyn Fn(&RgbImage) -> std::result::Result<String, String> + Send + Sync>;

/// What reading scans needs: (file, fingerprint). They are made by the ocrs project.
const MODELS: [(&str, &str); 2] = [
    ("text-detection.onnx", "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe"),
    ("text-recognition.onnx", "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5"),
];
pub const MODELS_FROM: &str = "https://ocrs-models.s3-accelerate.amazonaws.com";
const MOST_MODEL_BYTES: usize = 40 * 1024 * 1024;

const TRIES: u8 = 2;
const LONGEST_READ: Duration = Duration::from_secs(600);
const MOST_TEXT: usize = 2_000_000;
/// Pages that are read as pictures. More would block the others for too long.
const MOST_SCANNED: usize = 200;
/// A page with fewer letters than this is a scan.
const FEW_LETTERS: usize = 20;
/// About 200 dots per inch on A4, which is what the reader likes best.
const PAGE_WIDTH: f32 = 1650.0;
const PICTURE_WIDTH: u32 = 900;
const THUMB_WIDTH: u32 = 96;

#[derive(Default)]
pub struct Engine {
    pub wake: Notify,
    eyes: RwLock<Option<Eyes>>,
}

impl Engine {
    pub fn eyes(&self) -> Option<Eyes> {
        self.eyes.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_eyes(&self, eyes: Eyes) {
        *self.eyes.write().unwrap_or_else(|e| e.into_inner()) = Some(eyes);
    }
}

fn models_folder(app: &App) -> PathBuf {
    app.config.server.data_file.parent().unwrap_or(FilePath::new(".")).join("models")
}

fn open_eyes(folder: &FilePath) -> std::result::Result<Eyes, String> {
    let model = |i: usize| rten::Model::load_file(folder.join(MODELS[i].0)).map_err(|e| e.to_string());
    let engine = OcrEngine::new(OcrEngineParams { detection_model: Some(model(0)?), recognition_model: Some(model(1)?), ..OcrEngineParams::default() }).map_err(|e| e.to_string())?;
    Ok(Arc::new(move |picture: &RgbImage| {
        let source = ImageSource::from_bytes(picture.as_raw(), picture.dimensions()).map_err(|e| e.to_string())?;
        let input = engine.prepare_input(source).map_err(|e| e.to_string())?;
        let words = engine.detect_words(&input).map_err(|e| e.to_string())?;
        let mut lines = engine.find_text_lines(&input, &words);
        // The found words are cut out too tightly, which loses letters at the ends. These margins lost the fewest.
        for word in lines.iter_mut().flatten() {
            *word = word.expanded(word.height() * 0.5, word.height() * 0.25);
        }
        let texts = engine.recognize_text(&input, &lines).map_err(|e| e.to_string())?;
        Ok(texts.into_iter().flatten().map(|line| line.to_string()).collect::<Vec<_>>().join("\n"))
    }))
}

/// Fetches the two files that reading scans needs, and reads the scans that are waiting for it.
pub async fn fetch_models(app: &App, from: &str) -> Result<()> {
    let failed = |what: String| AppError::new(StatusCode::BAD_GATEWAY, format!("Couldn't get the files for reading scans: {what}"));
    let folder = models_folder(app);
    for (name, fingerprint) in MODELS {
        let mut answer = app.http.get(format!("{from}/{name}")).timeout(Duration::from_secs(300)).send().await.and_then(reqwest::Response::error_for_status)
            .map_err(|_| failed("the server doesn't answer. Try again later".into()))?;
        let bytes = crate::web::read_body(&mut answer, MOST_MODEL_BYTES).await.map_err(|_| failed("the download was interrupted".into()))?;
        let found: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if found != fingerprint {
            return Err(failed(format!("{name} isn't the file this program was tested with. See the guide")));
        }
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), &bytes)).map_err(|e| failed(e.to_string()))?;
    }
    app.apps.archive.set_eyes(open_eyes(&folder).map_err(failed)?);
    app.db.write(|w| {
        for mut doc in w.list::<Doc>(DOCS)?.into_iter().filter(|d| d.stage == Stage::Scan) {
            (doc.stage, doc.tries) = (Stage::Waiting, 0);
            w.put(DOCS, doc.id, &doc)?;
        }
        Ok(())
    })?;
    app.apps.archive.wake.notify_one();
    Ok(())
}

struct Found {
    pages: usize,
    text: String,
    /// The first page.
    picture: Option<RgbImage>,
    /// Some pages are scans that nobody could read.
    unread: bool,
}

/// Turns phone photos the right way up, and refuses pictures that would fill the memory.
fn open_picture(bytes: &[u8]) -> std::result::Result<RgbImage, String> {
    let bad = |_| "This picture can't be opened".to_owned();
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| "This picture can't be opened".to_owned())?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(20_000), Some(20_000), Some(400 * 1024 * 1024));
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(bad)?;
    let turn = decoder.orientation().map_err(bad)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(bad)?;
    picture.apply_orientation(turn);
    Ok(picture.into_rgb8())
}

fn read(format: Format, bytes: Vec<u8>, eyes: Option<Eyes>) -> std::result::Result<Found, String> {
    if format != Format::Pdf {
        let picture = open_picture(&bytes)?;
        let text = eyes.as_ref().map(|e| e(&picture)).transpose()?;
        return Ok(Found { pages: 1, unread: text.is_none(), text: text.unwrap_or_default(), picture: Some(picture) });
    }
    // The words in the file, if there are any. Some files crash this reader, but can still be read as a picture.
    let copy = bytes.clone();
    let mut texts = std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem_by_pages(&copy).unwrap_or_default()).unwrap_or_default();
    let pdf = Pdf::new(bytes).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "This PDF is locked with a password. Save it without one and add it again".to_owned(),
        LoadPdfError::Invalid => "This PDF is damaged".to_owned(),
    })?;
    let pages = pdf.pages();
    texts.resize(pages.len(), String::new());
    let (cache, settings) = (RenderCache::new(), InterpreterSettings::default());
    let mut found = Found { pages: pages.len(), text: String::new(), picture: None, unread: false };
    let mut scanned = 0;
    for (i, (page, text)) in pages.iter().zip(&mut texts).enumerate() {
        let is_scan = text.chars().filter(|c| c.is_alphanumeric()).count() < FEW_LETTERS;
        let picture = (i == 0 || (is_scan && eyes.is_some() && scanned < MOST_SCANNED)).then(|| {
            let (width, height) = page.render_dimensions();
            let scale = (PAGE_WIDTH / width.max(1.0)).min(2.0 * PAGE_WIDTH / height.max(1.0));
            let white = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE };
            let drawn = hayro::render(page, &cache, &settings, &RenderSettings::default(), &white);
            let colors = drawn.data_as_u8_slice().chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
            RgbImage::from_raw(drawn.width().into(), drawn.height().into(), colors)
        }).flatten();
        if is_scan {
            match (&eyes, &picture) {
                (Some(eyes), Some(picture)) => {
                    scanned += 1;
                    *text = format!("{text}\n{}", eyes(picture)?);
                }
                _ => found.unread = true,
            }
        }
        if i == 0 {
            found.picture = picture;
        }
        found.text += text.trim();
        found.text.push_str("\n\n");
        if found.text.len() > MOST_TEXT {
            break;
        }
    }
    Ok(found)
}

fn small(picture: &RgbImage, width: u32) -> Vec<u8> {
    let height = (u64::from(picture.height()) * u64::from(width) / u64::from(picture.width().max(1))).clamp(1, u64::from(width) * 3);
    let mut out = Cursor::new(Vec::new());
    let done = image::imageops::thumbnail(picture, width, u32::try_from(height).unwrap_or(width)).write_to(&mut out, ImageFormat::Jpeg);
    if done.is_ok() { out.into_inner() } else { vec![] }
}

/// Lines without the empty ones and the long gaps.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ").replace('\0', "");
        if !line.is_empty() {
            out += &line;
            out.push('\n');
        }
    }
    out
}

/// Reads one waiting document. Returns whether there was one.
pub async fn read_next(app: &App) -> Result<bool> {
    let next = app.db.write(|w| {
        let Some(mut doc) = w.list::<Doc>(DOCS)?.into_iter().find(|d| d.stage == Stage::Waiting) else { return Ok(None) };
        if doc.tries >= TRIES {
            (doc.stage, doc.problem) = (Stage::Failed, "Reading this file stopped the program".into());
            w.put(DOCS, doc.id, &doc)?;
            return Ok(Some((doc, vec![])));
        }
        doc.tries += 1;
        w.put(DOCS, doc.id, &doc)?;
        let bytes = require(w.0.open_table(FILES)?.get((doc.id, ORIGINAL))?.map(|v| v.value().to_vec()), "File")?;
        Ok(Some((doc, bytes)))
    })?;
    let Some((doc, bytes)) = next else { return Ok(false) };
    if doc.stage == Stage::Failed {
        return Ok(true);
    }
    let (format, eyes) = (doc.format, app.apps.archive.eyes());
    let work = tokio::task::spawn_blocking(move || {
        let found = read(format, bytes, eyes)?;
        let pictures = found.picture.as_ref().map(|p| [small(p, PICTURE_WIDTH), small(p, THUMB_WIDTH)]);
        Ok::<_, String>((found.pages, tidy(&found.text), found.unread, pictures))
    });
    let result = match tokio::time::timeout(LONGEST_READ, work).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("This file can't be read. Print it to a new PDF and add that one".into()),
        Err(_) => Err("Reading this file took too long".into()),
    };
    let latest = Date::today(&app.config).plus_days(366);
    app.db.write(|w| {
        // It may have been changed or deleted meanwhile.
        let Some(mut doc) = w.get::<Doc>(DOCS, doc.id)? else { return Ok(()) };
        match result {
            Err(problem) => {
                (doc.stage, doc.problem) = (Stage::Failed, problem);
                store(w, &doc, None)
            }
            Ok((pages, text, unread, pictures)) => {
                (doc.pages, doc.problem) = (pages, String::new());
                doc.stage = if unread { Stage::Scan } else { Stage::Read };
                let mut files = w.0.open_table(FILES)?;
                for (which, bytes) in [PICTURE, THUMB].into_iter().zip(pictures.iter().flatten()) {
                    files.insert((doc.id, which), bytes.as_slice())?;
                }
                if !doc.checked {
                    doc.details.dated = doc.details.dated.or_else(|| find_date(&text, latest));
                    use_rules(&w.list::<Rule>(RULES)?, &mut doc, &text);
                }
                store(w, &doc, Some(&text))
            }
        }
    })?;
    Ok(true)
}

/// The first date in the text, which usually is the date of a letter.
pub fn find_date(text: &str, latest: Date) -> Option<Date> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let month = |word: &str| {
        let word = word.to_lowercase();
        (word.len() >= 3 && word.is_ascii()).then(|| MONTHS.iter().position(|m| word.starts_with(m)))?.map(|m| m as u32 + 1)
    };
    let number = |word: &str| word.trim_end_matches(char::is_alphabetic).parse::<u32>().ok();
    let earliest = Date::parse("1950-01-01")?;
    let valid = |y: u32, m: u32, d: u32| Date::parse(&format!("{y:04}-{m:02}-{d:02}")).filter(|date| (earliest..=latest).contains(date));
    let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    (0..words.len()).find_map(|i| {
        // 2026-12-14, 14.12.2026, 14/12/2026
        let word = words[i].trim_matches(|c: char| !c.is_ascii_digit());
        for sign in ['-', '.', '/'] {
            let parts: Vec<&str> = word.split(sign).collect();
            if let [Some(a), Some(b), Some(c)] = parts.iter().map(|p| p.parse::<u32>().ok()).collect::<Vec<_>>()[..] {
                if parts[0].len() == 4 { return valid(a, b, c); }
                if parts[2].len() != 4 { return None; }
                // With / both orders are used, so only clear ones count.
                return match (sign, a > 12, b > 12) {
                    ('/', true, false) | ('.' | '-', _, false) => valid(c, b, a),
                    ('/', false, true) => valid(c, a, b),
                    ('/', false, false) if a == b => valid(c, b, a),
                    _ => None,
                };
            }
        }
        // 14 December 2026, 14. Dec 2026, December 14, 2026
        let [a, b, c] = words.get(i..i + 3)? else { return None };
        let bare = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
        let (a, b, year) = (bare(a), bare(b), bare(c).parse().ok()?);
        match (number(&a), month(&b), month(&a), number(&b)) {
            (Some(day), Some(month), _, _) | (_, _, Some(month), Some(day)) => valid(year, month, day),
            _ => None,
        }
    })
}

/// Adds the files that a scanner put in the folder, and moves them away.
pub fn take_from_folder(app: &App, now: SystemTime) -> Result<usize> {
    let folder = &app.config.archive.folder;
    if folder.as_os_str().is_empty() {
        return Ok(0);
    }
    let failed = |e: std::io::Error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{}: {e}", folder.display()));
    let mut count = 0;
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let Ok(about) = std::fs::metadata(&path) else { continue };
        // A scanner may still be writing it.
        let is_quiet = about.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age > Duration::from_secs(10));
        if !about.is_file() || !["pdf", "jpg", "jpeg", "png"].contains(&ending.as_str()) || !is_quiet {
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let added = if about.len() > MOST_BYTES as u64 { Err(AppError::invalid("too large")) } else { std::fs::read(&path).map_err(failed).and_then(|bytes| add(app, "Folder", &name, &bytes)) };
        let to = folder.join(if added.is_ok() { "added" } else { "not added" });
        if let Err(e) = &added {
            eprintln!("archive: {name} was not added: {}", e.message);
        }
        std::fs::create_dir_all(&to).map_err(failed)?;
        let free = (0..).map(|n| to.join(if n == 0 { name.clone() } else { format!("{n}-{name}") })).find(|p| !p.exists());
        std::fs::rename(&path, free.unwrap_or_else(|| to.join(&name))).map_err(failed)?;
        count += usize::from(added.is_ok());
    }
    Ok(count)
}

pub async fn read_new(app: App) {
    let folder = models_folder(&app);
    if MODELS.iter().all(|m| folder.join(m.0).exists()) {
        match open_eyes(&folder) {
            Ok(eyes) => app.apps.archive.set_eyes(eyes),
            Err(e) => eprintln!("archive: reading scans is off: {e}"),
        }
    }
    let mut last_problem = String::new();
    loop {
        let inner = app.clone();
        let taken = tokio::task::spawn_blocking(move || take_from_folder(&inner, SystemTime::now())).await;
        match taken.unwrap_or_else(|_| Err(AppError::invalid("the folder can't be read"))) {
            Ok(_) => last_problem.clear(),
            Err(e) if e.message != last_problem => { eprintln!("archive: {}", e.message); last_problem = e.message; }
            Err(_) => {}
        }
        loop {
            match read_next(&app).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => { eprintln!("archive: {}", e.message); break; }
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(15), app.apps.archive.wake.notified()).await;
    }
}
