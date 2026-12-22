//! Form parts and checks for what people type, shared by the apps.

use crate::date::Date;
use crate::error::{AppError, Result};

/// Trims a text and refuses one that is too long.
pub fn text(value: &str, label: &str, max: usize) -> Result<String> {
    // Browsers send line breaks as \r\n.
    let value = value.replace("\r\n", "\n").trim().to_owned();
    if value.chars().count() > max {
        return Err(AppError::invalid(format!("{label} must be at most {max} characters")));
    }
    Ok(value)
}

/// Like `text`, but it can't be empty.
pub fn required(value: &str, label: &str, max: usize) -> Result<String> {
    let value = text(value, label, max)?;
    if value.is_empty() { Err(AppError::invalid(format!("{label} can't be empty"))) } else { Ok(value) }
}

pub fn date(value: &str, label: &str) -> Result<Option<Date>> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    Date::parse(value).map(Some).ok_or_else(|| AppError::invalid(format!("{label} is not a valid date")))
}

