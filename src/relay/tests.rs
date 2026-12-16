use super::*;
use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};

const HEADER: &[u8] = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";
const LIMIT: Duration = Duration::from_secs(5);

fn tag(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut buf = vec![kind, 0, 0, body.len() as u8, 0, 0, 0, 0, 0, 0, 0];
    buf.extend(body);
    buf.extend((buf.len() as u32).to_be_bytes());
    buf
}

fn sample(marker: u8) -> Vec<u8> {
    [HEADER, &tag(9, &[0x17, 0]), &tag(9, &[0x17, 1, marker])].concat()
}

#[tokio::test]
async fn arbitrary_chunks_and_late_join_from_newest_keyframe() {
    let feed = Feed::default();
    let meta = tag(18, b"synthetic");
    let video = tag(9, &[0x17, 0, 10]);
    let audio = tag(8, &[0xaf, 0, 20]);
    let key = tag(9, &[0x17, 1, 30]);
    let data = tag(9, &[0x27, 1, 40]);
    let old = tag(9, &[0x17, 1, 5]);
    let initial = [HEADER, &meta, &video, &audio, &old, &data, &key, &data[..7]].concat();
    for byte in initial.chunks(1) {
        assert!(feed.push(byte, true, true));
    }
    let mut a = Box::pin(feed.stream());
    let mut b = Box::pin(feed.stream());
    for expected in [HEADER, &meta, &video, &audio, &key] {
        for player in [&mut a, &mut b] {
            assert_eq!(
                timeout(LIMIT, player.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                expected
            );
        }
    }
    assert!(feed.push(&data[7..], true, true));
    drop(feed);
    for player in [&mut a, &mut b] {
        assert_eq!(player.next().await.unwrap().unwrap(), data);
        assert!(timeout(LIMIT, player.next()).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn overrun_disconnects_only_the_slow_reader_and_waits_for_next_key() {
    let feed = Feed::default();
    assert!(feed.push(&sample(1), true, true));
    let mut slow = Box::pin(feed.stream());
    assert_eq!(slow.next().await.unwrap().unwrap(), HEADER);
    assert_eq!(slow.next().await.unwrap().unwrap(), tag(9, &[0x17, 0]));
    assert!(feed.push(&tag(9, &[0x27, 1]).repeat(2050), true, true));
    assert!(timeout(LIMIT, slow.next()).await.unwrap().is_none());
    let mut late = Box::pin(feed.stream());
    assert!(futures_util::poll!(late.next()).is_pending());
    assert!(feed.push(&tag(9, &[0x17, 1, 2]), true, true));
    drop(feed);
    let mut output = Vec::new();
    while let Some(chunk) = late.next().await {
        output.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(output, sample(2));
}

#[test]
fn malformed_flv_and_oversized_lengths_fail_closed() {
    let mut bad = sample(1);
    *bad.last_mut().unwrap() = 0;
    for bytes in [
        bad,
        b"<!doctype html>".to_vec(),
        [HEADER, &[9, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0]].concat(),
    ] {
        assert!(!Feed::default().push(&bytes, true, true));
        assert!(!Feed::default().push(&bytes, true, false));
    }
}

fn port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(LIMIT)
        .no_proxy()
        .build()
        .unwrap()
}

#[tokio::test]
async fn live_reconfigure_room_selection_and_bind_rollback() {
    let services = Services::new();
    services.feed("a", &sample(1));
    services.feed("b", &sample(2));
    assert!(!services.active("b"));
    let mut cfg = Settings {
        relay_enable: true,
        relay_port: port(),
        relay_bind: "127.0.0.1".into(),
        ..Settings::default()
    };
    let path = Path::new("");
    services.configure(&cfg, path).await.unwrap();
    assert!(services.active("b"));
    let url = format!("http://127.0.0.1:{}/live.flv", cfg.relay_port);
    let client = client();
    let head = client.head(&url).send().await.unwrap();
    assert_eq!(head.headers()[header::CONTENT_TYPE], "video/x-flv");
    let a = client.get(&url).send().await.unwrap();
    let b = client.get(format!("{url}?room=b")).send().await.unwrap();
    // Relay was disabled when initial headers arrived; enabling starts streaming
    // cleanly on the next keyframe without keeping multi-MiB idle history.
    services.feed("a", &tag(9, &[0x17, 1, 1]));
    services.feed("b", &tag(9, &[0x17, 1, 2]));
    services.configure(&cfg, path).await.unwrap();
    services.finish("a");
    services.finish("b");
    assert_eq!(a.bytes().await.unwrap(), sample(1));
    assert_eq!(b.bytes().await.unwrap(), sample(2));
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let busy = Settings {
        relay_port: occupied.local_addr().unwrap().port(),
        ..cfg.clone()
    };
    assert!(services.configure(&busy, path).await.is_err());
    services.feed("b", &sample(3));
    assert!(services.active("b"));
    let stream = client.get(&url).send().await.unwrap();
    cfg.relay_enable = false;
    services.configure(&cfg, path).await.unwrap();
    assert!(!services.active("b"));
    assert_eq!(stream.bytes().await.unwrap(), sample(3));
    services.shutdown().await;
}

#[tokio::test]
async fn overlay_streams_and_filters_unrelated_fields() {
    let services = Services::new();
    let cfg = Settings {
        danmu_overlay_enable: true,
        danmu_overlay_port: port(),
        ..Settings::default()
    };
    services.configure(&cfg, Path::new("")).await.unwrap();
    let base = format!("http://127.0.0.1:{}", cfg.danmu_overlay_port);
    let client = client();
    let html = client
        .get(format!("{base}/overlay"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("new EventSource(\"/danmu\")"));
    let response = client
        .get(format!("{base}/danmu-stream"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    services.overlay().send(json!({"user":"A","room":"B","t":1,"content":"Hello\nworld","other":"private","emoji_url":"https://local.invalid/p?q=private"})).unwrap();
    let mut result = response;
    let first = result.chunk().await.unwrap().unwrap();
    let message = std::str::from_utf8(&first).unwrap();
    assert!(message.starts_with("data: ") && message.contains("Hello\\nworld"));
    assert!(!message.contains("private"));
    services.shutdown().await;
    assert!(result.chunk().await.unwrap().is_none());
}

#[tokio::test]
async fn wechat_synthetic_loopback_put_is_exclusive_and_omits_metadata() {
    let services = Services::new();
    let cfg = Settings {
        wechat_relay_enable: true,
        wechat_relay_port: 0,
        ..Settings::default()
    };
    services.configure(&cfg, Path::new("")).await.unwrap();
    let status = services.wechat_status();
    let addr = format!("127.0.0.1:{}", status["port"]);
    let client = client();
    let write = format!("http://{addr}/ingest.flv");
    let denied = client
        .put(&write)
        .header(header::ORIGIN, "https://example.invalid")
        .body(sample(1))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let mut socket = TcpStream::connect(&addr).await.unwrap();
    let bytes = [HEADER, &tag(18, b"private"), &sample(2)[HEADER.len()..]].concat();
    socket.write_all(format!("PUT /ingest.flv HTTP/1.1\r\nHost: {addr}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n", bytes.len()).as_bytes()).await.unwrap();
    socket.write_all(&bytes).await.unwrap();
    socket.write_all(b"\r\n").await.unwrap();
    timeout(LIMIT, async {
        while services.wechat_status()["running"] != true {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        client
            .put(&write)
            .body(sample(3))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let output = client
        .get(status["relay_url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    socket.write_all(b"0\r\n\r\n").await.unwrap();
    assert_eq!(output.bytes().await.unwrap(), sample(2));
    assert_eq!(services.wechat_status()["running"], false);
    services.shutdown().await;
    assert_eq!(services.wechat_status()["enable"], false);
}

#[tokio::test]
async fn wechat_explicit_configured_source_streams_without_exposing_query() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = upstream.local_addr().unwrap();
    let finish = Arc::new(tokio::sync::Notify::new());
    let done = finish.clone();
    let up_task = tokio::spawn(async move {
        let (mut sock, _) = upstream.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await;
        let payload = sample(7);
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: video/x-flv\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        sock.write_all(&payload).await.unwrap();
        done.notified().await;
    });

    let services = Services::new();
    let cfg = Settings {
        wechat_relay_enable: true,
        wechat_relay_port: 0,
        wechat_relay_source: format!("http://{up_addr}/stream.flv?secret_token=xyz"),
        ..Settings::default()
    };
    services.configure(&cfg, Path::new("")).await.unwrap();
    services.refresh_wechat();
    timeout(LIMIT, async {
        while services.wechat_status()["running"] != true {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let status = services.wechat_status();
    assert_eq!(status["source_mode"], "configured_source");
    assert!(!status.to_string().contains("secret_token"));
    let output = client()
        .get(status["relay_url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    finish.notify_one();
    up_task.await.unwrap();
    assert_eq!(output.bytes().await.unwrap(), sample(7));
    services.shutdown().await;
}

#[tokio::test]
async fn local_file_starts_at_byte_zero_and_finishes_for_each_player() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("test.flv");
    let mut payload = sample(1);
    payload.extend(tag(9, &[0x17, 1, 2]).repeat(3000));
    std::fs::write(&file, &payload).unwrap();
    let services = Services::new();
    let mut cfg = Settings {
        wechat_relay_enable: true,
        wechat_relay_port: 0,
        wechat_relay_source: file.display().to_string(),
        ..Default::default()
    };
    services.configure(&cfg, Path::new("")).await.unwrap();
    timeout(LIMIT, async {
        while services.wechat_status()["running"] != true {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let status = services.wechat_status();
    let client = client();
    for _ in 0..2 {
        let data = client
            .get(status["relay_url"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(data.len(), payload.len());
        assert_eq!(data, payload);
    }
    cfg.wechat_relay_enable = false;
    cfg.wechat_relay_source = "missing.flv".into();
    services.configure(&cfg, Path::new("")).await.unwrap();
    assert_eq!(services.wechat_status()["enable"], false);
    services.shutdown().await;
}

fn big_tag(kind: u8, body_prefix: &[u8], payload_len: usize) -> Vec<u8> {
    let len = body_prefix.len() + payload_len;
    let mut buf = Vec::with_capacity(11 + len + 4);
    buf.push(kind);
    buf.extend(&((len as u32).to_be_bytes()[1..]));
    buf.extend([0, 0, 0, 0, 0, 0, 0]);
    buf.extend_from_slice(body_prefix);
    buf.resize(11 + len, 0x5a);
    buf.extend(((11 + len) as u32).to_be_bytes());
    buf
}

#[tokio::test]
async fn relay_disabled_keeps_minimal_state_and_releases_on_disable() {
    let services = Services::new();
    let video_cfg = tag(9, &[0x17, 0, 10]);
    let audio_cfg = tag(8, &[0xaf, 0, 20]);
    let big_key = big_tag(9, &[0x17, 1], 128 * 1024);
    let big_inter = big_tag(9, &[0x27, 1], 128 * 1024);

    // Feed 4 rooms with ~4 MiB each while relay is disabled (using misaligned 13 KiB chunks).
    let mut stream_data = Vec::new();
    stream_data.extend_from_slice(HEADER);
    stream_data.extend_from_slice(&video_cfg);
    stream_data.extend_from_slice(&audio_cfg);
    for _ in 0..16 {
        stream_data.extend_from_slice(&big_key);
        stream_data.extend_from_slice(&big_inter);
    }
    for room in ["r1", "r2", "r3", "r4"] {
        for chunk in stream_data.chunks(13 * 1024 + 7) {
            services.feed(room, chunk);
        }
    }
    for (_, feed) in services.rooms.lock().iter() {
        assert!(feed.ready());
        assert!(
            feed.buffered_bytes() < 4096,
            "unexpected idle buffer: {} bytes",
            feed.buffered_bytes()
        );
    }

    // Corrupt PreviousTagSize while disabled must still fail closed.
    let mut bad = big_key.clone();
    *bad.last_mut().unwrap() ^= 0xff;
    let bad_feed = flv::Feed::default();
    assert!(bad_feed.push(HEADER, true, false));
    assert!(!bad_feed.push(&bad, true, false));

    // Dynamically enable relay: player waits for the next keyframe, then plays cleanly.
    let mut cfg = Settings {
        relay_enable: true,
        relay_port: port(),
        relay_bind: "127.0.0.1".into(),
        ..Settings::default()
    };
    services.configure(&cfg, Path::new("")).await.unwrap();
    let url = format!("http://127.0.0.1:{}/live.flv?room=r2", cfg.relay_port);
    let client = client();
    let mut resp = client.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let live_key = tag(9, &[0x17, 1, 99]);
    let expected = [HEADER, &video_cfg, &audio_cfg, &live_key].concat();
    services.feed("r2", &live_key);
    let mut received = Vec::new();
    timeout(LIMIT, async {
        while received.len() < expected.len() {
            let chunk = resp.chunk().await.unwrap().unwrap();
            received.extend_from_slice(&chunk);
        }
    })
    .await
    .unwrap();
    assert_eq!(received, expected);

    for _ in 0..8 {
        services.feed("r1", &big_key);
    }
    assert!(
        services
            .rooms
            .lock()
            .iter()
            .find(|(k, _)| k == "r1")
            .unwrap()
            .1
            .buffered_bytes()
            > 512 * 1024
    );

    // Disabling relay drains active players and immediately frees buffered history.
    cfg.relay_enable = false;
    services.configure(&cfg, Path::new("")).await.unwrap();
    assert!(timeout(LIMIT, resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .is_none());
    for (_, feed) in services.rooms.lock().iter() {
        assert!(feed.ready());
        assert!(
            feed.buffered_bytes() < 4096,
            "history not released on disable: {} bytes",
            feed.buffered_bytes()
        );
    }
    services.shutdown().await;
}

#[tokio::test]
async fn reenable_across_every_partial_tag_boundary() {
    let setup = tag(9, &[0x17, 0, 8]);
    let header = [HEADER, &setup].concat();
    let inter = tag(9, &[0x27, 1, 2, 3, 4, 5]);
    let key = tag(9, &[0x17, 1, 9]);
    for split in 0..=inter.len() {
        for initially_enabled in [false, true] {
            let feed = Feed::default();
            assert!(feed.push(&header, true, initially_enabled));
            assert!(feed.push(&inter[..split], true, initially_enabled));
            if initially_enabled {
                feed.clear_history();
            }
            assert!(feed.push(&inter[split..], true, !initially_enabled));
            assert!(feed.push(&key, true, true));
            let mut player = Box::pin(feed.stream());
            drop(feed);
            let mut bytes = Vec::new();
            while let Some(data) = timeout(LIMIT, player.next()).await.unwrap() {
                bytes.extend_from_slice(&data.unwrap());
            }
            assert_eq!(bytes, [header.as_slice(), &key].concat(), "split={split}");
        }
    }
}
