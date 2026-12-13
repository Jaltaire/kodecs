use byteorder::{BigEndian, ReadBytesExt};
use bytes::Bytes;
use std::io::Cursor;

use crate::messages::MessageDeserializationError;
use crate::messages::{PeerBandwidthLimitType, RtmpMessage};

pub(crate) fn serialize(limit_type: PeerBandwidthLimitType, size: u32) -> Bytes {
	let type_id = match limit_type {
		PeerBandwidthLimitType::Hard => 0,
		PeerBandwidthLimitType::Soft => 1,
		PeerBandwidthLimitType::Dynamic => 2,
	};

	let mut bytes = size.to_be_bytes().to_vec();
	bytes.push(type_id);
	bytes.into()
}

pub(crate) fn deserialize(data: Bytes) -> Result<RtmpMessage, MessageDeserializationError> {
	let mut cursor = Cursor::new(data);
	let size = cursor.read_u32::<BigEndian>()?;
	let limit_type = match cursor.read_u8()? {
		0 => PeerBandwidthLimitType::Hard,
		1 => PeerBandwidthLimitType::Soft,
		2 => PeerBandwidthLimitType::Dynamic,
		_ => {
			return Err(MessageDeserializationError::InvalidMessageFormat);
		}
	};

	Ok(RtmpMessage::SetPeerBandwidth { size, limit_type })
}

#[cfg(test)]
mod tests {
	use super::{deserialize, serialize};
	use crate::messages::{PeerBandwidthLimitType, RtmpMessage};
	use bytes::Bytes;

	#[test]
	fn limit_types_use_their_wire_values() {
		for (limit_type, byte) in [
			(PeerBandwidthLimitType::Hard, 0),
			(PeerBandwidthLimitType::Soft, 1),
			(PeerBandwidthLimitType::Dynamic, 2),
		] {
			let bytes = [0, 0, 2, 11, byte];
			assert_eq!(&serialize(limit_type.clone(), 523)[..], &bytes);
			assert_eq!(
				deserialize(Bytes::copy_from_slice(&bytes)).unwrap(),
				RtmpMessage::SetPeerBandwidth { size: 523, limit_type }
			);
		}
	}
}
