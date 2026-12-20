use std::fmt;

/// An error whose text is meant for the user, such as "that member isn't jailed".
/// Anything else is logged and shown as a generic failure.
#[derive(Debug)]
pub struct Notice(pub String);

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Notice {}

pub fn notice(text: impl Into<String>) -> anyhow::Error {
    Notice(text.into()).into()
}
