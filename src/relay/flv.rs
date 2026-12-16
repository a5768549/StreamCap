//! An FLV reader only holds a cursor into a bounded, shared ring. A lagging
//! player gets EOF rather than a hole in its stream or an unbounded queue.
//! When relay is disabled, only the FLV header and codec setup tags are kept;
//! media payloads are validated for tag framing and discarded without allocation.
use bytes::{Buf, Bytes, BytesMut};
use futures_util::{stream, Stream};
use parking_lot::Mutex;
use std::{collections::VecDeque, convert::Infallible, sync::Arc};
use tokio::sync::watch;

const MAX_TAG: usize = 4 * 1024 * 1024;
const MAX_HISTORY: usize = 8 * 1024 * 1024;
const MAX_TAGS: usize = 2048;
const MAX_CONFIG: usize = 256 * 1024;
const MAX_IDLE_PENDING_CAP: usize = 64 * 1024;
const MAX_DISABLED_PENDING_CAP: usize = 4096;

#[derive(Clone, Default)]
pub(super) struct Feed {
    data: Arc<Mutex<Flv>>,
    signal: watch::Sender<()>,
}

impl Feed {
    pub fn ready(&self) -> bool {
        self.data.lock().header.is_some()
    }

    // No I/O or per-client sends on the recording path. Limit the duration of
    // each critical section even if the producer passes in a whole recording.
    pub fn push(&self, chunk: &[u8], retain_metadata: bool, retain_history: bool) -> bool {
        self.push_with_state(chunk, retain_metadata, || retain_history)
    }
    // Read the relay switch under the same per-room lock as clear_history().
    // A writer racing disable must not refill history after cleanup.
    pub fn push_with_state(
        &self,
        chunk: &[u8],
        retain_metadata: bool,
        retain_history: impl Fn() -> bool,
    ) -> bool {
        for part in chunk.chunks(64 * 1024) {
            let mut data = self.data.lock();
            let before = data.next;
            if !data.parse(part, retain_metadata, retain_history()) {
                return false;
            }
            if before != data.next {
                drop(data);
                self.signal.send_replace(());
            }
        }
        true
    }

    /// Release retained media history when relay is turned off, keeping the
    /// FLV header and codec setup tags so re-enabling relay can resume on the
    /// next keyframe without reconnecting upstream.
    pub fn clear_history(&self) {
        let mut data = self.data.lock();
        data.history.clear();
        data.history.shrink_to_fit();
        data.size = 0;
        data.start = None;
        if data.pending.is_empty() {
            data.pending = BytesMut::new();
        }
    }

    #[cfg(test)]
    pub fn buffered_bytes(&self) -> usize {
        let data = self.data.lock();
        data.size
            + data.pending.capacity()
            + data.header.as_ref().map_or(0, Bytes::len)
            + data.config.iter().flatten().map(Bytes::len).sum::<usize>()
    }

    pub fn stream(&self) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
        let reader = Reader {
            data: self.data.clone(),
            signal: self.signal.subscribe(),
            cursor: None,
            prefix: VecDeque::new(),
        };
        stream::unfold(reader, |mut reader| async move {
            loop {
                if let Some(part) = reader.prefix.pop_front() {
                    return Some((Ok(part), reader));
                }
                if let Some(index) = reader.cursor {
                    let part = {
                        let data = reader.data.lock();
                        let first = data.next - data.history.len() as u64;
                        let offset = index.checked_sub(first)?;
                        data.history.get(offset as usize).cloned()
                    };
                    if let Some(part) = part {
                        reader.cursor = Some(index + 1);
                        return Some((Ok(part), reader));
                    }
                } else {
                    // Snapshot the header, codec setup and GOP cursor together.
                    // Never splice a partial tag or start on an interframe.
                    let data = reader.data.lock();
                    if let Some(index) = data.start {
                        reader.prefix.extend(data.header.iter().cloned());
                        reader.prefix.extend(data.config.iter().flatten().cloned());
                        reader.cursor = Some(index);
                        continue;
                    }
                }
                reader.signal.changed().await.ok()?;
            }
        })
    }
}

struct Reader {
    data: Arc<Mutex<Flv>>,
    signal: watch::Receiver<()>,
    cursor: Option<u64>,
    prefix: VecDeque<Bytes>,
}

struct SkipTag {
    expected_prev_size: u32,
    remaining_body: usize,
    tail: [u8; 4],
    tail_len: usize,
}

impl SkipTag {
    fn new(size: usize) -> Self {
        Self {
            expected_prev_size: (11 + size) as u32,
            remaining_body: size,
            tail: [0; 4],
            tail_len: 0,
        }
    }

    /// Consume bytes from `input`, returning `Ok(true)` when the tag and its
    /// `PreviousTagSize` finished validly, `Ok(false)` when more bytes are needed,
    /// or `Err(())` on a `PreviousTagSize` framing mismatch.
    fn consume(&mut self, input: &mut &[u8]) -> Result<bool, ()> {
        if self.remaining_body > 0 {
            let take = self.remaining_body.min(input.len());
            self.remaining_body -= take;
            *input = &input[take..];
        }
        if self.remaining_body == 0 && self.tail_len < 4 && !input.is_empty() {
            let take = (4 - self.tail_len).min(input.len());
            self.tail[self.tail_len..self.tail_len + take].copy_from_slice(&input[..take]);
            self.tail_len += take;
            *input = &input[take..];
        }
        if self.remaining_body == 0 && self.tail_len == 4 {
            if u32::from_be_bytes(self.tail) != self.expected_prev_size {
                return Err(());
            }
            return Ok(true);
        }
        Ok(false)
    }
}

#[derive(Default)]
struct Flv {
    pending: BytesMut,
    header: Option<Bytes>,
    video: bool,
    config: [Option<Bytes>; 3], // script metadata, video setup, audio setup
    history: VecDeque<Bytes>,
    size: usize,
    next: u64,
    start: Option<u64>,
    skip: Option<SkipTag>,
}

fn u32be(buf: &[u8]) -> usize {
    u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize
}

fn classify_tag(tag_type: u8, body: &[u8], video: &mut bool) -> (Option<usize>, bool) {
    let flags = body[0];
    match tag_type {
        18 => (Some(0), false),
        9 => {
            *video = true;
            let enhanced = flags & 0x80 != 0;
            let packet = if enhanced {
                Some(flags & 15)
            } else if matches!(flags & 15, 7 | 12) {
                body.get(1).copied()
            } else {
                Some(1)
            };
            let key = flags & 0x70 == 0x10 && matches!(packet, Some(1 | 3));
            ((packet == Some(0)).then_some(1), key)
        }
        _ => {
            let setup = flags >> 4 == 10 && body.get(1) == Some(&0);
            let key = !*video && !setup;
            (setup.then_some(2), key)
        }
    }
}

impl Flv {
    fn drain_skip_slice(&mut self, slice: &mut &[u8]) -> bool {
        if let Some(mut st) = self.skip.take() {
            match st.consume(slice) {
                Ok(true) => {}
                Ok(false) => self.skip = Some(st),
                Err(()) => return false,
            }
        }
        true
    }

    fn drain_skip_pending(&mut self) -> bool {
        if let Some(mut st) = self.skip.take() {
            let before = self.pending.len();
            let mut slice = &self.pending[..];
            let res = st.consume(&mut slice);
            let consumed = before - slice.len();
            self.pending.advance(consumed);
            match res {
                Ok(true) => {}
                Ok(false) => self.skip = Some(st),
                Err(()) => return false,
            }
        }
        true
    }

    fn parse(&mut self, mut chunk: &[u8], retain_metadata: bool, retain_history: bool) -> bool {
        if !self.drain_skip_slice(&mut chunk) {
            return false;
        }
        if chunk.is_empty() {
            return true;
        }
        if !retain_history {
            return self.parse_minimal(chunk, retain_metadata);
        }
        self.pending.extend_from_slice(chunk);
        if !self.parse_header() {
            return false;
        }
        if self.header.is_none() {
            return true;
        }
        while self.pending.len() >= 11 {
            let buf = &self.pending;
            let tag_type = buf[0];
            let size = u32be(buf) & 0xff_ffff;
            if !matches!(tag_type, 8 | 9 | 18) || size > MAX_TAG || buf[8..11] != [0, 0, 0] {
                return false;
            }
            let end = 11 + size;
            if buf.len() < end + 4 {
                break;
            }
            if u32be(&buf[end..]) != end {
                return false;
            }
            if size != 0 && (tag_type != 18 || retain_metadata) {
                // Do not retain a multi-MiB input allocation for a tiny tag.
                let tag = Bytes::copy_from_slice(&buf[..end + 4]);
                if !self.record(tag) {
                    return false;
                }
            }
            self.pending.advance(end + 4);
        }
        if self.pending.is_empty() && self.pending.capacity() > MAX_IDLE_PENDING_CAP {
            self.pending = BytesMut::new();
        }
        true
    }

    fn parse_header(&mut self) -> bool {
        if self.header.is_some() {
            return true;
        }
        let buf = &self.pending;
        if buf.len() < 9 {
            return b"FLV\x01".starts_with(&buf[..buf.len().min(4)]);
        }
        let offset = u32be(&buf[5..]);
        if &buf[..4] != b"FLV\x01" || !matches!(buf[4], 1 | 4 | 5) || !(9..=4096).contains(&offset)
        {
            return false;
        }
        if buf.len() < offset + 4 {
            return true;
        }
        if u32be(&buf[offset..]) != 0 {
            return false;
        }
        self.video = buf[4] & 1 == 1;
        self.header = Some(Bytes::copy_from_slice(&buf[..offset + 4]));
        self.pending.advance(offset + 4);
        true
    }

    /// Minimal-memory parser when relay is disabled: keep only the FLV header
    /// and codec setup tags while validating and skipping media payloads
    /// in-place without copying large media chunks into `pending`.
    fn parse_minimal(&mut self, mut chunk: &[u8], retain_metadata: bool) -> bool {
        if self.header.is_none() {
            let need = if self.pending.len() >= 9 {
                let offset = u32be(&self.pending[5..]);
                if !(9..=4096).contains(&offset) {
                    return false;
                }
                (offset + 4).saturating_sub(self.pending.len())
            } else {
                13usize.saturating_sub(self.pending.len())
            };
            let take = need.min(chunk.len());
            self.pending.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
            if !self.parse_header() {
                return false;
            }
            if self.header.is_none() {
                if !chunk.is_empty() {
                    // Header offset > 9; pull the remaining header bytes.
                    let offset = u32be(&self.pending[5..]);
                    let rest = (offset + 4)
                        .saturating_sub(self.pending.len())
                        .min(chunk.len());
                    self.pending.extend_from_slice(&chunk[..rest]);
                    chunk = &chunk[rest..];
                    if !self.parse_header() {
                        return false;
                    }
                }
                if self.header.is_none() {
                    return true;
                }
            }
        }

        loop {
            if !self.drain_skip_slice(&mut chunk) {
                return false;
            }
            if !self.pending.is_empty() {
                // Finish the buffered partial tag (usually <= 13 bytes or a config tag).
                if self.pending.len() < 11 {
                    let take = (11 - self.pending.len()).min(chunk.len());
                    self.pending.extend_from_slice(&chunk[..take]);
                    chunk = &chunk[take..];
                    if self.pending.len() < 11 {
                        break;
                    }
                }
                let tag_type = self.pending[0];
                let size = u32be(&self.pending) & 0xff_ffff;
                if !matches!(tag_type, 8 | 9 | 18)
                    || size > MAX_TAG
                    || self.pending[8..11] != [0, 0, 0]
                {
                    return false;
                }
                let end = 11 + size;
                if size == 0 {
                    let need = (end + 4).saturating_sub(self.pending.len());
                    let take = need.min(chunk.len());
                    self.pending.extend_from_slice(&chunk[..take]);
                    chunk = &chunk[take..];
                    if self.pending.len() < end + 4 {
                        break;
                    }
                    if u32be(&self.pending[end..]) != end {
                        return false;
                    }
                    self.pending.advance(end + 4);
                    continue;
                }
                if matches!(tag_type, 8 | 9) {
                    let peek = 11 + size.min(2);
                    if self.pending.len() < peek {
                        let take = (peek - self.pending.len()).min(chunk.len());
                        self.pending.extend_from_slice(&chunk[..take]);
                        chunk = &chunk[take..];
                        if self.pending.len() < peek {
                            break;
                        }
                    }
                }
                let need_config = match tag_type {
                    18 => retain_metadata && (end + 4) <= MAX_CONFIG,
                    8 | 9 => {
                        let peek = 11 + size.min(2);
                        let (slot, _) =
                            classify_tag(tag_type, &self.pending[11..peek], &mut self.video);
                        slot.is_some()
                    }
                    _ => unreachable!(),
                };
                if !need_config {
                    self.pending.advance(11);
                    self.skip = Some(SkipTag::new(size));
                    if !self.drain_skip_pending() {
                        return false;
                    }
                    continue;
                }
                let need = (end + 4).saturating_sub(self.pending.len());
                let take = need.min(chunk.len());
                self.pending.extend_from_slice(&chunk[..take]);
                chunk = &chunk[take..];
                if self.pending.len() < end + 4 {
                    break;
                }
                if u32be(&self.pending[end..]) != end {
                    return false;
                }
                let tag = Bytes::copy_from_slice(&self.pending[..end + 4]);
                self.pending.advance(end + 4);
                if !self.store_config_only(tag) {
                    return false;
                }
                continue;
            }

            // Fast path: `pending` is empty; scan and skip media payloads in-place.
            if chunk.len() < 11 {
                self.pending.extend_from_slice(chunk);
                break;
            }
            let tag_type = chunk[0];
            let size = u32be(chunk) & 0xff_ffff;
            if !matches!(tag_type, 8 | 9 | 18) || size > MAX_TAG || chunk[8..11] != [0, 0, 0] {
                return false;
            }
            let end = 11 + size;
            if size == 0 {
                if chunk.len() < end + 4 {
                    self.pending.extend_from_slice(chunk);
                    break;
                }
                if u32be(&chunk[end..]) != end {
                    return false;
                }
                chunk = &chunk[end + 4..];
                continue;
            }
            let need_config = match tag_type {
                18 => retain_metadata && (end + 4) <= MAX_CONFIG,
                8 | 9 => {
                    let peek = 11 + size.min(2);
                    if chunk.len() < peek {
                        self.pending.extend_from_slice(chunk);
                        break;
                    }
                    let (slot, _) = classify_tag(tag_type, &chunk[11..peek], &mut self.video);
                    slot.is_some()
                }
                _ => unreachable!(),
            };
            if !need_config {
                chunk = &chunk[11..];
                let mut st = SkipTag::new(size);
                match st.consume(&mut chunk) {
                    Ok(true) => continue,
                    Ok(false) => {
                        self.skip = Some(st);
                        break;
                    }
                    Err(()) => return false,
                }
            }
            if chunk.len() < end + 4 {
                self.pending.extend_from_slice(chunk);
                break;
            }
            if u32be(&chunk[end..]) != end {
                return false;
            }
            let tag = Bytes::copy_from_slice(&chunk[..end + 4]);
            chunk = &chunk[end + 4..];
            if !self.store_config_only(tag) {
                return false;
            }
        }

        if self.pending.is_empty() && self.pending.capacity() > MAX_DISABLED_PENDING_CAP {
            self.pending = BytesMut::new();
        }
        true
    }

    fn update_config(&mut self, slot: usize, tag: &Bytes) -> bool {
        if tag.len() > MAX_CONFIG {
            return slot == 0;
        }
        if slot != 0 && self.config[slot].as_ref().map(|old| &old[11..]) != Some(&tag[11..]) {
            self.start = None;
        }
        self.config[slot] = Some(tag.clone());
        true
    }

    fn store_config_only(&mut self, tag: Bytes) -> bool {
        let body = &tag[11..tag.len() - 4];
        let (config, _) = classify_tag(tag[0], body, &mut self.video);
        if let Some(slot) = config {
            return self.update_config(slot, &tag);
        }
        true
    }

    fn record(&mut self, tag: Bytes) -> bool {
        let body = &tag[11..tag.len() - 4];
        let (config, key) = classify_tag(tag[0], body, &mut self.video);
        if let Some(slot) = config {
            if !self.update_config(slot, &tag) {
                return false;
            }
        }
        if key {
            self.start = Some(self.next);
        }
        self.next += 1;
        self.size += tag.len();
        self.history.push_back(tag);
        while self.history.len() > MAX_TAGS || self.size > MAX_HISTORY {
            self.size -= self.history.pop_front().unwrap().len();
        }
        if self
            .start
            .is_some_and(|idx| idx < self.next - self.history.len() as u64)
        {
            self.start = None;
        }
        true
    }
}
