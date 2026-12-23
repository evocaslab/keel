//! What an upload really is, and images without their metadata.
//!
//! [`sniff`] reads the type from the first bytes, never from a name or a client's `Content-Type`.
//! [`strip_image_metadata`] rewrites a JPEG, PNG or WebP container without EXIF (location, camera), XMP, comments,
//! text and anything after the image end. Pixels are not decoded or re-encoded, and the colour profile stays. Only
//! the parts a viewer needs are copied, so an unknown part is dropped, not passed on. The one EXIF value kept is the
//! orientation, in a new block of its own, or the picture would show turned.
//!
//! This is not a malware scan, and a file that passes can still be broken inside its compressed data.

use std::fmt;

/// A type [`sniff`] recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MediaType {
    /// A JPEG image.
    Jpeg,
    /// A PNG image.
    Png,
    /// A GIF image.
    Gif,
    /// A WebP image.
    Webp,
    /// A PDF document.
    Pdf,
    /// A ZIP archive, which office documents also are.
    Zip,
}

impl MediaType {
    /// The MIME type.
    #[must_use]
    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Pdf => "application/pdf",
            Self::Zip => "application/zip",
        }
    }
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The type the first bytes of a file declare (16 are enough), or `None`.
#[must_use]
pub fn sniff(head: &[u8]) -> Option<MediaType> {
    if head.starts_with(b"\xff\xd8\xff") {
        Some(MediaType::Jpeg)
    } else if head.starts_with(PNG_SIGNATURE) {
        Some(MediaType::Png)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(MediaType::Gif)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Some(MediaType::Webp)
    } else if head.starts_with(b"%PDF-") {
        Some(MediaType::Pdf)
    } else if head.starts_with(b"PK\x03\x04") {
        Some(MediaType::Zip)
    } else {
        None
    }
}

/// The limits of one kind of image; the caller sets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageCaps {
    /// The longest file, in bytes.
    pub max_bytes: u64,
    /// The most pixels (width times height), checked from the header: a small file can declare a huge picture.
    pub max_pixels: u64,
}

/// Why an image was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaError {
    /// Longer than [`ImageCaps::max_bytes`].
    TooLarge,
    /// More pixels than [`ImageCaps::max_pixels`].
    TooManyPixels,
    /// Not a JPEG, PNG or WebP.
    Unsupported,
    /// The container is broken; the reason is safe to show.
    Malformed(&'static str),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("the image file is too large"),
            Self::TooManyPixels => f.write_str("the image has too many pixels"),
            Self::Unsupported => f.write_str("not a JPEG, PNG or WebP image"),
            Self::Malformed(reason) => write!(f, "broken image: {reason}"),
        }
    }
}

impl std::error::Error for MediaError {}

/// An image without its metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct CleanImage {
    /// The rewritten file.
    pub bytes: Vec<u8>,
    /// Its type.
    pub media_type: MediaType,
    /// Width in pixels, before `orientation` is applied.
    pub width: u32,
    /// Height in pixels, before `orientation` is applied.
    pub height: u32,
    /// The EXIF orientation, `1` to `8` (`1` = upright). A service that re-encodes applies it and needs no EXIF.
    pub orientation: u16,
}

impl fmt::Debug for CleanImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CleanImage")
            .field("media_type", &self.media_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("orientation", &self.orientation)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Rewrite a JPEG, PNG or WebP without its metadata, within `caps`.
///
/// # Errors
///
/// [`MediaError`]: over a cap, another type, or a broken container. Nothing is passed through unchecked.
pub fn strip_image_metadata(bytes: &[u8], caps: ImageCaps) -> Result<CleanImage, MediaError> {
    if bytes.len() as u64 > caps.max_bytes {
        return Err(MediaError::TooLarge);
    }
    match sniff(bytes) {
        Some(MediaType::Jpeg) => jpeg(bytes, caps),
        Some(MediaType::Png) => png(bytes, caps),
        Some(MediaType::Webp) => webp(bytes, caps),
        _ => Err(MediaError::Unsupported),
    }
}

const CUT: MediaError = MediaError::Malformed("cut short");

/// Take `n` bytes off the front of `rest`.
fn take<'a>(rest: &mut &'a [u8], n: usize) -> Result<&'a [u8], MediaError> {
    let (head, tail) = rest.split_at_checked(n).ok_or(CUT)?;
    *rest = tail;
    Ok(head)
}

fn array<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], MediaError> {
    take(rest, N)?.try_into().map_err(|_| CUT)
}

fn within(width: u32, height: u32, caps: ImageCaps) -> Result<(), MediaError> {
    if width == 0 || height == 0 {
        Err(MediaError::Malformed("zero width or height"))
    } else if u64::from(width) * u64::from(height) > caps.max_pixels {
        Err(MediaError::TooManyPixels)
    } else {
        Ok(())
    }
}

/// The orientation tag of a TIFF block (the body of EXIF); `1` when absent or unreadable.
fn orientation_of(tiff: &[u8]) -> u16 {
    fn read(tiff: &[u8]) -> Option<u16> {
        let big = match tiff.get(..2)? {
            b"MM" => true,
            b"II" => false,
            _ => return None,
        };
        let u16_at = |at: usize| -> Option<u16> {
            let pair = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
            Some(if big {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            })
        };
        let u32_at = |at: usize| -> Option<u32> {
            let four = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
            Some(if big {
                u32::from_be_bytes(four)
            } else {
                u32::from_le_bytes(four)
            })
        };
        let directory = usize::try_from(u32_at(4)?).ok()?;
        for index in 0..usize::from(u16_at(directory)?) {
            let entry = directory.checked_add(2 + index * 12)?;
            if u16_at(entry)? == 0x0112 && u16_at(entry.checked_add(2)?)? == 3 {
                return u16_at(entry.checked_add(8)?);
            }
        }
        None
    }
    read(tiff).filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

/// A TIFF block that holds the orientation and nothing else.
fn orientation_tiff(orientation: u16) -> [u8; 26] {
    let mut tiff = *b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\0\0\0\0\0\0\0";
    tiff[18..20].copy_from_slice(&orientation.to_be_bytes());
    tiff
}

fn jpeg_segment(out: &mut Vec<u8>, marker: u8, payload: &[u8]) -> Result<(), MediaError> {
    let length =
        u16::try_from(payload.len() + 2).map_err(|_| MediaError::Malformed("segment too long"))?;
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// The length of the compressed data at the front of `rest`: up to the next marker that is not part of it.
fn scan_length(rest: &[u8]) -> Result<usize, MediaError> {
    rest.windows(2)
        .position(|pair| pair[0] == 0xff && !matches!(pair[1], 0x00 | 0xd0..=0xd7 | 0xff))
        .ok_or(CUT)
}

fn jpeg(bytes: &[u8], caps: ImageCaps) -> Result<CleanImage, MediaError> {
    let mut rest = bytes;
    let mut out = take(&mut rest, 2)?.to_vec();
    // Where the orientation block goes: after the start marker and the JFIF header.
    let mut exif_at = out.len();
    let mut size = None;
    let mut orientation = 1;
    let mut scanned = false;
    loop {
        if array::<1>(&mut rest)? != [0xff] {
            return Err(MediaError::Malformed("no marker where one is due"));
        }
        let [mut marker] = array(&mut rest)?;
        while marker == 0xff {
            [marker] = array(&mut rest)?;
        }
        match marker {
            0xd9 => break,
            0x01 | 0xd0..=0xd7 => out.extend_from_slice(&[0xff, marker]),
            0x00 | 0xd8 | 0xde | 0xdf => return Err(MediaError::Malformed("unexpected marker")),
            _ => {
                let length = usize::from(u16::from_be_bytes(array(&mut rest)?));
                let payload = take(&mut rest, length.checked_sub(2).ok_or(CUT)?)?;
                match marker {
                    // JFIF, without its thumbnail.
                    0xe0 if payload.starts_with(b"JFIF\0") => {
                        let mut header = payload.get(..12).ok_or(CUT)?.to_vec();
                        header.extend_from_slice(&[0, 0]);
                        jpeg_segment(&mut out, marker, &header)?;
                        exif_at = out.len();
                    }
                    0xe1 => {
                        if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                            orientation = orientation_of(tiff);
                        }
                    }
                    0xe2 if payload.starts_with(b"ICC_PROFILE\0") => {
                        jpeg_segment(&mut out, marker, payload)?;
                    }
                    // Adobe: says how the colours are stored.
                    0xee if payload.starts_with(b"Adobe") => {
                        jpeg_segment(&mut out, marker, payload.get(..12).ok_or(CUT)?)?;
                    }
                    // Frame headers.
                    0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                        let &[_, h0, h1, w0, w1] = payload.first_chunk::<5>().ok_or(CUT)?;
                        let width = u32::from(u16::from_be_bytes([w0, w1]));
                        let height = u32::from(u16::from_be_bytes([h0, h1]));
                        within(width, height, caps)?;
                        if size.replace((width, height)).is_some() {
                            return Err(MediaError::Malformed("two frame headers"));
                        }
                        jpeg_segment(&mut out, marker, payload)?;
                    }
                    // Tables, restart interval, line count.
                    0xc4 | 0xcc | 0xdb | 0xdc | 0xdd => jpeg_segment(&mut out, marker, payload)?,
                    0xda => {
                        jpeg_segment(&mut out, marker, payload)?;
                        let length = scan_length(rest)?;
                        out.extend_from_slice(take(&mut rest, length)?);
                        scanned = true;
                    }
                    _ => {}
                }
            }
        }
    }
    out.extend_from_slice(&[0xff, 0xd9]);
    let (width, height) = size
        .filter(|_| scanned)
        .ok_or(MediaError::Malformed("no image data"))?;
    if orientation != 1 {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(&orientation_tiff(orientation));
        let mut block = Vec::new();
        jpeg_segment(&mut block, 0xe1, &payload)?;
        out.splice(exif_at..exif_at, block);
    }
    Ok(CleanImage {
        bytes: out,
        media_type: MediaType::Jpeg,
        width,
        height,
        orientation,
    })
}

/// CRC-32 as PNG uses it.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = u32::MAX;
    for byte in parts.iter().copied().flatten() {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn png(bytes: &[u8], caps: ImageCaps) -> Result<CleanImage, MediaError> {
    let mut rest = bytes;
    let mut out = take(&mut rest, PNG_SIGNATURE.len())?.to_vec();
    let mut size = None;
    let mut exif_at = 0;
    let mut orientation = 1;
    let mut data = false;
    loop {
        let length = u32::from_be_bytes(array(&mut rest)?);
        let kind: [u8; 4] = array(&mut rest)?;
        let payload = take(&mut rest, usize::try_from(length).map_err(|_| CUT)?)?;
        let crc: [u8; 4] = array(&mut rest)?;
        if size.is_none() != (&kind == b"IHDR") {
            return Err(MediaError::Malformed("IHDR must come first, once"));
        }
        match &kind {
            b"IHDR" => {
                let mut header = payload;
                let width = u32::from_be_bytes(array(&mut header)?);
                let height = u32::from_be_bytes(array(&mut header)?);
                within(width, height, caps)?;
                size = Some((width, height));
            }
            b"eXIf" => {
                orientation = orientation_of(payload);
                continue;
            }
            b"IDAT" => data = true,
            b"PLTE" | b"IEND" | b"tRNS" | b"cHRM" | b"gAMA" | b"iCCP" | b"sBIT" | b"sRGB"
            | b"cICP" | b"mDCV" | b"cLLI" | b"bKGD" | b"hIST" | b"pHYs" | b"acTL" | b"fcTL"
            | b"fdAT" => {}
            // A capital first letter: a viewer cannot do without it, and it is not one we know.
            [first, ..] if first.is_ascii_uppercase() => {
                return Err(MediaError::Malformed("unknown critical chunk"));
            }
            _ => continue,
        }
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(payload);
        out.extend_from_slice(&crc);
        if &kind == b"IHDR" {
            exif_at = out.len();
        }
        if &kind == b"IEND" {
            break;
        }
    }
    let (width, height) = size
        .filter(|_| data)
        .ok_or(MediaError::Malformed("no image data"))?;
    if orientation != 1 {
        let tiff = orientation_tiff(orientation);
        let mut block = vec![0, 0, 0, 26];
        block.extend_from_slice(b"eXIf");
        block.extend_from_slice(&tiff);
        block.extend_from_slice(&crc32(&[b"eXIf", &tiff]).to_be_bytes());
        out.splice(exif_at..exif_at, block);
    }
    Ok(CleanImage {
        bytes: out,
        media_type: MediaType::Png,
        width,
        height,
        orientation,
    })
}

/// The next RIFF chunk of `rest`: its name and data. An odd length is followed by a pad byte.
fn riff_chunk<'a>(rest: &mut &'a [u8]) -> Result<([u8; 4], &'a [u8]), MediaError> {
    let name = array(rest)?;
    let length = usize::try_from(u32::from_le_bytes(array(rest)?)).map_err(|_| CUT)?;
    let data = take(rest, length)?;
    if length % 2 == 1 && !rest.is_empty() {
        take(rest, 1)?;
    }
    Ok((name, data))
}

fn push_riff(out: &mut Vec<u8>, name: [u8; 4], data: &[u8]) -> Result<(), MediaError> {
    let length = u32::try_from(data.len()).map_err(|_| MediaError::Malformed("chunk too long"))?;
    out.extend_from_slice(&name);
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    Ok(())
}

/// The picture size a `VP8 ` or `VP8L` bit stream declares, checked against the cap.
fn bitstream_size(name: [u8; 4], data: &[u8], caps: ImageCaps) -> Result<(u32, u32), MediaError> {
    let (width, height) = if &name == b"VP8L" {
        let &[magic, b0, b1, b2, b3] = data.first_chunk::<5>().ok_or(CUT)?;
        if magic != 0x2f {
            return Err(MediaError::Malformed("not a VP8L stream"));
        }
        let bits = u32::from_le_bytes([b0, b1, b2, b3]);
        ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
    } else {
        let &[_, _, _, s0, s1, s2, w0, w1, h0, h1] = data.first_chunk::<10>().ok_or(CUT)?;
        if [s0, s1, s2] != [0x9d, 0x01, 0x2a] {
            return Err(MediaError::Malformed("not a VP8 key frame"));
        }
        (
            u32::from(u16::from_le_bytes([w0, w1]) & 0x3fff),
            u32::from(u16::from_le_bytes([h0, h1]) & 0x3fff),
        )
    };
    within(width, height, caps)?;
    Ok((width, height))
}

/// One animation frame with only its picture parts.
fn webp_frame(data: &[u8], caps: ImageCaps) -> Result<Vec<u8>, MediaError> {
    let mut rest = data;
    let mut frame = take(&mut rest, 16)?.to_vec();
    while !rest.is_empty() {
        let (name, inner) = riff_chunk(&mut rest)?;
        match &name {
            b"VP8 " | b"VP8L" => {
                bitstream_size(name, inner, caps)?;
            }
            b"ALPH" => {}
            _ => continue,
        }
        push_riff(&mut frame, name, inner)?;
    }
    Ok(frame)
}

fn webp(bytes: &[u8], caps: ImageCaps) -> Result<CleanImage, MediaError> {
    let mut file = bytes;
    take(&mut file, 4)?;
    let declared = usize::try_from(u32::from_le_bytes(array(&mut file)?)).map_err(|_| CUT)?;
    // What follows the declared length is not part of the image.
    let mut rest = take(&mut file, declared)?;
    take(&mut rest, 4)?;
    let mut chunks = Vec::new();
    // The extended header's data, rewritten once the orientation is known.
    let mut extended: Option<[u8; 10]> = None;
    let mut size = None;
    let mut orientation = 1;
    let mut picture = false;
    while !rest.is_empty() {
        let (name, data) = riff_chunk(&mut rest)?;
        match &name {
            b"VP8X" => {
                if extended.is_some() || picture || !chunks.is_empty() {
                    return Err(MediaError::Malformed("VP8X must come first, once"));
                }
                let header: [u8; 10] = data.try_into().map_err(|_| CUT)?;
                let [.., w0, w1, w2, h0, h1, h2] = header;
                let width = u32::from_le_bytes([w0, w1, w2, 0]) + 1;
                let height = u32::from_le_bytes([h0, h1, h2, 0]) + 1;
                within(width, height, caps)?;
                size = Some((width, height));
                extended = Some(header);
            }
            b"VP8 " | b"VP8L" => {
                let found = bitstream_size(name, data, caps)?;
                size.get_or_insert(found);
                picture = true;
                push_riff(&mut chunks, name, data)?;
            }
            b"ANMF" => {
                picture = true;
                push_riff(&mut chunks, name, &webp_frame(data, caps)?)?;
            }
            b"ICCP" | b"ANIM" | b"ALPH" => push_riff(&mut chunks, name, data)?,
            b"EXIF" => {
                orientation = orientation_of(data.strip_prefix(b"Exif\0\0").unwrap_or(data));
            }
            _ => {}
        }
    }
    let (width, height) = size
        .filter(|_| picture)
        .ok_or(MediaError::Malformed("no image data"))?;
    let mut body = b"WEBP".to_vec();
    if let Some(mut header) = extended {
        // Flags: 0x08 = an EXIF chunk follows, 0x04 = an XMP chunk follows.
        header[0] &= !0x0c;
        if orientation != 1 {
            header[0] |= 0x08;
        }
        push_riff(&mut body, *b"VP8X", &header)?;
    } else {
        // Without the extended header the format allows no EXIF.
        orientation = 1;
    }
    body.append(&mut chunks);
    if orientation != 1 {
        push_riff(&mut body, *b"EXIF", &orientation_tiff(orientation))?;
    }
    let mut out = Vec::new();
    push_riff(&mut out, *b"RIFF", &body)?;
    Ok(CleanImage {
        bytes: out,
        media_type: MediaType::Webp,
        width,
        height,
        orientation,
    })
}
