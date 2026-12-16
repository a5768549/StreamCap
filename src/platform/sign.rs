//! Douyin public web GET parameter, ported from dylr/core/abogus.py
//! (JohnserfSeed, f2 v0.0.3, Apache-2.0). No remote signing service.
use base64::{alphabet::Alphabet, engine::general_purpose::GeneralPurpose, Engine};
use rand::Rng;
use sm3::{Digest, Sm3};
use std::time::{SystemTime, UNIX_EPOCH};

const QUERY_ALPHABET: &str = "Dkdpgh2ZmsQB80/MfvV36XI1R45-WUAlEixNLwoqYTOPuzKFjJnry79HbGcaStCe";
const UA_ALPHABET: &str = "ckdp1h4ZKsUB80/Mfvw36XIgR25+WQAlEi7NLboqYTOPuzmFjJnryx9HVGDaStCe";

fn encode(bytes: &[u8], alphabet: &str) -> String {
    let alphabet = Alphabet::new(alphabet).expect("static base64 alphabet");
    GeneralPurpose::new(&alphabet, Default::default()).encode(bytes)
}

// Both the UA transform and the original precomputed 256-byte table are
// RC4; generating the latter from its single-byte key avoids a lookup blob.
fn transform(bytes: &mut [u8], key: &[u8]) {
    let mut table: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0;
    for i in 0..256 {
        j = (j + table[i] as usize + key[i % key.len()] as usize) % 256;
        table.swap(i, j);
    }
    j = 0;
    for (n, byte) in bytes.iter_mut().enumerate() {
        let i = (n + 1) % 256;
        j = (j + table[i] as usize) % 256;
        table.swap(i, j);
        *byte ^= table[table[i].wrapping_add(table[j]) as usize];
    }
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn sign(query: &str) -> String {
    let mut rng = rand::thread_rng();
    let fp = "1920|980|1920|1080|0|0|0|0|1920|1080|1920|1040|1920|980|24|24|Win32";
    signature(
        query,
        fp,
        std::array::from_fn(|_| rng.gen_range(0..10000)),
        millis,
    )
}

fn signature(query: &str, fp: &str, random: [u16; 3], mut now: impl FnMut() -> u64) -> String {
    let start = now().to_le_bytes();
    let params = Sm3::digest(Sm3::digest(format!("{query}cus")));
    let body = Sm3::digest(Sm3::digest(b"cus"));
    let mut ua_bytes = super::USER_AGENT.as_bytes().to_vec();
    transform(&mut ua_bytes, &[0, 1, 14]);
    let ua = Sm3::digest(encode(&ua_bytes, UA_ALPHABET));
    let end = now().to_le_bytes();
    let aid = 6383_u32.to_le_bytes();

    // Wire order of the GET header for page ID 0, options [0, 1, 14].
    #[rustfmt::skip]
    let header = [
        44, start[3], 0, 0, 0, 0, aid[1], params[21], body[21], 0,
        ua[23], start[2], 0, 0, 0, 1, 0, aid[0], params[22], body[22],
        ua[24], start[1], 0, 0, 0, 0, start[0], 0, 0, 14,
        end[3], end[2], 0, end[1], end[0], 3, end[4], end[5], start[4], start[5],
        fp.len() as u8, 0, 0, 0,
    ];
    let mut bytes = Vec::with_capacity(12 + header.len() + fp.len() + 1);
    for n in random {
        let [lo, hi] = n.to_le_bytes();
        bytes.extend([
            (lo & 170) | 1,
            (lo & 85) | 2,
            (hi & 170) | 5,
            (hi & 85) | 40,
        ]);
    }
    bytes.extend(header);
    bytes.extend_from_slice(fp.as_bytes());
    bytes.push(header.iter().fold(0, |sum, byte| sum ^ byte));
    transform(&mut bytes[12..], &[121]);
    encode(&bytes, QUERY_ALPHABET)
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_python_get_with_fixed_clock_and_random_bytes() {
        let mut times = [1788300045001, 1788300045032].into_iter();
        let result = super::signature(
            "aid=6383&web_rid=1234",
            "1366|900|1398|980|0|30|0|0|1366|900|1366|900|1366|900|24|24|Win32",
            [1356, 6745, 8124],
            || times.next().unwrap(),
        );
        assert_eq!(result, "d6RhBfw3prxThESt5UOLfY3q6UH3YsO/0SVkMD2fhVvMHg39HMPs9exon54vh2ujFs/jIeYjy4hbYrnhrQCj01wfHSwO/2AMmDSkKl12so0j53inegg/E0wN-hsASMN8svHlEKi8qh2tSY8kAnAJ5kIlO62-zo0/9Vb=");
    }
}
