use super::*;

// ============================================================================
// File Path Normalization & Portable PPM (P6) Image Decoder
// ============================================================================

/// Strips `file://` / `file:///` / `file:\\` URI prefixes to yield a host filesystem path.
pub fn normalize_file_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
        .or_else(|| trimmed.strip_prefix("file:\\\\"))
        .or_else(|| trimmed.strip_prefix("FILE:\\\\"))
    {
        // `file:///C:/dir/pic.jpg` -> `C:/dir/pic.jpg`
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return rest[1..].to_owned();
        }
        return rest.to_owned();
    }
    trimmed.to_owned()
}

/// Decodes a binary Netpbm P6 (`.ppm`) image byte buffer into [`RawDisplayImage`].
pub fn decode_ppm_p6_bytes(label: &str, bytes: &[u8]) -> Result<RawDisplayImage, S2Error> {
    let mut pos = 0usize;
    let next_token = |pos: &mut usize| -> Option<String> {
        loop {
            while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                *pos += 1;
            }
            if *pos < bytes.len() && bytes[*pos] == b'#' {
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
                continue;
            }
            break;
        }
        let start = *pos;
        while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'#' {
            *pos += 1;
        }
        if *pos == start {
            None
        } else {
            String::from_utf8(bytes[start..*pos].to_vec()).ok()
        }
    };

    let magic = next_token(&mut pos).ok_or_else(|| {
        S2Error::Adapter(format!("invalid PPM image `{label}`: missing P6 header"))
    })?;
    if magic != "P6" {
        return Err(S2Error::Adapter(format!(
            "unsupported PPM magic `{magic}` in `{label}` (expected `P6` binary RGB)"
        )));
    }
    let width: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v: &u32| v > 0)
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM width in `{label}`")))?;
    let height: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v: &u32| v > 0)
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM height in `{label}`")))?;
    let maxval: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM maxval in `{label}`")))?;
    if maxval != 255 {
        return Err(S2Error::Adapter(format!(
            "unsupported PPM maxval `{maxval}` in `{label}` (expected 255)"
        )));
    }

    // Consume the single mandatory whitespace byte after maxval before raw RGB data.
    if pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }

    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| S2Error::Adapter(format!("PPM dimensions overflow in `{label}`")))?;

    if bytes.len().saturating_sub(pos) < expected {
        return Err(S2Error::Adapter(format!(
            "truncated PPM pixel payload in `{label}`: expected {expected} RGB bytes, found {}",
            bytes.len().saturating_sub(pos)
        )));
    }

    Ok(RawDisplayImage {
        monitor_id: Path::new(label)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(label)
            .to_owned(),
        width,
        height,
        native_width: width,
        native_height: height,
        rgb: bytes[pos..pos + expected].to_vec(),
    })
}

/// Reads and decodes a binary `.ppm` (P6) image from disk.
pub fn decode_ppm_p6_file(path: &str) -> Result<RawDisplayImage, S2Error> {
    let normalized = normalize_file_path(path);
    let bytes = fs::read(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to read image file `{normalized}`: {e}")))?;
    decode_ppm_p6_bytes(&normalized, &bytes)
}
