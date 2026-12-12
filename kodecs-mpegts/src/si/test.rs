use super::*;
use crate::psi;

#[test]
fn filter_sdt_across_sections_and_keep_service_scope() {
	let section = |number: u8, service: u8| {
		Bytes::from(psi::section(
			0x42,
			77,
			3,
			number,
			1,
			&[0, 5, 0xff, 0, service, 0xff, 0x80, 3, 0x48, 1, service],
		))
	};
	let sections = [section(0, 1), section(1, 2)];
	let chosen = sdt_service(&sections, 2).unwrap();
	assert!(psi::crc_ok(&chosen));
	assert!(is_complete_section(&chosen));
	assert_eq!(&chosen[6..8], &[0, 0]);
	assert_eq!(&chosen[11..19], &[0, 2, 0xff, 0x80, 3, 0x48, 1, 2]);
	assert!(sdt_service(&sections, 3).is_none());
	let other = |net| psi::section(0x46, 77, 3, 0, 0, &[0, net, 0xff]);
	assert_ne!(identity(&other(3)), identity(&other(4)));
}
