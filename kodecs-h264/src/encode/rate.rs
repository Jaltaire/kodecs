//! Frame-level rate control: each frame's QP is the lowest whose predicted bits meet its budget.

use std::num::NonZeroU32;

/// How an [`Encoder`](super::Encoder) spends bits, in the modes WebCodecs'
/// `VideoEncoderConfig.bitrateMode` names. It is fixed for the encoder's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rate {
	/// Every macroblock at this QP, up to 51: lower is better quality and more bits. It bounds no
	/// bitrate or picture size, so the stream's level holds its frame size and rate but not
	/// `MaxBR` or `MinCR`. WebCodecs' `quantizer`.
	Quantizer(u8),
	/// An average of `bitrate` bits a second, each frame's overspend repaid over the next second,
	/// so frames vary within it, none taking more than a second's bits short of QP 51. Below one
	/// frame a second, that holds each frame under the average. WebCodecs' `variable`.
	Variable {
		/// Bits per second.
		bitrate: NonZeroU32,
	},
	/// [`Variable`](Self::Variable)'s average, and a buffer one second long at `bitrate` that no
	/// frame overflows short of QP 51. WebCodecs' `constant`.
	Constant {
		/// Bits per second.
		bitrate: NonZeroU32,
	},
}

impl Default for Rate {
	/// QP 26, the middle of the range.
	fn default() -> Self {
		Self::Quantizer(26)
	}
}

/// `Qstep` for QP 0 to 5, doubling every six QPs (8.5.12.1).
const QSTEP: [f64; 6] = [0.625, 0.6875, 0.8125, 0.875, 1.0, 1.125];

/// How a picture's bits fall as QP rises: `sqrt(Qstep)`. Bits fall slower than `1 / Qstep`, the
/// high-rate model, since modes, vectors, and the coefficients that stay nonzero take bits at
/// every QP; on the tests' clips they fall as `Qstep` to a power between 0.35 and 0.8.
fn scale(qp: u8) -> f64 {
	(QSTEP[usize::from(qp % 6)] * f64::from(1u32 << (qp / 6))).sqrt()
}

/// The most a P picture's QP falls below the last one's, as x264's `qpstep`, so an easy frame's
/// mispredicted bits don't overspend. It rises freely, so a scene change pays at once.
const STEP: u8 = 4;

/// How much lower an IDR picture's QP may go than the last P picture's: x264's `ipratio` of 1.4,
/// `6 * log2(1.4)`. Lower spends bits a key frame's quality no longer shows.
const KEY_OFFSET: u8 = 3;

/// How much each coded frame's weight in a [`Model`] fades per frame after it.
const DECAY: f64 = 0.5;

/// A picture type's bits, predicted as proportional to its complexity over its QP's [`scale`]:
/// the decayed sums of each coded frame's bits times its scale, and of its complexity.
#[derive(Debug, Clone, Copy)]
struct Model {
	bits: f64,
	complexity: f64,
}

impl Model {
	/// A model predicting `coefficient` bits per unit of complexity at scale 1, with the
	/// weight of one frame of complexity one, which the first coded frame outweighs.
	fn new(coefficient: f64) -> Self {
		Self {
			bits: coefficient,
			complexity: 1.0,
		}
	}

	fn predict(&self, complexity: f64, qp: u8) -> f64 {
		self.bits / self.complexity * complexity / scale(qp)
	}

	fn update(&mut self, complexity: f64, qp: u8, bits: f64) {
		self.bits = self.bits * DECAY + bits * scale(qp);
		self.complexity = self.complexity * DECAY + complexity;
	}
}

/// A bitrate's state: a leaky bucket one second long, filled by each access unit's bits and
/// drained at the bitrate, and a bit model for IDR and for P pictures.
pub(super) struct Control {
	/// The bits the bitrate drains each frame interval.
	frame: f64,
	/// The frames in one second, at least one.
	window: f64,
	/// One second of bits.
	buffer: f64,
	/// Whether no frame may overflow the buffer, rather than the window alone.
	constant: bool,
	/// The bucket's occupancy: the bits spent past what the bitrate has drained.
	fill: f64,
	/// IDR and P pictures' models.
	models: [Model; 2],
	/// The last P picture's QP.
	last: Option<u8>,
	/// The least complexity a picture's bits teach the models: one unit a macroblock. Below it,
	/// as when every macroblock skips, the slice header's fixed bits outweigh the complexity's.
	least: f64,
	/// The most bits the level lets an IDR picture's and a P picture's access unit take (A.3.1's
	/// `MinCR` bounds), an IDR picture taking the first access unit's, as it is for a decoder
	/// that joins there.
	caps: [f64; 2],
}

impl Control {
	/// Control to `bitrate` bits a second at `fps`, its buffer `constant` or not, for pictures of
	/// `macroblocks` at a level that lets an IDR and a P picture's access units take `caps` bits.
	pub fn new(bitrate: NonZeroU32, constant: bool, fps: (u32, u32), macroblocks: u32, caps: [f64; 2]) -> Self {
		let bitrate = f64::from(bitrate.get());
		let fps = f64::from(fps.0) / f64::from(fps.1);
		Self {
			frame: bitrate / fps,
			window: fps.max(1.0),
			buffer: bitrate,
			constant,
			fill: 0.0,
			// Measured on kodecs-h264-reference's camera and screen sources at QP 22 to 39, where
			// IDR pictures took 0.7 to 1.1 bits per unit of complexity at scale 1, and P pictures
			// half that at the median.
			models: [Model::new(1.0), Model::new(0.5)],
			last: None,
			least: f64::from(macroblocks),
			caps,
		}
	}

	/// The QP for a picture of `complexity`.
	pub fn qp(&self, idr: bool, complexity: u64) -> u8 {
		let complexity = (complexity as f64).max(1.0);
		let model = self.models[usize::from(!idr)];
		let lowest = |budget: f64| {
			(0..51)
				.find(|&qp| model.predict(complexity, qp) <= budget)
				.unwrap_or(51)
		};
		let space = self.buffer - self.fill;
		// Repay the bucket's fill over the next second.
		let budget = self.frame - self.fill / self.window;
		let qp = match (idr, self.last) {
			// A key frame takes a quarter of the room left in the window.
			(true, last) => lowest(budget.max(space / 4.0)).max(last.map_or(0, |last| last.saturating_sub(KEY_OFFSET))),
			(false, Some(last)) => lowest(budget).max(last.saturating_sub(STEP)),
			// The first frame is an IDR picture.
			(false, None) => lowest(budget),
		};
		qp.max(lowest(self.room(idr)))
	}

	/// The most bits an access unit may take short of QP 51: the room left in the buffer when
	/// it is constant, else the whole window, so not even a variable bitrate's first frame,
	/// which no model has seen yet, spends more than a second; and never more than the level's
	/// [`caps`](Self::caps).
	fn room(&self, idr: bool) -> f64 {
		let room = if self.constant {
			self.buffer - self.fill
		} else {
			self.buffer
		};
		room.min(self.caps[usize::from(!idr)])
	}

	/// Whether an access unit of `bits` fits in the [`room`](Self::room) left.
	pub fn fits(&self, idr: bool, bits: usize) -> bool {
		bits as f64 <= self.room(idr)
	}

	/// A higher QP for an access unit that took `bits` at `qp`, below 51, and didn't fit: the
	/// lowest the attempt's own bits predict fits, and after the `first` retry at least halfway
	/// to 51, so a picture whose bits barely fall with QP takes a few attempts, not one per QP.
	pub fn retry(&self, idr: bool, qp: u8, bits: usize, first: bool) -> u8 {
		let (room, bits) = (self.room(idr), bits as f64);
		let predicted = (qp + 1..51)
			.find(|&next| bits * scale(qp) / scale(next) <= room)
			.unwrap_or(51);
		if first {
			predicted
		} else {
			predicted.max(qp + (51 - qp).div_ceil(2))
		}
	}

	/// Learns from the access unit of `bits` coded at `qp` from a picture of `complexity` that
	/// the stream keeps, and adds it to the bucket. What a picture at QP 51 adds past the buffer
	/// is forgiven, since no QP repays it, so a stretch QP 51 can't hold doesn't pin the frames
	/// after it there too.
	pub fn commit(&mut self, idr: bool, complexity: u64, qp: u8, bits: usize) {
		let (complexity, bits) = (complexity as f64, bits as f64);
		if complexity >= self.least {
			self.models[usize::from(!idr)].update(complexity, qp, bits);
		}
		let fill = (self.fill + bits - self.frame).max(0.0);
		self.fill = if qp == 51 {
			fill.min(self.fill.max(self.buffer))
		} else {
			fill
		};
		if !idr {
			self.last = Some(qp);
		}
	}
}
