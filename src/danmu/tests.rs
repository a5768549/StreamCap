use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use std::fs;

// Synthetic chat, gift and emoji, serialized by the legacy Python dy_pb2
// (not by the Rust types under test), wrapped in gzip + PushFrame(logid=456).
const FIXTURE: &str = "EMgDQs0CH4sIAAAAAAACCuNqYOISCk9NSk4sLnHOSCzxTS0uTkxPFbrIKLSCUYr1+ZRNakpeklziGSUlBcVW+vqZuen6iWWJJYlFelkFqemrGBW5RFHkUnIz8/QK8tKdOJTYnnXsf75u4SpGZS5ZZDU5qWWpOSA19hW2hmqVtkZOTBKCqxgtuZSQVaUl5hUn55QmxYOVxyfGm4C0GLA7CXKxPZsx/+WsLiF2ZUdHJydnZylum2c71rxYucxOQU3RS5xLlEsY2aTi0iSQVgkeBWaNP/+hgNGA0ULUiTlRLYmrHh4C7plp8BAIFIjWYDVgt1KQYn6ycyaeMKhS4RLjEkGWLMovTgXZmMDZxMj+omujGhC/YOTH6YAYLnGoA1xz87MykeNBU4gVaP+OmVIKyBbkJ2Xpl0N06BsaGesB2QW4TNdiTkxK9mAEAKnDFEnpAQAA";

#[test]
fn python_push_ack_and_heartbeat() -> Result<()> {
    let (messages, ack) = unpack(&STANDARD.decode(FIXTURE)?)?;
    assert_eq!(messages.len(), 3);
    assert_eq!(
        ack.unwrap().into_data().as_ref(),
        b"\x10\xc8\x03\x3a\x03ack\x42\x03abc"
    );
    assert_eq!(heartbeat().into_data().as_ref(), b"\x3a\x02hb");
    assert_eq!(unpack(&[])?, (vec![], None));
    assert!(unpack(&[0x42, 0x05, 0]).is_err());
    Ok(())
}

#[test]
fn xml_overlay_and_rebuild_roundtrip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room = dir.path().join("主播");
    let mut archive = xml::Archive::open(&room.join("clip.01.flv"))?;
    let (tx, mut rx) = broadcast::channel(3);
    let (mut messages, _) = unpack(&STANDARD.decode(FIXTURE)?)?;
    messages.push(Envelope {
        method: "Unknown".into(),
        payload: vec![1, 2, 3],
        ..Default::default()
    });
    archive.append(messages, 1234567, 4.234, &tx)?;
    archive.finish()?;
    let all = room.join("clip.01_all.xml");
    let xml = fs::read_to_string(room.join("clip.01.xml"))?;
    let gifts = fs::read_to_string(room.join("clip.01_gift.xml"))?;
    let raw = fs::read_to_string(&all)?;
    assert!(raw.contains("method=\"Unknown\""));
    assert!(raw.contains("AQID</m>"));
    assert!(raw.contains("msg_id=\"12\" msg_type=\"3\" offset=\"-4\" need_wrds_store=\"1\" wrds_version=\"21\" wrds_sub_key=\"a&amp;b\""));
    assert!(raw.ends_with("</messages>"));
    assert!(gifts.contains("user=\"乙\" gift_id=\"91\" gift_name=\"花&amp;花\" repeat_count=\"5\" total_count=\"15\" combo_count=\"7\" diamond_count=\"9\""));
    assert!(gifts.contains("gift_icon=\"https://img/rose.png\" avatar=\"https://img/avatar.jpeg\""));
    assert!(gifts.ends_with("</gifts>"));
    for fragment in [
        "p=\"4.23,1,25,16777215,1234567,0,1602022773,0\" user=\"甲&amp;&quot;\"",
        "admin_badge=\"https://img/admin.png\"",
        "level_badge=\"https://img/level.png?x=1&amp;y=2\"",
        "member_badge=\"https://img/sub.png\"",
        "user_level=\"17\" fansclub_level=\"4\" fansclub_name=\"星隊\" fansclub_font_color=\"#AABBCC\"",
        ">&lt;測試&gt; &amp;!</d>",
        "emoji_url=\"https://img/obj/webcast/123.webp\"></d>",
    ] {
        assert!(xml.contains(fragment), "{fragment} not found in {xml}");
    }
    assert!(xml.ends_with("</i>"));
    assert_eq!(
        rx.try_recv()?,
        json!({"room":"主播","user":"甲&\"","content":"<測試> &!","t":1234567})
    );
    assert_eq!(
        rx.try_recv()?,
        json!({"room":"主播","user":"丙","content":"","emoji_url":"https://img/obj/webcast/123.webp","t":1234567})
    );
    assert!(rx.try_recv().is_err());
    let out = dir.path().join("nested/rebuilt.xml");
    assert_eq!(rebuild(&all, &out)?, 2);
    assert_eq!(xml, fs::read_to_string(out)?);
    let map = fansclub_sidecar(&all)?;
    assert_eq!(
        map[&(423, "甲&\"".into(), "<測試> &!".into())],
        (
            "星隊".into(),
            "#AABBCC".into(),
            "https://img/fansclub_level_a_4.png".into()
        )
    );
    Ok(())
}

#[test]
fn recover_unpadded_legacy_rows_and_protect_existing_xml() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = dir.path().join("old_all.xml");
    let out = dir.path().join("old.xml");
    fs::write(
        &all,
        r#"<messages>
        <m method="WebcastChatMessage">???</m>
        <m method="WebcastChatMessage">/w==</m>
        <m method="WebcastEmojiChatMessage" t="141" s="1.2">
        EgUaA+S4mRogaHR0cHM6Ly9pbWcvb2JqL3dlYmNhc3QvMTIzLndlYnA
        </m></messages>"#,
    )?;
    assert_eq!(rebuild(&all, &out)?, 1);
    let before = fs::read_to_string(&out)?;
    assert!(before.contains("1.2,1,25,16777215,141,"));
    assert!(rebuild(&all, &all).is_err());
    fs::write(&all, "<messages><m>")?;
    assert!(rebuild(&all, &out).is_err());
    assert_eq!(fs::read_to_string(out)?, before);
    Ok(())
}

#[test]
fn display_badge_beats_legacy_badge() -> Result<()> {
    fn field(tag: u32, value: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        prost::encoding::bytes::encode(tag, &value.to_vec(), &mut buf);
        buf
    }
    let url = "https://img/star_guard_advanced_badge_8_xmp.png";
    let display = [1, 2, 1, 78, 2]
        .into_iter()
        .fold(url.as_bytes().to_vec(), |bytes, tag| field(tag, &bytes));
    let (messages, _) = unpack(&STANDARD.decode(FIXTURE)?)?;
    let mut payload = messages[0].payload.clone();
    payload.extend(display);
    let chat = rich::Chat::decode(rich::CHAT, &payload).unwrap();
    assert_eq!(chat.fansclub_badge, url);
    assert_eq!(chat.fansclub_level, 8);
    assert_eq!(chat.fansclub_name, "星隊");
    Ok(())
}

#[test]
fn subtitles_keep_subsecond_video_origin() {
    let start = chrono::DateTime::from_timestamp_millis(10950).unwrap();
    let received = chrono::DateTime::from_timestamp_millis(11050).unwrap();
    assert_eq!(elapsed_seconds(start, received), 0.1);
    assert_eq!(elapsed_seconds(received, start), 0.0);
}

#[tokio::test]
async fn cancelled_before_connect_still_finalizes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stop = CancellationToken::new();
    stop.cancel();
    let (tx, _) = broadcast::channel(1);
    record(
        "1234".into(),
        String::new(),
        dir.path().join("a.flv"),
        chrono::Utc::now(),
        stop,
        tx,
    )
    .await?;
    assert!(fs::read_to_string(dir.path().join("a.xml"))?.ends_with("</i>"));
    assert!(fs::read_to_string(dir.path().join("a_all.xml"))?.ends_with("</messages>"));
    assert!(fs::read_to_string(dir.path().join("a_gift.xml"))?.ends_with("</gifts>"));
    Ok(())
}

#[tokio::test]
async fn local_sdk_builds_a_signed_url_without_connecting() -> Result<()> {
    assert_eq!(
        ms_stub("1234", 7_300_000_000_000_000_000),
        "24e424f9507a17f2cc925331981685e6"
    );
    let url = signed_url("1234").await?;
    assert_eq!(url.scheme(), "wss");
    assert!(url
        .query_pairs()
        .any(|(k, v)| k == "signature" && !v.is_empty()));
    Ok(())
}

#[tokio::test]
async fn in_memory_socket_heartbeat_ack_ping_and_close() -> Result<()> {
    use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};
    let (a, b) = tokio::io::duplex(8192);
    let client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
    let mut peer = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
    let (tx, mut rx) = mpsc::channel(1);
    let client = tokio::spawn(async move { exchange(client, 0, &tx).await });
    timeout(Duration::from_secs(5), async {
        assert_eq!(peer.next().await.unwrap()?, heartbeat());
        peer.send(Message::Binary(vec![0xff].into())).await?;
        peer.send(Message::Binary(STANDARD.decode(FIXTURE)?.into()))
            .await?;
        assert_eq!(
            peer.next().await.unwrap()?.into_data().as_ref(),
            b"\x10\xc8\x03\x3a\x03ack\x42\x03abc"
        );
        assert_eq!(rx.recv().await.unwrap().messages.len(), 3);
        peer.send(Message::Ping(vec![1].into())).await?;
        assert_eq!(peer.next().await.unwrap()?, Message::Pong(vec![1].into()));
        peer.close(None).await?;
        assert!(client.await?.is_err());
        assert!(rx.recv().await.is_none());
        Ok(())
    })
    .await?
}

#[test]
fn truncated_archive_recovery_and_backoff_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = dir.path().join("crashed_all.xml");
    let out = dir.path().join("recovered.xml");
    fs::write(
        &all,
        r#"<messages>
        <m method="WebcastEmojiChatMessage" t="141" s="-0.5">EgUaA+S4mRogaHR0cHM6Ly9pbWcvb2JqL3dlYmNhc3QvMTIzLndlYnA</m>
        <m method="WebcastChatMessage" t="142" s="2.0">unterminated"#,
    )?;
    assert!(rebuild(&all, &out).is_err());
    assert!(!out.exists());
    assert_eq!(rebuild_with_options(&all, &out, true)?, 1);
    let xml = fs::read_to_string(&out)?;
    assert!(xml.contains("p=\"0.0,1,25,16777215,141,"));
    assert!(xml.ends_with("</i>"));
    assert_eq!(backoff_delay(0), Duration::from_secs(1));
    assert_eq!(backoff_delay(3), Duration::from_secs(4));
    assert_eq!(backoff_delay(99), Duration::from_secs(30));
    Ok(())
}

#[test]
fn rebuild_gifts_matches_live_and_never_promotes_effects() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut archive = xml::Archive::open(&dir.join("room.flv"))?;
    let (tx, _) = broadcast::channel(2);
    let (mut messages, _) = unpack(&STANDARD.decode(FIXTURE)?)?;
    for (id, method, data) in [
        (
            31,
            "WebcastLightGiftMessage",
            vec![0x3a, 2, 8, 90, 0x10, 1, 0x18, 2],
        ),
        (32, "WebcastGiftSortMessage", vec![0x10, 3]),
        (33, "WebcastLightGiftMessage", vec![0xff]),
        (34, "WebcastGiftPlayEventMessage", vec![0x10, 1]),
        (
            35,
            "WebcastLightGiftMessage",
            vec![0x3a, 2, 8, 90, 0x10, 1, 0x18, 3],
        ),
    ] {
        messages.push(Envelope {
            method: method.into(),
            msg_id: id,
            payload: data,
            ..Default::default()
        });
    }
    archive.append(messages, 98765, 11.125, &tx)?;
    archive.finish()?;
    let raw = dir.join("room_all.xml");
    let result = dir.join("rebuilt.xml");
    let stats = rebuild_gifts(&raw, &result, false)?;
    assert_eq!(
        stats,
        GiftStats {
            standard: 1,
            light: 2,
            play: 1,
            sort: 1,
            invalid: 1
        }
    );
    let live = fs::read_to_string(dir.join("room_gift.xml"))?;
    assert_eq!(live, fs::read_to_string(&result)?);
    assert_eq!(live.matches("<gift ").count(), 1);
    assert!(live.contains(r#"msg_id="31" gift_id="90" field_2="1" field_3="2""#));
    assert!(live.contains(r#"msg_id="35" gift_id="90" field_2="1" field_3="3""#));
    assert!(rebuild_gifts(&raw, &result, false).is_err());
    assert!(rebuild_gifts(&raw, &raw, false).is_err());
    assert_eq!(rebuild(&raw, &dir.join("chat.xml"))?, 2);
    Ok(())
}
