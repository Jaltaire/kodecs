use super::*;

/// `order.txt` lists a permutation for every stream `conformance.txt` does, and no other.
#[test]
fn order() {
	let streams = streams();
	for stream in &streams {
		assert!(!stream.order().is_empty(), "{}", stream.name);
	}
	let listed: Vec<&str> = include_str!("../../order.txt")
		.lines()
		.filter(|line| !line.starts_with('#'))
		.map(|line| line.split_whitespace().next().unwrap_or(line))
		.collect();
	let names: Vec<&str> = streams.iter().map(|stream| stream.name).collect();
	assert_eq!(listed, names);
}
