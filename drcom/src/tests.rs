use crate::{
    config::{Config, Mode::*},
    packet::{self, Link, Login},
    runtime::Log,
    udp::{Policy, Udp, ONCE},
};
use sha1::{Digest, Sha1};
use std::{
    io::ErrorKind,
    net::UdpSocket,
    thread,
    time::{Duration, Instant},
};

const SAMPLE: &str = include_str!("../files/etc/drcom.conf");

#[test]
fn config_profiles_and_precedence() {
    let cfg = Config::parse(SAMPLE, Dhcp).unwrap();
    assert_eq!(cfg.mac, [0xb0, 0x25, 0xaa, 0x85, 0x10, 0x14]);
    assert!(cfg.modified && cfg.ror && cfg.jlu);
    assert_eq!((cfg.auth, cfg.keep, cfg.delay), ([0x6a, 0], [0xdc, 2], 60));
    let text = format!(
        "{SAMPLE}\n{}",
        r#"
        AUTH_VERSION = '\x2c\x00'
        KEEP_ALIVE_VERSION = 0xDB02
        jlu_mode = false
        ror_version = 0
        mac="DE:F3:75:89:E1:20"
        password=' p=a#ss ' # preserve spaces
        startup_delay_seconds=0
        bind_ip='255.0.128.1'
        eternal=1
        log='/tmp/example.log'
        profile=jlu-legacy
    "#
    );
    let cfg = Config::parse(&text, Dhcp).unwrap();
    assert_eq!(cfg.mac, [222, 243, 117, 137, 225, 32]);
    assert_eq!(cfg.password, b" p=a#ss ");
    assert_eq!(cfg.bind.octets(), [255, 0, 128, 1]);
    assert!(cfg.eternal && !cfg.ror && !cfg.jlu);
    assert_eq!((cfg.auth, cfg.keep, cfg.delay), ([44, 0], [219, 2], 0));
    assert_eq!(cfg.log.unwrap().to_str().unwrap(), "/tmp/example.log");
    let minimal =
        "username=a\npassword=b\nhost_ip=0.0.0.0\nserver=255.255.255.255\nmac=0x001122334455";
    for (profile, auth, delay) in [("jlu-legacy", 104, 60), ("generic", 44, 0)] {
        let text = format!("{minimal}\nprofile={profile}");
        let c = Config::parse(&text, Dhcp).unwrap();
        assert_eq!((c.auth, c.delay), ([auth, 0], delay));
    }
    assert!(Config::parse(minimal, Dhcp).is_err());
    assert!(Config::parse(
        &format!("{minimal}\nAUTH_VERSION=2c00\nKEEP_ALIVE_VERSION=dc02"),
        Dhcp
    )
    .is_ok());
    let p = Config::parse(
        "server='10.0.0.1'\npppoe_flag='\\x2a'\nkeep_alive2_flag=0x01",
        Pppoe,
    )
    .unwrap();
    assert_eq!(p.pppoe_flag, 42);
}

#[test]
fn rejects_invalid_values_without_echoing_secrets() {
    for line in [
        r"AUTH_VERSION='\x0a'",
        "profile=bogus",
        "jlu_mode=on",
        "username=",
        "username=123456789012345678901234567890123456",
        "host_ip=999.1.1.1",
        "server=1.2.3.4foo",
        "bind_ip=0.0.0",
        "password=12345678901234567",
        "password='secret",
        "password=a\0b",
        "mac=0xZZ001122334455",
        "ADAPTERNUM=G05",
        "startup_delay_seconds=-1",
        "startup_delay_seconds=1801",
        "other=secret",
        "bogus",
    ] {
        let text = format!("{SAMPLE}\n{line}");
        let err = Config::parse(&text, Dhcp)
            .err()
            .unwrap_or_else(|| panic!("accepted {line}"));
        assert!(!err.contains("secret"));
    }
    assert!(Config::parse("", Pppoe).is_err());
}

#[test]
fn login_matches_dogcom_wire_fixtures() {
    // Captured from bfc3b91 with the checksum scratch buffer corrected to 16 bytes.
    // Synthetic credentials. SHA-1 identifies the exact bytes of each reference frame.
    for (n, ror, jlu, size, expected) in [
        (
            8,
            false,
            false,
            330,
            "ed29af4b2b2f8146bf1da71fe0e08a07ef076c98",
        ),
        (
            8,
            true,
            false,
            338,
            "10d54d387d23f11a158d93bf25bee5d546494a8f",
        ),
        (
            9,
            true,
            false,
            340,
            "f6d33c3c7510048ec35bf4dbf128c802610476bf",
        ),
        (
            10,
            true,
            false,
            340,
            "29e15804877a28cf27eb7af0488ca6922bf8433b",
        ),
        (
            8,
            true,
            true,
            338,
            "e89fac642bc899ddc503beb98446046e18bcaeb9",
        ),
        (
            9,
            true,
            true,
            369,
            "c136fef8760ccc7fda61b548b578f56d47fce4ce",
        ),
        (
            15,
            true,
            true,
            376,
            "52a5ec37bbfcd7865c74684f35e2a3aa4b925694",
        ),
        (
            16,
            true,
            true,
            374,
            "4b800f3d8b3a21918127a9ff6f9f6e746731dbdb",
        ),
        (
            19,
            false,
            false,
            330,
            "a66c6215bfe5961d4fcd2a863e917d8a7b3efcb5",
        ),
    ] {
        let text = format!(
            "{SAMPLE}\npassword={}\nror_version={ror}\njlu_mode={jlu}",
            "a".repeat(n)
        );
        let cfg = Config::parse(&text, Dhcp).unwrap();
        let frame = Login::new(&cfg, [1, 2, 3, 4], jlu);
        assert_eq!(frame.bytes().len(), size);
        assert_eq!(
            format!("{:x}", Sha1::digest(frame.bytes())),
            expected,
            "len={n} jlu={jlu}"
        );
    }
}

#[test]
fn logout_and_keepalive_layout() {
    let c = Config::parse(SAMPLE, Dhcp).unwrap();
    let logout = packet::logout(&c, [1, 2, 3, 4], &[9; 16]);
    assert_eq!(&logout[..4], &[6, 1, 0, 33]);
    assert_eq!(&logout[20..33], b"your_username");
    assert_eq!(&logout[56..58], &[32, 5]);
    for i in 0..6 {
        assert_eq!(logout[58 + i], logout[4 + i] ^ c.mac[i]);
    }
    assert_eq!(&logout[64..], &[9; 16]);
    let pkt = packet::keepalive(8, c.keep, Some([1; 4]), Link::Dhcp(c.host_ip));
    assert_eq!(&pkt[..10], &[7, 8, 40, 0, 11, 3, 220, 2, 47, 18]);
    assert_eq!(&pkt[16..20], &[1; 4]);
    assert_eq!(&pkt[28..32], &c.host_ip);
    let normal = packet::heartbeat(&[2; 16], &[3; 16], [7, 8], None);
    assert_eq!(&normal[1..17], &[2; 16]);
    assert_eq!(
        &normal[20..38],
        &[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 7, 8]
    );
}

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    socket
}

#[test]
fn ignores_wrong_source_and_noise_without_resending() {
    let server = socket();
    let log = Log::new(None, false).unwrap();
    let client = Udp {
        socket: socket(),
        peer: server.local_addr().unwrap(),
        log: &log,
    };
    let worker = thread::spawn(move || {
        let (_, addr) = server.recv_from(&mut [0; 32]).unwrap();
        socket().send_to(&[7, 11], addr).unwrap();
        for _ in 0..12 {
            server.send_to(&[4], addr).unwrap();
        }
        server.send_to(&[7, 42], addr).unwrap();
        let (n, _) = server.recv_from(&mut [0; 32]).unwrap();
        assert_eq!(n, 2);
        server.send_to(&[7, 43], addr).unwrap();
    });
    for i in 1..=2 {
        let v = client
            .exchange("test", &vec![0; i], ONCE, |p| match p {
                [7, x] => Some(*x),
                _ => None,
            })
            .unwrap();
        assert_eq!(v, 41 + i as u8);
    }
    worker.join().unwrap();
}

#[test]
fn retry_reuses_request_and_has_absolute_deadline() {
    let server = socket();
    let log = Log::new(None, false).unwrap();
    let client = Udp {
        socket: socket(),
        peer: server.local_addr().unwrap(),
        log: &log,
    };
    let worker = thread::spawn(move || {
        let mut buf = [0; 32];
        let (_, addr) = server.recv_from(&mut buf).unwrap();
        for _ in 0..30 {
            server.send_to(&[1], addr).unwrap();
            thread::sleep(Duration::from_millis(8));
        }
        let (n, _) = server.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"probe");
    });
    let start = Instant::now();
    let policy = Policy {
        attempts: 2,
        timeout: Duration::from_millis(40),
        ..ONCE
    };
    let err = client
        .exchange("test", b"probe", policy, |_| None::<()>)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_millis(220));
    worker.join().unwrap();
}
