//! Bounded RFC 1950/1951 decompression for PNG image data.

use super::{DIST_BASE, DIST_EXTRA, LEN_BASE, LEN_EXTRA, adler32};
use std::sync::OnceLock;

const DEFLATE_FAST_BITS: u32 = 9;
const DEFLATE_FAST_SIZE: usize = 1 << DEFLATE_FAST_BITS;
const DEFLATE_FAST_MASK: usize = DEFLATE_FAST_SIZE - 1;

pub(super) const CODE_LEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct DeflateBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
}

impl<'a> DeflateBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            bits: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.bits <= 56 && self.pos < self.data.len() {
            self.acc |= u64::from(self.data[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
    }

    #[inline]
    fn read_lsb(&mut self, n: u32) -> Result<u32, String> {
        debug_assert!(n <= 24);
        if n == 0 {
            return Ok(0);
        }
        if self.bits < n {
            self.refill();
            if self.bits < n {
                return Err("unexpected EOF in deflate bitstream".to_owned());
            }
        }
        let val = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.bits -= n;
        Ok(val)
    }

    /// Discards remaining bits in the current byte and rewinds any whole buffered bytes
    /// so `self.data[self.pos..]` starts at the exact next byte boundary.
    fn align_to_byte_boundary(&mut self) {
        let discard = self.bits % 8;
        if discard > 0 {
            self.acc >>= discard;
            self.bits -= discard;
        }
        let buffered_bytes = (self.bits / 8) as usize;
        self.pos -= buffered_bytes;
        self.acc = 0;
        self.bits = 0;
    }

    fn read_aligned_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        debug_assert_eq!(self.bits, 0);
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| "unexpected EOF in aligned deflate stream".to_owned())?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}

/// Canonical RFC-1951 Huffman decoder with a 9-bit O(1) fast lookup table
/// and canonical fallback for 10..=15-bit codes.
struct HuffmanTable {
    fast: [u16; DEFLATE_FAST_SIZE],
    bl_count: [u16; 16],
    first_code: [u32; 16],
    first_sym: [u16; 16],
    sorted_syms: [u16; 288],
    max_bits: usize,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        if lengths.len() > 288 {
            return Err("Huffman alphabet exceeds 288 symbols".to_owned());
        }

        let mut bl_count = [0u16; 16];
        let mut max_bits = 0usize;
        for &len in lengths {
            if len > 15 {
                return Err(format!("Huffman code length {len} exceeds 15 bits"));
            }
            if len > 0 {
                let l = usize::from(len);
                bl_count[l] += 1;
                if l > max_bits {
                    max_bits = l;
                }
            }
        }

        // Verify the code length distribution is not over-subscribed.
        let mut left: i32 = 1;
        for &count in &bl_count[1..=15] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err("oversubscribed Huffman tree in deflate stream".to_owned());
            }
        }

        let mut next_code = [0u32; 16];
        let mut first_code = [0u32; 16];
        let mut first_sym = [0u16; 16];
        let mut code = 0u32;
        let mut sym_offset = 0u16;
        for bits in 1..=15 {
            code = (code + u32::from(bl_count[bits - 1])) << 1;
            next_code[bits] = code;
            first_code[bits] = code;
            first_sym[bits] = sym_offset;
            sym_offset += bl_count[bits];
        }

        let mut sorted_syms = [0u16; 288];
        let mut sym_pos = first_sym;
        let mut fast = [0u16; DEFLATE_FAST_SIZE];

        for (sym, &len_u8) in lengths.iter().enumerate() {
            let len = usize::from(len_u8);
            if len == 0 {
                continue;
            }
            let c = next_code[len];
            next_code[len] += 1;

            let idx = usize::from(sym_pos[len]);
            sorted_syms[idx] = sym as u16;
            sym_pos[len] += 1;

            if len <= DEFLATE_FAST_BITS as usize {
                let rev = (c.reverse_bits() >> (32 - len as u32)) as usize;
                let step = 1usize << len;
                let entry = ((len as u16) << DEFLATE_FAST_BITS) | (sym as u16);
                let mut slot = rev;
                while slot < DEFLATE_FAST_SIZE {
                    fast[slot] = entry;
                    slot += step;
                }
            }
        }

        Ok(Self {
            fast,
            bl_count,
            first_code,
            first_sym,
            sorted_syms,
            max_bits,
        })
    }

    #[inline]
    fn decode(&self, br: &mut DeflateBitReader<'_>) -> Result<u16, String> {
        if br.bits < 15 {
            br.refill();
        }
        let entry = self.fast[(br.acc as usize) & DEFLATE_FAST_MASK];
        if entry != 0 {
            let len = u32::from(entry >> DEFLATE_FAST_BITS);
            if len > br.bits {
                return Err("unexpected EOF in deflate Huffman stream".to_owned());
            }
            br.acc >>= len;
            br.bits -= len;
            return Ok(entry & (DEFLATE_FAST_MASK as u16));
        }

        // Slow path for 10..=15-bit codes (or invalid code / empty tree).
        let mut code = 0u32;
        for len in 1..=self.max_bits {
            let bit = br.read_lsb(1)?;
            code = (code << 1) | bit;
            let count = u32::from(self.bl_count[len]);
            let first = self.first_code[len];
            if count > 0 && code >= first && code < first + count {
                let idx = usize::from(self.first_sym[len]) + (code - first) as usize;
                return Ok(self.sorted_syms[idx]);
            }
        }
        Err("invalid Huffman code in deflate stream".to_owned())
    }
}

fn fixed_huffman_tables() -> (&'static HuffmanTable, &'static HuffmanTable) {
    static FIXED: OnceLock<(HuffmanTable, HuffmanTable)> = OnceLock::new();
    let (lit, dist) = FIXED.get_or_init(|| {
        let mut lit_lengths = [0u8; 288];
        lit_lengths[0..=143].fill(8);
        lit_lengths[144..=255].fill(9);
        lit_lengths[256..=279].fill(7);
        lit_lengths[280..=287].fill(8);
        let dist_lengths = [5u8; 32];
        let lit_table =
            HuffmanTable::from_lengths(&lit_lengths).expect("RFC 1951 fixed lit/len table");
        let dist_table =
            HuffmanTable::from_lengths(&dist_lengths).expect("RFC 1951 fixed dist table");
        (lit_table, dist_table)
    });
    (lit, dist)
}

fn read_dynamic_huffman_tables(
    br: &mut DeflateBitReader<'_>,
) -> Result<(HuffmanTable, HuffmanTable), String> {
    let hlit = br.read_lsb(5)? as usize + 257;
    if hlit > 286 {
        return Err(format!("invalid deflate HLIT count {hlit} (max 286)"));
    }
    let hdist = br.read_lsb(5)? as usize + 1;
    let hclen = br.read_lsb(4)? as usize + 4;

    let mut cl_lengths = [0u8; 19];
    for &idx in &CODE_LEN_ORDER[..hclen] {
        cl_lengths[idx] = br.read_lsb(3)? as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut all_lengths = [0u8; 286 + 32];
    let mut i = 0usize;
    while i < total {
        let sym = cl_table.decode(br)?;
        match sym {
            0..=15 => {
                all_lengths[i] = sym as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err(
                        "deflate code-length repeat (16) with no previous length".to_owned()
                    );
                }
                let repeat = 3 + br.read_lsb(2)? as usize;
                if i + repeat > total {
                    return Err("deflate code-length repeat (16) exceeds HLIT+HDIST".to_owned());
                }
                let prev = all_lengths[i - 1];
                all_lengths[i..i + repeat].fill(prev);
                i += repeat;
            }
            17 => {
                let repeat = 3 + br.read_lsb(3)? as usize;
                if i + repeat > total {
                    return Err("deflate zero-length repeat (17) exceeds HLIT+HDIST".to_owned());
                }
                all_lengths[i..i + repeat].fill(0);
                i += repeat;
            }
            18 => {
                let repeat = 11 + br.read_lsb(7)? as usize;
                if i + repeat > total {
                    return Err("deflate zero-length repeat (18) exceeds HLIT+HDIST".to_owned());
                }
                all_lengths[i..i + repeat].fill(0);
                i += repeat;
            }
            other => {
                return Err(format!("invalid deflate code-length symbol {other}"));
            }
        }
    }

    if all_lengths[256] == 0 {
        return Err("dynamic deflate block missing end-of-block symbol (256)".to_owned());
    }

    let lit_table = HuffmanTable::from_lengths(&all_lengths[..hlit])?;
    let dist_table = HuffmanTable::from_lengths(&all_lengths[hlit..total])?;
    Ok((lit_table, dist_table))
}

fn inflate_huffman_block(
    br: &mut DeflateBitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), String> {
    loop {
        let sym = lit_table.decode(br)?;
        if sym < 256 {
            if out.len() >= max_out {
                return Err(format!(
                    "deflate output exceeds bounded PNG scanline limit ({max_out} bytes)"
                ));
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else if sym <= 285 {
            let len_idx = (sym - 257) as usize;
            let length = usize::from(LEN_BASE[len_idx])
                + br.read_lsb(u32::from(LEN_EXTRA[len_idx]))? as usize;

            let dist_sym = dist_table.decode(br)? as usize;
            if dist_sym >= DIST_BASE.len() {
                return Err(format!("invalid deflate distance symbol {dist_sym}"));
            }
            let dist = usize::from(DIST_BASE[dist_sym])
                + br.read_lsb(u32::from(DIST_EXTRA[dist_sym]))? as usize;
            if dist == 0 || dist > out.len() {
                return Err(format!(
                    "invalid deflate back-reference distance {dist} (output len {})",
                    out.len()
                ));
            }
            if out.len().saturating_add(length) > max_out {
                return Err(format!(
                    "deflate back-reference exceeds bounded PNG scanline limit ({max_out} bytes)"
                ));
            }

            if dist == 1 {
                let byte = out[out.len() - 1];
                out.resize(out.len() + length, byte);
            } else if dist >= length {
                let start = out.len() - dist;
                out.extend_from_within(start..start + length);
            } else {
                for _ in 0..length {
                    let byte = out[out.len() - dist];
                    out.push(byte);
                }
            }
        } else {
            return Err(format!("invalid deflate literal/length symbol {sym}"));
        }
    }
}

/// Inflates an RFC-1950 zlib stream containing RFC-1951 DEFLATE blocks (`BTYPE` 0, 1, 2)
/// with a strict upper bound on output bytes to prevent zip bombs.
pub(super) fn inflate_zlib_bounded(zlib: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if zlib.len() < 6 {
        return Err("truncated zlib stream".to_owned());
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    let cm = cmf & 0x0F;
    let cinfo = cmf >> 4;
    if cm != 8 {
        return Err(format!(
            "unsupported zlib compression method {cm} (expected 8)"
        ));
    }
    if cinfo > 7 {
        return Err(format!("invalid zlib window size CINFO={cinfo} (max 7)"));
    }
    if !(u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31) {
        return Err("invalid zlib header FCHECK checksum".to_owned());
    }
    if (flg & 0x20) != 0 {
        return Err("unsupported zlib preset dictionary (FDICT=1)".to_owned());
    }

    let max_out = expected_len.saturating_add(64);
    let mut out = Vec::with_capacity(expected_len);
    let mut br = DeflateBitReader::new(&zlib[2..]);

    loop {
        let bfinal = br.read_lsb(1)?;
        let btype = br.read_lsb(2)?;
        match btype {
            0 => {
                br.align_to_byte_boundary();
                let hdr = br
                    .read_aligned_bytes(4)
                    .map_err(|_| "truncated stored deflate block header".to_owned())?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]);
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len != !nlen {
                    return Err(format!(
                        "stored deflate block NLEN mismatch (len={len}, nlen=0x{nlen:04x})"
                    ));
                }
                let block_len = usize::from(len);
                if out.len().saturating_add(block_len) > max_out {
                    return Err(format!(
                        "stored deflate block exceeds bounded PNG scanline limit ({max_out} bytes)"
                    ));
                }
                let raw = br
                    .read_aligned_bytes(block_len)
                    .map_err(|_| "truncated stored deflate block payload".to_owned())?;
                out.extend_from_slice(raw);
            }
            1 => {
                let (lit_table, dist_table) = fixed_huffman_tables();
                inflate_huffman_block(&mut br, lit_table, dist_table, &mut out, max_out)?;
            }
            2 => {
                let (lit_table, dist_table) = read_dynamic_huffman_tables(&mut br)?;
                inflate_huffman_block(&mut br, &lit_table, &dist_table, &mut out, max_out)?;
            }
            _ => {
                return Err(format!("invalid deflate block type BTYPE={btype}"));
            }
        }
        if bfinal == 1 {
            break;
        }
    }

    br.align_to_byte_boundary();
    let trailer = br
        .read_aligned_bytes(4)
        .map_err(|_| "truncated zlib Adler-32 trailer".to_owned())?;
    let stored_adler = u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let computed_adler = adler32(&out);
    if stored_adler != computed_adler {
        return Err(format!(
            "zlib Adler-32 mismatch: stored 0x{stored_adler:08x}, computed 0x{computed_adler:08x}"
        ));
    }

    Ok(out)
}
