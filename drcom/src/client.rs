use crate::{
    config::{Config, Mode},
    packet::{self, Link, Login, Seed, Token},
    runtime::{boot_delay, pause, stopping, Log},
    udp::{Udp, LOGOUT, ONCE, RETRY},
};
use std::{io, net::UdpSocket, time::Duration};

const PORT: u16 = 61440;
const MAX_ATTEMPTS: u32 = 5;
const RETRY_DELAY: u64 = 60;
const GAP: Duration = Duration::from_millis(200);

fn nonce() -> io::Result<[u8; 2]> {
    let mut bytes = [0; 2];
    getrandom::getrandom(&mut bytes).map_err(|_| io::Error::other("Random source unavailable"))?;
    Ok(bytes)
}

fn cooldown(reply: &[u8]) -> Option<u64> {
    let mut n = 0u64;
    let mut spaces = false;
    for &b in reply.get(20..)? {
        match b {
            0 => break,
            b'0'..=b'9' => {
                if spaces {
                    n = 0;
                }
                n = (n * 10 + (b - b'0') as u64).min(1801);
                spaces = false;
            }
            b' ' => spaces = true,
            b's' | b'S' if (1..=1800).contains(&n) => return Some(n),
            _ => n = 0,
        }
    }
    None
}

#[derive(Debug, PartialEq)]
struct Rejection(&'static str, u64);

fn parse_login(reply: &[u8]) -> Option<Result<Token, Rejection>> {
    match reply.first()? {
        4 => return Some(Ok(reply.get(23..39)?.try_into().ok()?)),
        5 => (),
        _ => return None,
    }
    let mut delay = RETRY_DELAY;
    let message = match reply.get(4) {
        None | Some(3) if reply.len() <= 5 => {
            delay = 3;
            "Server returned a short generic credential rejection."
        }
        Some(1) => "Account already in use on a wired connection.",
        Some(2) => "The server is busy.",
        Some(3) => "Account and password not match.",
        Some(4) => "Account time or traffic limit exceeded.",
        Some(5) => "This account is suspended.",
        Some(7) => "IP address does not match.",
        Some(0x0b) => "MAC address does not match.",
        Some(0x14) => "Too many IP addresses.",
        Some(0x15) => {
            if let Some(seconds) = cooldown(reply) {
                delay = seconds;
                "Server forced this account offline. Waiting for cooldown."
            } else {
                "The server rejected the current client signature/version."
            }
        }
        Some(0x16) => "MAC and IP address do not match.",
        Some(0x17) => "This account requires DHCP.",
        _ => "Unknown login rejection.",
    };
    Some(Err(Rejection(message, delay)))
}

#[derive(Default)]
struct Counter(u8);

impl Counter {
    fn take(&mut self) -> u8 {
        let id = self.0;
        self.0 = (id + 1) % 255;
        id
    }
}

#[derive(Default)]
struct Keepalive {
    id: Counter,
    rounds: u32,
}

impl Keepalive {
    fn exchange(&mut self, udp: &Udp, version: [u8; 2], link: Link, jlu: bool) -> io::Result<()> {
        if self.rounds == 0 || (jlu && self.rounds.is_multiple_of(10)) {
            let id = self.id.take();
            let request = packet::keepalive(id, [15, 39], None, link);
            udp.exchange("Keepalive2_extra", &request, RETRY, |p| {
                matches!(p, [7, n, 16 | 40, ..] if *n == id).then_some(())
            })?;
        }
        let id = self.id.take();
        let request = packet::keepalive(id, version, None, link);
        let tail = udp.exchange("Keepalive2_A", &request, RETRY, |p| {
            if matches!(p, [7, n, 40, _, _, 2, ..] if *n == id) {
                p.get(16..20)?.try_into().ok()
            } else {
                None
            }
        })?;
        let id = self.id.take();
        let request = packet::keepalive(id, version, Some(tail), link);
        udp.exchange("Keepalive2_C", &request, RETRY, |p| {
            matches!(p, [7, n, 40, _, _, 4, ..] if *n == id).then_some(())
        })?;
        self.rounds = self.rounds.wrapping_add(1);
        Ok(())
    }
}

fn challenge(udp: &Udp, cfg: &Config, logout: bool) -> io::Result<Seed> {
    let req = packet::challenge(cfg.auth[0], nonce()?, logout);
    let (label, policy) = if logout {
        ("Logout challenge", LOGOUT)
    } else {
        ("Challenge", RETRY)
    };
    udp.exchange(label, &req, policy, |p| {
        if p.len() >= 8 && p[0] == 2 && p[1..4] == req[1..4] {
            p[4..8].try_into().ok()
        } else {
            None
        }
    })
}

fn logout(udp: &Udp, cfg: &Config, token: &Token) -> io::Result<()> {
    let seed = challenge(udp, cfg, true)?;
    udp.exchange("Logout", &packet::logout(cfg, seed, token), LOGOUT, |p| {
        (p.first() == Some(&4)).then_some(())
    })?;
    udp.log.event(format_args!("<<< Logged out >>>"));
    Ok(())
}

fn heartbeat(
    udp: &Udp,
    cfg: &Config,
    hash: &Token,
    token: &Token,
    state: &mut Keepalive,
) -> io::Result<()> {
    let seed = if cfg.modified {
        Some(
            udp.exchange("Keepalive1 challenge", &packet::probe(1), RETRY, |p| {
                if p.first() == Some(&7) {
                    p.get(8..12)?.try_into().ok()
                } else {
                    None
                }
            })?,
        )
    } else {
        None
    };
    let req = packet::heartbeat(hash, token, nonce()?, seed);
    let len = if cfg.modified { 38 } else { 42 };
    udp.exchange("Keepalive1", &req[..len], RETRY, |p| {
        (p.first() == Some(&7)).then_some(())
    })?;
    pause(GAP);
    state.exchange(udp, cfg.keep, Link::Dhcp(cfg.host_ip), cfg.jlu)
}

fn online(udp: &Udp, cfg: &Config, hash: &Token, token: &Token) {
    let mut state = Keepalive::default();
    let mut failures = 0;
    while !stopping() {
        match heartbeat(udp, cfg, hash, token, &mut state) {
            Ok(()) => {
                failures = 0;
                udp.log.event(format_args!("Keepalive in loop."));
                pause(Duration::from_secs(20));
            }
            Err(_) if stopping() => break,
            Err(e) => {
                failures += 1;
                udp.log
                    .event(format_args!("Keepalive failed ({failures}/6): {e}"));
                if failures >= 6 {
                    udp.log
                        .event(format_args!("Failed to keep in touch with server."));
                    return;
                }
                pause(Duration::from_secs(1));
            }
        }
    }
    if let Err(e) = logout(udp, cfg, token) {
        udp.log.event(format_args!("Logout failed: {e}"));
    }
}

fn use_jlu(cfg: &Config, failures: u32) -> bool {
    cfg.jlu || (failures > 2 && failures % 2 == 1 && cfg.password.len() <= 16)
}

fn dhcp(udp: &Udp, cfg: &Config, failures: &mut u32) -> io::Result<u64> {
    let seed = challenge(udp, cfg, false)?;
    pause(GAP);
    let login = Login::new(cfg, seed, use_jlu(cfg, *failures));
    *failures = failures.saturating_add(1);
    match udp.exchange("Login", login.bytes(), ONCE, parse_login)? {
        Ok(token) => {
            *failures = 0;
            udp.log.event(format_args!("<<< Logged in >>>"));
            online(udp, cfg, &login.hash, &token);
            Ok(RETRY_DELAY)
        }
        Err(Rejection(reason, delay)) => {
            udp.log.event(format_args!("<<< Login failed >>> {reason}"));
            Ok(delay)
        }
    }
}

#[derive(Default)]
struct Pppoe {
    id: Counter,
    keep: Keepalive,
}

impl Pppoe {
    fn step(&mut self, udp: &Udp, cfg: &Config) -> io::Result<()> {
        let id = self.id.take();
        let (seed, ip, version, kind) =
            udp.exchange("Challenge", &packet::probe(id), ONCE, |p| {
                if p.len() < 30 || p[0] != 7 || p[1] != id {
                    return None;
                }
                let kind = if p[5] != 0 || cfg!(feature = "force-encrypt") {
                    p[8] & 3
                } else {
                    0
                };
                Some((
                    p[8..12].try_into().ok()?,
                    p[12..16].try_into().ok()?,
                    p[28..30].try_into().ok()?,
                    kind,
                ))
            })?;
        pause(GAP);
        let id = self.id.take();
        let login = packet::pppoe(id, self.keep.rounds == 0, cfg.pppoe_flag, seed, ip, kind);
        udp.exchange("PPPoE login", &login, ONCE, |p| {
            (p.len() >= 5 && p.starts_with(&[7, id])).then_some(())
        })?;
        self.keep.exchange(udp, version, Link::Pppoe(kind), false)?;
        udp.log.event(format_args!("PPPoE in loop."));
        Ok(())
    }
}

pub fn run(cfg: &Config, mode: Mode, log: &Log) -> io::Result<()> {
    let wait = boot_delay(cfg.delay);
    if wait > 0 {
        log.event(format_args!(
            "Initial boot grace period is active. Waiting {wait} seconds."
        ));
        pause(Duration::from_secs(wait));
    }
    let socket = UdpSocket::bind((cfg.bind, PORT))
        .map_err(|e| io::Error::new(e.kind(), format!("Failed to bind socket: {e}")))?;
    let udp = Udp {
        socket,
        peer: (cfg.server, PORT).into(),
        log,
    };
    let mut attempts = 0;
    let mut failures = 0;
    let mut ppp = Pppoe::default();
    while !stopping() {
        let delay = match mode {
            Mode::Dhcp => dhcp(&udp, cfg, &mut failures).unwrap_or_else(|e| {
                if !stopping() {
                    log.event(format_args!("{e}"));
                }
                RETRY_DELAY
            }),
            Mode::Pppoe => match ppp.step(&udp, cfg) {
                Ok(()) => {
                    attempts = 0;
                    pause(Duration::from_secs(10));
                    continue;
                }
                Err(e) => {
                    if !stopping() {
                        log.event(format_args!("PPPoE: {e}"));
                    }
                    ppp.keep = Keepalive::default();
                    5
                }
            },
        };
        if stopping() {
            break;
        }
        if !cfg.eternal {
            attempts += 1;
            if attempts >= MAX_ATTEMPTS {
                return Err(io::Error::other(
                    "Failed to keep in touch with server, exiting",
                ));
            }
        }
        log.event(format_args!("Retrying in {delay} seconds..."));
        pause(Duration::from_secs(delay));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_replies_and_cooldowns() {
        assert!(parse_login(&[4; 38]).is_none());
        assert_eq!(parse_login(&[4; 39]), Some(Ok([4; 16])));
        for p in [&[5][..], &[5, 0, 0, 0, 3]] {
            assert_eq!(parse_login(p).unwrap().unwrap_err().1, 3);
        }
        assert_eq!(parse_login(&[5, 0, 0, 0, 3, 1]).unwrap().unwrap_err().1, 60);
        for (message, delay) in [
            ("retry in 25 s", 25),
            ("1800S", 1800),
            ("0s", 60),
            ("1801s", 60),
            ("x\0 12s", 60),
            ("9999999999999999999s", 60),
        ] {
            let mut p = vec![0; 20];
            p[0] = 5;
            p[4] = 0x15;
            p.extend_from_slice(message.as_bytes());
            assert_eq!(parse_login(&p).unwrap().unwrap_err().1, delay);
        }
    }

    #[test]
    fn template_switch_and_sequence_wrap() {
        let mut cfg = Config::parse(include_str!("../files/etc/drcom.conf"), Mode::Dhcp).unwrap();
        assert!(use_jlu(&cfg, 0));
        cfg.jlu = false;
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|i| use_jlu(&cfg, i)),
            [false, false, false, true, false, true]
        );
        let mut counter = Counter(253);
        assert_eq!(
            [counter.take(), counter.take(), counter.take()],
            [253, 254, 0]
        );
    }
}
