//! Windows-31J used by GX Works3 STRING operands. The web Shift_JIS encoder
//! uses different aliases and IBM extension positions for a few CP932 rows.
use encoding_rs::SHIFT_JIS;

fn row_bytes(first_lead: u8, index: u16) -> [u8; 2] {
    let column = (index % 188) as u8;
    [
        first_lead + (index / 188) as u8,
        0x40 + column + u8::from(column >= 63),
    ]
}

pub(crate) fn encode_cp932(text: &str) -> Result<Vec<u8>, String> {
    if text.is_ascii() {
        return Ok(text.as_bytes().to_vec());
    }
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        let alias: u16 = match c {
            '¢' => 0x8191,
            '£' => 0x8192,
            '¬' => 0x81ca,
            '‖' => 0x8161,
            '〜' => 0x8160,
            '¥' | '‾' => return Err(format!("string_encoding: {c}")),
            '\u{f8f0}' => 0xa0,
            '\u{f8f1}' => 0xfd,
            '\u{f8f2}' => 0xfe,
            '\u{f8f3}' => 0xff,
            '\u{e000}'..='\u{e757}' => {
                out.extend(row_bytes(0xf0, c as u16 - 0xe000));
                continue;
            }
            _ => 0,
        };
        if alias != 0 {
            if alias > 255 {
                out.push((alias >> 8) as u8)
            }
            out.push(alias as u8);
            continue;
        }
        let mut utf8 = [0; 4];
        let (bytes, _, invalid) = SHIFT_JIS.encode(c.encode_utf8(&mut utf8));
        if invalid {
            return Err(format!("string_encoding: {c}"));
        }
        match bytes.as_ref() {
            [0xfa, byte @ 0x40..=0x49] => out.extend([0xee, 0xef + (byte - 0x40)]),
            [0xfa, byte @ 0x55..=0x57] => out.extend([0xee, 0xfa + (byte - 0x55)]),
            [lead @ 0xfa..=0xfc, trail] if (*lead, *trail) >= (0xfa, 0x5c) => {
                let index = u16::from(lead - 0xfa) * 188 + u16::from(trail - 0x40)
                    - u16::from(*trail > 0x7f);
                out.extend(row_bytes(0xed, index - 28));
            }
            _ => out.extend(bytes.as_ref()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_aliases_vendor_rows_and_private_use() {
        assert_eq!(
            encode_cp932("設備Ⅰⅰ髙﨑〜\u{e000}\u{e757}\u{f8f0}").unwrap(),
            [
                0x90, 0xdd, 0x94, 0xf5, 0x87, 0x54, 0xee, 0xef, 0xee, 0xe0, 0xed, 0x95, 0x81, 0x60,
                0xf0, 0x40, 0xf9, 0xfc, 0xa0
            ]
        );
        assert!(encode_cp932("¥").is_err());
        assert!(encode_cp932("🛠").is_err());
    }
}
