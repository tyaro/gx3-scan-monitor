//! Canonical END digest, in the same record order and encoding as Python.
use super::{BitCell, LabelBank, LabelValue, Memory, Scalar};
use crate::address_cells::{DigestOrigins, WordCell};
use sha2::{Digest, Sha256};
use std::fmt::{self, Write};
use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;

pub(crate) struct DigestWriter {
    hash: Sha256,
    buffer: String,
    chunks: Option<SyncSender<String>>,
}

impl DigestWriter {
    const CHUNK_SIZE: usize = 16 * 1024;
    const WORKER_CHUNK_SIZE: usize = 128 * 1024;

    fn new() -> Self {
        Self {
            hash: Sha256::new(),
            buffer: String::with_capacity(Self::CHUNK_SIZE + 256),
            chunks: None,
        }
    }

    fn worker(chunks: SyncSender<String>) -> Self {
        Self {
            hash: Sha256::new(),
            buffer: String::with_capacity(Self::WORKER_CHUNK_SIZE + 256),
            chunks: Some(chunks),
        }
    }

    fn flush(&mut self) {
        if let Some(chunks) = &self.chunks {
            let buffer = std::mem::replace(
                &mut self.buffer,
                String::with_capacity(Self::WORKER_CHUNK_SIZE + 256),
            );
            chunks.send(buffer).expect("digest receiver is in scope");
        } else {
            self.hash.update(self.buffer.as_bytes());
            self.buffer.clear();
        }
    }

    pub(crate) fn append(&mut self, record: fmt::Arguments<'_>) {
        self.buffer.write_fmt(record).unwrap();
        self.flush_full_chunk();
    }

    fn device_record(&mut self, prefix: &str, key: &str, value: &str) {
        self.buffer.push_str(prefix);
        self.buffer.push_str(key);
        self.buffer.push_str(value);
        self.buffer.push_str("]\n");
        self.flush_full_chunk();
    }

    fn append_parts<const N: usize>(&mut self, parts: [&str; N]) {
        for part in parts {
            self.buffer.push_str(part);
        }
        self.flush_full_chunk();
    }

    fn append_cached(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.buffer.is_empty() {
            self.flush();
        }
        self.hash.update(text.as_bytes());
    }

    fn label_real(&mut self, key: &str, bits: u64) {
        let mut digits = [0; 16];
        hex::encode_to_slice(bits.to_be_bytes(), &mut digits).unwrap();
        self.append_parts([
            "[\"labels\",\"",
            key,
            "\",[\"float64\",\"",
            std::str::from_utf8(&digits).unwrap(),
            "\"]]\n",
        ]);
    }

    fn flush_full_chunk(&mut self) {
        let size = if self.chunks.is_some() {
            Self::WORKER_CHUNK_SIZE
        } else {
            Self::CHUNK_SIZE
        };
        if self.buffer.len() >= size {
            self.flush();
        }
    }

    fn finish(mut self) -> String {
        self.flush();
        hex::encode(self.hash.finalize())
    }
}

/// Python repr compares the decimal digits as text. Scale the leading digit
/// to a common position, then put a shorter prefix before its zero extensions.
pub(crate) fn decimal_order(value: u64) -> (u128, u64) {
    const POWERS: [u128; 20] = {
        let mut powers = [1; 20];
        let mut index = 1;
        while index < powers.len() {
            powers[index] = 10 * powers[index - 1];
            index += 1;
        }
        powers
    };
    let exponent = value.checked_ilog10().unwrap_or(0) as usize;
    (u128::from(value) * POWERS[19 - exponent], value)
}

impl Memory {
    pub(crate) fn digest_size_hint(&self) -> usize {
        self.words.len() + self.bits.len() + self.labels.digest_size_hint()
    }

    pub fn digest(&self) -> String {
        const MIN_PARALLEL_CELLS: usize = 4096;
        if self.words.len() + self.bits.len() >= MIN_PARALLEL_CELLS
            && self.labels.digest_size_hint() >= MIN_PARALLEL_CELLS
        {
            let cpus = thread::available_parallelism().map_or(1, |count| count.get());
            if cpus > 1 {
                let split = if cpus > 2 && self.labels.digest_size_hint() >= 2 * MIN_PARALLEL_CELLS
                {
                    self.labels.digest_split()
                } else {
                    None
                };
                return self.digest_parallel(split);
            }
        }
        self.digest_serial()
    }

    pub(crate) fn digest_serial(&self) -> String {
        let mut writer = DigestWriter::new();
        self.write_device_records(&mut writer);
        write_label_records(&self.labels, (Unbounded, Unbounded), &mut writer);
        writer.append_cached(self.labels.digest_types());
        writer.finish()
    }

    fn digest_parallel(&self, split: Option<&str>) -> String {
        thread::scope(|scope| {
            let labels = &self.labels;
            // Independent producers render disjoint key ranges while the
            // caller hashes devices. Drain them in lexical order.
            let low = (Unbounded, split.map_or(Unbounded, Excluded));
            let lower = start_label_writer(scope, labels, low, false);
            let upper = split.map(|key| {
                let range = (Included(key), Unbounded);
                (range, start_label_writer(scope, labels, range, true))
            });
            let mut writer = DigestWriter::new();
            self.write_device_records(&mut writer);
            absorb_labels(&mut writer, labels, low, lower);
            if let Some((range, chunks)) = upper {
                absorb_labels(&mut writer, labels, range, chunks);
            }
            writer.append_cached(labels.digest_types());
            writer.finish()
        })
    }

    fn write_device_records(&self, writer: &mut DigestWriter) {
        let mut origins = DigestOrigins::default();
        self.words
            .visit_digest(|area, address, key, word| match word {
                WordCell::Number(value) => {
                    writer.device_record("[\"words\",", key, itoa::Buffer::new().format(*value))
                }
                other => writer.append(format_args!(
                    "[\"words\",[\"{area}\",{address}],{}]\n",
                    other.digest_value(&mut origins)
                )),
            });
        self.units.digest(writer);
        self.bits
            .visit_digest(|area, address, key, value| match value {
                BitCell::Known(value) => {
                    let value = if *value { "true" } else { "false" };
                    writer.device_record("[\"bits\",", key, value);
                }
                BitCell::Unknown(_) => {
                    writer.append(format_args!("[\"bits\",[\"{area}\",{address}],{value}]\n"));
                }
            });
    }
}

type LabelRange<'a> = (Bound<&'a str>, Bound<&'a str>);

fn start_label_writer<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    labels: &'scope LabelBank,
    range: LabelRange<'scope>,
    prepare_types: bool,
) -> Option<Receiver<String>> {
    let (send, chunks) = mpsc::sync_channel(16);
    thread::Builder::new()
        .spawn_scoped(scope, move || {
            if prepare_types {
                // The caller consumes this range after the first range.
                // Build the type suffix while those records are hashed.
                labels.digest_types();
            }
            let mut writer = DigestWriter::worker(send);
            write_label_records(labels, range, &mut writer);
            if !writer.buffer.is_empty() {
                writer.flush();
            }
        })
        .ok()?;
    Some(chunks)
}

fn absorb_labels(
    writer: &mut DigestWriter,
    labels: &LabelBank,
    range: LabelRange<'_>,
    chunks: Option<Receiver<String>>,
) {
    if let Some(chunks) = chunks {
        writer.flush();
        for text in chunks {
            writer.hash.update(text.as_bytes());
        }
    } else {
        write_label_records(labels, range, writer);
    }
}

fn write_label_records(labels: &LabelBank, range: LabelRange<'_>, writer: &mut DigestWriter) {
    // Accepted scalar label keys do not need JSON escaping.
    for (key, (value, _)) in labels.ordered_range(range) {
        match value {
            LabelValue::Bytes(bytes) => {
                writer.append(format_args!(r#"["labels","{key}",["bytes",""#));
                for byte in bytes {
                    writer.append(format_args!("{byte:02x}"));
                }
                writer.append(format_args!("\"]]\n"));
            }
            LabelValue::Address(address) => writer.append(format_args!(
                "[\"labels\",\"{key}\",{}]\n",
                address.digest_value()
            )),
            LabelValue::Unknown(value) if value.mask == 0 => writer.append(format_args!(
                "[\"labels\",\"{key}\",[\"indeterminate\",\"{}\"]]\n",
                value.source
            )),
            LabelValue::Unknown(value) => writer.append(format_args!(
                "[\"labels\",\"{key}\",[\"partial_word\",\"{}\",{},{}]]\n",
                value.source, value.mask, value.bits
            )),
            LabelValue::Scalar(Scalar::Bool(value)) => {
                let value = if *value { "true" } else { "false" };
                writer.append_parts(["[\"labels\",\"", key, "\",", value, "]\n"]);
            }
            LabelValue::Scalar(Scalar::Int(value)) => {
                writer.append_parts([
                    "[\"labels\",\"",
                    key,
                    "\",",
                    itoa::Buffer::new().format(*value),
                    "]\n",
                ]);
            }
            LabelValue::Scalar(Scalar::Float(value)) => {
                writer.label_real(key, value.as_f64().to_bits());
            }
            LabelValue::Scalar(Scalar::LongReal(value)) => {
                writer.label_real(key, value.to_bits());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BitCell, Code, LabelValue, Memory, Scalar, WordCell};
    use super::{decimal_order, DigestWriter};
    use crate::memory::bank::DeviceBank;

    #[test]
    fn decimal_keys_match_canonical_text_order_at_every_digit_boundary() {
        let mut values = vec![0, 1, 8, 9, u64::MAX, u64::MAX - 1, u64::from(u32::MAX)];
        for exponent in 1..=19 {
            let power = 10u64.pow(exponent);
            values.extend([power - 1, power, power + 1, power + power / 2]);
        }
        let mut expected = values.clone();
        expected.sort_by_cached_key(|value| value.to_string());
        values.sort_unstable_by_key(|&value| decimal_order(value));
        assert_eq!(values, expected);
    }

    #[test]
    fn device_records_keep_lexical_order_and_explicit_zero_values() {
        let mut bank = DeviceBank::default();
        for (area, address, value) in [
            ("ZR", u32::MAX, u16::MAX),
            ("DY", 0, 2),
            ("Z", 10, 0),
            ("D", 100, 0),
            ("D", 1, 1),
            ("D", 2, 2),
            ("D", 10, 10),
            ("D", 101, 0),
            ("D", 1000, 0),
            ("D", 0, 0),
        ] {
            bank.insert(area, address, value);
        }
        let mut samples = vec![0, 1, u32::MAX, u32::MAX - 1];
        for exponent in 1..=9 {
            let power = 10u32.pow(exponent);
            samples.extend([power - 1, power, power + 1, power + power / 2]);
        }
        for address in samples {
            bank.insert("R", address, 0);
        }

        let mut expected = bank.iter().collect::<Vec<_>>();
        expected.sort_by_cached_key(|&((area, address), _)| (area, address.to_string()));
        let mut reference = DigestWriter::new();
        for ((area, address), value) in expected {
            reference.append(format_args!("[\"words\",[\"{area}\",{address}],{value}]\n"));
        }
        reference.append(format_args!("[\"bits\",[\"L\",0],false]\n"));
        let mut writer = DigestWriter::new();
        bank.visit_digest(|_, _, key, value| {
            writer.device_record("[\"words\",", key, itoa::Buffer::new().format(*value));
        });
        writer.device_record("[\"bits\",", "[\"L\",0],", "false");
        assert_eq!(writer.buffer, reference.buffer);
    }

    #[test]
    fn contiguous_and_single_width_areas_match_lexical_sort() {
        for last in [9, 10, 19, 98, 99, 100, 999, 1375] {
            let mut bank = DeviceBank::default();
            for address in (0..=last).rev() {
                bank.insert("D", address, address);
            }
            for address in [1_500_000_000, 1_500_000_099, u32::MAX] {
                bank.insert("ZR", address, address);
            }
            let mut expected = bank
                .iter()
                .map(|((area, address), _)| (area, address))
                .collect::<Vec<_>>();
            expected.sort_by_cached_key(|&(area, address)| (area, address.to_string()));
            let mut observed = Vec::new();
            bank.visit_digest(|area, address, _, cell| {
                assert_eq!(*cell, address);
                observed.push((area.to_owned(), address));
            });
            assert!(observed
                .iter()
                .map(|(area, address)| (area.as_str(), *address))
                .eq(expected));
        }
    }

    #[test]
    fn streaming_labels_keeps_one_digest_across_section_and_chunk_boundaries() {
        let mut memory = Memory::default();
        memory.labels.install(
            [
                ("_lid/120123213213/9".into(), 0),
                ("_lid/120123213213/10".into(), 1),
            ]
            .into_iter()
            .collect(),
        );
        for n in 0..12_000u32 {
            memory.words.insert("D", n, WordCell::Number(n as u16));
            memory.labels.insert(
                &format!("_lid/120123213213/{n}").into(),
                (
                    LabelValue::Scalar(Scalar::Int(i64::from(n))),
                    Some(Code::Word),
                ),
            );
        }
        memory.bits.insert("L", 10, BitCell::Known(false));
        memory.units.write(1, u64::MAX, 12);
        assert_eq!(memory.digest_parallel(None), memory.digest_serial());
        assert_eq!(
            memory.digest_parallel(memory.labels.digest_split()),
            memory.digest_serial()
        );
        memory.labels.insert(
            &"_lid/120123213213/10".into(),
            (
                LabelValue::Scalar(Scalar::LongReal(-0.0)),
                Some(Code::Real64),
            ),
        );
        assert_eq!(
            memory.digest_parallel(Some("_lid/120123213213/10")),
            memory.digest_serial()
        );
    }
}
