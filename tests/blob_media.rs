//! `blob::media`: types from magic bytes, and images that lose their metadata. The images here are built by hand:
//! only their containers matter, the compressed data is filler.

use keel::blob::media::{ImageCaps, MediaError, MediaType, sniff, strip_image_metadata};
use proptest::prelude::*;

const CAPS: ImageCaps = ImageCaps {
    max_bytes: 4096,
    max_pixels: 100,
};
/// What must not survive a strip.
const PRIVATE: &[u8] = b"PRIVATE";

fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

/// EXIF with orientation 6 and a made-up private tail.
fn tiff() -> Vec<u8> {
    let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
    tiff.extend_from_slice(PRIVATE);
    tiff
}

fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(payload.len() + 2).expect("short");
    [&[0xff, marker][..], &length.to_be_bytes(), payload].concat()
}

fn jpeg(width: u8, height: u8) -> Vec<u8> {
    [
        vec![0xff, 0xd8],
        segment(0xe0, b"JFIF\0\x01\x02\x00\x00\x01\x00\x01\x01\x01PRIVATE"),
        segment(0xe1, &[&b"Exif\0\0"[..], &tiff()].concat()),
        segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0PRIVATE"),
        segment(0xfe, PRIVATE),
        segment(0xdb, &[0; 65]),
        segment(0xc0, &[8, 0, height, 0, width, 1, 1, 0x11, 0]),
        segment(0xda, &[1, 1, 0, 0, 63, 0]),
        // Entropy data with a stuffed byte and a restart marker.
        vec![0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56, 0xff, 0xd9],
        PRIVATE.to_vec(),
    ]
    .concat()
}

fn png_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).expect("short");
    // The check value is not verified, so zero will do.
    [&length.to_be_bytes()[..], &kind, data, &[0; 4]].concat()
}

fn png(width: u8, height: u8) -> Vec<u8> {
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        png_chunk(*b"IHDR", &[0, 0, 0, width, 0, 0, 0, height, 8, 2, 0, 0, 0]),
        png_chunk(*b"tEXt", b"Comment\0PRIVATE"),
        png_chunk(*b"eXIf", &tiff()),
        png_chunk(*b"prVt", PRIVATE),
        png_chunk(*b"IDAT", &[1, 2, 3]),
        png_chunk(*b"IEND", &[]),
        PRIVATE.to_vec(),
    ]
    .concat()
}

fn riff(name: [u8; 4], data: &[u8]) -> Vec<u8> {
    let length = u32::try_from(data.len()).expect("short");
    let pad: &[u8] = if data.len() % 2 == 1 { &[0] } else { &[] };
    [&name[..], &length.to_le_bytes(), data, pad].concat()
}

fn webp(width: u8, height: u8) -> Vec<u8> {
    let body = [
        b"WEBP".to_vec(),
        riff(
            *b"VP8X",
            &[0x0c, 0, 0, 0, width - 1, 0, 0, height - 1, 0, 0],
        ),
        riff(
            *b"VP8 ",
            &[0, 0, 0, 0x9d, 0x01, 0x2a, width, 0, height, 0, 7],
        ),
        riff(*b"EXIF", &tiff()),
        riff(*b"XMP ", PRIVATE),
    ]
    .concat();
    [riff(*b"RIFF", &body), PRIVATE.to_vec()].concat()
}

#[test]
fn each_format_loses_its_metadata_and_keeps_its_orientation() {
    for (input, media_type) in [
        (jpeg(8, 4), MediaType::Jpeg),
        (png(8, 4), MediaType::Png),
        (webp(8, 4), MediaType::Webp),
    ] {
        let clean = strip_image_metadata(&input, CAPS).expect("a sound image");
        assert_eq!(
            (clean.media_type, clean.width, clean.height),
            (media_type, 8, 4)
        );
        assert_eq!(clean.orientation, 6, "{media_type:?}");
        assert!(!holds(&clean.bytes, PRIVATE), "{media_type:?}");
        assert_eq!(sniff(&clean.bytes), Some(media_type));
        let again = strip_image_metadata(&clean.bytes, CAPS).expect("still sound");
        assert_eq!(again, clean, "stripping twice changes nothing more");
    }
}

#[test]
fn the_compressed_data_is_copied_as_it_is() {
    let clean = strip_image_metadata(&jpeg(8, 4), CAPS).expect("jpeg");
    assert!(holds(
        &clean.bytes,
        &[0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56, 0xff, 0xd9]
    ));
    assert!(clean.bytes.ends_with(&[0xff, 0xd9]));
}

#[test]
fn the_caps_and_the_type_are_enforced() {
    let small = ImageCaps {
        max_bytes: 10,
        ..CAPS
    };
    assert_eq!(
        strip_image_metadata(&jpeg(8, 4), small),
        Err(MediaError::TooLarge)
    );
    for input in [jpeg(20, 20), png(20, 20), webp(20, 20)] {
        assert_eq!(
            strip_image_metadata(&input, CAPS),
            Err(MediaError::TooManyPixels)
        );
    }
    assert_eq!(
        strip_image_metadata(b"GIF89a...", CAPS),
        Err(MediaError::Unsupported)
    );
    assert_eq!(sniff(b"%PDF-1.7"), Some(MediaType::Pdf));
    assert_eq!(sniff(b"PK\x03\x04"), Some(MediaType::Zip));
    assert_eq!(sniff(b"MZ\x90\0"), None);
}

#[test]
fn a_cut_image_is_refused() {
    for input in [jpeg(8, 4), png(8, 4), webp(8, 4)] {
        // Everything but the private bytes appended after the image, less one more.
        for end in 0..input.len() - PRIVATE.len() - 1 {
            if let Ok(clean) = strip_image_metadata(&input[..end], CAPS) {
                // Only metadata after the picture may be missing without harm.
                assert!(!holds(&clean.bytes, PRIVATE), "cut at {end}");
            }
        }
    }
}

proptest! {
    #[test]
    fn a_damaged_image_never_panics_and_a_clean_one_is_stable(
        base in 0..3_u8,
        changes in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
    ) {
        let mut input = match base {
            0 => jpeg(8, 4),
            1 => png(8, 4),
            _ => webp(8, 4),
        };
        for (at, byte) in changes {
            let at = at.index(input.len());
            input[at] = byte;
        }
        if let Ok(clean) = strip_image_metadata(&input, CAPS) {
            prop_assert_eq!(strip_image_metadata(&clean.bytes, ImageCaps { max_bytes: u64::MAX, ..CAPS }), Ok(clean));
        }
    }

    #[test]
    fn any_bytes_are_answered_without_a_panic(
        head in proptest::sample::select(vec![&b"\xff\xd8\xff"[..], b"\x89PNG\r\n\x1a\n", b"RIFF\x40\0\0\0WEBP", b""]),
        tail: Vec<u8>,
    ) {
        let input = [head, &tail].concat();
        let _answer = strip_image_metadata(&input, CAPS);
        let _type = sniff(&input);
    }
}
