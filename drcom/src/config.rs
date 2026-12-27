use std::{net::Ipv4Addr, path::Path};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dhcp,
    Pppoe,
}

pub struct Config<'a> {
    pub server: Ipv4Addr,
    pub bind: Ipv4Addr,
    pub log: Option<&'a Path>,
    pub eternal: bool,
    pub user: &'a str,
    pub password: &'a [u8],
    pub mac: [u8; 6],
    pub host_ip: [u8; 4],
    pub dns: [u8; 4],
    pub dhcp_server: [u8; 4],
    pub host: &'a [u8],
    pub os: &'a [u8],
    pub control: u8,
    pub adapters: u8,
    pub ipdog: u8,
    pub auth: [u8; 2],
    pub keep: [u8; 2],
    pub jlu: bool,
    pub ror: bool,
    pub modified: bool,
    pub delay: u64,
    pub pppoe_flag: u8,
}

fn boolean(s: &str) -> Option<bool> {
    if s == "1" || s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s == "0" || s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if !s.is_ascii() {
        return None;
    }
    let mut bytes = [0; N];
    let escaped = s.starts_with("\\x") || s.starts_with("\\X");
    let separated = N == 6 && s.contains(':');
    let mut tail = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    for (index, byte) in bytes.iter_mut().enumerate() {
        if escaped {
            tail = tail
                .strip_prefix("\\x")
                .or_else(|| tail.strip_prefix("\\X"))?;
        } else if separated && index > 0 {
            tail = tail.strip_prefix(':')?;
        }
        let (pair, rest) = tail.split_at_checked(2)?;
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(pair, 16).ok()?;
        tail = rest;
    }
    tail.is_empty().then_some(bytes)
}

fn value(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    match raw.chars().next()? {
        q @ ('\'' | '"') => {
            let (inner, end) = raw[1..].rsplit_once(q)?;
            (end.trim().is_empty() || end.trim_start().starts_with('#')).then_some(inner)
        }
        _ => Some(raw),
    }
}

impl<'a> Config<'a> {
    pub fn parse(text: &'a str, mode: Mode) -> Result<Self, String> {
        let mut fields = std::collections::BTreeMap::new();
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let err = || format!("Invalid config syntax on line {}", i + 1);
            let (key, raw) = line.split_once('=').ok_or_else(err)?;
            if key.trim().is_empty() || line.contains('\0') {
                return Err(err());
            }
            fields.insert(key.trim(), (value(raw).ok_or_else(err)?, i + 1));
        }
        // Resolve profiles first so manual overrides work in either order.
        macro_rules! field {
            ($key:literal, $parse:expr, $default:expr) => {
                match fields.remove($key) {
                    Some((s, n)) => {
                        ($parse)(s).ok_or_else(|| format!("Invalid {} on line {n}", $key))?
                    }
                    None => $default,
                }
            };
            ($key:literal, $parse:expr) => {
                field!($key, $parse, return Err(concat!("Missing ", $key).into()))
            };
        }
        let dhcp = mode == Mode::Dhcp;
        let profile = field!("profile", Some, "");
        let (auth, jlu) = match profile {
            "jlu-modern" => (0x6a, true),
            "jlu-legacy" => (0x68, true),
            "generic" | "" => (0x2c, false),
            _ => return Err("Invalid profile".into()),
        };
        let address = |s: &str| s.parse::<Ipv4Addr>().ok();
        let octets = |s: &str| address(s).map(|ip| ip.octets());
        if dhcp {
            for key in ["username", "password", "host_ip", "mac"] {
                if !fields.contains_key(key) {
                    return Err(format!("Missing {key}"));
                }
            }
        }
        let user = field!("username", Some, "");
        let password = field!("password", Some, "").as_bytes();
        let ror = field!("ror_version", boolean, jlu);
        let jlu = field!("jlu_mode", boolean, jlu);
        if user.len() > 35 || (dhcp && user.is_empty()) {
            return Err("username must be 1..35 bytes".into());
        }
        let max_password = if ror || jlu { 16 } else { 19 };
        if password.len() > max_password || (dhcp && password.is_empty()) {
            return Err(format!(
                "password must be 1..{max_password} bytes for this template"
            ));
        }
        let host = field!("host_name", Some, "").as_bytes();
        let os = field!("host_os", Some, "").as_bytes();
        if host.len() > 32 || os.len() > 128 {
            return Err("host_name exceeds 32 bytes or host_os exceeds 128 bytes".into());
        }
        if dhcp
            && profile.is_empty()
            && !(fields.contains_key("AUTH_VERSION") && fields.contains_key("KEEP_ALIVE_VERSION"))
        {
            return Err("Set profile or both AUTH_VERSION and KEEP_ALIVE_VERSION".into());
        }
        // Validate legacy keys which have no corresponding field on the wire.
        field!("SECONDARY_DNS", octets, [0; 4]);
        field!("keep_alive2_flag", hex::<1>, [0]);
        let cfg = Self {
            user,
            password,
            ror,
            jlu,
            host,
            os,
            server: field!("server", address),
            bind: field!("bind_ip", address, Ipv4Addr::UNSPECIFIED),
            log: match fields.remove("log") {
                Some(("", n)) => return Err(format!("Invalid log on line {n}")),
                Some((path, _)) => Some(Path::new(path)),
                None => None,
            },
            eternal: field!("eternal", boolean, false),
            host_ip: field!("host_ip", octets, [0; 4]),
            mac: field!("mac", hex, [0; 6]),
            dns: field!("PRIMARY_DNS", octets, [0; 4]),
            dhcp_server: field!("dhcp_server", octets, [0; 4]),
            control: field!("CONTROLCHECKSTATUS", hex::<1>, [0])[0],
            adapters: field!("ADAPTERNUM", hex::<1>, [0])[0],
            ipdog: field!("IPDOG", hex::<1>, [0])[0],
            auth: field!("AUTH_VERSION", hex, [auth, 0]),
            keep: field!("KEEP_ALIVE_VERSION", hex, [0xdc, 2]),
            modified: field!("keepalive1_mod", boolean, false),
            delay: field!(
                "startup_delay_seconds",
                |s: &str| s
                    .parse::<u64>()
                    .ok()
                    .filter(|&v| v <= 1800 && s.as_bytes()[0].is_ascii_digit()),
                if profile.starts_with("jlu-") { 60 } else { 0 }
            ),
            pppoe_flag: field!("pppoe_flag", hex::<1>, [0])[0],
        };
        if let Some((_, (_, n))) = fields.first_key_value() {
            return Err(format!("Unknown key on line {n}"));
        }
        Ok(cfg)
    }
}
