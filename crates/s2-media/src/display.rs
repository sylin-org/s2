//! Display capture, image transforms, frame statistics and portable PNG codecs.

mod capture;
mod frame;
mod physics;
mod png;

pub use capture::{
    DisplayCaptureHub, DisplayCaptureSession, DisplayCaptureSubscription, DisplayHubKey,
};
pub use frame::{encode_display_with_ladder, resize_rgb_aspect, rgb_to_gray};
pub use physics::{DisplayStreamPacket, ScreenPhysicsTracker};
pub use png::{
    decode_png_rgb24, encode_png_deflate_gray, encode_png_deflate_rgb, encode_png_gray,
    encode_png_rgb,
};

/// Tightly packed 24-bit RGB display frame (`width * height * 3` bytes) captured from an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDisplayImage {
    pub monitor_id: String,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub rgb: Vec<u8>,
}

/// Encoded display image output returned by OS adapter hooks or pure-Rust PNG encoders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedDisplayImage {
    pub mime: String,
    pub encoder: String,
    pub bytes: Vec<u8>,
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes arbitrary bytes into standard RFC-4648 Base64 with `=` padding.
pub fn encode_base64(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let out_len = bytes.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(out_len);

    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(B64_ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

#[cfg(test)]
mod tests;
