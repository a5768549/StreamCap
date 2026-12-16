//! Wire-compatible subset of dy.proto (see the original dy_pb2.py descriptors).
//! Unknown fields are skipped by prost, never dropped from the archived raw payload.

use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub(super) struct PushFrame {
    #[prost(uint64, tag = "2")]
    pub log_id: u64,
    #[prost(string, tag = "7")]
    pub payload_type: String,
    #[prost(bytes, tag = "8")]
    pub payload: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Response {
    #[prost(message, repeated, tag = "1")]
    pub messages: Vec<Envelope>,
    #[prost(string, tag = "5")]
    pub internal_ext: String,
    #[prost(bool, tag = "9")]
    pub need_ack: bool,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Envelope {
    #[prost(string, tag = "1")]
    pub method: String,
    #[prost(bytes, tag = "2")]
    pub payload: Vec<u8>,
    #[prost(int64, tag = "3")]
    pub msg_id: i64,
    #[prost(int32, tag = "4")]
    pub msg_type: i32,
    #[prost(int64, tag = "5")]
    pub offset: i64,
    #[prost(bool, tag = "6")]
    pub need_wrds_store: bool,
    #[prost(int64, tag = "7")]
    pub wrds_version: i64,
    #[prost(string, tag = "8")]
    pub wrds_sub_key: String,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct ChatMessage {
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
    #[prost(string, tag = "3")]
    pub content: String,
    #[prost(message, optional, tag = "9")]
    pub public_area_common: Option<PublicAreaCommon>,
}

// Emoji scene (field 3) is not plain chat text. Image URLs also occur in
// fields that are not in the original descriptor; inspect the raw bytes.
#[derive(Clone, PartialEq, Message)]
pub(super) struct CommonTextMessage {
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct PublicAreaCommon {
    #[prost(message, optional, tag = "1")]
    pub user_label: Option<Image>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct User {
    #[prost(string, tag = "3")]
    pub nickname: String,
    #[prost(message, optional, tag = "9")]
    pub avatar_thumb: Option<Image>,
    #[prost(message, repeated, tag = "21")]
    pub badges: Vec<Image>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Image {
    #[prost(string, repeated, tag = "1")]
    pub urls: Vec<String>,
    #[prost(uint32, tag = "6")]
    pub image_type: u32,
    #[prost(message, optional, tag = "8")]
    pub content: Option<ImageContent>,
}

impl Image {
    pub fn url(&self) -> &str {
        self.urls.first().map_or("", String::as_str)
    }
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct ImageContent {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub font_color: String,
    #[prost(uint64, tag = "3")]
    pub level: u64,
    #[prost(string, tag = "4")]
    pub alternative_text: String,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct GiftMessage {
    #[prost(uint64, tag = "2")]
    pub gift_id: u64,
    #[prost(uint64, tag = "5")]
    pub repeat_count: u64,
    #[prost(uint64, tag = "6")]
    pub combo_count: u64,
    #[prost(message, optional, tag = "7")]
    pub user: Option<User>,
    #[prost(message, optional, tag = "15")]
    pub gift: Option<GiftStruct>,
    #[prost(uint64, tag = "29")]
    pub total_count: u64,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct GiftStruct {
    #[prost(message, optional, tag = "1")]
    pub image: Option<Image>,
    #[prost(uint32, tag = "12")]
    pub diamond_count: u32,
    #[prost(string, tag = "16")]
    pub name: String,
}
