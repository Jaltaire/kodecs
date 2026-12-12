//! The packets an import drops on PIDs no table claims.
//!
//! A PID is claimed by the PAT (PID 0 and each listed program's PMT PID), by a route an import
//! keeps (a PMT, an elementary stream, a clock), or by the SI the import captures. The null PID
//! is stuffing, rebuilt on export, and never counted. Each owner decides when counting starts:
//! until every listed PMT is in, a PID may belong to a program whose PMT is still on its way.

use std::collections::BTreeMap;

use crate::Pid;

use crate::SI_PIDS;

/// TS packets that carry nothing: stuffing.
const NULL_PID: u16 = 0x1fff;

/// Packets dropped on each PID no table claims, kept across the PID's claims since counters
/// never go backward. The 13-bit PID namespace bounds it.
#[derive(Default)]
pub struct Unclaimed {
	dropped: BTreeMap<u16, u64>,
}

impl Unclaimed {
	/// Whether `pid` is claimed whatever the PMTs say: the null PID, the PAT, and, when `si` is
	/// captured, the standalone SI PIDs.
	pub fn fixed(pid: u16, si: bool) -> bool {
		pid == NULL_PID || pid == Pid::PAT || (si && SI_PIDS.contains(&pid))
	}

	/// Count a packet dropped on `pid`, warning on its first.
	pub fn packet(&mut self, pid: u16) {
		let dropped = self.dropped.entry(pid).or_default();
		if *dropped == 0 {
			tracing::warn!(
				pid,
				"dropping a PID no imported table claims; carry the multiplex whole to keep it"
			);
		}
		*dropped = dropped.saturating_add(1);
	}

	/// Packets dropped per PID, including PIDs subsequently claimed.
	pub fn dropped(&self) -> &BTreeMap<u16, u64> {
		&self.dropped
	}
}
