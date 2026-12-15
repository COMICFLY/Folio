//! Zero-dependency Protobuf wire decoders for all 9 reconstructed WeChat `.proto` schemas:
//! - `contact.proto` (`ContactInfo`)
//! - `emoji_desc.proto` (`EmojiDescData`)
//! - `file_info.proto` (`FileInfoData`)
//! - `msg.proto` (`MessageBytesExtra`)
//! - `roomdata.proto` (`ChatRoomData`)
//! - `packed_info_data.proto` (`PackedInfoData` audio text)
//! - `packed_info_data_img.proto` (`PackedInfoDataImg`)
//! - `packed_info_data_img2.proto` (`PackedInfoDataImg2`)
//! - `packed_info_data_merged.proto` (`PackedInfoDataMerged`)

use crate::{Result, WxError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireValue<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

#[derive(Debug, Clone)]
pub struct WireField<'a> {
    pub field_number: u32,
    pub value: WireValue<'a>,
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let &b = buf
            .get(*pos)
            .ok_or_else(|| WxError::Parse("unexpected EOF in protobuf varint".into()))?;
        *pos += 1;
        val |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err(WxError::Parse("protobuf varint overflow".into()));
        }
    }
}

pub fn decode_fields(buf: &[u8]) -> Result<Vec<WireField<'_>>> {
    let mut pos = 0;
    let mut fields = Vec::new();
    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)?;
        let field_number = (tag >> 3) as u32;
        let wire_type = (tag & 0x7) as u8;
        let value = match wire_type {
            0 => WireValue::Varint(read_varint(buf, &mut pos)?),
            1 => {
                let slice = buf
                    .get(pos..pos + 8)
                    .ok_or_else(|| WxError::Parse("truncated fixed64".into()))?;
                pos += 8;
                WireValue::Fixed64(u64::from_le_bytes(slice.try_into().unwrap()))
            }
            2 => {
                let len = read_varint(buf, &mut pos)? as usize;
                let slice = buf
                    .get(pos..pos + len)
                    .ok_or_else(|| WxError::Parse("truncated length-delimited field".into()))?;
                pos += len;
                WireValue::Bytes(slice)
            }
            5 => {
                let slice = buf
                    .get(pos..pos + 4)
                    .ok_or_else(|| WxError::Parse("truncated fixed32".into()))?;
                pos += 4;
                WireValue::Fixed32(u32::from_le_bytes(slice.try_into().unwrap()))
            }
            other => {
                return Err(WxError::Parse(format!(
                    "unsupported protobuf wire type {other}"
                )));
            }
        };
        fields.push(WireField {
            field_number,
            value,
        });
    }
    Ok(fields)
}

/// Decodes `proto/contact.proto` (`ContactInfo` in v4 `contact.extra_buffer`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContactInfoProto {
    pub gender: u32,
    pub signature: String,
    pub country: String,
    pub province: String,
    pub city: String,
    pub phones: Vec<String>,
    pub background_url: String,
    pub label_list: String,
}

pub fn decode_contact_info(buf: &[u8]) -> Result<ContactInfoProto> {
    let mut info = ContactInfoProto::default();
    for f in decode_fields(buf)? {
        match (f.field_number, f.value) {
            (2, WireValue::Varint(v)) => info.gender = v as u32,
            (4, WireValue::Bytes(b)) => info.signature = String::from_utf8_lossy(b).into_owned(),
            (5, WireValue::Bytes(b)) => info.country = String::from_utf8_lossy(b).into_owned(),
            (6, WireValue::Bytes(b)) => info.province = String::from_utf8_lossy(b).into_owned(),
            (7, WireValue::Bytes(b)) => info.city = String::from_utf8_lossy(b).into_owned(),
            (14, WireValue::Bytes(sub)) => {
                for sf in decode_fields(sub).unwrap_or_default() {
                    if sf.field_number == 2
                        && let WireValue::Bytes(item) = sf.value
                    {
                        for pf in decode_fields(item).unwrap_or_default() {
                            if pf.field_number == 1
                                && let WireValue::Bytes(pb) = pf.value
                            {
                                info.phones.push(String::from_utf8_lossy(pb).into_owned());
                            }
                        }
                    }
                }
            }
            (27, WireValue::Bytes(sub)) => {
                for sf in decode_fields(sub).unwrap_or_default() {
                    if sf.field_number == 2
                        && let WireValue::Bytes(b) = sf.value
                    {
                        info.background_url = String::from_utf8_lossy(b).into_owned();
                    }
                }
            }
            (30, WireValue::Bytes(b)) => info.label_list = String::from_utf8_lossy(b).into_owned(),
            _ => {}
        }
    }
    Ok(info)
}

/// Decodes `proto/emoji_desc.proto` (`EmojiDescData`).
pub fn decode_emoji_desc(buf: &[u8]) -> Result<Vec<(String, String)>> {
    let mut items = Vec::new();
    for f in decode_fields(buf)? {
        if f.field_number == 1
            && let WireValue::Bytes(sub) = f.value
        {
            let mut lang = String::new();
            let mut desc = String::new();
            for sf in decode_fields(sub)? {
                match (sf.field_number, sf.value) {
                    (1, WireValue::Bytes(b)) => lang = String::from_utf8_lossy(b).into_owned(),
                    (2, WireValue::Bytes(b)) => desc = String::from_utf8_lossy(b).into_owned(),
                    _ => {}
                }
            }
            items.push((lang, desc));
        }
    }
    Ok(items)
}

/// Decodes `proto/file_info.proto` (`FileInfoData`).
#[derive(Debug, Clone, Default)]
pub struct FileInfoProto {
    pub dir3: String,
    pub file_size: u32,
}

pub fn decode_file_info(buf: &[u8]) -> Result<FileInfoProto> {
    let mut out = FileInfoProto::default();
    for f in decode_fields(buf)? {
        match (f.field_number, f.value) {
            (1, WireValue::Bytes(b)) => out.dir3 = String::from_utf8_lossy(b).into_owned(),
            (2, WireValue::Varint(v)) => out.file_size = v as u32,
            _ => {}
        }
    }
    Ok(out)
}

/// Decodes `proto/roomdata.proto` (`ChatRoomData`).
#[derive(Debug, Clone, Default)]
pub struct ChatRoomMemberProto {
    pub wxid: String,
    pub display_name: String,
    pub state: i32,
}

pub fn decode_chatroom_members(buf: &[u8]) -> Result<Vec<ChatRoomMemberProto>> {
    let mut members = Vec::new();
    for field in decode_fields(buf)? {
        if field.field_number == 1
            && let WireValue::Bytes(sub) = field.value
        {
            let mut m = ChatRoomMemberProto::default();
            for sf in decode_fields(sub)? {
                match (sf.field_number, sf.value) {
                    (1, WireValue::Bytes(b)) => m.wxid = String::from_utf8_lossy(b).into_owned(),
                    (2, WireValue::Bytes(b)) => {
                        m.display_name = String::from_utf8_lossy(b).into_owned()
                    }
                    (3, WireValue::Varint(v)) => m.state = v as i32,
                    _ => {}
                }
            }
            members.push(m);
        }
    }
    Ok(members)
}

/// Decodes `proto/msg.proto` (`MessageBytesExtra`) into `(key, value)` string pairs.
pub fn decode_bytes_extra(buf: &[u8]) -> Result<Vec<(i32, String)>> {
    let mut pairs = Vec::new();
    for field in decode_fields(buf)? {
        if field.field_number == 3
            && let WireValue::Bytes(sub) = field.value
        {
            let mut k = 0i32;
            let mut v = String::new();
            for sf in decode_fields(sub)? {
                match (sf.field_number, sf.value) {
                    (1, WireValue::Varint(n)) => k = n as i32,
                    (2, WireValue::Bytes(b)) => v = String::from_utf8_lossy(b).into_owned(),
                    _ => {}
                }
            }
            pairs.push((k, v));
        }
    }
    Ok(pairs)
}

/// Unified decoded representation of WeChat v4 `packed_info_data` variants
/// (`packed_info_data.proto`, `_img.proto`, `_img2.proto`, `_merged.proto`).
#[derive(Debug, Clone, Default)]
pub struct PackedInfoProto {
    pub img_filename: Option<String>,
    pub img_width: i32,
    pub img_height: i32,
    pub video_filename: Option<String>,
    pub file_filename: Option<String>,
    pub audio_text: Option<String>,
    pub merged_dir: Option<String>,
}

pub fn decode_packed_info(buf: &[u8]) -> Result<PackedInfoProto> {
    let mut out = PackedInfoProto::default();
    for f in decode_fields(buf)? {
        match (f.field_number, f.value) {
            (3, WireValue::Bytes(b)) => {
                // Either direct UTF-8 filename (packed_info_data_img.proto)
                // or nested ImageInfo message (packed_info_data_img2.proto)
                if let Ok(sub) = decode_fields(b)
                    && sub.iter().any(|sf| sf.field_number == 4)
                {
                    for sf in sub {
                        match (sf.field_number, sf.value) {
                            (1, WireValue::Varint(h)) => out.img_height = h as i32,
                            (2, WireValue::Varint(w)) => out.img_width = w as i32,
                            (4, WireValue::Bytes(nb)) => {
                                out.img_filename = Some(String::from_utf8_lossy(nb).into_owned())
                            }
                            _ => {}
                        }
                    }
                } else if let Ok(s) = std::str::from_utf8(b)
                    && !s.is_empty()
                {
                    out.img_filename = Some(s.to_string());
                }
            }
            (4, WireValue::Bytes(b)) => {
                if let Ok(sub) = decode_fields(b) {
                    for sf in sub {
                        if sf.field_number == 8
                            && let WireValue::Bytes(nb) = sf.value
                        {
                            out.video_filename = Some(String::from_utf8_lossy(nb).into_owned());
                        }
                    }
                }
            }
            (5, WireValue::Bytes(b)) => {
                if let Ok(sub) = decode_fields(b) {
                    for sf in sub {
                        if sf.field_number == 2
                            && let WireValue::Bytes(tb) = sf.value
                        {
                            out.audio_text = Some(String::from_utf8_lossy(tb).into_owned());
                        }
                    }
                }
            }
            (7, WireValue::Bytes(b)) => {
                if let Ok(sub) = decode_fields(b) {
                    for sf in sub {
                        if sf.field_number == 1
                            && let WireValue::Bytes(fsub) = sf.value
                            && let Ok(ff) = decode_fields(fsub)
                        {
                            for fitem in ff {
                                if fitem.field_number == 2
                                    && let WireValue::Bytes(nb) = fitem.value
                                {
                                    out.file_filename =
                                        Some(String::from_utf8_lossy(nb).into_owned());
                                }
                            }
                        }
                    }
                }
            }
            (9, WireValue::Bytes(b)) => {
                if let Ok(sub) = decode_fields(b) {
                    for sf in sub {
                        if sf.field_number == 1
                            && let WireValue::Bytes(db) = sf.value
                        {
                            out.merged_dir = Some(String::from_utf8_lossy(db).into_owned());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chatroom_member() {
        let member = [
            0x0a, 0x06, b'w', b'x', b'i', b'd', b'_', b'a', 0x12, 0x05, b'A', b'l', b'i', b'c',
            b'e',
        ];
        let mut msg = vec![0x0a, member.len() as u8];
        msg.extend_from_slice(&member);
        let parsed = decode_chatroom_members(&msg).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].wxid, "wxid_a");
        assert_eq!(parsed[0].display_name, "Alice");
    }

    #[test]
    fn decodes_contact_info_and_packed_audio() {
        // gender=1 (tag 0x10 0x01), signature="hi" (tag 0x22 0x02 "hi")
        let buf = [0x10, 0x01, 0x22, 0x02, b'h', b'i'];
        let ci = decode_contact_info(&buf).unwrap();
        assert_eq!(ci.gender, 1);
        assert_eq!(ci.signature, "hi");

        // field 5 -> nested field 2 = "hello"
        let inner = [0x12, 0x05, b'h', b'e', b'l', b'l', b'o'];
        let mut packed = vec![0x2a, inner.len() as u8];
        packed.extend_from_slice(&inner);
        let pi = decode_packed_info(&packed).unwrap();
        assert_eq!(pi.audio_text.as_deref(), Some("hello"));
    }
}
