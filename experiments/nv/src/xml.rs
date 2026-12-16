use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{bail, Result};
use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::{Error as XmlError, Reader};

const MAX_XML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_MESSAGES: usize = 200_000;
const MAX_TEXT_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub at_ms: i64,
    pub user: String,
    pub text: String,
}

struct Pending {
    at_ms: i64,
    user: String,
    text: String,
}

pub fn load(path: &Path) -> Result<Vec<Message>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_XML_BYTES {
        bail!("XML 過大");
    }
    parse(BufReader::new(file))
}

fn parse<R: BufRead>(reader: R) -> Result<Vec<Message>> {
    parse_lim(reader, MAX_XML_BYTES, MAX_MESSAGES, MAX_TEXT_BYTES)
}

fn parse_lim<R: BufRead>(
    reader: R,
    max_xml: u64,
    max_msgs: usize,
    max_text: usize,
) -> Result<Vec<Message>> {
    let mut xml = Reader::from_reader(reader.take(max_xml.saturating_add(1)));
    let mut buf = Vec::new();
    let mut msgs = Vec::new();
    let mut in_d = false;
    let mut cur: Option<Pending> = None;
    let raw_lim = max_text.saturating_mul(6);

    loop {
        buf.clear();
        let mut syn = None;
        match xml.read_event_into(&mut buf) {
            Ok(ev) => {
                if xml.get_ref().limit() == 0 {
                    bail!("XML 過大");
                }
                match ev {
                    Event::DocType(_) => bail!("拒絕 DTD"),
                    Event::Start(e) if e.name().as_ref() == b"d" => {
                        if in_d {
                            bail!("拒絕巢狀 d");
                        }
                        in_d = true;
                        let (mut at_ms, mut user) = (None, String::new());
                        for a in e.attributes() {
                            let a = a?;
                            match a.key.as_ref() {
                                b"p" => {
                                    let s = std::str::from_utf8(a.value.as_ref())?;
                                    at_ms = parse_at_ms(&unescape(s)?);
                                }
                                b"user" => {
                                    if a.value.len() > raw_lim {
                                        bail!("單條過長");
                                    }
                                    let s = std::str::from_utf8(a.value.as_ref())?;
                                    user = clean_text(&unescape(s)?);
                                    if user.len() > max_text {
                                        bail!("單條過長");
                                    }
                                }
                                _ => {}
                            }
                        }
                        cur = at_ms.map(|ms| Pending {
                            at_ms: ms,
                            user,
                            text: String::new(),
                        });
                    }
                    Event::Empty(e) if e.name().as_ref() == b"d" && in_d => bail!("拒絕巢狀 d"),
                    Event::End(e) if e.name().as_ref() == b"d" => {
                        in_d = false;
                        if let Some(p) = cur.take() {
                            let text = clean_text(&p.text);
                            if !text.is_empty() {
                                if msgs.len() >= max_msgs {
                                    bail!("訊息過多");
                                }
                                msgs.push(Message {
                                    at_ms: p.at_ms,
                                    user: p.user,
                                    text,
                                });
                            }
                        }
                    }
                    Event::Text(e) if in_d => {
                        if let Some(p) = cur.as_mut() {
                            if e.as_ref().len() > raw_lim {
                                bail!("單條過長");
                            }
                            let s = unescape(std::str::from_utf8(e.as_ref())?)?;
                            push_text(p, &s, max_text)?;
                        }
                    }
                    Event::CData(e) if in_d => {
                        if let Some(p) = cur.as_mut() {
                            push_text(p, std::str::from_utf8(e.as_ref())?, max_text)?;
                        }
                    }
                    Event::Eof => break,
                    _ => {}
                }
            }
            Err(XmlError::Syntax(e)) => syn = Some(e),
            Err(e) => {
                if xml.get_ref().limit() == 0 {
                    bail!("XML 過大");
                }
                return Err(e.into());
            }
        }
        if let Some(e) = syn {
            if xml.get_ref().limit() == 0 {
                bail!("XML 過大");
            }
            if buf.windows(8).any(|w| w.eq_ignore_ascii_case(b"!doctype")) {
                bail!("拒絕 DTD");
            }
            if xml.get_mut().fill_buf()?.is_empty() {
                break;
            }
            return Err(e.into());
        }
    }

    msgs.sort_by_key(|m| m.at_ms);
    Ok(msgs)
}

fn push_text(p: &mut Pending, s: &str, max_text: usize) -> Result<()> {
    if p.text.len().saturating_add(s.len()) > max_text {
        bail!("單條過長");
    }
    p.text.push_str(s);
    Ok(())
}

fn parse_at_ms(p: &str) -> Option<i64> {
    let secs: f64 = p.split(',').next()?.trim().parse().ok()?;
    if !secs.is_finite() {
        return None;
    }
    let cs = (secs * 100.0).round_ties_even();
    if !(-9.0e17..=9.0e17).contains(&cs) {
        return None;
    }
    (cs as i64).checked_mul(10)
}

fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            it.next_if_eq(&'\n');
            out.push('\n');
        } else if c == '\n'
            || (!c.is_control()
                && !matches!(
                    c,
                    '\u{E000}'..='\u{F8FF}'
                        | '\u{F0000}'..='\u{FFFFD}'
                        | '\u{100000}'..='\u{10FFFD}'
                ))
        {
            out.push(c);
        }
    }
    let t = out.trim();
    if t.len() == out.len() {
        out
    } else {
        t.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run(s: &str) -> Result<Vec<Message>> {
        parse(Cursor::new(s.as_bytes()))
    }

    #[test]
    fn parse_round_sort_clean() {
        let xml = concat!(
            "<i>",
            "<d p=\"0.015,1\" user=\" B \">a&amp;b<![CDATA[ &amp;<x> ]]></d>",
            "<d p=\"-1.23,1\" user=\"A\u{E000}\"> \x00你\r\n好\r世\t界\u{F0000} </d>",
            "<d p=\"0.025\">t2</d><d p=\"0.005\">z1</d><d p=\"-0.005\">z2</d>",
            "<d p=\"-0.015\">n1</d><d p=\"-0.025\">n2</d>",
            "<d>np</d><d p=\"NaN\">x</d><d p=\"inf\">x</d><d p=\"1\"> \x07\u{E001} </d>",
            "</i>"
        );
        let m = run(xml).unwrap();
        let got: Vec<_> = m
            .iter()
            .map(|x| (x.at_ms, x.user.as_str(), x.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (-1230, "A", "你\n好\n世界"),
                (-20, "", "n1"),
                (-20, "", "n2"),
                (0, "", "z1"),
                (0, "", "z2"),
                (20, "B", "a&b &amp;<x>"),
                (20, "", "t2"),
            ]
        );
    }

    #[test]
    fn legacy_and_unclosed() {
        let m = run("<d p=\"2\">b</d><d p=\"1\">a</d>").unwrap();
        assert_eq!(
            (m.len(), m[0].text.as_str(), m[1].text.as_str()),
            (2, "a", "b")
        );
        let m = run("<i><d p=\"1\">ok</d><d p=\"2\">cut").unwrap();
        assert_eq!((m.len(), m[0].text.as_str()), (1, "ok"));
        let m = run("<i><d p=\"1\">ok</d><d p=\"2\" user=\"u").unwrap();
        assert_eq!((m.len(), m[0].text.as_str()), (1, "ok"));
    }

    #[test]
    fn reject_bad_and_limits() {
        assert!(run("<!DOCTYPE x><d p=\"1\">a</d>").is_err());
        assert!(run("<i><d p=\"1\">a</d><!DOCTYPE x").is_err());
        assert!(run("<i><d p=\"1\"><d p=\"2\">a</d></d></i>").is_err());
        assert!(run("<i><d><d p=\"2\">a</d></d></i>").is_err());
        assert!(parse(Cursor::new(&b"<i><d p=\"1\">\xff</d></i>"[..])).is_err());
        assert!(run(&format!(
            "<d p=\"1\">{}</d>",
            "a".repeat(MAX_TEXT_BYTES + 1)
        ))
        .is_err());
        let s = "<d p=\"1\">a</d><d p=\"2\">b</d>";
        assert!(parse_lim(Cursor::new(s.as_bytes()), s.len() as u64, 2, 16).is_ok());
        assert!(parse_lim(Cursor::new(s.as_bytes()), s.len() as u64 - 1, 2, 16).is_err());
        assert!(parse_lim(Cursor::new(s.as_bytes()), 1024, 1, 16).is_err());
    }
}
