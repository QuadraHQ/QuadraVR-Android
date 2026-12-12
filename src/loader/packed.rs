use anyhow::{Result, bail};

pub struct Rela {
    pub offset: u64,
    pub info: u64,
    pub addend: i64,
}

struct Sleb<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Sleb<'_> {
    fn next(&mut self) -> Result<i64> {
        let mut value: i64 = 0;
        let mut shift = 0u32;
        loop {
            let Some(&byte) = self.data.get(self.pos) else { bail!("truncated APS2 stream") };
            self.pos += 1;
            value |= ((byte & 0x7f) as i64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                return Ok(value);
            }
            if shift >= 64 {
                bail!("overlong LEB128 value");
            }
        }
    }
}

const GROUPED_BY_INFO: i64 = 1;
const GROUPED_BY_OFFSET_DELTA: i64 = 2;
const GROUPED_BY_ADDEND: i64 = 4;
const GROUP_HAS_ADDEND: i64 = 8;

pub fn decode_aps2(data: &[u8]) -> Result<Vec<Rela>> {
    if data.get(..4) != Some(b"APS2") {
        bail!("packed relocations do not start with APS2");
    }
    let mut s = Sleb { data, pos: 4 };
    let count = s.next()? as usize;
    let mut offset = s.next()? as u64;
    let mut info = 0u64;
    let mut addend = 0i64;
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let size = s.next()? as usize;
        let flags = s.next()?;
        let offset_delta = if flags & GROUPED_BY_OFFSET_DELTA != 0 { s.next()? } else { 0 };
        if flags & GROUPED_BY_INFO != 0 {
            info = s.next()? as u64;
        }
        if flags & GROUP_HAS_ADDEND != 0 && flags & GROUPED_BY_ADDEND != 0 {
            addend = addend.wrapping_add(s.next()?);
        } else if flags & GROUP_HAS_ADDEND == 0 {
            addend = 0;
        }
        for _ in 0..size {
            let delta = if flags & GROUPED_BY_OFFSET_DELTA != 0 { offset_delta } else { s.next()? };
            offset = offset.wrapping_add(delta as u64);
            if flags & GROUPED_BY_INFO == 0 {
                info = s.next()? as u64;
            }
            if flags & GROUP_HAS_ADDEND != 0 && flags & GROUPED_BY_ADDEND == 0 {
                addend = addend.wrapping_add(s.next()?);
            }
            out.push(Rela { offset, info, addend });
        }
    }
    if out.len() != count {
        bail!("APS2 groups overran the relocation count");
    }
    Ok(out)
}

pub fn decode_relr(words: &[u64]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut base = 0u64;
    for &word in words {
        if word & 1 == 0 {
            out.push(word);
            base = word + 8;
        } else {
            let mut bits = word >> 1;
            let mut at = base;
            while bits != 0 {
                if bits & 1 != 0 {
                    out.push(at);
                }
                bits >>= 1;
                at += 8;
            }
            base += 63 * 8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleb(mut v: i64, out: &mut Vec<u8>) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                break;
            }
        }
    }

    #[test]
    fn aps2_grouped_relative() {
        let mut d = b"APS2".to_vec();
        for v in [3, 0x1000, 3, GROUPED_BY_INFO | GROUPED_BY_OFFSET_DELTA | GROUP_HAS_ADDEND, 8, 8, 0x40, -8, 0x10] {
            sleb(v, &mut d);
        }
        let r = decode_aps2(&d).unwrap();
        let got: Vec<_> = r.iter().map(|r| (r.offset, r.info, r.addend)).collect();
        assert_eq!(got, vec![(0x1008, 8, 0x40), (0x1010, 8, 0x38), (0x1018, 8, 0x48)]);
    }

    #[test]
    fn relr_bitmap() {
        let words = [0x100, (0b101 << 1) | 1];
        assert_eq!(decode_relr(&words), vec![0x100, 0x108, 0x118]);
    }
}
