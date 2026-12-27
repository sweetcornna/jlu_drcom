//! Wire formats. All offsets are bytes, all checksums use little-endian words.
use crate::config::Config;
use md5::{Digest, Md5};

pub type Seed = [u8; 4];
pub type Token = [u8; 16];

pub fn digest(parts: &[&[u8]]) -> Token {
    let mut h = Md5::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

fn xor_words(packet: &[u8], initial: u32, factor: u32) -> Seed {
    packet
        .chunks_exact(4)
        .fold(initial, |sum, word| {
            sum ^ u32::from_le_bytes(word.try_into().unwrap())
        })
        .wrapping_mul(factor)
        .to_le_bytes()
}

pub fn challenge(version: u8, nonce: [u8; 2], logout: bool) -> [u8; 20] {
    let mut out = [0; 20];
    out[..5].copy_from_slice(&[1, if logout { 3 } else { 2 }, nonce[0], nonce[1], version]);
    out
}

fn header(buf: &mut [u8], code: u8, cfg: &Config, seed: Seed) -> Token {
    buf[..4].copy_from_slice(&[code, 1, 0, cfg.user.len() as u8 + 20]);
    let hash = digest(&[&buf[..2], &seed, cfg.password]);
    buf[4..20].copy_from_slice(&hash);
    buf[20..20 + cfg.user.len()].copy_from_slice(cfg.user.as_bytes());
    buf[56] = cfg.control;
    buf[57] = cfg.adapters;
    for (i, byte) in cfg.mac.iter().enumerate() {
        buf[58 + i] = hash[i] ^ byte;
    }
    hash
}

pub fn logout(cfg: &Config, seed: Seed, token: &Token) -> [u8; 80] {
    let mut out = [0; 80];
    header(&mut out, 6, cfg, seed);
    out[64..].copy_from_slice(token);
    out
}

pub struct Login {
    // The 15-byte JLU password includes three padding bytes, 16 includes none.
    buf: [u8; 376],
    len: usize,
    pub hash: Token,
}

impl Login {
    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn new(cfg: &Config, seed: Seed, jlu: bool) -> Self {
        let mut buf = [0; 376];
        let hash = header(&mut buf, 3, cfg, seed);
        buf[64..80].copy_from_slice(&digest(&[&[1], cfg.password, &seed, &[0; 4]]));
        buf[80] = 1;
        buf[81..85].copy_from_slice(&cfg.host_ip);
        let check = digest(&[&buf[..97], &[0x14, 0, 7, 11]]);
        buf[97..105].copy_from_slice(&check[..8]);
        buf[105] = cfg.ipdog;
        buf[110..110 + cfg.host.len()].copy_from_slice(cfg.host);
        buf[142..146].copy_from_slice(&cfg.dns);
        buf[146..150].copy_from_slice(&cfg.dhcp_server);
        buf[162] = 0x94;
        buf[178] = 2;
        if jlu {
            buf[166] = 6;
            buf[170] = 2;
            buf[174..176].copy_from_slice(&[0xf0, 0x23]);
            buf[182..191].copy_from_slice(b"DrCOM\0\xcf\x07h");
            buf[246..286].copy_from_slice(b"3dc79f5212e8170acfa9ec95f1d74916542be7b1");
        } else {
            buf[166] = 5;
            buf[170] = 1;
            buf[174..176].copy_from_slice(&[0x28, 0x0a]);
            buf[182..182 + cfg.os.len()].copy_from_slice(cfg.os);
        }
        buf[310..312].copy_from_slice(&cfg.auth);

        let n = cfg.password.len();
        let mut pos = 312;
        let mut padding = 2;
        let mut trailing = 0;
        if cfg.ror || jlu {
            buf[pos + 1] = n as u8;
            pos += 2;
            for (i, (&h, &p)) in hash.iter().zip(cfg.password).enumerate() {
                buf[pos + i] = (h ^ p).rotate_left(3);
            }
            pos += n;
            padding = match n {
                0..=8 => 8 - n,
                _ if jlu => {
                    trailing = 28;
                    if n == 16 {
                        0
                    } else {
                        n / 4
                    }
                }
                _ => n % 2,
            };
        }
        // Hash the provisional trailer before replacing the magic word and adding the suffix.
        buf[pos..pos + 6].copy_from_slice(&[2, 12, 1, 0x26, 7, 0x11]);
        buf[pos + 8..pos + 14].copy_from_slice(&cfg.mac);
        let check = xor_words(&buf[..(pos + 14).next_multiple_of(4)], 1234, 1968);
        buf[pos + 2..pos + 6].copy_from_slice(&check);
        let end = pos + padding + 16;
        buf[end - 2..end].copy_from_slice(if jlu { &[0x60, 0xa2] } else { &[0xe9, 0x13] });
        Self {
            buf,
            len: end + trailing,
            hash,
        }
    }
}

fn crc(seed: &Seed, kind: u8) -> [u8; 8] {
    fn select(h: &[u8], indices: [usize; 8]) -> [u8; 8] {
        indices.map(|i| h[i])
    }
    match kind {
        1 => select(&Md5::digest(seed), [2, 3, 8, 9, 5, 6, 13, 14]),
        2 => select(&md4::Md4::digest(seed), [1, 2, 8, 9, 4, 5, 11, 12]),
        3 => select(&sha1::Sha1::digest(seed), [2, 3, 9, 10, 5, 6, 15, 16]),
        _ => [0xc7, 0x2f, 0x31, 1, 0x7e, 0, 0, 0],
    }
}

pub fn probe(id: u8) -> [u8; 8] {
    [7, id, 8, 0, 1, 0, 0, 0]
}

pub fn pppoe(id: u8, first: bool, flag: u8, seed: Seed, ip: Seed, kind: u8) -> [u8; 96] {
    let mut buf = [0; 96];
    buf[..5].copy_from_slice(&[7, id, 96, 0, 3]);
    buf[12..16].copy_from_slice(&ip);
    buf[17] = if first { 0x62 } else { 0x63 };
    buf[19] = flag;
    buf[20..24].copy_from_slice(&seed);
    buf[24..32].copy_from_slice(&crc(&seed, kind));
    if kind == 0 {
        let check = xor_words(&buf[..32], 0, 19680126);
        buf[24..28].copy_from_slice(&check);
        buf[28..32].fill(0);
    }
    buf
}

pub fn heartbeat(hash: &Token, token: &Token, nonce: [u8; 2], seed: Option<Seed>) -> [u8; 42] {
    let mut buf = [0; 42];
    buf[0] = 0xff;
    if let Some(seed) = seed {
        buf[8..12].copy_from_slice(&seed);
        buf[12..20].copy_from_slice(&crc(&seed, seed[0] & 3));
    } else {
        buf[1..17].copy_from_slice(hash);
    }
    buf[20..36].copy_from_slice(token);
    buf[36..38].copy_from_slice(&nonce);
    buf
}

#[derive(Clone, Copy)]
pub enum Link {
    Dhcp([u8; 4]),
    Pppoe(u8),
}

pub fn keepalive(id: u8, version: [u8; 2], tail: Option<Seed>, link: Link) -> [u8; 40] {
    let mut buf = [0; 40];
    buf[..10].copy_from_slice(&[7, id, 40, 0, 11, 1, version[0], version[1], 0x2f, 0x12]);
    if let Some(tail) = tail {
        buf[5] = 3;
        buf[16..20].copy_from_slice(&tail);
        match link {
            Link::Dhcp(ip) => buf[28..32].copy_from_slice(&ip),
            Link::Pppoe(kind) => {
                let sum = crc(&buf[..4].try_into().unwrap(), kind);
                buf[32..].copy_from_slice(&sum);
            }
        }
    }
    buf
}
