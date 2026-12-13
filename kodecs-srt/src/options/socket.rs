use super::*;

/// Local configuration. Convert to [`crate::settings::ConnInitSettings`] to validate
/// individual options and check that the receive buffer fits the flow window.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SocketOptions {
	/// Packet size, idle timeout and statistics interval.
	pub session: Session,
	/// Media key and rotation policy.
	pub encryption: Encryption,
	/// Outgoing media configuration.
	pub sender: Sender,
	/// Incoming media configuration.
	pub receiver: Receiver,
}

impl Validation for SocketOptions {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		self.session.is_valid()?;
		self.encryption.is_valid()?;
		self.sender.is_valid()?;
		self.receiver.is_valid()?;
		self.is_valid_composite()
	}
}

impl SocketOptions {
	fn is_valid_composite(&self) -> Result<(), OptionsError> {
		// There is a restriction that the receiver buffer size (SRTO_RCVBUF) must not be greater than
		// SRTO_FC (#700). Therefore, it is recommended to set the value of SRTO_FC first, and then the
		// value of SRTO_RCVBUF.
		let flow_bytes = ByteCount(
			self.sender
				.flow_control_window_size
				.0
				.saturating_mul(self.session.max_segment_size.0),
		);
		if self.receiver.buffer_size > flow_bytes {
			return Err(OptionsError::ReceiveBufferTooLarge {
				buffer: self.receiver.buffer_size,
				max_segment: self.session.max_segment_size,
				flow_control_window: self.sender.flow_control_window_size,
			});
		}

		Ok(())
	}
}

#[cfg(test)]
mod test {
	use super::*;

	/// libsrt's default sender buffer, which holds a keyframe rather than wedging behind it.
	#[test]
	fn default_send_buffer_is_libsrts() {
		let settings = crate::settings::ConnInitSettings::try_from(SocketOptions::default()).unwrap();
		assert_eq!(settings.send_buffer_size, PacketCount(8192));
	}
}
