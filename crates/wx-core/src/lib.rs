pub mod contact;
pub mod error;
pub mod interface;
pub mod message;
pub mod proto_wire;

pub use contact::{Contact, ContactType, Gender, Me, remove_illegal_characters};
pub use error::{Result, WxError};
pub use interface::{
    AppConfig, DataBaseBackend, FavoriteItem, HardLinkMedia, MomentFeed, SessionSummary,
    TimeRange, WeChatVersion,
};
pub use message::{Message, MessagePayload, MessageType};
