//! Video pictures decoded outside the browser.
//!
//! With [`VideoMode::Decoded`] the shim does not seek a page's `<video>`
//! elements. It asks the project server for the clip's description and for
//! the picture of each frame, which a [`VideoFrames`] provider decodes, and
//! shows that picture in place of the element's own (see `shim.js`). A clip
//! the provider cannot serve keeps the element's own seek, and the page
//! reports it.
//!
//! The server only serves pictures of a clip the page itself may load: a
//! file of the project (resolved and confined like any other request) or the
//! local file mapped for its exact URL. Nothing else (other hosts, `blob:`
//! and `data:` URLs, media streams) is decoded.

use std::path::Path;
use std::sync::Arc;

/// How a page's `<video>` elements get their pictures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VideoMode {
    /// Each element is sought and shows Chrome's own picture; nothing is
    /// reported.
    #[default]
    Element,
    /// Pictures come from the server's [`VideoFrames`] provider; an element
    /// whose clip it cannot serve is sought instead and reported.
    Decoded,
    /// No provider (the text says why): every element is sought and
    /// reported with that reason.
    Unavailable(String),
}

/// What a provider knows about a clip.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipInfo {
    /// Size of the decoded pictures.
    pub width: u32,
    pub height: u32,
    /// The rate pictures are numbered at: picture `i` is shown from
    /// `i * fps_den / fps_num` seconds.
    pub fps_num: u32,
    pub fps_den: u32,
    /// Length of the video stream in seconds.
    pub duration: f64,
}

/// Decodes the pictures of local video files.
pub trait VideoFrames: Send + Sync {
    /// The description of the clip in `file`, or why it cannot be served.
    fn info(&self, file: &Path) -> Result<ClipInfo, String>;
    /// Picture `index` of the clip in `file` as unpremultiplied RGBA,
    /// `width * height * 4` bytes. An index past the end gives the last
    /// picture.
    fn frame(&self, file: &Path, index: u64) -> Result<Arc<Vec<u8>>, String>;
}

/// The header of a 32-bit BMP whose pixels are `width * height` RGBA
/// quadruples (unpremultiplied), rows top-down: a `BITMAPV4HEADER` whose bit
/// masks name the bytes in RGBA order, so the pixels follow the header as
/// they are. The browser decodes it without loss or colour conversion.
pub fn bmp_header(width: u32, height: u32) -> Vec<u8> {
    const FILE_HEADER: u32 = 14;
    const INFO_HEADER: u32 = 108;
    let data_len = width as u64 * height as u64 * 4;
    let offset = FILE_HEADER + INFO_HEADER;
    let mut out = Vec::with_capacity(offset as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((offset as u64 + data_len).min(u32::MAX as u64) as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&INFO_HEADER.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    // Negative: rows from the top.
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
    out.extend_from_slice(&(data_len.min(u32::MAX as u64) as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // Red, green, blue and alpha masks of a little-endian pixel: bytes
    // R, G, B, A.
    for mask in [0x0000_00ffu32, 0x0000_ff00, 0x00ff_0000, 0xff00_0000] {
        out.extend_from_slice(&mask.to_le_bytes());
    }
    // LCS_CALIBRATED_RGB with zero endpoints and gamma: no colour space.
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 36]);
    out.extend_from_slice(&[0u8; 12]);
    out
}

/// The description the shim reads, as JSON.
pub(crate) fn info_json(info: &ClipInfo) -> String {
    serde_json::json!({
        "ok": true,
        "width": info.width,
        "height": info.height,
        "fps_num": info.fps_num,
        "fps_den": info.fps_den,
        "duration": info.duration,
    })
    .to_string()
}

/// Why a clip is not served, as the JSON the shim reads.
pub(crate) fn refusal_json(reason: &str) -> String {
    serde_json::json!({"ok": false, "reason": reason}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_header_describes_top_down_rgba_pixels() {
        let b = bmp_header(2, 1);
        assert_eq!(b.len(), 122);
        assert_eq!(&b[..2], b"BM");
        assert_eq!(u32::from_le_bytes(b[2..6].try_into().unwrap()), 122 + 8);
        assert_eq!(u32::from_le_bytes(b[10..14].try_into().unwrap()), 122);
        assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), -1);
        assert_eq!(u16::from_le_bytes(b[28..30].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(b[30..34].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(b[54..58].try_into().unwrap()), 0xff);
        assert_eq!(
            u32::from_le_bytes(b[66..70].try_into().unwrap()),
            0xff00_0000
        );
    }
}
