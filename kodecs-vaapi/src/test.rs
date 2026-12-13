use crate::bindings::VA_STATUS_ERROR_INVALID_PARAMETER;

#[test]
fn an_error_without_libva_is_described_by_its_status() {
	assert_eq!(
		super::describe(VA_STATUS_ERROR_INVALID_PARAMETER as i32, None),
		"VA-API status 0x12"
	);
}
