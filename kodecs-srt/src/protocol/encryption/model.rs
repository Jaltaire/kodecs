//! Model-checks HaiCrypt key rotation: the sender's [`Encryption`] and the receiver's
//! [`Decryption`] over a network that delays, reorders, loses, and replays key material.

use klaw::{Disabled, Explore, Fair, Machine, Property};

use super::*;
use crate::{
	options::{KeySize, MediaDirection, Passphrase},
	settings::{KeyMaterialRefreshSettings, KeySettings},
};

/// Packets each key encrypts, and how many before the switch the next key is announced.
const PERIOD: usize = 2;
const PRE_ANNOUNCE: usize = 1;
/// Sends a message may stay in flight across: the network delivers within a bounded delay.
const DELAY: u8 = 2;
/// Packets dropped before their first send, which advance the ordinal but not the key's count.
/// Two, with two sends, bring a key's IVs back around to its first packet's sequence number.
const SKIP: u64 = (1 << 30) - 1;
/// Starts just short of the sequence numbers' wrap.
const INIT_SEQ: u32 = SeqNumber::MAX - 2;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct InFlight<T> {
	message: T,
	/// Sends since it left.
	age: u8,
}

/// A packet, with the ordinal its plaintext encodes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Data {
	packet: DataPacket,
	ordinal: u64,
}

/// What the environment may do: each count is spent as it happens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Budget {
	/// Packets the sender sends.
	packets: u8,
	/// Runs of [`SKIP`] packets dropped before their first send.
	skips: u8,
	/// Key material lost.
	losses: u8,
	/// Key material delivered again.
	replays: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct KeyRotation {
	budget: Budget,
	sender: Encryption,
	receiver: Decryption,
	/// The next packet's ordinal.
	ordinal: u64,
	/// Whether the sender stopped on [`KeyExpired`].
	expired: bool,
	/// The ordinal of the active key's first packet.
	key_start: Option<u64>,
	/// Times the sender switched keys.
	rotations: u8,
	/// Key material lost.
	lost: u8,
	/// Data in flight, oldest first, which the sender keeps until the receiver acknowledges
	/// it: acknowledgements are cumulative, so in order.
	data: Vec<InFlight<Data>>,
	requests: Vec<InFlight<KeyingMaterialMessage>>,
	responses: Vec<InFlight<KeyingMaterialMessage>>,
	/// Every key material the sender announced, oldest first.
	announced: Vec<KeyingMaterialMessage>,
	/// Every response the receiver sent, oldest first.
	acknowledged: Vec<KeyingMaterialMessage>,
	/// The keystream that encrypted each packet: XORed into a known plaintext, the ciphertext
	/// gives it back.
	keystreams: Vec<[u8; 16]>,
	/// How many announcements before the newest the last replay was.
	replayed_back: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
	Send,
	/// [`SKIP`] packets are dropped before their first send.
	Skip,
	DeliverData,
	DeliverRequest(usize),
	DeliverResponse(usize),
	LoseRequest(usize),
	LoseResponse(usize),
	/// An announcement the sender made arrives again at the receiver.
	ReplayRequest(usize),
	/// A response the receiver sent arrives again at the sender.
	ReplayResponse(usize),
}

fn plaintext(ordinal: u64) -> [u8; 16] {
	let mut text = [0; 16];
	text[..8].copy_from_slice(&ordinal.to_be_bytes());
	text
}

impl KeyRotation {
	fn new(budget: Budget) -> Self {
		let key_settings = KeySettings {
			direction: MediaDirection::Send,
			key_size: KeySize::AES128,
			passphrase: Passphrase::try_from("model passphrase".to_string()).unwrap(),
		};
		let refresh = KeyMaterialRefreshSettings::new(PERIOD, PRE_ANNOUNCE).unwrap();
		let cipher = CipherSettings::new_random(&key_settings, &refresh, &mut crate::rng::test_rng());
		Self {
			budget,
			receiver: Decryption::new(Some(cipher.peer(&key_settings))),
			sender: Encryption::new(Some(cipher)),
			ordinal: 0,
			expired: false,
			key_start: None,
			rotations: 0,
			lost: 0,
			data: Vec::new(),
			requests: Vec::new(),
			responses: Vec::new(),
			announced: Vec::new(),
			acknowledged: Vec::new(),
			keystreams: Vec::new(),
			replayed_back: None,
		}
	}

	fn state(&self) -> &EncryptionState {
		self.sender.0.as_ref().expect("the sender has keys")
	}

	fn sending(&self) -> bool {
		!self.expired && self.budget.packets > 0
	}

	fn decrypt(&self, data: &Data) -> Option<Bytes> {
		let mut packet = data.packet.clone();
		self.receiver.decrypt(&mut packet).ok()?;
		Some(packet.payload)
	}

	fn send(&mut self) {
		let ordinal = self.ordinal;
		let mut packet = DataPacket {
			seq_number: SeqNumber::new_truncate(INIT_SEQ) + ordinal as u32,
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: MsgNumber::new_truncate(0),
			timestamp: TimeStamp::MIN,
			dest_sockid: SocketId(0),
			payload: Bytes::copy_from_slice(&plaintext(ordinal)),
		};
		let oldest = self
			.data
			.first()
			.map_or(DataEncryption::None, |data| data.message.packet.encryption);
		let active = self.state().active_sek;
		let announcement = self.sender.encrypt(&mut packet, ordinal, oldest);
		self.ordinal += 1;
		self.budget.packets -= 1;
		for age in self.in_flight_ages() {
			*age += 1;
		}
		let Ok(announcement) = announcement else {
			self.expired = true;
			return;
		};
		if self.state().active_sek != active {
			self.rotations += 1;
			self.key_start = Some(ordinal);
		}
		self.key_start.get_or_insert(ordinal);
		let mut keystream = plaintext(ordinal);
		for (byte, sent) in keystream.iter_mut().zip(&packet.payload[..]) {
			*byte ^= sent;
		}
		self.keystreams.push(keystream);
		self.data.push(InFlight {
			message: Data { packet, ordinal },
			age: 0,
		});
		if let Some(km) = announcement {
			if self.announced.last() != Some(&km) {
				self.announced.push(km.clone());
			}
			self.requests.push(InFlight { message: km, age: 0 });
		}
	}

	fn in_flight_ages(&mut self) -> impl Iterator<Item = &mut u8> {
		let data = self.data.iter_mut().map(|data| &mut data.age);
		let requests = self.requests.iter_mut().map(|km| &mut km.age);
		let responses = self.responses.iter_mut().map(|km| &mut km.age);
		data.chain(requests).chain(responses)
	}

	fn delayed(&self) -> bool {
		let data = self.data.iter().map(|data| data.age);
		let km = self.requests.iter().chain(&self.responses).map(|km| km.age);
		data.chain(km).any(|age| age >= DELAY)
	}

	fn request(&mut self, km: KeyingMaterialMessage) {
		if let Ok(response) = self.receiver.refresh_key_material(km) {
			if !self.acknowledged.contains(&response) {
				self.acknowledged.push(response.clone());
			}
			self.responses.push(InFlight {
				message: response,
				age: 0,
			});
		}
	}
}

impl Machine for KeyRotation {
	type Event = Event;
	type Output = ();

	fn step(&mut self, event: Event, _: &mut Vec<()>) -> Result<(), Disabled> {
		use Event::*;
		match event {
			Send if self.sending() && !self.delayed() => self.send(),
			Skip if self.sending() && self.budget.skips > 0 => {
				self.budget.skips -= 1;
				self.ordinal += SKIP;
			}
			DeliverData if !self.data.is_empty() => drop(self.data.remove(0)),
			DeliverRequest(i) if i < self.requests.len() => {
				let km = self.requests.remove(i).message;
				self.request(km);
			}
			DeliverResponse(i) if i < self.responses.len() => {
				let km = self.responses.remove(i).message;
				let _ = self.sender.handle_key_refresh_response(km);
			}
			LoseRequest(i) if i < self.requests.len() && self.budget.losses > 0 => {
				self.budget.losses -= 1;
				self.lost += 1;
				self.requests.remove(i);
			}
			LoseResponse(i) if i < self.responses.len() && self.budget.losses > 0 => {
				self.budget.losses -= 1;
				self.lost += 1;
				self.responses.remove(i);
			}
			ReplayRequest(i) if i < self.announced.len() && self.budget.replays > 0 => {
				self.budget.replays -= 1;
				self.replayed_back = Some(self.announced.len() - 1 - i);
				self.request(self.announced[i].clone());
			}
			ReplayResponse(i) if i < self.acknowledged.len() && self.budget.replays > 0 => {
				self.budget.replays -= 1;
				let _ = self.sender.handle_key_refresh_response(self.acknowledged[i].clone());
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		// Each packet the sender still retransmits decrypts at the receiver, whichever key
		// material arrived since.
		for data in &self.data {
			if self.decrypt(&data.message).as_deref() != Some(&plaintext(data.message.ordinal)[..]) {
				return Err("InFlightDecrypts");
			}
		}
		// Each key retires within a bounded number of packets, so long before it would expire:
		// packets under the previous key are acknowledged within one delay, the announcement
		// is answered within two more, and the sender switches on the period's last packet.
		// Each loss costs one retry.
		let bound = PERIOD + 3 * usize::from(DELAY) - 1 + usize::from(self.lost) * (PRE_ANNOUNCE + 1);
		if self.state().sent > bound {
			return Err("KeyRetires");
		}
		// A key expires only once its packets span the sequence space, at most one short of
		// reusing its first IV.
		if self.expired {
			let start = self.key_start.expect("an expiring key sent a packet");
			if self.ordinal - 1 - start < u64::from(SeqNumber::MAX) {
				return Err("PrematureExpiry");
			}
		}
		// The receiver holds the key the sender encrypts with.
		let active = self.state().active_sek;
		let probe = |keys: Option<&StreamEncryptionKeys>| {
			let mut block = [0; 16];
			keys?.apply(active, SeqNumber::new_truncate(0), &mut block)?;
			Some(block)
		};
		if probe(self.receiver.stream_keys()) != probe(self.sender.stream_keys()) {
			return Err("ReceiverHoldsActiveKey");
		}
		Ok(())
	}
}

impl Explore for KeyRotation {
	fn events(&self, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([Send, Skip, DeliverData]);
		for i in 0..self.requests.len() {
			out.extend([DeliverRequest(i), LoseRequest(i)]);
		}
		for i in 0..self.responses.len() {
			out.extend([DeliverResponse(i), LoseResponse(i)]);
		}
		out.extend((0..self.announced.len()).map(ReplayRequest));
		out.extend((0..self.acknowledged.len()).map(ReplayResponse));
	}

	fn transition(&self, _: &Event, next: &Self, _: &[()]) -> Result<(), &'static str> {
		// An AES-CTR keystream encrypts one packet.
		if let Some(keystream) = next.keystreams.get(self.keystreams.len())
			&& self.keystreams.contains(keystream)
		{
			return Err("KeystreamReused");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	Send,
	Data,
	Request,
	Response,
}

impl Fair for KeyRotation {
	type Class = Class;

	fn fairness(&self, event: &Event) -> Option<Class> {
		match event {
			Event::Send => Some(Class::Send),
			Event::DeliverData => Some(Class::Data),
			Event::DeliverRequest(_) => Some(Class::Request),
			Event::DeliverResponse(_) => Some(Class::Response),
			_ => None,
		}
	}

	fn strong(_: &Class) -> bool {
		false
	}
}

const MAX_STATES: usize = 500_000;

/// Checks every rule, and that the sender switches keys unless dropped packets used up its
/// first, returning the states it visited.
fn check(budget: Budget) -> usize {
	let rotates = [Property::eventually("Rotates", |model: &KeyRotation| {
		model.rotations >= 1 || model.expired
	})];
	klaw::checker(KeyRotation::new(budget))
		.max_states(MAX_STATES)
		.live(&rotates)
		.unwrap()
		.distinct
}

/// Whether some state of a model with `budget` reaches `goal`.
fn reaches(budget: Budget, goal: fn(&KeyRotation) -> bool) -> bool {
	klaw::checker(KeyRotation::new(budget))
		.max_states(MAX_STATES)
		.find(|model, _| goal(model))
		.unwrap()
		.is_some()
}

/// A lost announcement or response delays a rotation, but the sender retries until answered.
#[test]
fn key_rotation_survives_loss() {
	let budget = Budget {
		packets: 10,
		losses: 1,
		..Budget::default()
	};
	assert!(check(budget.clone()) > 1_000);
	assert!(reaches(budget.clone(), |m| m.rotations >= 2 && m.lost > 0));
	// The sender switches keys with packets under the previous one still in flight.
	assert!(reaches(budget, |m| m.rotations >= 1
		&& m.data
			.iter()
			.any(|data| data.message.packet.encryption != m.state().active_sek)));
}

/// Key material arriving again, however old, changes neither side's keys.
#[test]
fn key_rotation_ignores_replays() {
	let budget = Budget {
		packets: 9,
		replays: 1,
		..Budget::default()
	};
	assert!(check(budget.clone()) > 1_000);
	assert!(reaches(budget, |m| m.replayed_back >= Some(2)));
}

/// Packets dropped before their first send count toward a key's sequence space, so the sender
/// stops before its IVs wrap.
#[test]
fn key_rotation_expires_before_reuse() {
	let budget = Budget {
		packets: 7,
		skips: 2,
		..Budget::default()
	};
	assert!(check(budget.clone()) > 1_000);
	assert!(reaches(budget, |m| m.expired));
}
