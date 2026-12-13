//! Incremental SSE framing shared by native model HTTP transports.

use reqwest::header::{HeaderMap, CONTENT_TYPE};

const MAX_EVENT: usize = 1024 * 1024;

pub(super) fn is_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
}

#[derive(Debug)]
pub(super) struct TooLarge;

/// Retain at most one event. A partial record at EOF never commits a model turn.
#[derive(Default)]
pub(super) struct Decoder {
    line: Vec<u8>,
    data: Vec<u8>,
    started: bool,
    skip_lf: bool,
    dispatched: bool,
}

impl Decoder {
    /// Consume through the next blank line with data, leaving the chunk tail to the caller.
    pub fn next(&mut self, input: &mut &[u8]) -> Result<Option<&[u8]>, TooLarge> {
        if self.dispatched {
            self.data.clear();
            self.dispatched = false;
        }
        while !input.is_empty() {
            if self.skip_lf {
                self.skip_lf = false;
                if let Some(rest) = input.strip_prefix(b"\n") {
                    *input = rest;
                    continue;
                }
            }
            let end = input.iter().position(|b| matches!(b, b'\r' | b'\n'));
            let len = end.unwrap_or(input.len());
            if self.line.len() + self.data.len() + len + usize::from(end.is_some()) > MAX_EVENT {
                return Err(TooLarge);
            }
            self.line.extend_from_slice(&input[..len]);
            if end.is_none() {
                *input = &[];
                break;
            }
            self.skip_lf = input[len] == b'\r';
            *input = &input[len + 1..];
            let mut line = self.line.as_slice();
            if !self.started {
                self.started = true;
                line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            }
            if line.is_empty() && !self.data.is_empty() {
                self.line.clear();
                self.data.pop();
                self.dispatched = true;
                return Ok(Some(&self.data));
            }
            if let Some(value) = line.strip_prefix(b"data:") {
                self.data
                    .extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
                self.data.push(b'\n');
            }
            self.line.clear();
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(chunks: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut decoder = Decoder::default();
        let mut result = Vec::new();
        for mut chunk in chunks.iter().copied() {
            while let Some(data) = decoder.next(&mut chunk).unwrap() {
                result.push(data.to_vec());
            }
        }
        result
    }

    #[test]
    fn arbitrary_splits_preserve_bom_crlf_multiline_events_and_ignore_unfinished_tails() {
        let wire = "\u{feff}data: một\r\ndata: hai\r\n\r\n: heartbeat\rdata:three\r\rdata: four\n\ndata: incomplete\n".as_bytes();
        let expected = ["một\nhai".as_bytes(), b"three", b"four"];
        for split in 0..=wire.len() {
            assert_eq!(decode(&[&wire[..split], &wire[split..]]), expected);
        }
        assert_eq!(decode(&wire.chunks(1).collect::<Vec<_>>()), expected);
    }

    #[test]
    fn limit_applies_to_combined_data_and_the_current_partial_line() {
        let mut decoder = Decoder::default();
        let part = vec![b'a'; MAX_EVENT - 10];
        assert!(decoder.next(&mut &b"data: prefix\n"[..]).unwrap().is_none());
        assert!(decoder.next(&mut part.as_slice()).unwrap().is_none());
        assert!(decoder.next(&mut &b"more data"[..]).is_err());
    }

    #[test]
    fn media_type_ignores_parameters_case_and_padding_but_requires_an_exact_match() {
        let mut headers = HeaderMap::new();
        assert!(!is_event_stream(&headers));
        headers.insert(
            CONTENT_TYPE,
            "Text/Event-Stream ; charset=utf-8".parse().unwrap(),
        );
        assert!(is_event_stream(&headers));
        headers.insert(CONTENT_TYPE, "text/event-streaming".parse().unwrap());
        assert!(!is_event_stream(&headers));
    }
}
