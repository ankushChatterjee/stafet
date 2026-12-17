//! Replaces a secret's value in a stream, wherever the chunks split it, as
//! it is and in the encodings a reflecting host most often uses.

use base64::{
    Engine,
    engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};

/// What the value becomes.
pub const MASK: &[u8] = b"[stafet:redacted]";

/// Below this length only the value itself is looked for: an encoding of a
/// shorter one would match too much else.
const ENCODED_FROM: usize = 8;

/// The value, and the forms of it the proxy also removes: base64 (standard
/// and URL-safe) at each of the three alignments it can take inside a
/// longer encoded string, hex in lower and upper case, and percent-encoding,
/// of every byte or of the reserved ones only.
pub fn forms(value: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![value.to_vec()];
    if value.len() >= ENCODED_FROM {
        for a in 0..3 {
            let mut padded = vec![0u8; a];
            padded.extend_from_slice(value);
            // The characters that depend on the value's bytes alone: from
            // the first whole sextet after the padding to the last one
            // before the end.
            let (from, to) = ((8 * a).div_ceil(6), (8 * (a + value.len())) / 6);
            for engine in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
                let enc = engine.encode(&padded).into_bytes();
                out.push(enc[from..to].to_vec());
            }
        }
        let hex: String = value.iter().map(|b| format!("{b:02x}")).collect();
        out.push(hex.to_ascii_uppercase().into_bytes());
        out.push(hex.into_bytes());
        let every: String = value.iter().map(|b| format!("%{b:02X}")).collect();
        out.push(lower_escapes(&every));
        out.push(every.into_bytes());
        let reserved: String = value
            .iter()
            .map(|&b| {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        out.push(lower_escapes(&reserved));
        out.push(reserved.into_bytes());
    }
    // Longest first, so a longer form is replaced whole.
    out.sort_by_key(|n| std::cmp::Reverse(n.len()));
    out.dedup();
    out
}

/// `%2F` as `%2f`.
fn lower_escapes(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'%' {
            b[i + 1] = b[i + 1].to_ascii_lowercase();
            b[i + 2] = b[i + 2].to_ascii_lowercase();
            i += 3;
        } else {
            i += 1;
        }
    }
    b
}

/// Holds back the last `longest - 1` bytes of each chunk, since they may be
/// the start of a form that the next chunk ends.
pub struct Scrubber {
    needles: Vec<Vec<u8>>,
    carry: Vec<u8>,
}

impl Scrubber {
    /// Removes `value` in each of its [`forms`].
    pub fn new(value: &[u8]) -> Self {
        Self {
            needles: forms(value),
            carry: Vec::new(),
        }
    }

    /// Takes a chunk and answers what can be sent now.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.carry.extend_from_slice(chunk);
        let replaced = replace(&self.carry, &self.needles);
        let longest = self.needles.first().map_or(0, Vec::len);
        let keep = longest.saturating_sub(1).min(replaced.len());
        // Never hold back part of a mask: only raw input can start a match.
        let split = replaced.len() - keep;
        let (send, rest) = replaced.split_at(split);
        self.carry = rest.to_vec();
        send.to_vec()
    }

    /// What is left at the end.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.carry)
    }
}

/// `hay` with every one of `needles` replaced by [`MASK`], the first that
/// matches at each place, so list the longest first.
pub fn replace(hay: &[u8], needles: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    'outer: while i < hay.len() {
        for n in needles {
            if !n.is_empty() && hay[i..].starts_with(n) {
                out.extend_from_slice(MASK);
                i += n.len();
                continue 'outer;
            }
        }
        out.push(hay[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn through(chunks: &[&[u8]], value: &[u8]) -> Vec<u8> {
        let mut s = Scrubber::new(value);
        let mut out = vec![];
        for c in chunks {
            out.extend(s.push(c));
        }
        out.extend(s.finish());
        out
    }

    #[test]
    fn every_split_is_scrubbed() {
        let body = b"before hunter22 middle hunter22hunter22 end hunter";
        let want = replace(body, &forms(b"hunter22"));
        assert!(!want.windows(8).any(|w| w == b"hunter22"));
        for a in 0..body.len() {
            for b in a..body.len() {
                let got = through(&[&body[..a], &body[a..b], &body[b..]], b"hunter22");
                assert_eq!(got, want, "split at {a}, {b}");
            }
        }
        let bytes: Vec<&[u8]> = body.iter().map(std::slice::from_ref).collect();
        assert_eq!(through(&bytes, b"hunter22"), want);
    }

    /// A reflecting host that encodes the value, alone or inside a longer
    /// string at any offset, hands the agent nothing that decodes to it.
    #[test]
    fn encoded_echoes_are_scrubbed() {
        let value = b"s3cr3t+VALUE/0123456789=";
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        for prefix in ["", "B", "Be", "Bearer ", "Bearer x"] {
            let mut whole = prefix.as_bytes().to_vec();
            whole.extend_from_slice(value);
            whole.extend_from_slice(b" tail");
            let echoes = [
                STANDARD.encode(&whole),
                URL_SAFE_NO_PAD.encode(&whole),
                hex(&whole),
                hex(&whole).to_ascii_uppercase(),
                whole.iter().map(|b| format!("%{b:02X}")).collect(),
                whole.iter().map(|b| format!("%{b:02x}")).collect(),
            ];
            for e in echoes {
                let s = String::from_utf8(through(&[e.as_bytes()], value)).unwrap();
                assert!(s.contains("[stafet:redacted]"), "{prefix:?} {e}");
                assert!(
                    !decodings(&s)
                        .iter()
                        .any(|d| d.windows(value.len()).any(|w| w == value)),
                    "{prefix:?}: {e} still decodes to the value"
                );
            }
        }
    }

    /// Each run of text left between masks, undone every way the test
    /// knows, from each of the first four offsets.
    fn decodings(s: &str) -> Vec<Vec<u8>> {
        let mut out = vec![];
        for part in s.split("[stafet:redacted]") {
            for skip in 0..4 {
                let p = part.get(skip..).unwrap_or("").trim_end_matches('=');
                for cut in 0..4.min(p.len() + 1) {
                    for e in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
                        out.extend(e.decode(&p[..p.len() - cut]));
                    }
                }
                let h = part.get(skip..).unwrap_or("");
                let h = &h[..h.len() / 2 * 2];
                out.extend(
                    (0..h.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&h[i..i + 2], 16))
                        .collect::<Result<Vec<u8>, _>>(),
                );
            }
        }
        out
    }
}
