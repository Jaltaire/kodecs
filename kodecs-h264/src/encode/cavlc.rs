//! Writes the CAVLC macroblock layer (7.3.5) the decoder's parser reads, from the same [`Mb`]
//! and tables, so each syntax element's coding exists once beside its reader.

use crate::decode::cavlc::Block;
use crate::decode::macroblock::{Context, Kind, Mb, chroma_nc, luma_nc, raster};
use crate::decode::tables::{CBP_INTER, CBP_INTRA, COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC};
use crate::syntax::Error;
use crate::syntax::write::BitWriter;

/// Writes one (code, length) entry of a VLC table, failing on an entry with no code.
fn vlc(w: &mut BitWriter, (code, len): (u8, u8)) -> Result<(), Error> {
	if len == 0 {
		return Err(Error::Range);
	}
	w.bits(len.into(), code.into())
}

/// Writes `residual_block_cavlc()` of `kind` with neighbour prediction `nc` (9.2), the inverse of
/// the decoder's [`residual_block`](crate::decode::cavlc::residual_block): `coeff` holds the
/// block's coefficients in scan order from its start. Returns `TotalCoeff`, or fails on a level
/// Baseline's 15-bit `level_prefix` can't code.
pub fn residual_block(w: &mut BitWriter, nc: i32, kind: Block, coeff: &[i32; 16]) -> Result<u8, Error> {
	let max = kind.max();
	// The non-zero coefficients' positions, highest frequency first.
	let mut at = [0usize; 16];
	let mut total = 0;
	for i in (0..max).rev() {
		if coeff[i] != 0 {
			at[total] = i;
			total += 1;
		}
	}
	let mut ones = 0;
	while ones < 3 && ones < total && coeff[at[ones]].abs() == 1 {
		ones += 1;
	}
	let class = match nc {
		-1 => 4,
		0 | 1 => 0,
		2 | 3 => 1,
		4..=7 => 2,
		_ => 3,
	};
	vlc(w, COEFF_TOKEN[class][4 * total + ones])?;
	if total == 0 {
		return Ok(0);
	}

	for &i in &at[..ones] {
		w.bit(coeff[i] < 0);
	}
	let mut suffix_length: u32 = if total > 10 && ones < 3 { 1 } else { 0 };
	for (n, &i) in at[..total].iter().enumerate().skip(ones) {
		let value = coeff[i];
		let mut code = if value > 0 { 2 * value - 2 } else { -2 * value - 1 };
		if n == ones && ones < 3 {
			code -= 2;
		}
		// level_prefix, and level_suffix's size and value (9.2.2.1).
		let (prefix, size, suffix) = if suffix_length == 0 {
			match code {
				0..14 => (code, 0, 0),
				14..30 => (14, 4, code - 14),
				_ => (15, 12, code - 30),
			}
		} else if code < 15 << suffix_length {
			(code >> suffix_length, suffix_length, code & ((1 << suffix_length) - 1))
		} else {
			(15, 12, code - (15 << suffix_length))
		};
		if suffix >= 1 << 12 {
			return Err(Error::Range);
		}
		for _ in 0..prefix {
			w.bit(false);
		}
		w.bit(true);
		w.bits(size, suffix as u32)?;
		if suffix_length == 0 {
			suffix_length = 1;
		}
		if value.unsigned_abs() > 3 << (suffix_length - 1) && suffix_length < 6 {
			suffix_length += 1;
		}
	}

	// total_zeros: the zeros below the highest-frequency non-zero coefficient.
	let mut zeros_left = at[0] + 1 - total;
	if total < max {
		match kind {
			Block::ChromaDc => vlc(w, TOTAL_ZEROS_DC[total][zeros_left])?,
			_ => vlc(w, TOTAL_ZEROS[total][zeros_left])?,
		}
	}
	for pair in at[..total].windows(2) {
		if zeros_left == 0 {
			break;
		}
		let run = pair[0] - pair[1] - 1;
		vlc(w, RUN_BEFORE[zeros_left.min(7)][run])?;
		zeros_left -= run;
	}
	Ok(total as u8)
}

/// Writes `macroblock_layer()` for `mb`, as [`parse`](crate::decode::macroblock::parse) reads
/// it back: intra macroblocks in any slice type, and `P_L0_16x16` in P slices.
pub fn write(w: &mut BitWriter, ctx: &Context, mb: &Mb) -> Result<(), Error> {
	let offset = if ctx.b {
		23
	} else if ctx.p {
		5
	} else {
		0
	};
	match mb.kind {
		Kind::INxN => {
			w.ue(offset)?;
			for &rem in &mb.rem_modes {
				w.bit(rem < 0);
				if rem >= 0 {
					w.bits(3, rem as u32)?;
				}
			}
			w.ue(mb.chroma_mode.into())?;
			let code = CBP_INTRA.iter().position(|&cbp| cbp == mb.cbp).ok_or(Error::Range)?;
			w.ue(code as u32)?;
		}
		Kind::I16x16(mode) => {
			let ac = match mb.cbp & 15 {
				0 => 0,
				15 => 12,
				_ => return Err(Error::Range),
			};
			if mode > 3 || mb.cbp >> 4 > 2 {
				return Err(Error::Range);
			}
			w.ue(offset + 1 + u32::from(mode) + 4 * u32::from(mb.cbp >> 4) + ac)?;
			w.ue(mb.chroma_mode.into())?;
		}
		Kind::Inter16x16 if ctx.p && !ctx.b && ctx.refs[0] == 1 => {
			w.ue(0)?;
			for v in mb.mvd[0][0][0] {
				w.se(v)?;
			}
			let code = CBP_INTER.iter().position(|&cbp| cbp == mb.cbp).ok_or(Error::Range)?;
			w.ue(code as u32)?;
		}
		Kind::Pcm => {
			w.ue(offset + 25)?;
			while !w.byte_aligned() {
				w.bit(false);
			}
			for &sample in &mb.pcm {
				w.byte(sample);
			}
			return Ok(());
		}
		_ => return Err(Error::Unsupported),
	}
	residual(w, ctx, mb)
}

/// `mb_qp_delta` and `residual()` (7.3.5, 7.3.5.3) with CAVLC and 4:2:0 chroma, the inverse of the
/// parser's.
fn residual(w: &mut BitWriter, ctx: &Context, mb: &Mb) -> Result<(), Error> {
	let i16x16 = matches!(mb.kind, Kind::I16x16(_));
	if mb.cbp == 0 && !i16x16 {
		return Ok(());
	}
	w.se(mb.qp_delta)?;
	// The counts the parser fills in as it reads, which later blocks' nC read.
	let mut total = [0u8; 24];
	if i16x16 {
		residual_block(w, luma_nc(ctx, &total, 0), Block::Full, &mb.dc)?;
	}
	let kind = if i16x16 { Block::Ac } else { Block::Full };
	for blk in 0..16 {
		if mb.cbp & (1 << (blk / 4)) != 0 {
			let at = raster(blk);
			total[at] = residual_block(w, luma_nc(ctx, &total, at), kind, &mb.luma[blk])?;
		}
	}
	let chroma = mb.cbp >> 4;
	if chroma == 0 {
		return Ok(());
	}
	for dc in &mb.chroma_dc {
		let mut block = [0; 16];
		block[..4].copy_from_slice(dc);
		residual_block(w, -1, Block::ChromaDc, &block)?;
	}
	if chroma & 2 == 0 {
		return Ok(());
	}
	for c in 0..2 {
		for blk in 0..4 {
			let nc = chroma_nc(ctx, &total, c, blk);
			total[16 + 4 * c + blk] = residual_block(w, nc, Block::Ac, &mb.chroma_ac[c][blk])?;
		}
	}
	Ok(())
}

#[cfg(test)]
mod test;
