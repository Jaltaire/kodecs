use super::*;

/// Runs a whole handshake between seeded peers and returns every byte each side sent.
fn seeded_exchange(client_seed: u64, server_seed: u64) -> (Vec<u8>, Vec<u8>) {
	let (client, c0_and_c1) = Handshake::with_seed(PeerType::Client, client_seed).generate_outbound_p0_and_p1();
	let (server, s0_s1_and_s2) = match Handshake::with_seed(PeerType::Server, server_seed).process_bytes(&c0_and_c1) {
		Ok(HandshakeStep::InProgress {
			handshake,
			response_bytes,
		}) => (handshake, response_bytes),
		other => panic!("unexpected server step: {other:?}"),
	};
	let c2 = match client.process_bytes(&s0_s1_and_s2) {
		Ok(HandshakeStep::Completed { response_bytes, .. }) => response_bytes,
		other => panic!("unexpected client step: {other:?}"),
	};
	assert!(matches!(server.process_bytes(&c2), Ok(HandshakeStep::Completed { .. })));
	([c0_and_c1, c2].concat(), s0_s1_and_s2)
}

#[test]
fn seeded_handshakes_replay_their_packets() {
	assert_eq!(seeded_exchange(1, 2), seeded_exchange(1, 2));
	let (client, server) = seeded_exchange(1, 2);
	let (other_client, other_server) = seeded_exchange(3, 4);
	assert_ne!(client, other_client);
	assert_ne!(server, other_server);
}

/// Packet 1 is random after its time and version fields, its final bytes included.
#[test]
fn p1_is_random_through_its_last_byte() {
	for peer_type in [PeerType::Client, PeerType::Server] {
		let tails: Vec<_> = (0..8)
			.map(|seed| {
				let (_, p0_and_p1) = Handshake::with_seed(peer_type, seed).generate_outbound_p0_and_p1();
				p0_and_p1[1 + RTMP_PACKET_SIZE - 4..].to_vec()
			})
			.collect();
		assert!(tails.iter().any(|tail| tail != &[0; 4]), "{peer_type:?}: {tails:?}");
	}
}

/// Debug output names the stage without the generator state that predicts our packets.
#[test]
fn debug_omits_the_generator() {
	let debug = format!("{:?}", Handshake::with_seed(PeerType::Client, 1));
	assert_eq!(debug, "Handshake { peer_type: Client, state: Initial, .. }");
}
