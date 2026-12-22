//! JSON lines between the window and the device process.
//!
//! Every request carries an integer `id` and gets exactly one reply with the same `id`:
//! `{"id":1,"ok":true, ...}` or `{"id":1,"ok":false,"error":"..."}`. A line without a usable `id` is
//! answered with `"id":null`.
//!
//! `listen`, `configure`, `haptic` and `stop` are answered as well, but their reply only says that the
//! request was accepted. What happens then arrives as events, which have a `type` instead of an `id`
//! and name their `listen` request in `session`. A session always ends with one `stopped` event; if
//! it follows an `error` event, the session failed. `stop` is answered after that event.

use std::io::{self, Read};

use anyhow::{Result, anyhow, ensure};
use serde_json::{Map, Value as Json, json};

/// The longest accepted line, without its newline.
pub const MAX_LINE: usize = 65536;

/// Splits the input into lines without ever blocking for the rest of one.
#[derive(Default)]
pub struct Lines {
    buffer: Vec<u8>,
    ended: bool,
    /// The rest of a line that was already refused for its length.
    skipping: bool,
}

impl Lines {
    /// Read once. `false` means the input has ended; the last line may still be waiting.
    pub fn fill(&mut self, input: &mut impl Read) -> io::Result<bool> {
        let mut chunk = [0; 4096];
        match input.read(&mut chunk) {
            Ok(0) => self.ended = true,
            Ok(length) => self.buffer.extend(&chunk[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
        Ok(!self.ended)
    }

    /// The next complete line as a JSON object.
    pub fn next_request(&mut self) -> Option<Result<Json>> {
        loop {
            let newline = self.buffer.iter().position(|byte| *byte == b'\n');
            let length = match newline {
                Some(length) => length,
                None if self.ended && !self.buffer.is_empty() => self.buffer.len(),
                None if self.buffer.len() > MAX_LINE => self.buffer.len(),
                None => return None,
            };
            let line: Vec<u8> = self
                .buffer
                .drain(..(length + 1).min(self.buffer.len()))
                .collect();
            let skipped = std::mem::replace(&mut self.skipping, newline.is_none());
            if skipped {
                continue;
            }
            return Some(parse(&line[..length]));
        }
    }
}

fn parse(line: &[u8]) -> Result<Json> {
    ensure!(line.len() <= MAX_LINE, "Request is too large");
    let request = serde_json::from_slice(line).map_err(|error| anyhow!("Invalid JSON: {error}"))?;
    ensure!(
        matches!(request, Json::Object(_)),
        "Request must be a JSON object"
    );
    Ok(request)
}

/// The reply to the request `id`, from the fields of its result.
pub fn reply(id: Option<i64>, result: Result<Json>) -> Json {
    let mut reply = Map::new();
    reply.insert("id".into(), id.into());
    let fields = match result {
        Ok(fields) => {
            reply.insert("ok".into(), true.into());
            fields
        }
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    };
    if let Json::Object(fields) = fields {
        reply.extend(fields);
    }
    Json::Object(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(input: &[u8]) -> Vec<Result<Json, String>> {
        let mut lines = Lines::default();
        let mut found = Vec::new();
        let mut input = input;
        loop {
            let open = lines.fill(&mut input).expect("read from memory");
            while let Some(request) = lines.next_request() {
                found.push(request.map_err(|error| error.to_string()));
            }
            if !open {
                return found;
            }
        }
    }

    #[test]
    fn each_line_is_one_request_and_a_bad_one_does_not_hide_the_next() {
        let mut input = b"{\"id\":1}\n{invalid\n\n[]\n\"scan\"\n{\"a\":\"".to_vec();
        input.extend([b'x'; 3 * MAX_LINE]);
        input.extend(b"\"}\n{\"id\":2}\n{\"id\":3}"); // The last line has no newline.
        let found = all(&input);
        assert_eq!(found.len(), 8, "{found:?}");
        assert_eq!(found[0], Ok(json!({"id": 1})));
        for (at, message) in [
            (1, "Invalid JSON"),
            (2, "Invalid JSON"),
            (3, "Request must be a JSON object"),
            (4, "Request must be a JSON object"),
            (5, "Request is too large"),
        ] {
            assert!(
                found[at]
                    .as_ref()
                    .is_err_and(|error| error.contains(message)),
                "{at}: {:?}",
                found[at]
            );
        }
        assert_eq!(found[6..], [Ok(json!({"id": 2})), Ok(json!({"id": 3}))]);
    }

    #[test]
    fn the_length_limit_does_not_depend_on_how_the_input_arrives() {
        let line = |length: usize| {
            let mut line = b"{\"a\":\"".to_vec();
            line.resize(length - 2, b'x');
            line.extend(b"\"}\n");
            line
        };
        assert!(all(&line(MAX_LINE))[0].is_ok());
        assert_eq!(
            all(&line(MAX_LINE + 1)),
            [Err("Request is too large".into())]
        );
    }

    #[test]
    fn replies_repeat_the_id() {
        assert_eq!(
            reply(Some(7), Ok(json!({"value": 1}))).to_string(),
            r#"{"id":7,"ok":true,"value":1}"#
        );
        assert_eq!(
            reply(None, Err(anyhow!("No"))).to_string(),
            r#"{"id":null,"ok":false,"error":"No"}"#
        );
    }
}
