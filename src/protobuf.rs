use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use anyhow::{Result, bail, ensure};

pub(crate) enum Value {
    Varint(u64),
    Bytes(Range<u64>),
    Fixed,
}

// A bounded wire reader lets SQLite BLOBs be inspected without loading the
// prompt and response fields that may be embedded in the same message.
pub(crate) struct Wire<'a, R> {
    reader: &'a mut R,
    position: u64,
    end: u64,
}

impl<'a, R: Read + Seek> Wire<'a, R> {
    pub(crate) fn new(reader: &'a mut R, range: Range<u64>) -> Self {
        Self {
            reader,
            position: range.start,
            end: range.end,
        }
    }

    pub(crate) fn next_field(&mut self) -> Result<Option<(u32, Value)>> {
        if self.position == self.end {
            return Ok(None);
        }
        self.seek_to(self.position)?;
        let key = self.varint()?;
        let field = key >> 3;
        ensure!((1..=0x1fff_ffff).contains(&field), "invalid protobuf field");
        let value = match key & 7 {
            0 => Value::Varint(self.varint()?),
            1 => {
                self.skip(8)?;
                Value::Fixed
            }
            2 => {
                let length = self.varint()?;
                let start = self.position;
                self.skip(length)?;
                Value::Bytes(start..self.position)
            }
            5 => {
                self.skip(4)?;
                Value::Fixed
            }
            _ => bail!("unsupported protobuf wire type"),
        };
        Ok(Some((field as u32, value)))
    }

    pub(crate) fn message(&mut self, range: Range<u64>) -> Wire<'_, R> {
        Wire::new(self.reader, range)
    }

    pub(crate) fn text(&mut self, range: Range<u64>) -> Result<Option<String>> {
        let size = range.end - range.start;
        if !(1..=4096).contains(&size) {
            return Ok(None);
        }
        self.seek_to(range.start)?;
        let mut bytes = vec![0; size as usize];
        self.reader.read_exact(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes).trim().to_owned();
        Ok((!text.is_empty()).then_some(text))
    }

    pub(crate) fn packed_indices(
        &mut self,
        range: Range<u64>,
        indices: &mut Vec<i64>,
    ) -> Result<()> {
        ensure!(range.end - range.start <= 65_536, "oversized step indices");
        let mut slice = self.message(range);
        slice.seek_to(slice.position)?;
        while slice.position < slice.end {
            indices.push(i64::from(u32::try_from(slice.varint()?)?));
        }
        Ok(())
    }

    pub(crate) fn milliseconds(
        &mut self,
        range: Range<u64>,
        timestamp: bool,
    ) -> Result<Option<i64>> {
        let mut message = self.message(range);
        let mut seconds = 0;
        let mut nanos = 0;
        while let Some((field, value)) = message.next_field()? {
            match (field, value) {
                (1, Value::Varint(value)) => seconds = value,
                (2, Value::Varint(value)) => nanos = value,
                _ => {}
            }
        }
        if (timestamp && seconds == 0) || nanos >= 1_000_000_000 {
            return Ok(None);
        }
        let ms = seconds
            .checked_mul(1000)
            .and_then(|value| value.checked_add(nanos / 1_000_000));
        Ok(ms.and_then(|value| value.try_into().ok()))
    }

    fn skip(&mut self, count: u64) -> Result<()> {
        ensure!(
            count <= self.end - self.position,
            "truncated protobuf field"
        );
        self.position += count;
        Ok(())
    }

    // Nested messages share a reader. Relative seeks let BufReader reuse the
    // same SQLite BLOB page when returning to a parent or skipping a field.
    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        let current = self.reader.stream_position()?;
        if position != current {
            let offset = i128::from(position) - i128::from(current);
            if let Ok(offset) = i64::try_from(offset) {
                self.reader.seek_relative(offset)?;
            } else {
                self.reader.seek(SeekFrom::Start(position))?;
            }
        }
        Ok(())
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0;
        for shift in (0..70).step_by(7) {
            self.skip(1)?;
            let mut byte = [0];
            self.reader.read_exact(&mut byte)?;
            let byte = byte[0];
            ensure!(shift < 63 || byte <= 1, "protobuf varint overflow");
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return Ok(value);
            }
        }
        bail!("protobuf varint overflow");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, BufReader, Cursor};

    struct Blob<'a> {
        data: Cursor<&'a [u8]>,
        reads: usize,
    }

    impl Read for Blob<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            self.data.read(bytes)
        }
    }

    impl Seek for Blob<'_> {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.data.seek(from)
        }
    }

    #[test]
    fn nested_metadata_and_skipped_fields_reuse_buffered_blob_bytes() {
        // Nested message containing a string and an unread varint, then a parent varint.
        let data = [10, 6, 10, 2, b'o', b'k', 16, 3, 16, 4];
        let mut blob = BufReader::new(Blob {
            data: Cursor::new(&data),
            reads: 0,
        });
        let mut wire = Wire::new(&mut blob, 0..data.len() as u64);
        let Some((1, Value::Bytes(message))) = wire.next_field().unwrap() else {
            panic!("missing nested message");
        };
        let mut nested = wire.message(message);
        let Some((1, Value::Bytes(label))) = nested.next_field().unwrap() else {
            panic!("missing string field");
        };
        assert_eq!(nested.text(label).unwrap().as_deref(), Some("ok"));
        assert!(matches!(
            wire.next_field().unwrap(),
            Some((2, Value::Varint(4)))
        ));
        assert_eq!(blob.get_ref().reads, 1);
    }
}
