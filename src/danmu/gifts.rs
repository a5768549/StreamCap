use prost::Message as _;

use super::proto::{GiftMessage, Image};

const METHOD_GIFT: &str = "WebcastGiftMessage";
const METHOD_LIGHT_GIFT: &str = "WebcastLightGiftMessage";
const METHOD_GIFT_PLAY: &str = "WebcastGiftPlayEventMessage";
const METHOD_GIFT_SORT: &str = "WebcastGiftSortMessage";

#[derive(Debug)]
pub(super) enum Event {
    Standard(Box<GiftMessage>),
    Light(Light),
    Play,
    Sort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Light {
    pub gift_id: u64,
    pub diamond_count: Option<u32>,
    pub icon: String,
    pub name: String,
    pub field_2: Option<u64>,
    pub field_3: Option<u64>,
    pub field_10: Option<u64>,
}

pub(super) fn accepts(method: &str) -> bool {
    matches!(
        method,
        METHOD_GIFT | METHOD_LIGHT_GIFT | METHOD_GIFT_PLAY | METHOD_GIFT_SORT
    )
}

pub(super) fn decode(method: &str, payload: &[u8]) -> Option<Event> {
    match method {
        METHOD_GIFT => GiftMessage::decode(payload)
            .ok()
            .filter(|g| g.gift_id != 0 || g.gift.is_some())
            .map(Box::new)
            .map(Event::Standard),
        METHOD_LIGHT_GIFT => decode_light(payload).map(Event::Light),
        METHOD_GIFT_PLAY => is_valid_non_empty_protobuf(payload).then_some(Event::Play),
        METHOD_GIFT_SORT => is_valid_non_empty_protobuf(payload).then_some(Event::Sort),
        _ => None,
    }
}

#[derive(prost::Message)]
struct RawEnvelope {}

#[derive(prost::Message)]
struct RawLightGiftMessage {
    #[prost(uint64, optional, tag = "2")]
    field_2: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    field_3: Option<u64>,
    #[prost(message, optional, tag = "7")]
    gift_info: Option<RawLightGiftInfo>,
    #[prost(uint64, optional, tag = "10")]
    field_10: Option<u64>,
    #[prost(message, optional, tag = "13")]
    gift_struct: Option<RawLightGiftStruct>,
}

#[derive(prost::Message)]
struct RawLightGiftInfo {
    #[prost(uint64, optional, tag = "1")]
    gift_id: Option<u64>,
    #[prost(message, optional, tag = "2")]
    icon: Option<Image>,
    #[prost(uint32, optional, tag = "3")]
    diamond_count: Option<u32>,
}

#[derive(prost::Message)]
struct RawLightGiftStruct {
    #[prost(message, optional, tag = "1")]
    icon: Option<Image>,
    #[prost(uint64, optional, tag = "5")]
    id: Option<u64>,
    #[prost(uint32, optional, tag = "12")]
    diamond_count: Option<u32>,
    #[prost(string, optional, tag = "16")]
    name: Option<String>,
}

fn is_valid_non_empty_protobuf(payload: &[u8]) -> bool {
    !payload.is_empty() && RawEnvelope::decode(payload).is_ok()
}

fn decode_light(payload: &[u8]) -> Option<Light> {
    if payload.is_empty() {
        return None;
    }
    let raw = RawLightGiftMessage::decode(payload).ok()?;
    let info = raw.gift_info.as_ref();
    let detail = raw.gift_struct.as_ref();

    let id_from_info = info.and_then(|v| v.gift_id).filter(|&id| id != 0);
    let id_from_detail = detail.and_then(|v| v.id).filter(|&id| id != 0);
    let gift_id = merge_consistent(id_from_info, id_from_detail)??;

    let diamond_from_info = info.and_then(|v| v.diamond_count);
    let diamond_from_detail = detail.and_then(|v| v.diamond_count);
    let diamond_count = merge_consistent(diamond_from_info, diamond_from_detail)?;

    let icon = image_url(info.and_then(|v| v.icon.as_ref()))
        .or_else(|| image_url(detail.and_then(|v| v.icon.as_ref())))
        .unwrap_or_default()
        .to_owned();
    let name = detail
        .and_then(|v| v.name.as_deref())
        .unwrap_or_default()
        .to_owned();

    Some(Light {
        gift_id,
        diamond_count,
        icon,
        name,
        field_2: raw.field_2,
        field_3: raw.field_3,
        field_10: raw.field_10,
    })
}

fn merge_consistent<T: PartialEq>(a: Option<T>, b: Option<T>) -> Option<Option<T>> {
    match (a, b) {
        (Some(x), Some(y)) if x == y => Some(Some(x)),
        (Some(_), Some(_)) => None,
        (Some(x), None) | (None, Some(x)) => Some(Some(x)),
        (None, None) => Some(None),
    }
}

fn image_url(image: Option<&Image>) -> Option<&str> {
    let image = image?;
    let primary = image.url();
    if !primary.is_empty() {
        return Some(primary);
    }
    image
        .urls
        .iter()
        .map(String::as_str)
        .find(|u| !u.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_known_methods_only() {
        assert!(accepts("WebcastGiftMessage"));
        assert!(accepts("WebcastLightGiftMessage"));
        assert!(accepts("WebcastGiftPlayEventMessage"));
        assert!(accepts("WebcastGiftSortMessage"));
        assert!(!accepts("WebcastChatMessage"));
        assert!(!accepts(""));
    }

    #[test]
    fn decodes_standard_and_rejects_unknown_or_corrupt() {
        assert!(matches!(
            decode("WebcastGiftMessage", &[0x10, 0x2a]),
            Some(Event::Standard(_))
        ));
        assert!(decode("WebcastGiftMessage", &[0x0a, 0x05, 0x01]).is_none());
        assert!(decode("WebcastChatMessage", &[0x08, 0x01]).is_none());
    }

    #[test]
    fn decodes_light_with_both_paths_matching() {
        // field 2 = 1001, field 3 = 2, field 10 = 5
        // field 7: { 1: 520, 2: Image{1: "https://a/1"}, 3: 19 }
        // field 13: { 1: Image{1: "https://b/2"}, 5: 520, 12: 19, 16: "Star" }
        const RAW: &[u8] = &[
            0x10, 0xe9, 0x07, // field 2 = 1001
            0x18, 0x02, // field 3 = 2
            0x3a, 0x14, // field 7 (len 20)
            0x08, 0x88, 0x04, // gift_id = 520
            0x12, 0x0d, // icon Image (len 13)
            0x0a, 0x0b, 0x68, 0x74, 0x74, 0x70, 0x73, 0x3a, 0x2f, 0x2f, 0x61, 0x2f, 0x31, 0x18,
            0x13, // diamond_count = 19
            0x50, 0x05, // field 10 = 5
            0x6a, 0x1b, // field 13 (len 27)
            0x0a, 0x0d, // icon Image (len 13)
            0x0a, 0x0b, 0x68, 0x74, 0x74, 0x70, 0x73, 0x3a, 0x2f, 0x2f, 0x62, 0x2f, 0x32, 0x28,
            0x88, 0x04, // id = 520
            0x60, 0x13, // diamond_count = 19
            0x82, 0x01, 0x04, 0x53, 0x74, 0x61, 0x72, // name = "Star"
        ];

        let event = decode("WebcastLightGiftMessage", RAW).expect("valid light gift");
        let Event::Light(light) = event else {
            panic!("expected Light event");
        };
        assert_eq!(
            light,
            Light {
                gift_id: 520,
                diamond_count: Some(19),
                icon: "https://a/1".to_owned(),
                name: "Star".to_owned(),
                field_2: Some(1001),
                field_3: Some(2),
                field_10: Some(5),
            }
        );
    }

    #[test]
    fn decodes_light_when_either_submessage_missing() {
        // 僅有 field 2 = 0 與 field 7 { 1: 77 }
        const ONLY_FIELD_7: &[u8] = &[0x10, 0x00, 0x3a, 0x02, 0x08, 0x4d];
        let Event::Light(light7) =
            decode("WebcastLightGiftMessage", ONLY_FIELD_7).expect("field 7")
        else {
            panic!("expected Light event");
        };
        assert_eq!(
            light7,
            Light {
                gift_id: 77,
                diamond_count: None,
                icon: String::new(),
                name: String::new(),
                field_2: Some(0),
                field_3: None,
                field_10: None,
            }
        );

        // 僅有 field 13 { 1: Image{1: "https://b/2"}, 5: 99, 12: 1 }
        const ONLY_FIELD_13: &[u8] = &[
            0x6a, 0x13, 0x0a, 0x0d, 0x0a, 0x0b, 0x68, 0x74, 0x74, 0x70, 0x73, 0x3a, 0x2f, 0x2f,
            0x62, 0x2f, 0x32, 0x28, 0x63, 0x60, 0x01,
        ];
        let Event::Light(light13) =
            decode("WebcastLightGiftMessage", ONLY_FIELD_13).expect("field 13")
        else {
            panic!("expected Light event");
        };
        assert_eq!(
            light13,
            Light {
                gift_id: 99,
                diamond_count: Some(1),
                icon: "https://b/2".to_owned(),
                name: String::new(),
                field_2: None,
                field_3: None,
                field_10: None,
            }
        );
    }

    #[test]
    fn rejects_light_conflicts_zero_id_and_invalid_wire() {
        // ID 衝突: field 7 = 10, field 13 = 20
        const ID_CONFLICT: &[u8] = &[0x3a, 0x02, 0x08, 0x0a, 0x6a, 0x02, 0x28, 0x14];
        assert!(decode("WebcastLightGiftMessage", ID_CONFLICT).is_none());

        // 單價衝突: field 7 = (10, 1), field 13 = (10, 2)
        const DIAMOND_CONFLICT: &[u8] = &[
            0x3a, 0x04, 0x08, 0x0a, 0x18, 0x01, 0x6a, 0x04, 0x28, 0x0a, 0x60, 0x02,
        ];
        assert!(decode("WebcastLightGiftMessage", DIAMOND_CONFLICT).is_none());

        // 兩路皆為 0 或缺 ID
        const ZERO_IDS: &[u8] = &[0x3a, 0x02, 0x08, 0x00, 0x6a, 0x02, 0x28, 0x00];
        assert!(decode("WebcastLightGiftMessage", ZERO_IDS).is_none());
        assert!(decode("WebcastLightGiftMessage", &[0x10, 0x01]).is_none());
        assert!(decode("WebcastLightGiftMessage", &[]).is_none());

        // 截斷封包
        assert!(decode("WebcastLightGiftMessage", &[0x3a, 0x05, 0x08]).is_none());
    }

    #[test]
    fn classifies_play_and_sort_only_for_valid_non_empty_protobuf() {
        assert!(matches!(
            decode("WebcastGiftPlayEventMessage", &[0x08, 0x01]),
            Some(Event::Play)
        ));
        assert!(decode("WebcastGiftPlayEventMessage", &[]).is_none());
        assert!(decode("WebcastGiftPlayEventMessage", &[0x0a, 0x05, 0x01]).is_none());

        assert!(matches!(
            decode("WebcastGiftSortMessage", &[0x10, 0x02]),
            Some(Event::Sort)
        ));
        assert!(decode("WebcastGiftSortMessage", &[]).is_none());
        assert!(decode("WebcastGiftSortMessage", &[0x00]).is_none());
    }
}
