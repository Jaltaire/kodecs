use std::collections::HashMap;
/// Builds a transport stream packet by packet.
#[derive(Default)]
pub struct Mux {
	pub out: Vec<u8>,
	cc: HashMap<u16, u8>,
}

#[derive(Clone, Copy, Default)]
pub struct Flags {
	pub pcr: Option<u64>,
	pub random_access: bool,
	pub discontinuity: bool,
}

impl Flags {
	pub fn pcr(ticks: u64) -> Self {
		Self {
			pcr: Some(ticks),
			..Default::default()
		}
	}
}
impl Mux {
	fn cc(&mut self, pid: u16) -> u8 {
		let cc = self.cc.entry(pid).or_default();
		let out = *cc;
		*cc = (*cc + 1) & 0x0f;
		out
	}

	/// One packet on `pid`, its payload filled with the PID's low byte.
	pub fn packet(&mut self, pid: u16, flags: Flags) -> &mut Self {
		let cc = self.cc(pid);
		let mut pkt = [pid as u8; 188];
		pkt[..3].copy_from_slice(&[0x47, (pid >> 8) as u8 & 0x1f, pid as u8]);
		let marked = flags.pcr.is_some() || flags.random_access || flags.discontinuity;
		if marked {
			pkt[3] = 0x30 | cc;
			pkt[5] = u8::from(flags.discontinuity) << 7
				| u8::from(flags.random_access) << 6
				| u8::from(flags.pcr.is_some()) << 4;
			pkt[4] = 1;
			if let Some(pcr) = flags.pcr {
				let (base, ext) = (pcr / 300, pcr % 300);
				pkt[6..12].copy_from_slice(&[
					(base >> 25) as u8,
					(base >> 17) as u8,
					(base >> 9) as u8,
					(base >> 1) as u8,
					((base & 1) << 7) as u8 | 0x7e | (ext >> 8) as u8,
					ext as u8,
				]);
				pkt[4] = 7;
			}
		} else {
			pkt[3] = 0x10 | cc;
		}
		self.out.extend_from_slice(&pkt);
		self
	}
}
