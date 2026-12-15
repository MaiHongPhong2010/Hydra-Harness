//! Bounded response decoding without ambient proxy state or unbounded compressed buffers.

use super::{aborted, cancelled, check_cancel, Error};
use reqwest::Response;
use std::io::{self, BufRead, Read};
use tokio::sync::{mpsc, watch};

pub struct Body {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

fn network(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::new("WEB_FETCH_TIMEOUT", "web fetch timed out")
    } else {
        Error::new("WEB_PROVIDER_ERROR", "web response stream failed")
    }
}
fn oversized() -> Error {
    Error::new(
        "WEB_FETCH_TOO_LARGE",
        "Web response exceeds its configured byte limit.",
    )
}

pub async fn read(
    mut response: Response,
    cap: usize,
    truncate: bool,
    signal: &watch::Receiver<bool>,
) -> Result<Body, Error> {
    check_cancel(signal)?;
    let encodings = response
        .headers()
        .get("content-encoding")
        .map(|value| {
            value.to_str().map_err(|_| {
                Error::new(
                    "WEB_UNSUPPORTED_CONTENT_TYPE",
                    "Unsupported content encoding.",
                )
            })
        })
        .transpose()?
        .unwrap_or("")
        .split(',')
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty() && value != "identity")
        .collect::<Vec<_>>();
    if encodings
        .iter()
        .any(|value| !["gzip", "x-gzip", "deflate", "x-deflate", "br"].contains(&value.as_str()))
    {
        return Err(Error::new(
            "WEB_UNSUPPORTED_CONTENT_TYPE",
            "Unsupported content encoding.",
        ));
    }
    if encodings.is_empty() {
        let work = async {
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(network)? {
                let remaining = cap.saturating_sub(bytes.len());
                if chunk.len() > remaining {
                    if !truncate {
                        return Err(oversized());
                    }
                    bytes.extend_from_slice(&chunk[..remaining]);
                    return Ok(Body {
                        bytes,
                        truncated: true,
                    });
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Body {
                bytes,
                truncated: false,
            })
        };
        let mut cancel = signal.clone();
        return tokio::select! {biased;_=cancelled(&mut cancel)=>Err(aborted()),result=work=>result};
    }
    let (sender, receiver) = mpsc::channel(2);
    let decoder_signal = signal.clone();
    let mut decoder = tokio::task::spawn_blocking(move || {
        decode(receiver, &decoder_signal, &encodings, cap, truncate)
    });
    let mut producer = Box::pin(async move {
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            for piece in chunk.chunks(16 * 1024) {
                if sender.send(piece.to_vec()).await.is_err() {
                    return Ok(());
                }
            }
        }
        Ok::<_, Error>(())
    });
    let mut cancel = signal.clone();
    tokio::select! {
        biased;
        _=cancelled(&mut cancel)=>{drop(producer);let _=decoder.await;Err(aborted())},
        result=&mut decoder=>{drop(producer);result.map_err(|_|Error::new("WEB_PROVIDER_ERROR","Web response decoder did not complete."))?},
        result=&mut producer=>{
            drop(producer);
            let decoded=decoder.await.map_err(|_|Error::new("WEB_PROVIDER_ERROR","Web response decoder did not complete."))?;
            result?;decoded
        },
    }
}

struct ChannelReader {
    receiver: mpsc::Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    offset: usize,
    signal: watch::Receiver<bool>,
}
impl Read for ChannelReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if *self.signal.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "Web response cancelled",
            ));
        }
        if self.offset == self.buffer.len() {
            let Some(bytes) = self.receiver.blocking_recv() else {
                return Ok(0);
            };
            self.buffer = bytes;
            self.offset = 0;
        }
        let count = output.len().min(self.buffer.len() - self.offset);
        output[..count].copy_from_slice(&self.buffer[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

fn decode(
    receiver: mpsc::Receiver<Vec<u8>>,
    signal: &watch::Receiver<bool>,
    encodings: &[String],
    cap: usize,
    truncate: bool,
) -> Result<Body, Error> {
    let mut reader: Box<dyn Read> = Box::new(ChannelReader {
        receiver,
        buffer: vec![],
        offset: 0,
        signal: signal.clone(),
    });
    for encoding in encodings.iter().rev() {
        reader = match encoding.as_str() {
            "gzip" | "x-gzip" => Box::new(flate2::read::MultiGzDecoder::new(reader)),
            "br" => Box::new(brotli::Decompressor::new(reader, 4096)),
            "deflate" | "x-deflate" => {
                let mut buffered = io::BufReader::new(reader);
                let zlib = buffered
                    .fill_buf()
                    .map_err(|_| Error::new("WEB_PROVIDER_ERROR", "Invalid compressed response."))?
                    .first()
                    .is_some_and(|byte| byte & 0x0f == 8);
                if zlib {
                    Box::new(flate2::read::ZlibDecoder::new(buffered))
                } else {
                    Box::new(flate2::read::DeflateDecoder::new(buffered))
                }
            }
            _ => unreachable!("validated content encoding"),
        };
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        check_cancel(signal)?;
        let read = reader.read(&mut chunk).map_err(|_| {
            if *signal.borrow() {
                aborted()
            } else {
                Error::new("WEB_PROVIDER_ERROR", "Invalid compressed response.")
            }
        })?;
        if read == 0 {
            return Ok(Body {
                bytes,
                truncated: false,
            });
        }
        let remaining = cap.saturating_sub(bytes.len());
        if read > remaining {
            if !truncate {
                return Err(oversized());
            }
            bytes.extend_from_slice(&chunk[..remaining]);
            return Ok(Body {
                bytes,
                truncated: true,
            });
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn decoded(input: Vec<u8>, encoding: &str, cap: usize, truncate: bool) -> Result<Body, Error> {
        let (sender, receiver) = mpsc::channel(2);
        sender.try_send(input).unwrap();
        drop(sender);
        let (_sender, signal) = watch::channel(false);
        decode(receiver, &signal, &[encoding.into()], cap, truncate)
    }

    #[test]
    fn compressed_streams_are_capped_after_decoding_with_exact_eof_semantics() {
        let body = b"readable bounded page";
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(body).unwrap();
        let gzip = gzip.finish().unwrap();
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(body).unwrap();
        let zlib = zlib.finish().unwrap();
        let mut raw =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        raw.write_all(body).unwrap();
        let raw = raw.finish().unwrap();
        let mut br = Vec::new();
        {
            let mut writer = brotli::CompressorWriter::new(&mut br, 4096, 5, 22);
            writer.write_all(body).unwrap();
        }
        for (encoding, input) in [
            ("gzip", gzip),
            ("deflate", zlib),
            ("deflate", raw),
            ("br", br),
        ] {
            let exact = decoded(input.clone(), encoding, body.len(), true).unwrap();
            assert_eq!(exact.bytes, body);
            assert!(!exact.truncated);
            let cut = decoded(input.clone(), encoding, 5, true).unwrap();
            assert_eq!(cut.bytes, &body[..5]);
            assert!(cut.truncated);
            assert_eq!(
                decoded(input, encoding, 5, false).err().unwrap().code,
                "WEB_FETCH_TOO_LARGE"
            );
        }
        assert!(decoded(b"invalid gzip".to_vec(), "gzip", 100, true).is_err());
    }
}
