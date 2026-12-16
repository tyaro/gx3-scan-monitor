//! Comments that the author gave to devices, read from the `_DC.db` member.
use crate::{archive::Archive, database::Database, Result};
use std::collections::BTreeMap;
use std::path::Path;

/// Device codes of the comment table. Others are counted, never guessed.
const AREAS: [(i64, &str); 14] = [
    (1, "M"),
    (2, "SM"),
    (3, "L"),
    (16, "X"),
    (17, "Y"),
    (20, "B"),
    (21, "SB"),
    (32, "D"),
    (33, "SD"),
    (40, "ZR"),
    (48, "W"),
    (49, "SW"),
    (66, "T"),
    (70, "C"),
];

#[derive(Clone, Debug, Default)]
pub struct DeviceComments {
    /// Area and number, to the comment as written.
    pub devices: BTreeMap<(String, u32), String>,
    /// Area, number and bit of a word device.
    pub bits: BTreeMap<(String, u32, u8), String>,
    /// Comments on kinds of devices that this reader does not place: buffer
    /// memory, pointers, local devices and unknown codes.
    pub unread: usize,
}

pub fn device_comments(path: &Path) -> Result<DeviceComments> {
    let archive = Archive::open(path)?;
    let mut found = DeviceComments::default();
    for name in archive.names().filter(|name| name.ends_with("_DC.db")) {
        found.add(&Database::member(&archive, name)?)?;
    }
    Ok(found)
}

impl DeviceComments {
    fn add(&mut self, database: &Database) -> Result<()> {
        // A device may have comments in several columns; the first one counts.
        let rows = database.query(
            "SELECT d.DevCode,d.ExtCode,d.IsLocal,d.DevNoHigh,d.DevNoLow,d.BitNo,c.CmtData \
             FROM COMMENT_DATA c JOIN DEVICE_DATA d ON d.SEQ=c.DeviceSEQ \
             WHERE coalesce(c.DelFlag,0)=0 ORDER BY c.CmtNo,c.SEQ",
        )?;
        for row in rows {
            let [code, extension, local, high, low, bit, text] = row.as_slice() else {
                return Err("デバイスコメントの列の数が不正です".into());
            };
            let Some(text) = text.text().map(str::trim).filter(|text| !text.is_empty()) else {
                continue;
            };
            let number = |value: &crate::database::Value| value.integer().unwrap_or(-1);
            let area = AREAS.iter().find(|(known, _)| *known == number(code));
            let plain = [extension, local, high].iter().all(|v| number(v) == 0);
            let place = (
                area.filter(|_| plain),
                u32::try_from(number(low)),
                u8::try_from(number(bit)),
            );
            match place {
                (Some((_, area)), Ok(low), Ok(0)) => {
                    let key = ((*area).to_owned(), low);
                    self.devices.entry(key).or_insert_with(|| text.to_owned());
                }
                // The table counts the bits of a word from 1.
                (Some((_, area)), Ok(low), Ok(bit @ 1..=16)) => {
                    let key = ((*area).to_owned(), low, bit - 1);
                    self.bits.entry(key).or_insert_with(|| text.to_owned());
                }
                _ => self.unread += 1,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_comments_of_a_saved_project() {
        let sample =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/label-device-alias.gx3");
        let found = device_comments(&sample).unwrap();
        let word = |area: &str, number| found.devices.get(&(area.to_owned(), number));
        assert_eq!(word("SM", 400).map(String::as_str), Some("常時ON"));
        // Bit 0 of SD150 is the main base unit.
        let bit = found.bits.get(&("SD".to_owned(), 150, 0)).unwrap();
        assert!(bit.contains("基本ベース"), "{bit}");
        assert!(found.unread > 0, "buffer memory is not placed");
    }
}
