use super::*;
use crate::amf0::Value;

fn payload(type_id: u8, data: &'static [u8]) -> MessagePayload {
	MessagePayload {
		type_id,
		data: Bytes::from_static(data),
		..MessagePayload::new()
	}
}

/// Only an AMF3 command (type 17) carries a format byte before its AMF0 body. A type-15
/// payload is AMF3 data, so stripping its first byte would read AMF3 as AMF0.
#[test]
fn only_amf3_commands_strip_their_leading_zero() {
	let command = payload(17, b"\x00\x02\x00\x01x\x00\x3f\xf0\x00\x00\x00\x00\x00\x00\x05");
	assert!(matches!(
		command.amf0(),
		Ok(Some(Amf0Message::Command {
			name: "x",
			transaction_id: 1.0,
			object: Value::Null,
			..
		}))
	));
	// With the zero stripped, this would decode as a lone AMF0 null.
	assert!(payload(15, b"\x00\x05").amf0().is_err());
	assert!(matches!(payload(18, b"\x05").amf0(), Ok(Some(Amf0Message::Data(_)))));
}
