//! Bounded wire-format helpers for the legacy CustomServer level API.
//!
//! This module does not perform HTTP, decode map identifiers, or approve map
//! content.  In particular, a parsed [`LevelPayload`] still needs independent
//! hash and native-anchor validation before the game can load it.

use std::collections::HashSet;

pub const MAX_LIST_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_LEVEL_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_LIST_ENTRIES: usize = 9;
pub const MAX_ENCODED_ID_BYTES: usize = 512;

const LIST_TRAILER_PREFIX: &[u8] = b"hasMoreLevels=";
const GHOST_DATA_PREFIX: &[u8] = b"authorGhostData=";
const GHOST_COSMETICS_PREFIX: &[u8] = b"&authorGhostCosmetics=";
const LEVEL_DATA_PREFIX: &[u8] = b"&levelData=";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CustomMapError {
    InvalidPage,
    InvalidIdentifier,
    ResponseTooLarge,
    TooManyEntries,
    InvalidEntry,
    DuplicateField,
    DuplicateIdentifier,
    InvalidTrailer,
    InvalidLevelResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedLevel {
    /// The opaque, base64-shaped API value. It is deliberately not decoded.
    pub encoded_id: String,
    /// The opaque, base64-shaped API value. It is deliberately not decoded.
    pub encoded_author: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelList {
    pub entries: Vec<ListedLevel>,
    pub has_more_levels: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelPayload {
    pub author_ghost_data: Vec<u8>,
    pub author_ghost_cosmetics: Vec<u8>,
    /// Raw bytes from the `levelData=` suffix. Parsing is not approval.
    pub level_data: Vec<u8>,
}

/// Encodes the exact legacy listing request without making a network request.
pub fn encode_level_list_request(page: u32) -> Result<String, CustomMapError> {
    if page == 0 {
        return Err(CustomMapError::InvalidPage);
    }
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("page", &page.to_string());
    serializer.append_pair("withThumbnails", "FALSE");
    Ok(serializer.finish())
}

/// Encodes the opaque level id for `/requestLevel` without decoding or altering it.
pub fn encode_level_request(encoded_id: &str) -> Result<String, CustomMapError> {
    if !valid_base64_token(encoded_id, false) {
        return Err(CustomMapError::InvalidIdentifier);
    }
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("levelName", encoded_id);
    Ok(serializer.finish())
}

/// Parses the literal-backslash-separated response from `/requestLevelList`.
pub fn parse_level_list(response: &[u8]) -> Result<LevelList, CustomMapError> {
    if response.len() > MAX_LIST_RESPONSE_BYTES {
        return Err(CustomMapError::ResponseTooLarge);
    }
    let mut chunks = response.split(|byte| *byte == b'\\').peekable();
    let mut entries = Vec::new();
    let mut ids = HashSet::new();
    let trailer = loop {
        let Some(chunk) = chunks.next() else {
            return Err(CustomMapError::InvalidTrailer);
        };
        if chunks.peek().is_none() {
            break chunk;
        }
        if chunk.is_empty() || entries.len() == MAX_LIST_ENTRIES {
            return Err(if chunk.is_empty() {
                CustomMapError::InvalidEntry
            } else {
                CustomMapError::TooManyEntries
            });
        }
        let entry = parse_listing_entry(chunk)?;
        if !ids.insert(entry.encoded_id.clone()) {
            return Err(CustomMapError::DuplicateIdentifier);
        }
        entries.push(entry);
    };
    let has_more_levels = match trailer.strip_prefix(LIST_TRAILER_PREFIX) {
        Some(b"0") => false,
        Some(b"1") => true,
        _ => return Err(CustomMapError::InvalidTrailer),
    };
    Ok(LevelList {
        entries,
        has_more_levels,
    })
}

/// Parses `/requestLevel` while preserving every byte in its raw level payload.
pub fn parse_level_response(response: &[u8]) -> Result<LevelPayload, CustomMapError> {
    if response.len() > MAX_LEVEL_RESPONSE_BYTES {
        return Err(CustomMapError::ResponseTooLarge);
    }
    let body = response
        .strip_prefix(GHOST_DATA_PREFIX)
        .ok_or(CustomMapError::InvalidLevelResponse)?;
    let (author_ghost_data, body) =
        split_once(body, GHOST_COSMETICS_PREFIX).ok_or(CustomMapError::InvalidLevelResponse)?;
    let (author_ghost_cosmetics, level_data) =
        split_once(body, LEVEL_DATA_PREFIX).ok_or(CustomMapError::InvalidLevelResponse)?;
    Ok(LevelPayload {
        author_ghost_data: author_ghost_data.to_vec(),
        author_ghost_cosmetics: author_ghost_cosmetics.to_vec(),
        level_data: level_data.to_vec(),
    })
}

fn parse_listing_entry(entry: &[u8]) -> Result<ListedLevel, CustomMapError> {
    let text = std::str::from_utf8(entry).map_err(|_| CustomMapError::InvalidEntry)?;
    let mut names = HashSet::new();
    let mut encoded_id = None;
    let mut encoded_author = None;
    for pair in text.split('&') {
        let (name, value) = pair.split_once('=').ok_or(CustomMapError::InvalidEntry)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || !names.insert(name)
        {
            return Err(if names.contains(name) {
                CustomMapError::DuplicateField
            } else {
                CustomMapError::InvalidEntry
            });
        }
        match name {
            "levelId" => encoded_id = Some(value),
            "levelAuthor" => encoded_author = Some(value),
            _ => {}
        }
    }
    let encoded_id = encoded_id.ok_or(CustomMapError::InvalidEntry)?;
    let encoded_author = encoded_author.ok_or(CustomMapError::InvalidEntry)?;
    if !valid_base64_token(encoded_id, false) || !valid_base64_token(encoded_author, true) {
        return Err(CustomMapError::InvalidIdentifier);
    }
    Ok(ListedLevel {
        encoded_id: encoded_id.to_owned(),
        encoded_author: encoded_author.to_owned(),
    })
}

fn split_once<'a>(body: &'a [u8], delimiter: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    body.windows(delimiter.len())
        .position(|part| part == delimiter)
        .map(|index| (&body[..index], &body[index + delimiter.len()..]))
}

fn valid_base64_token(value: &str, allow_empty: bool) -> bool {
    if value.len() > MAX_ENCODED_ID_BYTES || (value.is_empty() && !allow_empty) {
        return false;
    }
    if value.is_empty() {
        return true;
    }
    let bytes = value.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return false;
    }
    let padding = bytes.iter().rev().take_while(|byte| **byte == b'=').count();
    padding <= 2
        && bytes[..bytes.len() - padding]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'+' | b'/'))
        && bytes[bytes.len() - padding..]
            .iter()
            .all(|byte| *byte == b'=')
}

#[cfg(test)]
#[path = "../../tests/unit/services/custom_maps.rs"]
mod tests;
