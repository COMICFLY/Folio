use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum Gender {
    #[default]
    Unknown = 0,
    Male = 1,
    Female = 2,
}

impl Gender {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Male,
            2 => Self::Female,
            _ => Self::Unknown,
        }
    }

    pub fn as_zh(self) -> &'static str {
        match self {
            Self::Male => "男",
            Self::Female => "女",
            Self::Unknown => "未知",
        }
    }
}

/// Bitmask / classification matching `wxManager.model.contact.ContactType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u16)]
pub enum ContactType {
    Sticky = 1,
    Star = 2,
    Chatroom = 4,
    #[default]
    Normal = 8,
    Stranger = 16,
    OpenIm = 32,
    Public = 64,
    Unknown = 256,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Contact {
    pub wxid: String,
    pub remark: String,
    pub nickname: String,
    pub alias: String,
    pub small_head_img_url: String,
    pub big_head_img_url: String,
    #[serde(skip)]
    pub small_head_img_blob: Vec<u8>,
    pub contact_type: ContactType,
    pub flag: i32,
    pub gender: Gender,
    pub signature: String,
    pub label_list: Vec<String>,
    pub region: (String, String, String),
    pub is_unknown: bool,
}

impl Contact {
    pub fn display_name(&self) -> &str {
        if !self.remark.is_empty() {
            &self.remark
        } else if !self.nickname.is_empty() {
            &self.nickname
        } else {
            &self.wxid
        }
    }

    pub fn is_chatroom(&self) -> bool {
        self.wxid.ends_with("@chatroom")
    }

    pub fn is_public(&self) -> bool {
        self.wxid.starts_with("gh_")
    }

    pub fn is_open_im(&self) -> bool {
        self.wxid.ends_with("@openim")
    }

    pub fn label_name(&self) -> String {
        self.label_list.join(",")
    }
}

/// Sanitize ASCII control characters (mirrors `remove_illegal_characters`).
pub fn remove_illegal_characters(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let code = c as u32;
            !((code <= 0x08) || code == 0x0B || code == 0x0C || (0x0E..=0x1F).contains(&code))
        })
        .collect()
}

/// Active local WeChat account profile (mirrors `wxManager.model.contact.Me`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Me {
    pub wxid: String,
    pub name: String,
    pub wx_dir: String,
    pub mobile: String,
    pub small_head_img_url: String,
    pub xor_key: u8,
}

impl Me {
    pub fn load_from_json(path: impl AsRef<Path>) -> crate::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        serde_json::from_str(&content).map_err(|e| crate::WxError::Parse(e.to_string()))
    }

    pub fn save_to_json(&self, path: impl AsRef<Path>) -> crate::Result<()> {
        let content =
            serde_json::to_string_pretty(self).map_err(|e| crate::WxError::Parse(e.to_string()))?;
        std::fs::write(path, content)?;
        Ok(())
    }
}
