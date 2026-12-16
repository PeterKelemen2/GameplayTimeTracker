//! The data the client returns, and the checks that turn SGDB's JSON into it.
//!
//! SGDB's JSON is untrusted input. The wire types below are strict about the fields the client
//! uses (a wrong type or a missing field rejects the item) and ignore fields they do not know, so
//! that a new field on SGDB's side does not break every user. Text fields lose control characters
//! and are capped in length before anything else sees them.

use serde::Deserialize;

use crate::SgdbError;

/// The most characters kept of a game name.
const MAX_NAME_CHARS: usize = 256;

/// The most items kept of one list response. SGDB pages its lists at 50; more means something is
/// off, and the cap bounds the work.
pub(crate) const MAX_LIST_ITEMS: usize = 500;

/// A game on SteamGridDB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    /// The SGDB game ID (`game.sgdb_id` on the desktop, the catalog anchor of ADR 0005).
    pub id: u64,
    /// The name, without control characters and at most 256 characters long.
    pub name: String,
    /// True if SGDB's moderators verified the entry.
    pub verified: bool,
    /// The release date as a Unix timestamp in seconds, if SGDB has one.
    pub release_date: Option<i64>,
}

/// The kind of image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetKind {
    /// A square icon (`/icons/game/{id}`).
    Icon,
    /// A wide banner, 1920×620 in SGDB's recommended size (`/heroes/game/{id}`).
    Hero,
}

impl AssetKind {
    /// The path segment of the list endpoint.
    pub(crate) const fn endpoint(self) -> &'static str {
        match self {
            Self::Icon => "icons",
            Self::Hero => "heroes",
        }
    }

    /// The query of the list endpoint: static images only, nothing flagged NSFW, humor or
    /// epilepsy, and only the types that SGDB offers for the kind and the desktop can decode. The
    /// client checks every item again, because the response is not trusted to honor the filter.
    pub(crate) const fn filter_query(self) -> &'static str {
        match self {
            Self::Icon => {
                "types=static&nsfw=false&humor=false&epilepsy=false\
                 &mimes=image/png,image/vnd.microsoft.icon"
            }
            Self::Hero => {
                "types=static&nsfw=false&humor=false&epilepsy=false\
                 &mimes=image/png,image/jpeg,image/webp"
            }
        }
    }

    /// The formats accepted for the kind, in the list and in the download.
    #[must_use]
    pub const fn allowed_formats(self) -> &'static [ImageFormat] {
        match self {
            Self::Icon => &[ImageFormat::Png, ImageFormat::Ico],
            Self::Hero => &[ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp],
        }
    }
}

/// An image format the desktop can decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Ico,
}

impl ImageFormat {
    /// The format of a MIME type such as `image/png; charset=binary`. Parameters and case are
    /// ignored.
    #[must_use]
    pub fn from_mime(mime: &str) -> Option<Self> {
        let essence = mime.split(';').next().unwrap_or("").trim();
        match essence.to_ascii_lowercase().as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/vnd.microsoft.icon" | "image/x-icon" | "image/ico" => Some(Self::Ico),
            _ => None,
        }
    }

    /// The format that the first bytes of a file show (its magic number), if it is one of ours.
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some(Self::Png),
            [0xFF, 0xD8, 0xFF, ..] => Some(Self::Jpeg),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            // ICONDIR: reserved 0, type 1 (icon), then a non-zero image count.
            [0, 0, 1, 0, count_lo, count_hi, ..] if (*count_lo, *count_hi) != (0, 0) => {
                Some(Self::Ico)
            }
            _ => None,
        }
    }
}

/// An image on SteamGridDB, from a list response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// The SGDB asset ID. The cloud proxy fetches an image by this ID, never by URL.
    pub id: u64,
    /// The SGDB game ID that the list was for.
    pub game_id: u64,
    pub kind: AssetKind,
    pub width: u32,
    pub height: u32,
    /// The format the list declares. The download checks the real one again.
    pub format: ImageFormat,
    /// SGDB's community score. Only a tie breaker.
    pub score: i64,
    /// The full image URL from the response. It passed the host allowlist when the list was read,
    /// and the download checks it again, so a hand-made `Asset` gains nothing.
    pub url: String,
}

/// A downloaded image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedImage {
    /// The format found in the bytes (not only the `Content-Type` header).
    pub format: ImageFormat,
    /// The bytes, at most the image cap. Not decoded: the caller decodes them with its own limits.
    pub bytes: Vec<u8>,
}

/// SGDB's response envelope: `{"success": true, "data": ...}`.
#[derive(Deserialize)]
pub(crate) struct Envelope<T> {
    success: bool,
    data: Option<T>,
}

impl<T> Envelope<T> {
    pub(crate) fn into_data(self) -> Result<T, SgdbError> {
        match (self.success, self.data) {
            (true, Some(data)) => Ok(data),
            _ => Err(SgdbError::bad("no data in the response")),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct WireGame {
    id: u64,
    name: String,
    #[serde(default)]
    verified: bool,
    #[serde(default)]
    release_date: Option<i64>,
}

impl WireGame {
    pub(crate) fn into_game(self) -> Option<Game> {
        let name = clean_text(&self.name, MAX_NAME_CHARS);
        if self.id == 0 || name.is_empty() {
            return None;
        }
        Some(Game {
            id: self.id,
            name,
            verified: self.verified,
            release_date: self.release_date,
        })
    }
}

/// One item of an icon or hero list. `nsfw` and `humor` are required: an item that does not say
/// it is safe is dropped. `epilepsy` is the newest flag and defaults to `false` if it is missing;
/// the request already asks SGDB for `epilepsy=false`.
#[derive(Deserialize)]
pub(crate) struct WireAsset {
    id: u64,
    width: u32,
    height: u32,
    mime: String,
    url: String,
    nsfw: bool,
    humor: bool,
    #[serde(default)]
    epilepsy: bool,
    #[serde(default)]
    score: i64,
}

impl WireAsset {
    /// The asset, or `None` if it is flagged, has no size, has a type the kind does not allow, or
    /// has a URL that `url_allowed` rejects.
    pub(crate) fn into_asset(
        self,
        game_id: u64,
        kind: AssetKind,
        url_allowed: impl Fn(&str) -> bool,
    ) -> Option<Asset> {
        if self.nsfw || self.humor || self.epilepsy {
            return None;
        }
        if self.id == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        let format = ImageFormat::from_mime(&self.mime)?;
        if !kind.allowed_formats().contains(&format) {
            return None;
        }
        if !url_allowed(&self.url) {
            return None;
        }
        Some(Asset {
            id: self.id,
            game_id,
            kind,
            width: self.width,
            height: self.height,
            format,
            score: self.score,
            url: self.url,
        })
    }
}

/// `text` without control characters, trimmed, and cut to `max_chars` characters.
fn clean_text(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    cleaned.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_types() {
        assert_eq!(ImageFormat::from_mime("image/png"), Some(ImageFormat::Png));
        assert_eq!(
            ImageFormat::from_mime(" Image/JPEG ; q=1"),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            ImageFormat::from_mime("image/vnd.microsoft.icon"),
            Some(ImageFormat::Ico)
        );
        assert_eq!(ImageFormat::from_mime("image/svg+xml"), None);
        assert_eq!(ImageFormat::from_mime("text/html"), None);
        assert_eq!(ImageFormat::from_mime(""), None);
    }

    #[test]
    fn magic_numbers() {
        assert_eq!(
            ImageFormat::sniff(b"\x89PNG\r\n\x1a\n...."),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            ImageFormat::sniff(b"\xff\xd8\xff\xe0"),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            ImageFormat::sniff(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            ImageFormat::sniff(&[0, 0, 1, 0, 1, 0]),
            Some(ImageFormat::Ico)
        );
        assert_eq!(ImageFormat::sniff(&[0, 0, 1, 0, 0, 0]), None);
        assert_eq!(ImageFormat::sniff(b"<html>"), None);
        assert_eq!(ImageFormat::sniff(b"\x89PN"), None);
        assert_eq!(ImageFormat::sniff(b""), None);
    }

    #[test]
    fn names_lose_control_characters_and_are_capped() {
        let wire = WireGame {
            id: 7,
            name: format!(" Half\u{0}-Life\u{1b}[31m\n{}", "x".repeat(400)),
            verified: true,
            release_date: None,
        };
        let game = wire.into_game().unwrap();
        assert!(game.name.starts_with("Half-Life[31m"));
        assert!(!game.name.chars().any(char::is_control));
        assert_eq!(game.name.chars().count(), MAX_NAME_CHARS - 1);
    }

    #[test]
    fn games_without_id_or_name_are_dropped() {
        let no_id = WireGame {
            id: 0,
            name: "A".into(),
            verified: false,
            release_date: None,
        };
        let blank = WireGame {
            id: 1,
            name: "\u{7}\u{7} ".into(),
            verified: false,
            release_date: None,
        };
        assert!(no_id.into_game().is_none());
        assert!(blank.into_game().is_none());
    }

    fn wire_asset() -> WireAsset {
        WireAsset {
            id: 1,
            width: 256,
            height: 256,
            mime: "image/png".into(),
            url: "https://cdn2.steamgriddb.com/icon/a.png".into(),
            nsfw: false,
            humor: false,
            epilepsy: false,
            score: 0,
        }
    }

    #[test]
    fn flagged_or_odd_assets_are_dropped() {
        let ok = |_: &str| true;
        assert!(wire_asset().into_asset(1, AssetKind::Icon, ok).is_some());
        for change in [
            (|a: &mut WireAsset| a.nsfw = true) as fn(&mut WireAsset),
            |a| a.humor = true,
            |a| a.epilepsy = true,
            |a| a.width = 0,
            |a| a.id = 0,
            |a| a.mime = "image/gif".into(),
            // JPEG is not an icon type.
            |a| a.mime = "image/jpeg".into(),
        ] {
            let mut asset = wire_asset();
            change(&mut asset);
            assert!(asset.into_asset(1, AssetKind::Icon, ok).is_none());
        }
        assert!(
            wire_asset()
                .into_asset(1, AssetKind::Icon, |_| false)
                .is_none()
        );
    }

    #[test]
    fn asset_items_need_their_safety_flags() {
        let missing_nsfw =
            r#"{"id":1,"width":1,"height":1,"mime":"image/png","url":"u","humor":false}"#;
        assert!(serde_json::from_str::<WireAsset>(missing_nsfw).is_err());
        let wrong_type = r#"{"id":"1","width":1,"height":1,"mime":"image/png","url":"u","nsfw":false,"humor":false}"#;
        assert!(serde_json::from_str::<WireAsset>(wrong_type).is_err());
        let extra_field = r#"{"id":1,"width":1,"height":1,"mime":"image/png","url":"u","nsfw":false,"humor":false,"new":[1]}"#;
        assert!(serde_json::from_str::<WireAsset>(extra_field).is_ok());
    }
}
