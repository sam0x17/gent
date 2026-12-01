//! The inline file used for an encrypted handoff in a standard Gent message.
pub const MEDIA_TYPE: &str = "application/x-gent-age";
pub const FILENAME: &str = "handoff.age";
pub const MAX_SECRET_BYTES: usize = 32 * 1024;
pub const MAX_ARMOR_BYTES: usize = crate::MAX_TEXT_BYTES;
