//! Gunzip: RFC 1952 header and a small RFC 1951 inflate, enough to unpack the
//! updater's release archive.

/// Inflate a gzip member (header, deflate stream, ignored trailer).
pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err("not a gzip file".into());
    }
    let flg = data[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > data.len() {
            return Err("truncated gzip extra".into());
        }
        let xlen = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos > data.len() {
        return Err("truncated gzip header".into());
    }
    inflate(&data[pos..])
}

/// Inflate a raw deflate stream.
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut r = BitReader {
        data,
        pos: 0,
        bit: 0,
    };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = r.bits(1)?;
        let kind = r.bits(2)?;
        match kind {
            0 => {
                r.align();
                let len = r.u16()? as usize;
                let _nlen = r.u16()?;
                let mut chunk = Vec::with_capacity(len);
                for _ in 0..len {
                    chunk.push(r.byte()?);
                }
                out.extend_from_slice(&chunk);
            }
            1 => {
                let lit = fixed_lit();
                let dist = fixed_dist();
                inflate_block(&mut r, &mut out, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut r)?;
                inflate_block(&mut r, &mut out, &lit, &dist)?;
            }
            _ => return Err("bad deflate block type".into()),
        }
        if last == 1 {
            break;
        }
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut out = 0u32;
        for i in 0..n {
            if self.pos >= self.data.len() {
                return Err("truncated deflate stream".into());
            }
            let b = (self.data[self.pos] >> self.bit) & 1;
            out |= (b as u32) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(out)
    }

    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }

    fn u16(&mut self) -> Result<u16, String> {
        let lo = self.byte()? as u16;
        let hi = self.byte()? as u16;
        Ok(lo | (hi << 8))
    }

    fn byte(&mut self) -> Result<u8, String> {
        if self.pos >= self.data.len() {
            return Err("truncated deflate stream".into());
        }
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }
}

struct Huffman {
    max: usize,
    /// (code, len) -> symbol, indexed by len then code.
    maps: Vec<std::collections::HashMap<u32, u16>>,
}

impl Huffman {
    fn from_lengths(lengths: &[u8]) -> Result<Huffman, String> {
        let max = lengths.iter().copied().max().unwrap_or(0) as usize;
        if max > 15 {
            return Err("code too long".into());
        }
        let mut count = vec![0u32; max + 1];
        for &l in lengths {
            if l > 0 {
                count[l as usize] += 1;
            }
        }
        let mut next = vec![0u32; max + 1];
        let mut code = 0u32;
        for len in 1..=max {
            code = (code + count[len - 1]) << 1;
            next[len] = code;
        }
        let mut maps = Vec::with_capacity(max + 1);
        for _ in 0..=max {
            maps.push(std::collections::HashMap::new());
        }
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            maps[l as usize].insert(c, sym as u16);
        }
        Ok(Huffman { max, maps })
    }

    fn decode(&self, r: &mut BitReader) -> Result<u16, String> {
        let mut code = 0u32;
        for len in 1..=self.max {
            code = (code << 1) | r.bits(1)?;
            if let Some(&sym) = self.maps[len].get(&code) {
                return Ok(sym);
            }
        }
        Err("bad huffman code".into())
    }
}

fn fixed_lit() -> Huffman {
    let mut lengths = vec![0u8; 288];
    for l in &mut lengths[0..144] {
        *l = 8;
    }
    for l in &mut lengths[144..256] {
        *l = 9;
    }
    for l in &mut lengths[256..280] {
        *l = 7;
    }
    for l in &mut lengths[280..288] {
        *l = 8;
    }
    Huffman::from_lengths(&lengths).unwrap()
}

fn fixed_dist() -> Huffman {
    Huffman::from_lengths(&vec![5u8; 32]).unwrap()
}

const LENGTH_BASE: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn dynamic_tables(r: &mut BitReader) -> Result<(Huffman, Huffman), String> {
    let hlit = r.bits(5)? as usize + 257;
    let hdist = r.bits(5)? as usize + 1;
    let hclen = r.bits(4)? as usize + 4;
    let order = [
        16usize, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut cl = vec![0u8; 19];
    for i in 0..hclen {
        cl[order[i]] = r.bits(3)? as u8;
    }
    let code_len = Huffman::from_lengths(&cl)?;
    let mut lengths = vec![0u8; hlit + hdist];
    let mut idx = 0;
    while idx < lengths.len() {
        let sym = code_len.decode(r)?;
        match sym {
            0..=15 => {
                lengths[idx] = sym as u8;
                idx += 1;
            }
            16 => {
                if idx == 0 {
                    return Err("repeat with no previous length".into());
                }
                let prev = lengths[idx - 1];
                let reps = r.bits(2)? as usize + 3;
                for _ in 0..reps {
                    if idx >= lengths.len() {
                        return Err("repeat overruns lengths".into());
                    }
                    lengths[idx] = prev;
                    idx += 1;
                }
            }
            17 => {
                let reps = r.bits(3)? as usize + 3;
                for _ in 0..reps {
                    if idx >= lengths.len() {
                        return Err("zero repeat overruns lengths".into());
                    }
                    lengths[idx] = 0;
                    idx += 1;
                }
            }
            18 => {
                let reps = r.bits(7)? as usize + 11;
                for _ in 0..reps {
                    if idx >= lengths.len() {
                        return Err("long zero repeat overruns lengths".into());
                    }
                    lengths[idx] = 0;
                    idx += 1;
                }
            }
            _ => return Err("bad code length symbol".into()),
        }
    }
    let lit = Huffman::from_lengths(&lengths[..hlit])?;
    let dist = Huffman::from_lengths(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_block(
    r: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(r)?;
        if sym < 256 {
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let li = sym as usize - 257;
            if li >= LENGTH_BASE.len() {
                return Err("bad length symbol".into());
            }
            let len = LENGTH_BASE[li] + r.bits(LENGTH_EXTRA[li])? as usize;
            let dsym = dist.decode(r)? as usize;
            if dsym >= DIST_BASE.len() {
                return Err("bad distance symbol".into());
            }
            let d = DIST_BASE[dsym] + r.bits(DIST_EXTRA[dsym])? as usize;
            if d > out.len() {
                return Err("distance before start of output".into());
            }
            for _ in 0..len {
                let b = out[out.len() - d];
                out.push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflates_a_fixed_huffman_member() {
        let raw = [
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0xc8, 0xc0, 0x4e, 0x72, 0x01, 0x00, 0x68, 0x02, 0x31, 0x66, 0x1e, 0x00,
            0x00, 0x00,
        ];
        let out = gunzip(&raw).unwrap();
        assert_eq!(out, b"hello hello hello hello hello\n");
    }

    #[test]
    fn inflates_a_stored_block() {
        // Header, one stored block holding "hi", ignored trailer.
        let mut raw = vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0xff];
        raw.push(0x01);
        raw.extend_from_slice(&2u16.to_le_bytes());
        raw.extend_from_slice(&(!2u16).to_le_bytes());
        raw.extend_from_slice(b"hi");
        raw.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(gunzip(&raw).unwrap(), b"hi");
    }

    #[test]
    fn refuses_non_gzip() {
        assert!(gunzip(b"plain text bytes here").is_err());
    }
}
