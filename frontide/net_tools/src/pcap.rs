use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// Shared PCAP recorder that synthesises Ethernet/IPv4/UDP headers around NSNM payloads.
#[derive(Clone)]
pub struct PcapRecorder {
    inner: Rc<RefCell<PcapWriter>>,
}

impl PcapRecorder {
    /// Creates a new recorder writing to `path`.
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let writer = PcapWriter::create(path)?;
        Ok(Self {
            inner: Rc::new(RefCell::new(writer)),
        })
    }

    /// Records a UDP payload travelling from `src` to `dst` at the supplied timestamp.
    pub fn record_udp(
        &self,
        src: SocketAddr,
        dst: SocketAddr,
        payload: &[u8],
        timestamp: SystemTime,
    ) -> io::Result<()> {
        self.inner
            .borrow_mut()
            .write_udp(src, dst, payload, timestamp)
    }
}

struct PcapWriter {
    file: File,
    start: SystemTime,
    ip_id: u16,
}

impl PcapWriter {
    fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut file = File::create(path)?;
        // Standard PCAP header (little endian, Ethernet link-layer).
        file.write_all(&0xa1b2c3d4u32.to_le_bytes())?;
        file.write_all(&0x0002u16.to_le_bytes())?;
        file.write_all(&0x0004u16.to_le_bytes())?;
        file.write_all(&0i32.to_le_bytes())?;
        file.write_all(&0u32.to_le_bytes())?;
        file.write_all(&65535u32.to_le_bytes())?;
        file.write_all(&1u32.to_le_bytes())?; // LINKTYPE_ETHERNET
        Ok(Self {
            file,
            start: SystemTime::now(),
            ip_id: 0,
        })
    }

    fn write_udp(
        &mut self,
        src: SocketAddr,
        dst: SocketAddr,
        payload: &[u8],
        timestamp: SystemTime,
    ) -> io::Result<()> {
        let src_v4 = socket_to_v4(src)?;
        let dst_v4 = socket_to_v4(dst)?;
        let frame = build_udp_frame(src_v4, dst_v4, payload, self.next_ip_id());
        self.write_record(timestamp, &frame)
    }

    fn write_record(&mut self, timestamp: SystemTime, data: &[u8]) -> io::Result<()> {
        let duration = timestamp
            .duration_since(self.start)
            .unwrap_or(Duration::from_secs(0));
        let secs = duration.as_secs().min(u64::from(u32::MAX)) as u32;
        let micros = (duration.subsec_nanos() / 1_000) as u32;
        let len = data.len() as u32;

        self.file.write_all(&secs.to_le_bytes())?;
        self.file.write_all(&micros.to_le_bytes())?;
        self.file.write_all(&len.to_le_bytes())?;
        self.file.write_all(&len.to_le_bytes())?;
        self.file.write_all(data)?;
        Ok(())
    }

    fn next_ip_id(&mut self) -> u16 {
        let id = self.ip_id;
        self.ip_id = self.ip_id.wrapping_add(1);
        id
    }
}

fn socket_to_v4(addr: SocketAddr) -> io::Result<SocketAddrV4> {
    match addr {
        SocketAddr::V4(v4) => Ok(v4),
        SocketAddr::V6(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pcap logging only supports IPv4 addresses",
        )),
    }
}

fn build_udp_frame(src: SocketAddrV4, dst: SocketAddrV4, payload: &[u8], ip_id: u16) -> Vec<u8> {
    const ETH_HEADER: usize = 14;
    const IPV4_HEADER: usize = 20;
    const UDP_HEADER: usize = 8;

    let total_len = ETH_HEADER + IPV4_HEADER + UDP_HEADER + payload.len();
    let mut frame = vec![0u8; total_len];

    let (src_mac, dst_mac) = (mac_from_ip(src.ip()), mac_from_ip(dst.ip()));
    frame[..6].copy_from_slice(&dst_mac);
    frame[6..12].copy_from_slice(&src_mac);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());

    let ip_offset = ETH_HEADER;
    frame[ip_offset] = 0x45; // Version 4, IHL 5
    frame[ip_offset + 1] = 0;
    let ip_total_len = (IPV4_HEADER + UDP_HEADER + payload.len()) as u16;
    frame[ip_offset + 2..ip_offset + 4].copy_from_slice(&ip_total_len.to_be_bytes());
    frame[ip_offset + 4..ip_offset + 6].copy_from_slice(&ip_id.to_be_bytes());
    frame[ip_offset + 6..ip_offset + 8].copy_from_slice(&0x4000u16.to_be_bytes()); // Don't fragment
    frame[ip_offset + 8] = 64; // TTL
    frame[ip_offset + 9] = 17; // UDP
    frame[ip_offset + 10] = 0;
    frame[ip_offset + 11] = 0; // checksum placeholder
    frame[ip_offset + 12..ip_offset + 16].copy_from_slice(&src.ip().octets());
    frame[ip_offset + 16..ip_offset + 20].copy_from_slice(&dst.ip().octets());
    let checksum = ipv4_checksum(&frame[ip_offset..ip_offset + IPV4_HEADER]);
    frame[ip_offset + 10..ip_offset + 12].copy_from_slice(&checksum.to_be_bytes());

    let udp_offset = ETH_HEADER + IPV4_HEADER;
    frame[udp_offset..udp_offset + 2].copy_from_slice(&src.port().to_be_bytes());
    frame[udp_offset + 2..udp_offset + 4].copy_from_slice(&dst.port().to_be_bytes());
    let udp_len = (UDP_HEADER + payload.len()) as u16;
    frame[udp_offset + 4..udp_offset + 6].copy_from_slice(&udp_len.to_be_bytes());
    frame[udp_offset + 6..udp_offset + 8].copy_from_slice(&0u16.to_be_bytes()); // UDP checksum optional

    frame[udp_offset + 8..].copy_from_slice(payload);
    frame
}

fn mac_from_ip(ip: &Ipv4Addr) -> [u8; 6] {
    let octets = ip.octets();
    [0x02, octets[0], octets[1], octets[2], octets[3], 0x00]
}

fn ipv4_checksum(header: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in header.chunks(2) {
        let word = u16::from_be_bytes([chunk[0], chunk[1]]);
        sum = sum.wrapping_add(u32::from(word));
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}
