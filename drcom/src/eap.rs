//! Optional wired 802.1X. The kernel handles the Ethernet header and filters
//! packets by interface and EtherType. No promiscuous socket or detached daemon.
use crate::{
    config::Config,
    packet::digest,
    runtime::{stopping, Log},
};
use std::{
    ffi::CString,
    fs,
    io::{self, ErrorKind},
    mem::size_of_val,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

type Mac = [u8; 6];
const PAE: u16 = 0x888e_u16.to_be();
const GROUP: Mac = [1, 0x80, 0xc2, 0, 0, 3];
const LOGOFF: &[u8] = &[1, 2, 0, 0];

struct Wire(OwnedFd, libc::sockaddr_ll);

impl Wire {
    fn open(name: &str) -> io::Result<Self> {
        let name = CString::new(name)?;
        // SAFETY: name is NUL-terminated, and the address is a plain C struct.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        if index == 0 {
            return Err(io::Error::last_os_error());
        }
        let addr = libc::sockaddr_ll {
            sll_family: libc::AF_PACKET as _,
            sll_protocol: PAE,
            sll_ifindex: index as i32,
            sll_hatype: 0,
            sll_pkttype: 0,
            sll_halen: 6,
            sll_addr: [0; 8],
        };
        // SAFETY: acquire a new descriptor and transfer ownership exactly once.
        let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: sockaddr_ll and its size describe the same initialized value.
        if unsafe { libc::bind(fd, (&raw const addr).cast(), size_of_val(&addr) as _) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(socket, addr))
    }

    fn send(&self, mac: Mac, packet: &[u8]) -> io::Result<()> {
        let mut dest = self.1;
        dest.sll_addr[..6].copy_from_slice(&mac);
        // SAFETY: both borrowed buffers remain valid for the synchronous call.
        let n = unsafe {
            libc::sendto(
                self.0.as_raw_fd(),
                packet.as_ptr().cast(),
                packet.len(),
                0,
                (&raw const dest).cast(),
                size_of_val(&dest) as _,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn recv(&self, buf: &mut [u8]) -> io::Result<Option<(Mac, usize)>> {
        let mut src = self.1;
        let mut len = size_of_val(&src) as libc::socklen_t;
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, recvfrom writes at most buf.len() bytes and len address bytes.
        let n = unsafe {
            match libc::poll(&mut poll, 1, 500) {
                0 => return Ok(None),
                -1 => return Err(io::Error::last_os_error()),
                _ => libc::recvfrom(
                    poll.fd,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                    (&raw mut src).cast(),
                    &mut len,
                ),
            }
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if src.sll_halen != 6 || src.sll_pkttype != libc::PACKET_HOST {
            return Ok(None);
        }
        Ok(Some((src.sll_addr[..6].try_into().unwrap(), n as usize)))
    }
}

enum Request<'a> {
    Identity(u8),
    Challenge(u8, &'a [u8]),
    Success(u8),
    Rejected(u8),
}

fn parse(packet: &[u8]) -> Option<Request<'_>> {
    let [_, 0, hi, lo, code, id, a, b, ..] = *packet else {
        return None;
    };
    let len = u16::from_be_bytes([hi, lo]) as usize;
    if [hi, lo] != [a, b] {
        return None;
    }
    let body = packet.get(8..4 + len)?;
    match (code, body) {
        (1, [1, ..]) => Some(Request::Identity(id)),
        (1, [4, n, data @ ..]) if *n > 0 => Some(Request::Challenge(id, data.get(..*n as usize)?)),
        (3, []) => Some(Request::Success(id)),
        (4, []) => Some(Request::Rejected(id)),
        _ => None,
    }
}

fn response(id: u8, user: &[u8], proof: Option<[u8; 16]>) -> Vec<u8> {
    let mut packet = vec![1, 0, 0, 0, 2, id, 0, 0, 1];
    if let Some(hash) = proof {
        packet[8] = 4;
        packet.push(16);
        packet.extend_from_slice(&hash);
    }
    packet.extend_from_slice(user);
    let len = (packet.len() - 4) as u8;
    packet[3] = len;
    packet[7] = len;
    packet
}

fn login(wire: &Wire, cfg: &Config) -> io::Result<Mac> {
    let mut buf = [0; 1518];
    let mut peer = GROUP;
    let mut outgoing = vec![1, 1, 0, 0];
    let mut sent_id = None;
    let mut proof_id = None;
    // Bound both retransmissions and repeated requests.
    for _ in 0..3 {
        wire.send(peer, &outgoing)?;
        let until = Instant::now() + Duration::from_secs(3);
        while !stopping() && Instant::now() < until {
            let Some((src, n)) = wire.recv(&mut buf)? else {
                continue;
            };
            if peer != GROUP && peer != src {
                continue;
            }
            let (id, proof) = match parse(&buf[..n]) {
                Some(Request::Identity(id)) => (id, None),
                Some(Request::Challenge(id, challenge)) if sent_id.is_some() => {
                    (id, Some(digest(&[&[id], cfg.password, challenge])))
                }
                Some(Request::Success(id)) if proof_id == Some(id) => return Ok(peer),
                Some(Request::Rejected(id)) if sent_id == Some(id) => {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "802.1X authentication rejected",
                    ))
                }
                _ => continue,
            };
            peer = src;
            sent_id = Some(id);
            proof_id = proof.map(|_| id);
            outgoing = response(id, cfg.user.as_bytes(), proof);
            wire.send(peer, &outgoing)?;
        }
        if stopping() {
            return Err(ErrorKind::Interrupted.into());
        }
    }
    Err(ErrorKind::TimedOut.into())
}

pub struct Link {
    done: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

pub fn authenticate(cfg: &Config, interface: Option<&str>, log: &Log) -> io::Result<Link> {
    let mut names = Vec::new();
    if let Some(name) = interface {
        names.push(name.to_owned());
    } else {
        for entry in fs::read_dir("/sys/class/net")? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !path.join("wireless").exists()
                && !path.join("bridge").exists()
                && fs::read_to_string(path.join("type")).is_ok_and(|s| s.trim() == "1")
                && fs::read_to_string(path.join("carrier")).is_ok_and(|s| s.trim() == "1")
            {
                names.push(name);
            }
        }
        names.sort_by_key(|n| !n.starts_with("wan"));
    }
    for name in names {
        let wire = Wire::open(&name)?;
        let peer = match login(&wire, cfg) {
            Ok(peer) => peer,
            Err(e) if e.kind() == ErrorKind::TimedOut => continue,
            Err(e) => return Err(e),
        };
        log.event(format_args!("802.1X authenticated on {name}"));
        let user = cfg.user.to_owned();
        let done = Arc::new(AtomicBool::new(false));
        let exit = done.clone();
        let worker = thread::Builder::new().name("eap".into()).spawn(move || {
            let mut buf = [0; 1518];
            while !exit.load(Ordering::Relaxed) {
                match wire.recv(&mut buf) {
                    Ok(Some((src, n))) if src == peer => {
                        if let Some(Request::Identity(id)) = parse(&buf[..n]) {
                            let _ = wire.send(peer, &response(id, user.as_bytes(), None));
                        }
                    }
                    Ok(_) => (),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = wire.send(peer, LOGOFF);
        })?;
        return Ok(Link {
            done,
            worker: Some(worker),
        });
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "Not server in range for 802.1X",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eap_lengths_and_truncation() {
        let challenge = [1, 0, 0, 10, 1, 6, 0, 10, 4, 4, 1, 2, 3, 4];
        for n in 0..challenge.len() {
            assert!(parse(&challenge[..n]).is_none());
        }
        assert!(matches!(
            parse(&challenge),
            Some(Request::Challenge(6, [1, 2, 3, 4]))
        ));
        assert_eq!(
            response(6, b"user", None),
            [1, 0, 0, 9, 2, 6, 0, 9, 1, 117, 115, 101, 114]
        );
        let proof = response(6, b"user", Some([9; 16]));
        assert_eq!(&proof[..10], &[1, 0, 0, 26, 2, 6, 0, 26, 4, 16]);
        assert_eq!(proof.len(), 30);
        assert!(matches!(
            parse(&[1, 0, 0, 4, 3, 6, 0, 4]),
            Some(Request::Success(6))
        ));
    }
}
