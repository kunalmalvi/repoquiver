//! User-facing error codes shown in tool output.

use std::fmt;

#[derive(Debug, Clone)]
pub struct AppError {
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}

pub fn invalid_input(field: &str, reason: &str) -> AppError {
    AppError {
        code: "INVALID_INPUT",
        message: format!("invalid {field}: {reason}"),
    }
}

pub fn not_found(resource: &str) -> AppError {
    AppError {
        code: "NOT_FOUND",
        message: format!("{resource} not found"),
    }
}
