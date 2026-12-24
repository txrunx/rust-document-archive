//! Reads the words in pictures of paper, on this computer.

use crate::error::{AppError, Result};
use crate::App;
use axum::http::StatusCode;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{page::Page, LoadPdfError, Pdf};
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::RgbImage;
use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// A word and its place, from the left and from the top.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Word { pub text: String, pub left: f64, pub top: f64, pub right: f64, pub bottom: f64, pub bold: bool }

type Lines = Vec<Vec<Word>>;
/// Reads the lines of words in a picture.
pub type Eyes = Arc<dyn Fn(&RgbImage) -> std::result::Result<Lines, String> + Send + Sync>;

/// What reading scans needs: (file, fingerprint). They are made by the ocrs project.
const MODELS: [(&str, &str); 2] = [
    ("text-detection.onnx", "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe"),
    ("text-recognition.onnx", "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5"),
];
pub const MODELS_FROM: &str = "https://ocrs-models.s3-accelerate.amazonaws.com";
const MOST_MODEL_BYTES: usize = 40 * 1024 * 1024;
/// About 200 dots per inch on A4, which is what the reader likes best.
const PAGE_WIDTH: f32 = 1650.0;

/// The eyes of one app. They open when the two files are there.
#[derive(Default)]
pub struct Sight(RwLock<Option<Eyes>>);

impl Sight {
    pub fn set(&self, eyes: Eyes) { *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(eyes); }

    pub fn is_on(&self, app: &App) -> bool {
        self.0.read().unwrap_or_else(|e| e.into_inner()).is_some() || MODELS.iter().all(|m| models_folder(app).join(m.0).exists())
    }

    /// Opening takes about a second, the first time.
    pub fn eyes(&self, app: &App) -> Option<Eyes> {
        if let Some(eyes) = self.0.read().unwrap_or_else(|e| e.into_inner()).clone() { return Some(eyes) }
        if !self.is_on(app) { return None }
        match open_eyes(&models_folder(app)) {
            Ok(eyes) => { self.set(eyes.clone()); Some(eyes) }
            Err(e) => { eprintln!("reading scans is off: {e}"); None }
        }
    }
}

fn models_folder(app: &App) -> PathBuf {
    app.config.server.data_file.parent().unwrap_or(Path::new(".")).join("models")
}

fn open_eyes(folder: &Path) -> std::result::Result<Eyes, String> {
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
        Ok(texts.into_iter().flatten().map(|line| line.words().map(|w| {
            let r = w.bounding_rect();
            Word { text: w.to_string(), left: r.left().into(), top: r.top().into(), right: r.right().into(), bottom: r.bottom().into(), bold: false }
        }).collect()).collect())
    }))
}

/// Fetches the two files that reading scans needs.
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
        // Another app may look for the file while it is written.
        let part = folder.join(format!("{name}.part"));
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&part, &bytes)).and_then(|()| std::fs::rename(&part, folder.join(name))).map_err(|e| failed(e.to_string()))?;
    }
    Ok(())
}

pub fn open_pdf(bytes: Vec<u8>) -> std::result::Result<Pdf, String> {
    Pdf::new(bytes).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "This PDF is locked with a password. Save it without one and add it again".to_owned(),
        LoadPdfError::Invalid => "This PDF is damaged".to_owned(),
    })
}

/// Draws a page the way the eyes like it.
pub fn draw<'a>(page: &'a Page<'a>, cache: &RenderCache<'a>) -> Option<RgbImage> {
    let (width, height) = page.render_dimensions();
    let scale = (PAGE_WIDTH / width.max(1.0)).min(2.0 * PAGE_WIDTH / height.max(1.0));
    let white = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE };
    let drawn = hayro::render(page, cache, &InterpreterSettings::default(), &RenderSettings::default(), &white);
    let colors = drawn.data_as_u8_slice().chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
    RgbImage::from_raw(drawn.width().into(), drawn.height().into(), colors)
}
