use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};

fn fixture(body: &str) -> Result<(tempfile::TempDir, PathBuf, PathBuf)> {
    let tmp = tempfile::tempdir()?;
    let xml = tmp.path().join("主播/01.xml");
    fs::create_dir_all(xml.parent().unwrap())?;
    fs::write(&xml, body)?;
    let ass = tmp.path().join("processing/01.ass");
    Ok((tmp, xml, ass))
}

#[test]
fn plain_handles_legacy_xml_and_preserves_last_complete_row() -> Result<()> {
    let (_dir, xml, ass) = fixture(concat!(
        "<i><d p='NaN'>bad</d><d p='not-time'>bad</d>",
        "<d p='2.33,1,25' user=' A&amp;B '>&lt;x&gt;<![CDATA[{hi}]]>\u{e001}\r\n[看]</d>",
        "<d p='3' user='empty' emoji_url='smile.png'/><d p='4'>unfinished"
    ))?;
    assert!(generate(&xml, &ass, 1280, 720, "chat_plain", 2.0, 5.0)?.is_empty());
    let output = fs::read_to_string(&ass)?;
    assert_eq!(
        output.matches("Dialogue: 0,0:00:00.33,0:00:03.00,").count(),
        4
    );
    assert!(output.contains(r"{\c&HFFE78C&}A&B: {\c&H00FFFFFF&}<x>\{hi\}\N{\c&H00FFFFFF&}[看]"));
    assert!(output.contains(r"\pos(40,564)\p1"));
    assert!(!output.contains("unfinished"));
    assert!(!output.contains("empty:"));
    Ok(())
}

#[test]
fn chat_window_and_tail_are_absolute_even_after_a_cut() -> Result<()> {
    let rows = (1..=8)
        .map(|i| format!("<d p='{i}'>row-{i}</d>"))
        .collect::<String>();
    let (_dir, xml, ass) = fixture(&format!("<i>{rows}</i>"))?;
    generate(&xml, &ass, 1280, 720, "chat_plain", 90.0, 180.0)?;
    let segment = fs::read_to_string(&ass)?;
    assert_eq!(
        segment
            .matches("Dialogue: 0,0:00:00.00,0:01:30.00,")
            .count(),
        6 * 4
    );
    assert!(!segment.contains("row-2"));
    assert!(segment.contains(r"\pos(58,614)}row-8"));
    assert!(segment.contains(r"\pos(58,304)}row-3"));
    generate(&xml, &ass, 1280, 720, "chat_plain", 3608.0, 3610.0)?;
    let empty = fs::read_to_string(&ass)?;
    assert!(empty.contains("[Events]"));
    assert!(!empty.contains("Dialogue:"));
    Ok(())
}

#[test]
fn marquee_does_not_restart_or_requeue_at_boundaries() -> Result<()> {
    let (_dir, xml, ass) = fixture("<i><d p='0'>one</d><d p='0'>two</d></i>")?;
    generate(&xml, &ass, 1920, 1080, "marquee", 6.0, 13.0)?;
    let out = fs::read_to_string(&ass)?;
    assert!(out.contains(r"\move(932,1020,-76,1020)}one"));
    assert_eq!(out.matches("Dialogue: 0,0:00:06.10,0:00:07.00,").count(), 3);
    assert!(out.contains(r"\move(1940,1020,1789,1020)}two"));
    Ok(())
}

#[test]
fn rich_modes_compose_icons_and_clip_to_the_same_segment_as_text() -> Result<()> {
    let (_dir, xml, ass) = fixture(concat!(
        "<i><d p='89' user='U' admin_badge='webcast_admin_badge.png' ",
        "badge_urls='userlabel_regular_chat.png|new_user_grade_level_v1_5.png|webcast_admin_badge.png?x'>[比心]X[未知]</d>",
        "<d p='91'>next</d></i>"
    ))?;
    let plain = generate(&xml, &ass, 1280, 720, "chat_plain", 90.0, 91.0)?;
    assert!(plain.is_empty());
    let emoji = generate(&xml, &ass, 1280, 720, "chat", 90.0, 91.0)?;
    assert_eq!(emoji.len(), 1);
    assert_eq!((emoji[0].x, emoji[0].y, emoji[0].height), (116, 614, 36));
    let rich = generate(&xml, &ass, 1280, 720, "chat_image", 90.0, 91.0)?;
    assert_eq!(rich.len(), 2);
    assert_eq!((rich[0].x, rich[0].y), (58, 616));
    assert_eq!((rich[0].width, rich[0].height), (100, 32));
    assert_eq!(rich[1].x, emoji[0].x + 107);
    for item in rich {
        assert_eq!((item.start, item.end), (0.0, 1.0));
        assert_eq!(
            image::image_dimensions(&item.path)?,
            (item.width, item.height)
        );
        assert_eq!(item.path.parent().unwrap(), ass.with_file_name("assets"));
    }
    let out = fs::read_to_string(ass)?;
    assert!(out.contains("[未知]"));
    assert!(!out.contains("[比心]"));
    assert!(!out.contains("next"));
    Ok(())
}

#[test]
fn sidecar_supplies_old_fansclub_badge_and_invalidates_cache() -> Result<()> {
    // ChatMessage { user: { nickname: "A", badges: [{ urls: [url] }] }, content: "ok" }
    let (_dir, xml, ass) = fixture("<i><d p='1.23' user='A'>ok</d></i>")?;
    assert!(generate(&xml, &ass, 720, 1280, "chat_image", 0.0, 2.0)?.is_empty());
    let url = b"https://cdn.invalid/fansclub_new_advanced_badge_7_xmp.png";
    let mut user = vec![
        26,
        1,
        b'A',
        170,
        1,
        (url.len() + 2) as u8,
        10,
        url.len() as u8,
    ];
    user.extend_from_slice(url);
    let mut row = vec![18, user.len() as u8];
    row.extend(user);
    row.extend([26, 2, b'o', b'k']);
    fs::write(
        xml.with_file_name("01_all.xml"),
        format!(
            "<messages><m method='WebcastChatMessage' s='1.23'>{}</m></messages>",
            STANDARD.encode(row)
        ),
    )?;
    let images = generate(&xml, &ass, 720, 1280, "chat_image", 0.0, 2.0)?;
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (40, 32));
    Ok(())
}

#[test]
fn only_known_cache_keys_and_embedded_assets_are_usable() -> Result<()> {
    let url = "https://example.invalid/obj/webcast/12345.webp";
    let (dir, xml, ass) = fixture(&format!("<i><d p='0' user='A' emoji_url='{url}'/><d p='1' user='B' emoji_url='file:///C:/hidden.png'/></i>"))?;
    let cache = dir.path().join(".cache/emoji");
    fs::create_dir_all(&cache)?;
    fs::write(
        cache.join(format!("{:x}.webp", md5::compute(url))),
        include_bytes!("../../dylr/assets/douyin_emojis/love-heart.png"),
    )?;
    let images = generate(&xml, &ass, 720, 1280, "chat", 1.0, 2.0)?;
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (50, 48));
    let out = fs::read_to_string(ass)?;
    assert!(out.contains("[表情]"));
    assert!(!out.contains("hidden.png"));
    Ok(())
}

#[test]
fn rejects_dtd_without_overwriting_existing_output() -> Result<()> {
    let (_dir, xml, ass) = fixture("<!DOCTYPE i SYSTEM 'https://example.invalid/x'><i/>")?;
    fs::create_dir_all(ass.parent().unwrap())?;
    fs::write(&ass, "original")?;
    assert!(generate(&xml, &ass, 1280, 720, "chat", 0.0, 1.0).is_err());
    assert_eq!(fs::read_to_string(ass)?, "original");
    Ok(())
}

#[test]
fn full_ass_matches_unsliced_segment_without_extra_png_files() -> Result<()> {
    let (_dir, xml, ass) = fixture("<i><d p='1.0' user='A' admin_badge='webcast_admin_badge.png'>[看]你好</d><d p='2'>OK</d></i>")?;
    generate_full(&xml, &ass, 1280, 720, "chat_image", 8.0)?;
    assert!(!ass.with_file_name("assets").exists());
    let full = fs::read(&ass)?;
    let pictures = generate(&xml, &ass, 1280, 720, "chat_image", 0.0, 8.0)?;
    assert_eq!(pictures.len(), 4);
    assert_eq!(full, fs::read(&ass)?);
    Ok(())
}

#[test]
fn gray_fansclub_badge_and_inline_wrap_without_double_prefix_deduction() -> Result<()> {
    let (_dir, xml, ass) = fixture(concat!(
        "<i><d p='0.5' user='ABCDEFGHIJKL' fansclub_badge='https://cdn.invalid/fansclub_new_advanced_gray_badge_7_xmp.png'>[微笑]ok</d>",
        "<d p='1.5' user='B' fansclub_badge='https://cdn.invalid/fansclub_new_advanced_badge_7_xmp.png'>hi</d></i>"
    ))?;
    let overlays = generate(&xml, &ass, 600, 720, "chat_image", 0.0, 2.0)?;
    assert_eq!(overlays.len(), 5);
    let gray_png = &overlays[0].path;
    let color_png = &overlays[2].path;
    assert_ne!(gray_png, color_png);
    let out = fs::read_to_string(&ass)?;
    assert!(out.contains("ABCDEFGHIJKL: "));
    assert!(!out.contains(r"\N"));
    Ok(())
}

#[cfg(windows)]
#[test]
fn wide_fansclub_badge_composes_team_name_and_color_and_falls_back_when_uncached() -> Result<()> {
    let url_cached = "https://p11-webcast.douyinpic.com/img/webcast/fansclub_level_v6_8.png";
    let url_uncached = "https://p11-webcast.douyinpic.com/img/webcast/fansclub_level_v6_9.png";
    let (dir, xml, ass) = fixture(&format!(
        "<i><d p='0.5' user='A' fansclub_badge='{url_cached}' fansclub_name='星隊' fansclub_font_color='#FFD700'>hi</d>\
         <d p='1.0' user='B' fansclub_badge='{url_cached}' fansclub_name='月隊' fansclub_font_color='#00E5FF'>ok</d>\
         <d p='1.5' user='C' fansclub_badge='{url_uncached}' fansclub_name='無快取'>yo</d></i>"
    ))?;
    let cache = dir.path().join(".cache/badges");
    fs::create_dir_all(&cache)?;
    let banner = image::RgbaImage::from_pixel(160, 48, image::Rgba([24, 32, 64, 255]));
    banner.save(cache.join(format!("{:x}.png", md5::compute(url_cached))))?;

    let overlays = generate(&xml, &ass, 1280, 720, "chat_image", 0.0, 2.0)?;
    // Row 0 -> 1 overlay; Row 1 -> 2 visible overlays; Row 2 -> 3 visible overlays = 6 total.
    assert_eq!(overlays.len(), 6);
    // Wide banner (160x48) scaled to height 32 -> width 107; different team name/color produces distinct PNG hashes.
    let star_png = &overlays[0].path;
    let moon_png = &overlays[1].path;
    let fallback_png = &overlays[3].path;
    assert_eq!(overlays[0].width, 107);
    assert_eq!(overlays[1].width, 107);
    assert_ne!(star_png, moon_png);
    // Uncached fansclub_level_v6_9 falls back cleanly to built-in level 9 badge (40x32).
    assert_eq!(overlays[3].width, 40);
    assert_ne!(fallback_png, star_png);
    Ok(())
}
