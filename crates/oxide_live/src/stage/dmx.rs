//! DMX over the network: Art-Net (ArtDmx) and sACN (E1.31) in and out.
//!
//! Universes are numbered as in sACN and in most consoles: the first one is
//! **1**. Art-Net counts from 0, so Art-Net universe 0 is universe 1 here
//! (QLC+ shows it as "Universe 1" too).
//!
//! - **Input**: two non-blocking UDP sockets (Art-Net on 6454, sACN on 5568),
//!   read once a frame in `PreUpdate`. By default they listen on
//!   `127.0.0.1` only (a console on this computer, like QLC+ with a unicast
//!   output to 127.0.0.1); with `lan` they listen on every interface, and
//!   sACN also joins the multicast groups of the universes the fixtures use.
//!   The last packet of a universe wins.
//! - **Output**: what the fixtures do (their console input, the patches and
//!   their own settings, merged) is written into output universes every
//!   frame. Those universes are always in the DMX monitor; they leave the
//!   game only when an output is chosen (`art_net` or `sacn`), at most 44
//!   times a second and at least once a second. Packets the game sends to
//!   itself are not read back.
//!
//! The codecs ([`parse_packet`], [`art_dmx`], [`sacn_data`]) have no Bevy.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use oxide_platform::time::Instant;

use bevy::prelude::*;
use oxide_protocol::stage::{DmxOutput, DmxPorts, UniverseValues};

pub const ARTNET_PORT: u16 = 6454;
pub const SACN_PORT: u16 = 5568;
/// Channels in a universe.
pub const CHANNELS: usize = 512;
/// A universe received less than this long ago is "live": fixtures that
/// follow the console take their values from it.
pub const INPUT_TIMEOUT: f32 = 3.0;
/// Output rate limit (DMX refreshes at most ~44 times a second).
const OUTPUT_INTERVAL: f32 = 1.0 / 44.0;
/// Art-Net wants at least one packet every 4 s; sACN every 2.5 s.
const KEEPALIVE: f32 = 1.0;

/// A DMX packet received from the network.
#[derive(Clone, Debug, PartialEq)]
pub struct DmxPacket {
    pub protocol: &'static str,
    /// 1-based.
    pub universe: u16,
    /// Up to 512 values, from channel 1.
    pub data: Vec<u8>,
}

const ARTNET_ID: &[u8; 8] = b"Art-Net\0";
const ACN_ID: &[u8; 12] = b"ASC-E1.17\0\0\0";

/// Reads an ArtDmx or an E1.31 data packet. Anything else (ArtPoll, sync,
/// discovery, terminated streams, non-zero start codes) is `None`.
pub fn parse_packet(bytes: &[u8]) -> Option<DmxPacket> {
    if bytes.len() >= 18 && &bytes[..8] == ARTNET_ID {
        let opcode = u16::from_le_bytes([bytes[8], bytes[9]]);
        if opcode != 0x5000 {
            return None;
        }
        let port_address = u16::from(bytes[14]) | (u16::from(bytes[15] & 0x7f) << 8);
        let length = usize::from(u16::from_be_bytes([bytes[16], bytes[17]])).min(CHANNELS);
        let data = bytes.get(18..18 + length)?.to_vec();
        return Some(DmxPacket { protocol: "artnet", universe: port_address + 1, data });
    }
    if bytes.len() >= 126 && &bytes[4..16] == ACN_ID {
        let root_vector = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let framing_vector = u32::from_be_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
        if root_vector != 0x0000_0004 || framing_vector != 0x0000_0002 || bytes[117] != 0x02 {
            return None;
        }
        // Stream terminated, or preview data meant for visualisers only.
        let options = bytes[112];
        if options & 0x40 != 0 {
            return None;
        }
        let universe = u16::from_be_bytes([bytes[113], bytes[114]]);
        let count = usize::from(u16::from_be_bytes([bytes[123], bytes[124]]));
        if count == 0 || bytes[125] != 0 || universe == 0 {
            return None;
        }
        let length = (count - 1).min(CHANNELS);
        let data = bytes.get(126..126 + length)?.to_vec();
        return Some(DmxPacket { protocol: "sacn", universe, data });
    }
    None
}

/// An ArtDmx packet for a 1-based universe.
pub fn art_dmx(universe: u16, sequence: u8, data: &[u8]) -> Vec<u8> {
    let port_address = universe.saturating_sub(1) & 0x7fff;
    // The length must be even, 2..512.
    let length = data.len().clamp(2, CHANNELS).next_multiple_of(2);
    let mut packet = Vec::with_capacity(18 + length);
    packet.extend_from_slice(ARTNET_ID);
    packet.extend_from_slice(&0x5000u16.to_le_bytes());
    packet.extend_from_slice(&[0, 14, sequence, 0, (port_address & 0xff) as u8, (port_address >> 8) as u8]);
    packet.extend_from_slice(&(length as u16).to_be_bytes());
    packet.extend_from_slice(&data[..data.len().min(length)]);
    packet.resize(18 + length, 0);
    packet
}

/// An E1.31 data packet for a universe, from the source `cid`.
pub fn sacn_data(universe: u16, sequence: u8, data: &[u8], cid: [u8; 16], source_name: &str) -> Vec<u8> {
    let length = data.len().min(CHANNELS);
    let total = 126 + length;
    let flags = |pdu: usize| (0x7000u16 | (pdu as u16 & 0x0fff)).to_be_bytes();
    let mut packet = Vec::with_capacity(total);
    packet.extend_from_slice(&0x0010u16.to_be_bytes());
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(ACN_ID);
    packet.extend_from_slice(&flags(total - 16));
    packet.extend_from_slice(&4u32.to_be_bytes());
    packet.extend_from_slice(&cid);
    // Framing layer.
    packet.extend_from_slice(&flags(total - 38));
    packet.extend_from_slice(&2u32.to_be_bytes());
    let mut name = [0u8; 64];
    for (slot, byte) in name.iter_mut().take(63).zip(source_name.bytes()) {
        *slot = byte;
    }
    packet.extend_from_slice(&name);
    packet.push(100); // priority
    packet.extend_from_slice(&0u16.to_be_bytes()); // sync address
    packet.push(sequence);
    packet.push(0); // options
    packet.extend_from_slice(&universe.to_be_bytes());
    // DMP layer.
    packet.extend_from_slice(&flags(total - 115));
    packet.push(0x02);
    packet.push(0xa1);
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&((length + 1) as u16).to_be_bytes());
    packet.push(0); // start code
    packet.extend_from_slice(&data[..length]);
    packet
}

/// The multicast group of an sACN universe.
pub fn sacn_group(universe: u16) -> Ipv4Addr {
    Ipv4Addr::new(239, 255, (universe >> 8) as u8, (universe & 0xff) as u8)
}

/// A universe with its 512 values.
#[derive(Clone, Debug)]
pub struct Universe {
    pub channels: [u8; CHANNELS],
    pub updated: Instant,
    pub source: String,
}

impl Universe {
    fn new(source: impl Into<String>) -> Self {
        Self { channels: [0; CHANNELS], updated: Instant::now(), source: source.into() }
    }

    pub fn age(&self) -> f32 {
        self.updated.elapsed().as_secs_f32()
    }

    /// Channel `n`, 1-based (0 outside the universe).
    pub fn get(&self, channel: usize) -> u8 {
        channel.checked_sub(1).and_then(|i| self.channels.get(i)).copied().unwrap_or(0)
    }
}

/// The DMX ports, the universes received and the ones the fixtures send.
#[derive(Resource)]
pub struct Dmx {
    pub inputs: BTreeMap<u16, Universe>,
    pub outputs: BTreeMap<u16, Universe>,
    artnet: Option<UdpSocket>,
    sacn: Option<UdpSocket>,
    sender: Option<UdpSocket>,
    joined: Vec<u16>,
    pub lan: bool,
    pub output: DmxOutput,
    pub output_address: String,
    pub packets_in: u64,
    pub packets_out: u64,
    pub error: Option<String>,
    sequence: u8,
    last_sent: BTreeMap<u16, (Instant, [u8; CHANNELS])>,
    cid: [u8; 16],
    /// The fixture patch for the monitor: `(universe, first, last, name)`.
    pub patch: Vec<(u16, u16, u16, String)>,
    started: bool,
}

impl Default for Dmx {
    fn default() -> Self {
        let nanos = oxide_platform::time::SystemTime::now().duration_since(oxide_platform::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let cid = (nanos ^ (u128::from(std::process::id()) << 64)).to_be_bytes();
        Self {
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            artnet: None,
            sacn: None,
            sender: None,
            joined: Vec::new(),
            lan: false,
            output: DmxOutput::Off,
            output_address: "127.0.0.1".into(),
            packets_in: 0,
            packets_out: 0,
            error: None,
            sequence: 0,
            last_sent: BTreeMap::new(),
            cid,
            patch: Vec::new(),
            started: false,
        }
    }
}

fn bind(port: u16, lan: bool) -> Result<UdpSocket, String> {
    let ip = if lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
    let socket = UdpSocket::bind((ip, port)).map_err(|err| format!("UDP port {port}: {err}"))?;
    socket.set_nonblocking(true).map_err(|err| err.to_string())?;
    Ok(socket)
}

impl Dmx {
    /// Opens (or closes, with port 0) the Art-Net input.
    pub fn listen_artnet(&mut self, port: u16) -> Result<(), String> {
        self.artnet = None;
        if port == 0 {
            return Ok(());
        }
        self.artnet = Some(bind(port, self.lan)?);
        Ok(())
    }

    /// Opens (or closes, with port 0) the sACN input.
    pub fn listen_sacn(&mut self, port: u16) -> Result<(), String> {
        self.sacn = None;
        self.joined.clear();
        if port == 0 {
            return Ok(());
        }
        self.sacn = Some(bind(port, self.lan)?);
        Ok(())
    }

    pub fn artnet_port(&self) -> Option<u16> {
        self.artnet.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }

    pub fn sacn_port(&self) -> Option<u16> {
        self.sacn.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }

    /// The universe `n` from a console, if it arrived recently.
    pub fn live_input(&self, universe: u16) -> Option<&Universe> {
        self.inputs.get(&universe).filter(|u| u.age() < INPUT_TIMEOUT)
    }

    /// Values received (or injected) for a universe, from channel `start`.
    pub fn receive(&mut self, universe: u16, start: usize, values: &[u8], source: &str) {
        if universe == 0 {
            return;
        }
        let entry = self.inputs.entry(universe).or_insert_with(|| Universe::new(source));
        for (i, value) in values.iter().enumerate() {
            if let Some(slot) = entry.channels.get_mut(start.saturating_sub(1) + i) {
                *slot = *value;
            }
        }
        entry.updated = Instant::now();
        entry.source = source.to_owned();
        self.packets_in += 1;
    }

    /// Reads every packet waiting on the input sockets.
    pub fn pump(&mut self) {
        let own = self.sender.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port());
        let mut buffer = [0u8; 1024];
        let mut packets = Vec::new();
        for socket in [&self.artnet, &self.sacn].into_iter().flatten() {
            // A bounded loop: a flood of packets cannot stall the frame.
            for _ in 0..512 {
                match socket.recv_from(&mut buffer) {
                    Ok((size, from)) => {
                        if own.is_some_and(|port| from.port() == port && from.ip().is_loopback()) {
                            continue;
                        }
                        if let Some(packet) = parse_packet(&buffer[..size]) {
                            packets.push((packet, from));
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    // Windows reports ICMP "port unreachable" on UDP sockets: not ours to fix.
                    Err(_) => break,
                }
            }
        }
        for (packet, from) in packets {
            let source = format!("{} {}", packet.protocol, from.ip());
            self.receive(packet.universe, 1, &packet.data, &source);
        }
    }

    /// sACN on the network comes by multicast: join the groups of the
    /// universes the fixtures use.
    pub fn join_universes(&mut self, universes: &[u16]) {
        let Some(socket) = &self.sacn else { return };
        if !self.lan {
            return;
        }
        for &universe in universes {
            if universe == 0 || self.joined.contains(&universe) {
                continue;
            }
            if socket.join_multicast_v4(&sacn_group(universe), &Ipv4Addr::UNSPECIFIED).is_ok() {
                self.joined.push(universe);
            }
        }
    }

    /// Sends the output universes that changed (or need a keepalive).
    pub fn send(&mut self) {
        if self.output == DmxOutput::Off || self.outputs.is_empty() {
            return;
        }
        if self.sender.is_none() {
            match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
                Ok(socket) => {
                    let _ = socket.set_broadcast(true);
                    let _ = socket.set_nonblocking(true);
                    self.sender = Some(socket);
                }
                Err(err) => {
                    self.error = Some(format!("DMX output: {err}"));
                    return;
                }
            }
        }
        let address = self.output_address.trim().to_owned();
        let multicast = address.is_empty() || address.eq_ignore_ascii_case("multicast");
        let ip: Option<Ipv4Addr> = if multicast { None } else { address.parse().ok() };
        if !multicast && ip.is_none() {
            self.error = Some(format!("DMX output: {address:?} is not an IPv4 address"));
            return;
        }
        let mut sent = 0;
        let mut error = None;
        for (universe, values) in &self.outputs {
            let due = match self.last_sent.get(universe) {
                Some((at, last)) => {
                    let age = at.elapsed().as_secs_f32();
                    age >= KEEPALIVE || (age >= OUTPUT_INTERVAL && last != &values.channels)
                }
                None => true,
            };
            if !due {
                continue;
            }
            self.sequence = self.sequence.wrapping_add(1).max(1);
            let (packet, target) = match self.output {
                DmxOutput::ArtNet => (art_dmx(*universe, self.sequence, &values.channels), SocketAddr::from((ip.unwrap_or(Ipv4Addr::BROADCAST), ARTNET_PORT))),
                DmxOutput::Sacn => (
                    sacn_data(*universe, self.sequence, &values.channels, self.cid, "OxideEngine"),
                    SocketAddr::from((ip.unwrap_or_else(|| sacn_group(*universe)), SACN_PORT)),
                ),
                DmxOutput::Off => unreachable!(),
            };
            match self.sender.as_ref().expect("bound above").send_to(&packet, target) {
                Ok(_) => sent += 1,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => error = Some(format!("DMX output to {target}: {err}")),
            }
            self.last_sent.insert(*universe, (Instant::now(), values.channels));
        }
        self.packets_out += sent;
        if error.is_some() {
            self.error = error;
        }
    }

    pub fn ports(&self) -> DmxPorts {
        DmxPorts {
            artnet_port: self.artnet_port(),
            sacn_port: self.sacn_port(),
            lan: self.lan,
            output: self.output,
            output_address: self.output_address.clone(),
            receiving: self.inputs.iter().filter(|(_, u)| u.age() < INPUT_TIMEOUT).map(|(n, _)| *n).collect(),
            sending: if self.output == DmxOutput::Off { Vec::new() } else { self.outputs.keys().copied().collect() },
            packets_in: self.packets_in,
            packets_out: self.packets_out,
            error: self.error.clone(),
        }
    }

    pub fn monitor(&self, only: Option<u16>) -> Vec<UniverseValues> {
        let rows = |direction: &str, universes: &BTreeMap<u16, Universe>| -> Vec<UniverseValues> {
            universes
                .iter()
                .filter(|(n, _)| only.is_none_or(|only| only == **n))
                .map(|(n, u)| UniverseValues { universe: *n, direction: direction.into(), channels: u.channels.to_vec(), age: u.age(), source: u.source.clone() })
                .collect()
        };
        let mut out = rows("input", &self.inputs);
        out.extend(rows("output", &self.outputs));
        out
    }

    /// Writes into an output universe (channel 1-based).
    pub fn write_output(&mut self, universe: u16, channel: usize, value: u8) {
        if universe == 0 || channel == 0 || channel > CHANNELS {
            return;
        }
        let entry = self.outputs.entry(universe).or_insert_with(|| Universe::new("fixtures"));
        if entry.channels[channel - 1] != value {
            entry.channels[channel - 1] = value;
            entry.updated = Instant::now();
        }
    }
}

/// `PreUpdate`: opens the inputs the first time (from the cvars) and reads
/// the packets that arrived.
pub fn pump_dmx(mut dmx: ResMut<Dmx>, settings: Option<Res<super::StageSettings>>) {
    if !dmx.started {
        dmx.started = true;
        let settings = settings.map(|s| s.clone()).unwrap_or_default();
        dmx.lan = settings.dmx_lan;
        dmx.output = match settings.dmx_output.trim().to_ascii_lowercase().as_str() {
            "artnet" | "art_net" | "art-net" => DmxOutput::ArtNet,
            "sacn" | "e131" | "e1.31" => DmxOutput::Sacn,
            _ => DmxOutput::Off,
        };
        if !settings.dmx_output_address.trim().is_empty() {
            dmx.output_address = settings.dmx_output_address.clone();
        }
        let mut errors = Vec::new();
        if let Err(err) = dmx.listen_artnet(settings.artnet_port) {
            errors.push(format!("Art-Net input: {err}"));
        }
        if let Err(err) = dmx.listen_sacn(settings.sacn_port) {
            errors.push(format!("sACN input: {err}"));
        }
        if !errors.is_empty() {
            let text = errors.join("; ");
            warn!("{text}");
            dmx.error = Some(text);
        }
    }
    dmx.pump();
}

/// `PostUpdate`: sends the output universes.
pub fn send_dmx(mut dmx: ResMut<Dmx>) {
    dmx.send();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_dmx_round_trip() {
        let packet = art_dmx(3, 7, &[255, 128, 1]);
        assert_eq!(packet.len(), 18 + 4, "length padded to an even count");
        let parsed = parse_packet(&packet).unwrap();
        assert_eq!(parsed.universe, 3);
        assert_eq!(parsed.protocol, "artnet");
        assert_eq!(&parsed.data[..3], &[255, 128, 1]);
        // Art-Net universe 0 is universe 1.
        assert_eq!(packet[14], 2);
    }

    #[test]
    fn sacn_round_trip() {
        let data: Vec<u8> = (0..512).map(|i| (i % 256) as u8).collect();
        let packet = sacn_data(42, 1, &data, [7; 16], "test");
        assert_eq!(packet.len(), 638);
        let parsed = parse_packet(&packet).unwrap();
        assert_eq!(parsed.universe, 42);
        assert_eq!(parsed.data, data);
        assert_eq!(sacn_group(258), Ipv4Addr::new(239, 255, 1, 2));
        // Flags and length of the root layer: 0x7000 | (638 - 16).
        assert_eq!(u16::from_be_bytes([packet[16], packet[17]]), 0x7000 | 622);
    }

    #[test]
    fn other_packets_are_ignored() {
        let mut poll = b"Art-Net\0".to_vec();
        poll.extend_from_slice(&[0x00, 0x20, 0, 14, 0, 0]);
        assert_eq!(parse_packet(&poll), None);
        assert_eq!(parse_packet(b"hello"), None);
        let mut terminated = sacn_data(1, 1, &[1, 2, 3], [0; 16], "x");
        terminated[112] = 0x40;
        assert_eq!(parse_packet(&terminated), None);
    }

    #[test]
    fn loopback_input_and_output() {
        // Art-Net from a "console" socket to the input, on a free port.
        let mut dmx = Dmx::default();
        let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        dmx.listen_artnet(port).unwrap();
        let console = UdpSocket::bind("127.0.0.1:0").unwrap();
        console.send_to(&art_dmx(2, 1, &[10, 20, 30, 40]), ("127.0.0.1", port)).unwrap();
        for _ in 0..50 {
            dmx.pump();
            if dmx.inputs.contains_key(&2) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let universe = dmx.live_input(2).expect("received");
        assert_eq!(universe.get(1), 10);
        assert_eq!(universe.get(4), 40);
        assert!(universe.source.starts_with("artnet 127.0.0.1"));
    }
}
