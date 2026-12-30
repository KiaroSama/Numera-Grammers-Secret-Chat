//! Zero-allocation byte counter for serialized JSON size checks.

use std::io::{self, Write};

#[derive(Default)]
pub(crate) struct CountingWriter {
    len: usize,
}

impl CountingWriter {
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.len = self.len.checked_add(buf.len()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "serialized size overflow")
        })?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_encoded_len<T: serde::Serialize + ?Sized>(value: &T) -> io::Result<usize> {
    let mut counter = CountingWriter::default();
    serde_json::to_writer(&mut counter, value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(counter.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_encoded_len_matches_to_vec_len() {
        let samples = [
            json!(null),
            json!({}),
            json!([1, 2, "hello", {"nested": true, "unicode": "سلام"}]),
            json!({"bytes": [0, 127, 255], "text": "line1\n\"quoted\""}),
        ];
        for sample in samples {
            assert_eq!(
                json_encoded_len(&sample).unwrap(),
                serde_json::to_vec(&sample).unwrap().len()
            );
        }
    }
}
