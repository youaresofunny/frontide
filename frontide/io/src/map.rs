use crc32fast::Hasher;
use std::convert::TryInto;
use std::io::{Cursor, Read};
use thiserror::Error;

pub const MAP_MAGIC: [u8; 4] = *b"FDMP";
pub const MAP_VERSION: u32 = 1;
const HEADER_SIZE: usize = 4 + 4 + 8 + 4 + 4 + 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapHeader {
    pub version: u32,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
}

impl MapHeader {
    pub fn new(version: u32, seed: u64, width: u32, height: u32) -> Self {
        Self {
            version,
            seed,
            width,
            height,
        }
    }

    pub fn cell_count(&self) -> usize {
        (self.width as usize) * (self.height as usize)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MapData {
    pub header: MapHeader,
    pub height: Vec<u8>,
    pub passability: Vec<u8>,
    pub resources: Vec<ResourceCell>,
    pub hazards: Vec<u8>,
}

impl MapData {
    pub fn new(
        header: MapHeader,
        height: Vec<u8>,
        passability: Vec<u8>,
        resources: Vec<ResourceCell>,
        hazards: Vec<u8>,
    ) -> Result<Self, MapValidationError> {
        let expected = header.cell_count();
        if height.len() != expected {
            return Err(MapValidationError::LayerLength {
                layer: "height",
                expected,
                actual: height.len(),
            });
        }
        if passability.len() != expected {
            return Err(MapValidationError::LayerLength {
                layer: "passability",
                expected,
                actual: passability.len(),
            });
        }
        if resources.len() != expected {
            return Err(MapValidationError::LayerLength {
                layer: "resources",
                expected,
                actual: resources.len(),
            });
        }
        if hazards.len() != expected {
            return Err(MapValidationError::LayerLength {
                layer: "hazards",
                expected,
                actual: hazards.len(),
            });
        }
        Ok(Self {
            header,
            height,
            passability,
            resources,
            hazards,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, MapEncodeError> {
        if self.header.version != MAP_VERSION {
            return Err(MapEncodeError::UnsupportedVersion(self.header.version));
        }
        let mut body = Vec::new();
        body.extend_from_slice(&self.height);
        body.extend_from_slice(&self.passability);
        for cell in &self.resources {
            cell.encode_into(&mut body);
        }
        body.extend_from_slice(&self.hazards);

        let mut hasher = Hasher::new();
        hasher.update(&body);
        let crc = hasher.finalize();

        let mut output = Vec::with_capacity(HEADER_SIZE + body.len() + 4 + 4);
        output.extend_from_slice(&MAP_MAGIC);
        output.extend_from_slice(&self.header.version.to_le_bytes());
        output.extend_from_slice(&self.header.seed.to_le_bytes());
        output.extend_from_slice(&self.header.width.to_le_bytes());
        output.extend_from_slice(&self.header.height.to_le_bytes());
        output.extend_from_slice(&(body.len() as u32).to_le_bytes());
        output.extend_from_slice(&body);
        output.extend_from_slice(&crc.to_le_bytes());
        Ok(output)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, MapDecodeError> {
        if bytes.len() < HEADER_SIZE + 4 {
            return Err(MapDecodeError::TooShort);
        }
        let mut cursor = Cursor::new(bytes);
        let mut magic = [0u8; 4];
        cursor
            .read_exact(&mut magic)
            .map_err(|_| MapDecodeError::TooShort)?;
        if magic != MAP_MAGIC {
            return Err(MapDecodeError::BadMagic(magic));
        }

        let version = read_u32(&mut cursor)?;
        if version != MAP_VERSION {
            return Err(MapDecodeError::UnsupportedVersion(version));
        }
        let seed = read_u64(&mut cursor)?;
        let width = read_u32(&mut cursor)?;
        let height = read_u32(&mut cursor)?;
        let body_len = read_u32(&mut cursor)? as usize;

        if bytes.len() < HEADER_SIZE + body_len + 4 {
            return Err(MapDecodeError::BodyOutOfRange {
                declared: body_len,
                available: bytes.len() - HEADER_SIZE,
            });
        }

        let header = MapHeader::new(version, seed, width, height);
        let cell_count = header.cell_count();
        let resource_bytes = cell_count * ResourceCell::ENCODED_SIZE;
        let expected_body = cell_count * 2 + resource_bytes + cell_count;
        if body_len != expected_body {
            return Err(MapDecodeError::BodyLengthMismatch {
                expected: expected_body,
                actual: body_len,
            });
        }

        let start = HEADER_SIZE;
        let end = start + body_len;
        let body = &bytes[start..end];
        let encoded_crc = u32::from_le_bytes(
            bytes[end..end + 4]
                .try_into()
                .map_err(|_| MapDecodeError::TooShort)?,
        );

        let mut hasher = Hasher::new();
        hasher.update(body);
        let crc = hasher.finalize();
        if crc != encoded_crc {
            return Err(MapDecodeError::CrcMismatch {
                expected: crc,
                actual: encoded_crc,
            });
        }

        let (height_bytes, rest) = body.split_at(cell_count);
        let (pass_bytes, rest) = rest.split_at(cell_count);
        let (resource_bytes, hazard_bytes) = rest.split_at(resource_bytes);

        let mut resources = Vec::with_capacity(cell_count);
        for chunk in resource_bytes.chunks_exact(ResourceCell::ENCODED_SIZE) {
            resources.push(ResourceCell::decode(chunk)?);
        }

        Ok(MapData {
            header,
            height: height_bytes.to_vec(),
            passability: pass_bytes.to_vec(),
            resources,
            hazards: hazard_bytes.to_vec(),
        })
    }
}

fn read_u32(cursor: &mut Cursor<&[u8]>) -> Result<u32, MapDecodeError> {
    let mut bytes = [0u8; 4];
    cursor
        .read_exact(&mut bytes)
        .map_err(|_| MapDecodeError::TooShort)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(cursor: &mut Cursor<&[u8]>) -> Result<u64, MapDecodeError> {
    let mut bytes = [0u8; 8];
    cursor
        .read_exact(&mut bytes)
        .map_err(|_| MapDecodeError::TooShort)?;
    Ok(u64::from_le_bytes(bytes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Bio,
    Alloy,
    Ether,
}

impl ResourceKind {
    fn to_byte(self) -> u8 {
        match self {
            ResourceKind::Bio => 1,
            ResourceKind::Alloy => 2,
            ResourceKind::Ether => 3,
        }
    }

    fn from_byte(byte: u8) -> Result<Self, MapDecodeError> {
        match byte {
            1 => Ok(ResourceKind::Bio),
            2 => Ok(ResourceKind::Alloy),
            3 => Ok(ResourceKind::Ether),
            other => Err(MapDecodeError::UnknownResourceKind(other)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceCell {
    Empty,
    Deposit { kind: ResourceKind, amount: u16 },
}

impl ResourceCell {
    const ENCODED_SIZE: usize = 3;

    fn encode_into(self, buffer: &mut Vec<u8>) {
        match self {
            ResourceCell::Empty => {
                buffer.push(0);
                buffer.extend_from_slice(&0u16.to_le_bytes());
            }
            ResourceCell::Deposit { kind, amount } => {
                buffer.push(kind.to_byte());
                buffer.extend_from_slice(&amount.to_le_bytes());
            }
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self, MapDecodeError> {
        if bytes.len() != Self::ENCODED_SIZE {
            return Err(MapDecodeError::BodyOutOfRange {
                declared: Self::ENCODED_SIZE,
                available: bytes.len(),
            });
        }
        let kind_byte = bytes[0];
        let amount = u16::from_le_bytes([bytes[1], bytes[2]]);
        if kind_byte == 0 {
            if amount != 0 {
                return Err(MapDecodeError::InvalidResourceEncoding);
            }
            Ok(ResourceCell::Empty)
        } else {
            let kind = ResourceKind::from_byte(kind_byte)?;
            Ok(ResourceCell::Deposit { kind, amount })
        }
    }
}

#[derive(Debug, Error)]
pub enum MapValidationError {
    #[error("layer {layer} expected {expected} cells but received {actual}")]
    LayerLength {
        layer: &'static str,
        expected: usize,
        actual: usize,
    },
}

#[derive(Debug, Error)]
pub enum MapEncodeError {
    #[error("map version {0} is not supported for encoding")]
    UnsupportedVersion(u32),
}

#[derive(Debug, Error)]
pub enum MapDecodeError {
    #[error("binary blob too short to contain a map header")]
    TooShort,
    #[error("unknown magic header {0:?}")]
    BadMagic([u8; 4]),
    #[error("map version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("declared body length {declared} exceeds available bytes {available}")]
    BodyOutOfRange { declared: usize, available: usize },
    #[error("body length mismatch (expected {expected}, actual {actual})")]
    BodyLengthMismatch { expected: usize, actual: usize },
    #[error("CRC mismatch (expected {expected:#010x}, actual {actual:#010x})")]
    CrcMismatch { expected: u32, actual: u32 },
    #[error("unknown resource kind id {0}")]
    UnknownResourceKind(u8),
    #[error("resource encoding invalid")]
    InvalidResourceEncoding,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map() -> MapData {
        let header = MapHeader::new(MAP_VERSION, 42, 2, 2);
        let height = vec![1, 2, 3, 4];
        let passability = vec![1, 0, 1, 1];
        let resources = vec![
            ResourceCell::Empty,
            ResourceCell::Deposit {
                kind: ResourceKind::Bio,
                amount: 12,
            },
            ResourceCell::Empty,
            ResourceCell::Deposit {
                kind: ResourceKind::Alloy,
                amount: 7,
            },
        ];
        let hazards = vec![0, 1, 0, 2];
        MapData::new(header, height, passability, resources, hazards).unwrap()
    }

    #[test]
    fn encode_roundtrip_preserves_data() {
        let map = sample_map();
        let bytes = map.encode().expect("encode");
        let decoded = MapData::decode(&bytes).expect("decode");
        assert_eq!(decoded, map);
    }

    #[test]
    fn crc_mismatch_rejected() {
        let map = sample_map();
        let mut bytes = map.encode().unwrap();
        let len = bytes.len();
        bytes[len - 1] ^= 0xFF;
        let err = MapData::decode(&bytes).expect_err("crc failure");
        assert!(matches!(err, MapDecodeError::CrcMismatch { .. }));
    }

    #[test]
    fn invalid_lengths_fail_validation() {
        let header = MapHeader::new(MAP_VERSION, 0, 4, 4);
        let err = MapData::new(
            header,
            vec![0; 15],
            vec![0; 16],
            vec![ResourceCell::Empty; 16],
            vec![0; 16],
        )
        .unwrap_err();
        match err {
            MapValidationError::LayerLength { layer, .. } => assert_eq!(layer, "height"),
        }
    }
}
