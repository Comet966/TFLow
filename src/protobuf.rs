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
        self.reader.seek(SeekFrom::Start(self.position))?;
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
        self.reader.seek(SeekFrom::Start(range.start))?;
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
        slice.reader.seek(SeekFrom::Start(slice.position))?;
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
