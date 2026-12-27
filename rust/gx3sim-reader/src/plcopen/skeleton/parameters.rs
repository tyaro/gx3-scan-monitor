//! Update only the registered scan and FB/FUN file tables.
use super::container::utf16;
use crate::{
    cpu_settings::{record_version, MEMORY},
    Result,
};

fn u16_at(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        data.get(offset..offset + 2)
            .ok_or("パラメータレコードが短すぎます")?
            .try_into()
            .unwrap(),
    ))
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(offset..offset + 4)
            .ok_or("パラメータレコードが短すぎます")?
            .try_into()
            .unwrap(),
    ))
}

pub(super) fn cpu_programs(data: &[u8], scan: &[&str], library: &[&str]) -> Result<Vec<u8>> {
    let records_end = data.len().checked_sub(4).ok_or("CPU.PRMが短すぎます")?;
    let mut offset = usize::from(u16_at(data, 2)?);
    if u16_at(data, 0)? != 128 || offset < 16 || offset % 2 != 0 || data[records_end..] != [255; 4]
    {
        return Err("未対応のCPU.PRMヘッダー".into());
    }
    while offset < records_end {
        let words = u32_at(data, offset)? as usize;
        let key = u16_at(data, offset + 4)?;
        if words < 4 || matches!(key, 0x3700 | 0x3702) {
            return Err("CPU.PRMにプログラム登録があるか、レコード長が不正です".into());
        }
        offset = offset
            .checked_add(words.checked_mul(2).ok_or("CPU.PRMレコード長が範囲外")?)
            .ok_or("CPU.PRMレコード長が範囲外")?;
    }
    if offset != records_end {
        return Err("CPU.PRMレコード長が一致しません".into());
    }
    // The version differs between CPUs: 0500h on an R08ENCPU, 0100h on an R04CPU. In the saved
    // projects at hand 3700h has that of 3400h on both, and so has 3702h on an R08ENCPU. No
    // R04CPU project with 3702h was at hand; an R08CPU one (0100h) follows the same rule.
    let version = record_version(data, MEMORY)?;
    let record = |out: &mut Vec<u8>, key: u16, names: &[&str], extra: &[u8], end: &[u8]| {
        let mut rows = Vec::new();
        rows.extend((names.len() as u16).to_le_bytes());
        for name in names {
            let text = utf16(name, true);
            let chars = (text.len() / 2) as u16;
            rows.extend((chars + 2 + (extra.len() / 2) as u16).to_le_bytes());
            rows.extend(chars.to_le_bytes());
            rows.extend(text);
            rows.extend_from_slice(extra);
        }
        rows.extend_from_slice(end);
        out.extend((rows.len() as u32 / 2 + 4).to_le_bytes());
        out.extend(key.to_le_bytes());
        out.extend(version);
        out.extend(rows);
    };
    let mut output = data[..records_end].to_vec();
    const SCAN: [u8; 14] = [1, 0, 0, 0, 0, 0, 0, 0x50, 0, 0, 0, 0, 0, 0];
    record(&mut output, 0x3700, scan, &SCAN, &[255; 2]);
    if !library.is_empty() {
        record(&mut output, 0x3702, library, &[], &[]);
    }
    output.extend([255; 4]);
    Ok(output)
}

fn w3pa_records(mut data: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    let mut records = Vec::new();
    while !data.is_empty() {
        let size = u32_at(data, 0)? as usize;
        let key = u32_at(data, 4)?;
        if size < 8 {
            return Err("W3PAレコード長が不正です".into());
        }
        let (record, rest) = data
            .split_at_checked(size)
            .ok_or("W3PAレコード長が不正です")?;
        records.push((key, record));
        data = rest;
    }
    Ok(records)
}

pub(super) fn program_w3pa(
    target: &[u8],
    seed: &[u8],
    scan: &[&str],
    library: &[&str],
) -> Result<Vec<u8>> {
    let seed_records = w3pa_records(seed)?;
    let mut output = Vec::new();
    let mut seen = [false; 2];
    for (key, record) in w3pa_records(target)? {
        let (index, name_field, names) = match key {
            3601 => (0, 1, scan),
            3602 => (1, 0x8000, library),
            _ => {
                output.extend_from_slice(record);
                continue;
            }
        };
        if record.len() != 80 || seen[index] {
            return Err(format!(
                "W3PAの登録項目 {key} が空テーブルの形式と一致しません"
            ));
        }
        seen[index] = true;
        let source = seed_records
            .iter()
            .find_map(|&(id, data)| (id == key).then_some(data))
            .ok_or_else(|| format!("書式見本にW3PA項目 {key} がありません"))?;
        let mut fields = Vec::new();
        let end = source
            .len()
            .checked_sub(56)
            .ok_or("W3PA書式見本が短すぎます")?;
        let mut cursor = 24;
        while cursor < end {
            let marker = u32_at(source, cursor)?;
            if u16_at(source, cursor + 4)? != 0 {
                break;
            }
            let field = u16_at(source, cursor + 6)?;
            let size = u32_at(source, cursor + 8)? as usize;
            let at = cursor + 12;
            cursor = at.checked_add(size).ok_or("W3PAフィールド長が範囲外")?;
            let value = source
                .get(at..cursor)
                .filter(|_| cursor <= end)
                .ok_or("W3PAフィールド長が不正です")?;
            fields.push((marker, field, value));
        }
        if fields
            .iter()
            .filter(|(_, field, _)| *field == name_field)
            .count()
            != 1
        {
            return Err(format!("W3PAの行名フィールド {key} を特定できません"));
        }
        let mut rows = Vec::new();
        for (row, name) in names.iter().enumerate() {
            let name = utf16(name, true);
            for &(marker, field, original) in &fields {
                let value = if field == name_field { &name } else { original };
                rows.extend(marker.to_le_bytes());
                rows.extend((row as u16).to_le_bytes());
                rows.extend(field.to_le_bytes());
                rows.extend((value.len() as u32).to_le_bytes());
                rows.extend_from_slice(value);
            }
        }
        for value in [80 + rows.len() as u32, key, 1, 1, 4, names.len() as u32] {
            output.extend(value.to_le_bytes());
        }
        output.extend(rows);
        output.extend_from_slice(&record[24..]);
    }
    if seen != [true; 2] {
        return Err("W3PAのスキャン実行・FB/FUNテーブルがありません".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A CPU.PRM of a header and 3400h alone, whose version is `version`.
    fn cpu(version: u16) -> Vec<u8> {
        let mut data = vec![0; 16];
        data[..4].copy_from_slice(&[128, 0, 16, 0]);
        data.extend(6_u32.to_le_bytes());
        data.extend(MEMORY.to_le_bytes());
        data.extend(version.to_le_bytes());
        data.extend([1, 0, 2, 0]);
        data.extend([255; 4]);
        data
    }

    #[test]
    fn registrations_take_the_record_version_of_the_cpu() {
        for version in [0x0100, 0x0500] {
            let before = cpu(version);
            let after = cpu_programs(&before, &["MAIN"], &["FBFILE"]).unwrap();
            assert!(after.starts_with(&before[..before.len() - 4]));
            for key in [MEMORY, 0x3700, 0x3702] {
                assert_eq!(
                    record_version(&after, key).unwrap(),
                    version.to_le_bytes(),
                    "{key:04X}"
                );
            }
        }
    }

    #[test]
    fn a_program_record_is_that_of_a_saved_r04_project() {
        // 3700h of an R04CPU project with the scan program MAIN, as GX Works3 saved it.
        let saved =
            "140000000037000101000e0005004d00410049004e0000000100000000000050000000000000ffff";
        let after = cpu_programs(&cpu(0x0100), &["MAIN"], &[]).unwrap();
        let at = cpu(0x0100).len() - 4;
        assert_eq!(hex::encode(&after[at..after.len() - 4]), saved);
    }
}
