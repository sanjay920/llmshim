//! Server-sent events, as LLM providers stream them: the data fields only, under fixed bounds. Event ids and retry
//! metadata are not kept.
//!
//! [`EventReader`] does no I/O and needs no feature. A caller that reads the response body itself gives it the bytes and
//! gives each event to [`StreamNormalizer`](crate::streaming::StreamNormalizer). The network layer reads through the same
//! type.

use crate::error::{Result, ShimError};

#[cfg(feature = "transport")]
mod stream;
#[cfg(feature = "transport")]
pub(crate) use stream::data;

#[derive(Clone, Copy)]
struct StreamLimits {
    total_bytes: usize,
    line_bytes: usize,
    frame_bytes: usize,
    frames: usize,
    chunks: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            total_bytes: 32 * 1024 * 1024,
            line_bytes: 8 * 1024 * 1024,
            frame_bytes: 8 * 1024 * 1024,
            frames: 100_000,
            chunks: 1_048_576,
        }
    }
}

/// Reads the data of each event from the bytes of one response, however they are cut into chunks.
///
/// ```
/// let mut reader = llmshim::sse::EventReader::default();
/// let mut events = Vec::new();
/// reader.push(b"data: {\"a\"", &mut events)?;
/// assert!(events.is_empty());
/// reader.push(b":1}\n\ndata: [DONE]\n\n", &mut events)?;
/// assert_eq!(events, ["{\"a\":1}", "[DONE]"]);
/// reader.finish()?;
/// # Ok::<(), llmshim::error::ShimError>(())
/// ```
#[derive(Default)]
pub struct EventReader {
    limits: StreamLimits,
    line: Vec<u8>,
    event_data: Vec<u8>,
    total_bytes: usize,
    frame_bytes: usize,
    frames: usize,
    chunks: usize,
    past_first_line: bool,
    after_carriage_return: bool,
    ended: bool,
}

impl EventReader {
    /// Read one chunk and add the data of each event that it completes to `events`. An error ends the reader. The events
    /// before the error are in `events` then.
    pub fn push(&mut self, chunk: &[u8], events: &mut Vec<String>) -> Result<()> {
        if self.ended {
            return Err(ShimError::Stream("the SSE reader has ended".into()));
        }
        let mut read = || {
            self.begin_chunk()?;
            let (mut offset, mut budget) = (0, usize::MAX);
            while let Some(event) = self.next_event(chunk, &mut offset, &mut budget)? {
                events.push(event);
            }
            Ok(())
        };
        read().map_err(|message| self.fail(message))
    }

    /// The response is over. An event with no blank line after it is not complete, so it is dropped. A character that is
    /// cut is an error.
    pub fn finish(&mut self) -> Result<()> {
        if std::str::from_utf8(&self.line).is_err() {
            return Err(self.fail("invalid upstream SSE UTF-8"));
        }
        self.end();
        Ok(())
    }

    fn end(&mut self) {
        self.ended = true;
        self.line = Vec::new();
        self.event_data = Vec::new();
    }

    fn fail(&mut self, message: &'static str) -> ShimError {
        self.end();
        ShimError::Stream(message.into())
    }

    fn begin_chunk(&mut self) -> std::result::Result<(), &'static str> {
        if self.chunks >= self.limits.chunks {
            return Err("upstream SSE chunk count exceeds limit");
        }
        self.chunks += 1;
        Ok(())
    }

    /// The next event of `chunk` from `offset`. `None`: the chunk or the budget of bytes is used up.
    fn next_event(
        &mut self,
        chunk: &[u8],
        offset: &mut usize,
        budget: &mut usize,
    ) -> std::result::Result<Option<String>, &'static str> {
        while *offset < chunk.len() && *budget > 0 {
            *budget -= 1;
            if self.total_bytes >= self.limits.total_bytes {
                return Err("upstream SSE decoded bytes exceed limit");
            }
            let byte = chunk[*offset];
            *offset += 1;
            self.total_bytes += 1;

            let follows_carriage_return = self.after_carriage_return;
            self.after_carriage_return = false;
            // Count both transport bytes, but only one logical CRLF line ending.
            if follows_carriage_return && byte == b'\n' {
                continue;
            }
            if self.frame_bytes >= self.limits.frame_bytes {
                return Err("upstream SSE frame exceeds size limit");
            }
            self.frame_bytes += 1;
            if byte == b'\n' || byte == b'\r' {
                self.after_carriage_return = byte == b'\r';
                if let Some(event) = self.finish_line()? {
                    return Ok(Some(event));
                }
            } else {
                if self.line.len() >= self.limits.line_bytes {
                    return Err("upstream SSE line exceeds size limit");
                }
                self.line.push(byte);
            }
        }
        Ok(None)
    }

    fn finish_line(&mut self) -> std::result::Result<Option<String>, &'static str> {
        let line = std::str::from_utf8(&self.line).map_err(|_| "invalid upstream SSE UTF-8")?;
        let line = if self.past_first_line {
            line
        } else {
            self.past_first_line = true;
            line.strip_prefix('\u{feff}').unwrap_or(line)
        };
        let event = if line.is_empty() {
            if self.frames >= self.limits.frames {
                return Err("upstream SSE frame count exceeds limit");
            }
            self.frames += 1;
            self.frame_bytes = 0;
            if self.event_data.is_empty() {
                None
            } else {
                self.event_data.pop();
                Some(
                    String::from_utf8(std::mem::take(&mut self.event_data))
                        .map_err(|_| "invalid upstream SSE UTF-8")?,
                )
            }
        } else {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            if field == "data" {
                let value = value.strip_prefix(' ').unwrap_or(value);
                self.event_data.extend_from_slice(value.as_bytes());
                self.event_data.push(b'\n');
            }
            None
        };
        self.line.clear();
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\u{feff}: comment\r\nid: identity\r\ndata: é雪🙂\r\ndata: second\r\n\r\ndata\r\n\r\ndata:  space\r\n\r\ndata: cut";

    #[test]
    fn events_do_not_depend_on_the_cuts_of_the_bytes() {
        for size in [1, 2, 7, FIXTURE.len()] {
            let (mut reader, mut events) = (EventReader::default(), Vec::new());
            for chunk in FIXTURE.as_bytes().chunks(size) {
                reader.push(chunk, &mut events).unwrap();
            }
            reader.finish().unwrap();
            assert_eq!(events, ["é雪🙂\nsecond", "", " space"], "{size}");
        }
    }

    #[test]
    fn an_error_keeps_the_events_before_it_and_ends_the_reader() {
        let mut reader = EventReader {
            limits: StreamLimits {
                line_bytes: 8,
                ..StreamLimits::default()
            },
            ..EventReader::default()
        };
        let mut events = Vec::new();
        let error = reader.push(b"data:a\n\ndata: too long\n\n", &mut events);
        assert!(error
            .unwrap_err()
            .to_string()
            .contains("line exceeds size limit"));
        assert_eq!(events, ["a"]);
        assert!(reader.push(b"data:b\n\n", &mut events).is_err());
        assert_eq!(events, ["a"]);
    }

    #[test]
    fn a_cut_character_at_the_end_is_an_error() {
        let mut reader = EventReader::default();
        reader.push(b"data:\xf0", &mut Vec::new()).unwrap();
        assert!(reader.finish().is_err());
    }
}
