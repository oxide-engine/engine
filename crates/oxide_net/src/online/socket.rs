//! The sockets of a match, and a network that is as bad as one wants it to be.

use bevy::prelude::*;
use bevy_replicon_renet2::netcode::{ClientSocket, NativeSocket, NetcodeTransportError, ServerSocket};
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::browse::Inbox;

/// Makes the network of this program slower and worse than it is, to see how a game plays
/// far from the server. It counts for what this program sends and for what it receives:
/// `delay_ms` is there and back, as the delay that players know.
#[derive(Resource, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct SlowNetwork {
    /// There and back (ms).
    pub delay_ms: f32,
    /// How much each packet is late, at most, on top of the delay (ms).
    pub jitter_ms: f32,
    /// Packets that never arrive, in percent.
    pub lost_percent: f32,
}

impl SlowNetwork {
    fn is_off(&self) -> bool {
        self.delay_ms <= 0.0 && self.jitter_ms <= 0.0 && self.lost_percent <= 0.0
    }
}

/// The settings as the socket reads them, and what time it is for the program: tests make
/// time pass by hand.
#[derive(Clone, Default, Debug)]
pub(crate) struct SharedSlowness(Arc<Mutex<(SlowNetwork, Duration)>>);

impl SharedSlowness {
    pub(crate) fn set(&self, slow: SlowNetwork, now: Duration) {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = (slow, now);
    }

    fn get(&self) -> (SlowNetwork, Duration) {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Packet {
    due: Duration,
    address: SocketAddr,
    bytes: Vec<u8>,
}

/// A UDP socket behind a [`SlowNetwork`].
pub(crate) struct Socket {
    inner: NativeSocket,
    slow: SharedSlowness,
    random: u64,
    outgoing: VecDeque<Packet>,
    incoming: VecDeque<Packet>,
    /// Where the questions of who looks for a match go.
    inbox: Option<Inbox>,
}

impl std::fmt::Debug for Socket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket").field("inner", &self.inner).finish()
    }
}

impl Socket {
    pub(crate) fn new(socket: std::net::UdpSocket, slow: SharedSlowness) -> Result<Self, String> {
        ignore_closed_ports(&socket);
        let inner = NativeSocket::new(socket).map_err(|err| err.to_string())?;
        // Each socket loses other packets: one that tries again is not lost again.
        static SOCKETS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let random = SOCKETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        Ok(Self { inner, slow, random, outgoing: VecDeque::new(), incoming: VecDeque::new(), inbox: None })
    }

    pub(crate) fn with_inbox(mut self, inbox: Inbox) -> Self {
        self.inbox = Some(inbox);
        self
    }

    /// The next packet of the match.
    fn next(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            let (length, from) = ServerSocket::try_recv(&mut self.inner, buffer)?;
            if !self.inbox.as_ref().is_some_and(|inbox| inbox.take(from, &buffer[..length])) {
                return Ok((length, from));
            }
        }
    }

    /// 0 to 1.
    fn random(&mut self) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        (self.random >> 40) as f32 / (1u64 << 24) as f32
    }

    /// When a packet arrives, if it does.
    fn delayed(&mut self, slow: SlowNetwork, now: Duration) -> Option<Duration> {
        if self.random() * 100.0 < slow.lost_percent {
            return None;
        }
        let late = slow.delay_ms.max(0.0) * 0.5 + self.random() * slow.jitter_ms.max(0.0);
        Some(now + Duration::from_secs_f32(late / 1000.0))
    }

    fn receive(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let (slow, now) = self.slow.get();
        if slow.is_off() && self.incoming.is_empty() {
            return self.next(buffer);
        }
        while let Ok((length, address)) = self.next(buffer) {
            if let Some(due) = self.delayed(slow, now) {
                self.incoming.push_back(Packet { due, address, bytes: buffer[..length].to_vec() });
            }
        }
        // With jitter the later one can come first, as on a real network.
        let Some(ready) = self.incoming.iter().position(|packet| packet.due <= now) else {
            return Err(io::ErrorKind::WouldBlock.into());
        };
        let packet = self.incoming.remove(ready).expect("it was just found");
        buffer[..packet.bytes.len()].copy_from_slice(&packet.bytes);
        Ok((packet.bytes.len(), packet.address))
    }

    fn dispatch(&mut self, address: SocketAddr, packet: &[u8]) -> Result<(), NetcodeTransportError> {
        let (slow, now) = self.slow.get();
        if slow.is_off() && self.outgoing.is_empty() {
            return ServerSocket::send(&mut self.inner, address, packet);
        }
        if let Some(due) = self.delayed(slow, now) {
            self.outgoing.push_back(Packet { due, address, bytes: packet.to_vec() });
        }
        self.flush();
        Ok(())
    }

    fn flush(&mut self) {
        let (_, now) = self.slow.get();
        let mut index = 0;
        while index < self.outgoing.len() {
            if self.outgoing[index].due <= now {
                let packet = self.outgoing.remove(index).expect("within the length");
                let _ = ServerSocket::send(&mut self.inner, packet.address, &packet.bytes);
            } else {
                index += 1;
            }
        }
    }
}

/// Windows tells a UDP socket that nobody listened to what it sent as an error of the
/// *next* thing it receives. A player whose game crashed would stop the server from
/// hearing the others for that frame, again and again until they time out.
#[cfg(windows)]
pub(crate) fn ignore_closed_ports(socket: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{SIO_UDP_CONNRESET, SOCKET, WSAIoctl};
    let off = 0u32;
    let mut returned = 0u32;
    // SAFETY: the socket is open, and the input is a BOOL that lives until the call returns.
    unsafe {
        WSAIoctl(SOCKET(socket.as_raw_socket() as usize), SIO_UDP_CONNRESET, Some((&raw const off).cast()), 4, None, 0, &mut returned, None, None);
    }
}

#[cfg(not(windows))]
pub(crate) fn ignore_closed_ports(_: &std::net::UdpSocket) {}

macro_rules! same_for_both {
    () => {
        fn is_encrypted(&self) -> bool {
            false
        }

        fn is_reliable(&self) -> bool {
            false
        }

        fn addr(&self) -> io::Result<SocketAddr> {
            ServerSocket::addr(&self.inner)
        }

        fn is_closed(&mut self) -> bool {
            false
        }

        fn close(&mut self) {}

        fn preupdate(&mut self) {
            self.flush();
        }

        fn try_recv(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
            self.receive(buffer)
        }

        fn postupdate(&mut self) {}

        fn send(&mut self, address: SocketAddr, packet: &[u8]) -> Result<(), NetcodeTransportError> {
            self.dispatch(address, packet)
        }
    };
}

impl ServerSocket for Socket {
    same_for_both!();

    fn connection_denied(&mut self, _: SocketAddr) {}

    fn connection_accepted(&mut self, _: u64, _: SocketAddr) {}

    fn disconnect(&mut self, _: SocketAddr) {}
}

impl ClientSocket for Socket {
    same_for_both!();
}
