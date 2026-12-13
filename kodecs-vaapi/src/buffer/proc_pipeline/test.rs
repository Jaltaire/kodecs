use crate::mock::{context, State};
use crate::{BufferType, ProcColorProperties, ProcPipelineParameterBuffer};

/// The struct points at nothing, since the driver would follow a pointer after the buffer it
/// was copied into outlived what the wrapper owned.
#[test]
fn the_parameters_point_at_nothing() {
	let (_config, context, mock) = context(State::default());
	let properties = ProcColorProperties::new(0, 1, 2, 3, 4);
	context
		.create_buffer(BufferType::ProcPipelineParameter(ProcPipelineParameterBuffer::new(
			7,
			5,
			6,
			properties,
			ProcColorProperties::default(),
		)))
		.expect("create a pipeline buffer");

	let state = mock.state();
	let [params] = &state.pipelines[..] else {
		panic!("one pipeline buffer");
	};
	assert_eq!(
		(
			params.surface,
			params.surface_color_standard,
			params.output_color_standard
		),
		(7, 5, 6)
	);
	assert_eq!(params.input_color_properties.matrix_coefficients, 4);
	assert!(params.surface_region.is_null() && params.output_region.is_null());
	assert!(params.filters.is_null() && params.forward_references.is_null());
	assert!(params.backward_references.is_null() && params.additional_outputs.is_null());
	assert!(params.blend_state.is_null() && params.output_hdr_metadata.is_null());
}
