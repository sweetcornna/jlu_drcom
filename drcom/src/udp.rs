use crate::runtime::{stopping, Log};
use std::{
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct Policy {
    pub attempts: u8,
    pub timeout: Duration,
    pub shutdown: bool,
}

pub const ONCE: Policy = Policy {
    attempts: 1,
    timeout: Duration::from_secs(3),
    shutdown: false,
};
pub const RETRY: Policy = Policy {
    attempts: 4,
    ..ONCE
};
// Leave room for an in-flight receive and both logout steps within procd's 10 s.
pub const LOGOUT: Policy = Policy {
    attempts: 2,
    timeout: Duration::from_millis(1250),
    shutdown: true,
};

pub struct Udp<'a> {
    pub socket: UdpSocket,
    pub peer: SocketAddr,
    pub log: &'a Log,
}

impl Udp<'_> {
    pub fn exchange<T>(
        &self,
        name: &str,
        request: &[u8],
        policy: Policy,
        parse: impl Fn(&[u8]) -> Option<T>,
    ) -> io::Result<T> {
        let mut buf = [0; 2048];
        let cancelled = || !policy.shutdown && stopping();
        let mut warned = false;
        for attempt in 0..policy.attempts {
            if cancelled() {
                break;
            }
            if attempt > 0 {
                self.log.event(format_args!(
                    "UDP response timeout. Resending packet ({attempt})."
                ));
            }
            self.socket.send_to(request, self.peer)?;
            self.log
                .trace(format_args!("[{name} sent] {} bytes", request.len()));
            if name == "Challenge" {
                self.log.event(format_args!("[Challenge sent]"));
            }
            // Unrelated datagrams must never reset the deadline or redirect the next send.
            let end = Instant::now() + policy.timeout;
            while !cancelled() {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                self.socket.set_read_timeout(Some(left))?;
                match self.socket.recv_from(&mut buf) {
                    Ok((n, from)) => {
                        if from == self.peer && n < buf.len() {
                            if let Some(reply) = parse(&buf[..n]) {
                                self.log.trace(format_args!("[{name} recv] {n} bytes"));
                                if name == "Challenge" {
                                    self.log.event(format_args!("[Challenge recv]"));
                                }
                                return Ok(reply);
                            }
                        }
                        if !warned {
                            self.log.event(format_args!("Ignoring unexpected UDP response while waiting for current packet."));
                            warned = true;
                        }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                        break
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        if cancelled() {
            Err(ErrorKind::Interrupted.into())
        } else {
            Err(io::Error::new(
                ErrorKind::TimedOut,
                format!("Failed to recv data ({name})"),
            ))
        }
    }
}
