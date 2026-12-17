//! Newline-delimited framing with a cap, so a peer that never sends a
//! newline cannot make us hold an unbounded line.

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// One frame read from the stream.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Line(Vec<u8>),
    /// A line longer than the cap. Its bytes were skipped up to its newline.
    TooLong,
    Eof,
}

/// Reads the next line without its newline. Blank lines are skipped.
pub(crate) async fn next<R: AsyncBufRead + Unpin>(r: &mut R, max: usize) -> std::io::Result<Frame> {
    let mut line = Vec::new();
    let mut over = false;
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(match (over, line.is_empty()) {
                (true, _) => Frame::TooLong,
                (false, true) => Frame::Eof,
                (false, false) => Frame::Line(line),
            });
        }
        let (take, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (buf.len(), false),
        };
        if !over {
            if line.len() + take > max {
                over = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(&buf[..take]);
            }
        }
        r.consume(if done { take + 1 } else { take });
        if done {
            if over {
                return Ok(Frame::TooLong);
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                line.clear();
                continue;
            }
            return Ok(Frame::Line(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn splits_skips_blank_and_caps() {
        let data = b"one\r\n\n  \ntwo\nxxxxxxxxxxxx\nthree".to_vec();
        let mut r = tokio::io::BufReader::with_capacity(4, &data[..]);
        assert_eq!(next(&mut r, 8).await.unwrap(), Frame::Line(b"one".to_vec()));
        assert_eq!(next(&mut r, 8).await.unwrap(), Frame::Line(b"two".to_vec()));
        assert_eq!(next(&mut r, 8).await.unwrap(), Frame::TooLong);
        assert_eq!(
            next(&mut r, 8).await.unwrap(),
            Frame::Line(b"three".to_vec())
        );
        assert_eq!(next(&mut r, 8).await.unwrap(), Frame::Eof);
    }
}
