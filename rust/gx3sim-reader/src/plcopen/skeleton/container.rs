//! Write a GX Works3-compatible 7z container and append the native tree.
use crate::{tree, Result};
use flate2::{bufread::ZlibDecoder, write::ZlibEncoder, Compression};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

const SIGNATURE: &[u8] = b"7z\xbc\xaf\x27\x1c\0\x04";
const PREFIX_LEN: usize = 78;
const TRAILER_LEN: usize = 54;

pub(super) fn utf16(text: &str, nul: bool) -> Vec<u8> {
    text.encode_utf16()
        .chain(nul.then_some(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn number(out: &mut Vec<u8>, value: u64) {
    // In a 7z UINT64 the high bits in the first byte mark additional LE bytes.
    for size in 0..8 {
        if value < 1_u64 << (7 + size * 7) {
            out.push((0xff00_u16 >> size) as u8 | (value >> (size * 8)) as u8);
            out.extend_from_slice(&value.to_le_bytes()[..size]);
            return;
        }
    }
    out.push(0xff);
    out.extend_from_slice(&value.to_le_bytes());
}

fn property(out: &mut Vec<u8>, kind: u8, data: &[u8]) {
    out.push(kind);
    number(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn lzma2_copy(data: &[u8]) -> Vec<u8> {
    // LZMA2 allows stored blocks. Emit a dictionary reset for the first block.
    let mut output = Vec::with_capacity(data.len() + data.len().div_ceil(65_536) * 3 + 1);
    for (index, block) in data.chunks(65_536).enumerate() {
        output.push(if index == 0 { 1 } else { 2 });
        output.extend(((block.len() - 1) as u16).to_be_bytes());
        output.extend_from_slice(block);
    }
    output.push(0);
    output
}

fn streams_info(out: &mut Vec<u8>, offset: usize, streams: &[(&[u8], Vec<u8>)]) {
    out.push(6); // PackInfo
    number(out, offset as u64);
    number(out, streams.len() as u64);
    out.push(9); // Size
    for (_, packed) in streams {
        number(out, packed.len() as u64);
    }
    out.extend([0, 7, 11]); // End / UnpackInfo / Folder
    number(out, streams.len() as u64);
    out.push(0); // internal folders
    for _ in streams {
        out.extend([1, 0x21, 0x21, 1, 0]); // one LZMA2 coder, 4 KiB dictionary property
    }
    out.push(12); // CodersUnpackSize
    for (original, _) in streams {
        number(out, original.len() as u64);
    }
    out.extend([0, 8, 10, 1]); // End / SubStreamsInfo / CRC / all defined
    for (original, _) in streams {
        out.extend(crc32fast::hash(original).to_le_bytes());
    }
    out.extend([0, 0]); // End SubStreamsInfo / End StreamsInfo
}

fn seven_zip(members: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let (empty, files): (Vec<_>, Vec<_>) = members.iter().partition(|(_, data)| data.is_empty());
    let streams: Vec<_> = files
        .iter()
        .map(|(_, data)| (data.as_slice(), lzma2_copy(data)))
        .collect();
    let mut header = vec![1, 4]; // Header / MainStreamsInfo
    streams_info(&mut header, 0, &streams);
    header.push(5); // FilesInfo
    number(&mut header, members.len() as u64);
    if !empty.is_empty() {
        let mut bits = vec![0u8; members.len().div_ceil(8)];
        for index in 0..empty.len() {
            bits[index / 8] |= 0x80 >> (index % 8);
        }
        property(&mut header, 14, &bits); // EmptyStream
        property(&mut header, 15, &bits[..empty.len().div_ceil(8)]); // EmptyFile
    }
    let mut names = vec![0]; // names are internal
    for (name, _) in empty.iter().chain(&files) {
        names.extend(utf16(name, true));
    }
    property(&mut header, 17, &names);
    header.extend([0, 0]);

    let stream_len = streams.iter().map(|(_, data)| data.len()).sum::<usize>();
    let mut encoded_header = vec![0x17];
    let packed_header = lzma2_copy(&header);
    let payload_len = stream_len + packed_header.len();
    let header_stream = [(header.as_slice(), packed_header)];
    streams_info(&mut encoded_header, stream_len, &header_stream);
    let mut start = Vec::new();
    start.extend((payload_len as u64).to_le_bytes());
    start.extend((encoded_header.len() as u64).to_le_bytes());
    start.extend(crc32fast::hash(&encoded_header).to_le_bytes());
    let mut output = Vec::new();
    output.extend_from_slice(SIGNATURE);
    output.extend(crc32fast::hash(&start).to_le_bytes());
    output.extend(start);
    for (_, data) in streams.into_iter().chain(header_stream) {
        output.extend(data);
    }
    output.extend(encoded_header);
    output
}
fn header_end(data: &[u8]) -> Result<usize> {
    let field = |offset| -> Result<usize> {
        let bytes: [u8; 8] = data
            .get(offset..offset + 8)
            .ok_or("7zヘッダーが短すぎます")?
            .try_into()
            .unwrap();
        usize::try_from(u64::from_le_bytes(bytes))
            .map_err(|_| "7zヘッダーの位置が範囲外です".into())
    };
    field(12)?
        .checked_add(field(20)?)
        .and_then(|n| n.checked_add(32))
        .ok_or("不正な7zヘッダー位置".into())
}

pub(super) fn build(
    template: &[u8],
    xml: &str,
    mut members: BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    let (config, payload) = tree::extract(template)?;
    let marker = utf16("_Project.ztxc", true);
    let start = header_end(template)?;
    let prefix_end = start
        .checked_add(PREFIX_LEN)
        .ok_or("ツリーの位置が範囲外です")?;
    let mut prefix = template
        .get(start..prefix_end)
        .ok_or("GX3ツリーヘッダーがありません")?
        .to_vec();
    let expected_config = template
        .get(prefix_end..)
        .and_then(|tail| tail.strip_prefix(marker.as_slice()))
        .and_then(|tail| tail.get(..config.len()))
        .ok_or("未対応のGX3ツリー形式")?;
    if expected_config != config || payload.len() < 4 + TRAILER_LEN {
        return Err("未対応のGX3ツリー形式".into());
    }
    let size = u32::from_le_bytes(payload[..4].try_into().unwrap());
    let mut decoder = ZlibDecoder::new(&payload[4..]);
    let decoded = std::io::copy(
        &mut (&mut decoder).take(u64::from(size) + 1),
        &mut std::io::sink(),
    )
    .map_err(|e| e.to_string())?;
    let mut trailer = payload[4..]
        .get(decoder.total_in() as usize..)
        .ok_or("不正なツリーの縮長")?
        .to_vec();
    if decoded != u64::from(size) || trailer.len() != TRAILER_LEN {
        return Err("未対応のGX3ツリーフッター形式".into());
    }
    let xml = utf16(xml, false);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&xml).map_err(|e| e.to_string())?;
    let mut packed = u32::try_from(xml.len())
        .map_err(|e| e.to_string())?
        .to_le_bytes()
        .to_vec();
    packed.extend(encoder.finish().map_err(|e| e.to_string())?);
    let preceding = PREFIX_LEN + marker.len() + config.len();
    let put = |data: &mut [u8], offset, value: usize| -> Result<()> {
        data[offset..offset + 4].copy_from_slice(
            &u32::try_from(value)
                .map_err(|e| e.to_string())?
                .to_le_bytes(),
        );
        Ok(())
    };
    put(&mut prefix, 26, packed.len())?;
    put(&mut prefix, 48, packed.len())?;
    put(&mut prefix, 30, crc32fast::hash(&packed) as usize)?;
    let trailer_len = trailer.len();
    put(&mut trailer, 2, packed.len() + config.len())?;
    put(&mut trailer, 26, packed.len() + preceding)?;
    put(&mut trailer, 32, packed.len() + preceding + trailer_len)?;
    members.insert("Config.xml".into(), config.to_vec());
    let mut output = seven_zip(&members);
    output.extend(prefix);
    output.extend(marker);
    output.extend_from_slice(config);
    output.extend(packed);
    output.extend(trailer);
    Ok(output)
}
