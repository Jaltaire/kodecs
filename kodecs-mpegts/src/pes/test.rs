#[test]
fn section_retention_budget_counts_units_and_rolls_back_failed_reservations() {
	let staging = std::sync::Arc::<super::Staging>::default();
	let mut held = super::Retained::new(staging.clone());
	held.grow(10, super::STAGING_UNITS_MAX).unwrap();
	assert!(held.grow(100, 1).is_err());
	assert_eq!(staging.bytes.load(super::Ordering::Relaxed), 10);
	assert_eq!(staging.units.load(super::Ordering::Relaxed), super::STAGING_UNITS_MAX);
	held.clear();
	assert_eq!(staging.bytes.load(super::Ordering::Relaxed), 0);
	assert_eq!(staging.units.load(super::Ordering::Relaxed), 0);
}

#[test]
fn one_budget_follows_sections_split_pes_and_emitted_pictures() {
	use crate::{
		Carriage, Header, Pes, Placement, STAGING_UNITS_MAX, Sections, Staging,
		video::{Assembly, Codec},
	};
	use std::sync::Arc;
	let budget = Arc::<Staging>::default();
	let mut placement = Placement::default();
	placement.pcr(27, 10);
	let mut sections = Sections::new(budget.clone());
	let mut bytes = Vec::new();
	crate::section_packets(&mut bytes, 17, &[0x80, 0x30, 0], false).unwrap();
	let first = sections
		.push(bytes.as_slice().try_into().unwrap(), 188, &placement)
		.unwrap();
	assert_eq!(budget.usage(), (3, 1));
	let mut header = Header::new(budget.clone(), None);
	assert!(header.push(&[0, 0, 1]).unwrap().is_none());
	assert_eq!(budget.usage().0, 6);
	let start = header
		.push(&[0xe0, 0, 0, 0x80, 0, 0, 0, 0, 0, 1, 0x65, 0x80])
		.unwrap()
		.unwrap();
	let mut pes = Pes::start(budget.clone(), &start, Some(90_000), Carriage::Payload).unwrap();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pes.split().unwrap()).unwrap();
	pes.push(&[0x21]).unwrap();
	assembly.push(pes).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!(unit.pts, Some(crate::video::Timestamp::Ticks(90_000)));
	assert_eq!(budget.usage(), (3 + unit.data.len(), 2));
	let mut occupied = super::Retained::new(budget.clone());
	occupied.grow(0, STAGING_UNITS_MAX - 2).unwrap();
	assert!(
		Pes::start(
			budget.clone(),
			&start,
			None,
			Carriage::Whole(placement.span(376).unwrap())
		)
		.is_err()
	);
	// The PES carrying a clock anchor must be able to release the waiting queue.
	let anchor = Pes::start(budget.clone(), &start, Some(90_000), Carriage::Payload).unwrap();
	drop((anchor, occupied, unit, first));
	assert_eq!(budget.usage(), (0, 0));
}
