// rate in bytes per second
use super::*;

/// How the live sender sets its pacing rate, including retransmission bandwidth.
#[derive(Debug, Clone, Eq, PartialEq, Default)]
pub enum LiveBandwidthMode {
	/// Fixed limit in bytes per second.
	Max(DataRate), // m_llMaxBW != 0

	/// Apply the overhead percentage to a known input rate.
	Input {
		// m_llInputBW != 0
		/// Configured input in bytes per second.
		rate: DataRate, // m_llInputBW
		/// Extra bandwidth as a percentage of the input rate.
		overhead: Percent, // m_iOverheadBW
	},

	/// Apply the overhead percentage to the greater of the measured and expected input rates.
	Estimated {
		// m_llMaxBW == 0 && m_llInputBW == 0
		/// Extra bandwidth as a percentage of the estimated rate.
		overhead: Percent, // m_iOverheadBW
		/// Floor for the input estimate in bytes per second, before overhead.
		expected: DataRate, // SRTO_MININPUTBW
	},
	/// Use the live sender's default ceiling of one gigabit per second.
	#[default]
	Unlimited,
}
