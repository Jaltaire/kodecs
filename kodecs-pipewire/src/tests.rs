//! The client against the real `libpipewire-0.3.so.0` and a private headless daemon.

use crate::{
	Error,
	context::ContextRc,
	core::{CoreRc, PW_ID_CORE},
	keys,
	loop_::Timeout,
	main_loop::MainLoopRc,
	metadata::Metadata,
	node::Node,
	permissions::PermissionFlags,
	properties::properties,
	proxy::{Proxy, ProxyT},
	registry::{GlobalObject, RegistryRc},
	spa::{
		self,
		param::{
			ParamType,
			format::{FormatProperties as F, MediaSubtype, MediaType},
			format_utils,
			video::{VideoFormat, VideoInfoRaw},
		},
		pod::{self, Object, Pod, Property, Value, serialize::PodSerializer},
		utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes, dict::DictRef},
	},
	stream::{ListenerLocalBuilder, StreamFlags, StreamListener, StreamRc, StreamState},
	types::ObjectType,
};
use std::{
	cell::{Cell, OnceCell, RefCell},
	io::{BufRead, BufReader},
	os::unix::{net::UnixStream, process::CommandExt},
	panic::AssertUnwindSafe,
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	rc::Rc,
	sync::{
		atomic::{AtomicUsize, Ordering},
		mpsc,
	},
	time::Duration,
};

/// A daemon with only the modules a client needs, no hardware, and no D-Bus.
/// `context.exec` runs after every module and object loads, so its output marks readiness.
const CONFIG: &str = r#"
context.properties = {
	core.daemon = true
	core.name = pipewire-0
	support.dbus = false
	mem.allow-mlock = false
}
context.spa-libs = {
	support.* = support/libspa-support
}
context.modules = [
	{ name = libpipewire-module-protocol-native }
	{ name = libpipewire-module-access }
	{ name = libpipewire-module-metadata }
	{ name = libpipewire-module-spa-node-factory }
	{ name = libpipewire-module-client-node }
	{ name = libpipewire-module-link-factory }
]
context.objects = [
	{ factory = metadata args = { metadata.name = default } }
]
context.exec = [
	{ path = "echo" args = "ready" }
]
"#;

/// Bounds a test that would otherwise wait forever on a broken daemon.
const DEADLINE: Duration = Duration::from_secs(10);

struct Daemon {
	child: Child,
	dir: PathBuf,
}

impl Daemon {
	fn start() -> Self {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		// An aborted run can leave a directory behind for a later process with the same PID,
		// so skip names that exist; `create_dir` still claims each one exclusively.
		let dir = loop {
			// Not `temp_dir()`: a deep `TMPDIR` pushes the daemon's sockets past the `sun_path` limit.
			let dir = Path::new("/tmp").join(format!(
				"kodecs-pipewire-{}-{}",
				std::process::id(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			match std::fs::create_dir(&dir) {
				Ok(()) => break dir,
				Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
				Err(error) => panic!("create {}: {error}", dir.display()),
			}
		};
		// The longest socket the daemon binds; `sun_path` holds 108 bytes including the NUL.
		let longest = dir.join("pipewire-0-manager");
		assert!(
			longest.as_os_str().len() < 108,
			"{} overflows sun_path",
			longest.display()
		);
		std::fs::write(dir.join("pipewire.conf"), CONFIG).unwrap();
		let mut command = Command::new("pipewire");
		command
			// Keep the host's runtime directory, configuration, and session bus out.
			.env("XDG_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_CONFIG_DIR", &dir)
			.env("XDG_CONFIG_HOME", &dir)
			.env_remove("DBUS_SESSION_BUS_ADDRESS")
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.process_group(0);
		// A panic inside a PipeWire callback aborts the test process before `Drop` runs,
		// so the kernel kills the daemon when its spawning thread dies.
		// SAFETY: prctl is async-signal-safe and touches no parent state.
		unsafe {
			command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
				0 => Ok(()),
				_ => Err(std::io::Error::last_os_error()),
			});
		}
		let child = command.spawn().expect("the Nix dev shell provides the pipewire daemon");
		let mut daemon = Self { child, dir };
		let stdout = daemon.child.stdout.take().unwrap();
		let (tx, rx) = mpsc::channel();
		std::thread::spawn(move || {
			let mut line = String::new();
			let _ = tx.send(BufReader::new(stdout).read_line(&mut line).map(|_| line));
		});
		let line = rx
			.recv_timeout(DEADLINE)
			.expect("pipewire never signalled readiness")
			.unwrap();
		assert_eq!(line, "ready\n", "pipewire exited: {:?}", daemon.child.try_wait());
		daemon
	}

	fn socket(&self) -> PathBuf {
		self.dir.join("pipewire-0")
	}
}

impl Drop for Daemon {
	fn drop(&mut self) {
		// Only the daemon this test spawned, by its PID.
		let _ = self.child.kill();
		let _ = self.child.wait();
		let _ = std::fs::remove_dir_all(&self.dir);
	}
}

/// A main loop that quits with a failure once [`DEADLINE`] passes.
pub(crate) fn run(mainloop: &MainLoopRc) {
	let expired = Rc::new(Cell::new(false));
	let timer = mainloop.loop_().add_timer({
		let mainloop = mainloop.downgrade();
		let expired = expired.clone();
		move |_| {
			expired.set(true);
			mainloop.upgrade().unwrap().quit();
		}
	});
	timer.update_timer(Some(DEADLINE), None).into_result().unwrap();
	mainloop.run();
	assert!(!expired.get(), "timed out");
}

fn setup() -> (Daemon, MainLoopRc, ContextRc) {
	crate::loader::load_test();
	crate::init();
	let daemon = Daemon::start();
	let mainloop = MainLoopRc::new(None).unwrap();
	let context = ContextRc::new(&mainloop, None).unwrap();
	(daemon, mainloop, context)
}

/// A main loop that lives for the process. `lsan.supp` names this function, so keep its name.
#[inline(never)]
fn leak_main_loop(mainloop: &MainLoopRc) -> &'static MainLoopRc {
	Box::leak(Box::new(mainloop.clone()))
}

fn serialize(object: Object) -> Vec<u8> {
	PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
		.unwrap()
		.0
		.into_inner()
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn registry_and_default_metadata() {
	let (daemon, mainloop, context) = setup();
	// cpal's path: name the socket in the connection properties.
	let socket = daemon.socket();
	let core = context
		.connect_rc(Some(properties! { *keys::REMOTE_NAME => socket.to_str().unwrap() }))
		.unwrap();
	let registry = core.get_registry_rc().unwrap();

	let types = Rc::new(RefCell::new(Vec::new()));
	let changes = Rc::new(RefCell::new(Vec::new()));
	let bound = Rc::new(RefCell::new(None));
	let _listener = registry
		.add_listener_local()
		.global({
			let registry = registry.downgrade();
			let (types, changes, bound, mainloop) =
				(types.clone(), changes.clone(), bound.clone(), mainloop.downgrade());
			move |global| {
				types.borrow_mut().push(global.type_.clone());
				let name = global.props.and_then(|props| props.get("metadata.name"));
				if global.type_ != ObjectType::Metadata || name != Some("default") {
					return;
				}
				let metadata: Metadata = registry.upgrade().unwrap().bind(global).unwrap();
				let listener = metadata
					.add_listener_local()
					.property({
						let (changes, mainloop) = (changes.clone(), mainloop.upgrade().unwrap().downgrade());
						move |subject, key, type_, value| {
							changes.borrow_mut().push((
								subject,
								key.map(str::to_owned),
								type_.map(str::to_owned),
								value.map(str::to_owned),
							));
							mainloop.upgrade().unwrap().quit();
							0
						}
					})
					.register();
				metadata
					.set_property(
						0,
						"default.audio.sink",
						Some("Spa:String:JSON"),
						Some(r#"{"name":"kodecs"}"#),
					)
					.unwrap();
				*bound.borrow_mut() = Some((metadata, listener));
			}
		})
		.register();
	run(&mainloop);

	assert!(types.borrow().contains(&ObjectType::Core));
	assert_eq!(
		*changes.borrow(),
		[(
			0,
			Some("default.audio.sink".to_owned()),
			Some("Spa:String:JSON".to_owned()),
			Some(r#"{"name":"kodecs"}"#.to_owned())
		)]
	);
}

/// A proxy for the link-factory objects that connect the test's streams without a session manager.
struct Link(Proxy);

impl ProxyT for Link {
	fn type_() -> ObjectType {
		ObjectType::Link
	}
	fn upcast(self) -> Proxy {
		self.0
	}
	fn upcast_ref(&self) -> &Proxy {
		&self.0
	}
	unsafe fn from_proxy_unchecked(proxy: Proxy) -> Self {
		Self(proxy)
	}
}

const SIZE: Rectangle = Rectangle { width: 64, height: 48 };
const STRIDE: u32 = SIZE.width * 4;
const FRAME: u32 = STRIDE * SIZE.height;

fn video_format(format: VideoFormat, size: Value) -> Vec<u8> {
	serialize(pod::object!(
		SpaTypes::ObjectParamFormat,
		ParamType::EnumFormat,
		pod::property!(F::MediaType, Id, MediaType::Video),
		pod::property!(F::MediaSubtype, Id, MediaSubtype::Raw),
		pod::property!(F::VideoFormat, Id, format),
		Property::new(F::VideoSize.as_raw(), size),
		pod::property!(F::VideoFramerate, Fraction, Fraction { num: 30, denom: 1 }),
	))
}

fn buffers() -> Vec<u8> {
	let data = (1 << spa::buffer::DataType::MemFd.as_raw()) | (1 << spa::buffer::DataType::MemPtr.as_raw());
	serialize(Object {
		type_: SpaTypes::ObjectParamBuffers.as_raw(),
		id: ParamType::Buffers.as_raw(),
		properties: vec![
			Property::new(spa::sys::SPA_PARAM_BUFFERS_buffers, Value::Int(4)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_size, Value::Int(FRAME as i32)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_stride, Value::Int(STRIDE as i32)),
			Property::new(
				spa::sys::SPA_PARAM_BUFFERS_dataType,
				Value::Choice(pod::ChoiceValue::Int(Choice(
					ChoiceFlags::empty(),
					ChoiceEnum::Flags {
						default: data,
						flags: Vec::new(),
					},
				))),
			),
		],
	})
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn video_stream_negotiates_and_flows() {
	let (daemon, mainloop, context) = setup();
	// moq-video's path: hand over an already connected socket, as the portal does.
	let core = context
		.connect_fd_rc(UnixStream::connect(daemon.socket()).unwrap().into(), None)
		.unwrap();
	let registry = core.get_registry_rc().unwrap();
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	let source = StreamRc::new(core.clone(), "kodecs-source", video.clone()).unwrap();
	let sink = StreamRc::new(core.clone(), "kodecs-sink", video).unwrap();

	// Each stream's user data counts the frames it processed.
	fn listen<'a>(stream: &'a StreamRc, role: &'static str) -> ListenerLocalBuilder<'a, Cell<u32>> {
		stream
			.add_local_listener_with_user_data(Cell::new(0))
			.param_changed(move |stream, _, id, param| {
				let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
					return;
				};
				assert_eq!(
					format_utils::parse_format(param).unwrap(),
					(MediaType::Video, MediaSubtype::Raw)
				);
				let mut info = VideoInfoRaw::new();
				info.parse(param).unwrap();
				assert_eq!((info.format(), info.size()), (VideoFormat::BGRx, SIZE), "{role}");
				let buffers = buffers();
				stream
					.update_params(&mut [Pod::from_bytes(&buffers).unwrap()])
					.unwrap_or_else(|e| panic!("{role}: {e}"));
			})
			.state_changed(move |_, _, _, new| {
				assert!(!matches!(new, StreamState::Error(_)), "{role}: {new:?}");
			})
	}

	let received = Rc::new(Cell::new(None));
	// libpipewire 1.x caches the first `process` callback outside the hook list, until the hook's
	// own `removed` forgets it; a stale cache would call this freed closure instead of the next.
	drop(
		source
			.add_local_listener::<()>()
			.process(|_, _| panic!("a dropped listener processed"))
			.register()
			.unwrap(),
	);
	let _source = listen(&source, "source")
		.process(|stream, frames| {
			let Some(mut buffer) = stream.dequeue_buffer() else {
				return;
			};
			frames.set(frames.get() + 1);
			buffer.data_mut(0).expect("mapped buffer").fill(frames.get() as u8);
			let chunk = buffer.chunk_mut(0).unwrap();
			*chunk.offset_mut() = 0;
			*chunk.size_mut() = FRAME;
			*chunk.stride_mut() = STRIDE as i32;
		})
		.register()
		.unwrap();
	// The sink's only owner, which its first frame drops.
	let owner = Rc::new(RefCell::new(None));
	// Whether disconnecting and running the loop, which would unmap the borrowed buffer, panicked,
	// whether dropping the sink's last owner did, and the sink's name after that drop.
	let refused = Rc::new(RefCell::new(None));
	// Whether the input buffer lent writable bytes, and the error from disconnecting after
	// returning it, which libpipewire would still use the node after.
	let released = Rc::new(Cell::new(None));
	let sink_listener = Rc::new(
		listen(&sink, "sink")
			.process({
				let (received, refused, released, owner, mainloop) = (
					received.clone(),
					refused.clone(),
					released.clone(),
					owner.clone(),
					mainloop.downgrade(),
				);
				move |stream, _| {
					let Some(mut buffer) = stream.dequeue_buffer() else {
						return;
					};
					// The stream lives until this first callback returns.
					if received.get().is_some() {
						return;
					}
					let panics = |action: &dyn Fn()| std::panic::catch_unwind(AssertUnwindSafe(action)).is_err();
					let mainloop = mainloop.upgrade().unwrap();
					*refused.borrow_mut() = Some((
						panics(&|| drop(stream.disconnect())),
						panics(&|| {
							mainloop.loop_().iterate(Timeout::None);
						}),
						panics(&|| drop(owner.borrow_mut().take())),
						stream.name(),
					));
					// Destroying the stream would have unmapped the buffer.
					let data = &buffer.datas()[0];
					let size = data.chunk().expect("chunk").size() as usize;
					let bytes = &data.data().expect("mapped buffer")[..size];
					received.set(Some((size, bytes[0], bytes.iter().all(|&b| b == bytes[0]))));
					let writable = buffer.data_mut(0).is_some();
					drop(buffer);
					released.set(Some((writable, errno(stream.disconnect()))));
				}
			})
			.register()
			.unwrap(),
	);

	let fixed = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	let range = Value::Choice(pod::ChoiceValue::Rectangle(Choice(
		ChoiceFlags::empty(),
		ChoiceEnum::Range {
			default: Rectangle {
				width: 320,
				height: 240,
			},
			min: Rectangle { width: 1, height: 1 },
			max: Rectangle {
				width: 4096,
				height: 4096,
			},
		},
	)));
	// Two offers prove the pod array reaches C intact: the sink's first is one the source lacks.
	let sink_offers = [VideoFormat::NV12, VideoFormat::BGRx].map(|format| video_format(format, range.clone()));
	// The source drives the graph, so it produces a frame only when triggered.
	source
		.connect(
			Direction::Output,
			None,
			StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
			&mut [Pod::from_bytes(&fixed).unwrap()],
		)
		.unwrap();
	sink.connect(
		Direction::Input,
		None,
		StreamFlags::MAP_BUFFERS,
		&mut sink_offers.each_ref().map(|offer| Pod::from_bytes(offer).unwrap()),
	)
	.unwrap();

	let sink_weak = sink.downgrade();
	*owner.borrow_mut() = Some(sink);

	// With no session manager, link the streams once both expose their ports, and bind
	// the source node to enumerate its formats as moq-video's camera path does. Then act
	// as the source's frame clock, triggering a cycle every frame interval until a frame
	// arrives and the enumerated formats are back.
	let offers = Rc::new(RefCell::new(Vec::new()));
	let linked = RefCell::new(None);
	let clock = mainloop.loop_().add_timer({
		let (source, sink, offers) = (source.downgrade(), sink_weak, offers.clone());
		let (received, sink_listener, mainloop) = (received.clone(), sink_listener.clone(), mainloop.downgrade());
		move |_| {
			// A later iteration destroys the sink its first frame dropped, unlinking its listener.
			if received.get().is_some() && !offers.borrow().is_empty() && !sink_listener.linked() {
				mainloop.upgrade().unwrap().quit();
				return;
			}
			let source = source.upgrade().unwrap();
			let paused = |stream: &StreamRc| matches!(stream.state(), StreamState::Paused | StreamState::Streaming);
			// Linking precedes every frame, so the sink is alive until then.
			let sink = || sink.upgrade().expect("the sink lives until its first frame");
			if linked.borrow().is_none() && paused(&source) && paused(&sink()) {
				let sink = sink();
				let link: Link = core
					.create_object(
						"link-factory",
						&properties! {
							"link.output.node" => source.node_id().to_string(),
							"link.input.node" => sink.node_id().to_string(),
						},
					)
					.unwrap();
				let node: Node = registry
					.bind(&GlobalObject {
						id: source.node_id(),
						permissions: PermissionFlags::empty(),
						type_: ObjectType::Node,
						version: 0,
						props: None::<&DictRef>,
					})
					.unwrap();
				let listener = node
					.add_listener_local()
					.param({
						let offers = offers.clone();
						move |_, id, _, _, param| {
							assert_eq!(id, ParamType::EnumFormat);
							let mut info = VideoInfoRaw::new();
							info.parse(param.unwrap()).unwrap();
							offers.borrow_mut().push((info.format(), info.size()));
						}
					})
					.register();
				node.enum_params(0, Some(ParamType::EnumFormat), 0, u32::MAX);
				*linked.borrow_mut() = Some((link, node, listener));
			}
			if source.state() == StreamState::Streaming {
				source.trigger_process().unwrap();
			}
		}
	});
	let frame = Duration::from_millis(33);
	clock.update_timer(Some(frame), Some(frame)).into_result().unwrap();
	run(&mainloop);

	assert_eq!(*refused.borrow(), Some((true, true, false, "kodecs-sink".to_owned())));
	assert_eq!(released.get(), Some((false, Some(libc::EBUSY))));
	assert!(owner.borrow().is_none());
	let (size, first, uniform) = received.get().unwrap();
	assert_eq!(size, FRAME as usize);
	assert!(first > 0 && uniform);
	assert_eq!(*offers.borrow(), [(VideoFormat::BGRx, SIZE)]);
}

/// The errno a stream call failed with, `None` if it succeeded.
fn errno(result: Result<(), Error>) -> Option<i32> {
	match result {
		Ok(()) => None,
		Err(Error::SpaError(error)) => Some(error.raw_os_error()),
		Err(error) => panic!("not an errno: {error:?}"),
	}
}

/// Connect to the private daemon by its socket path.
fn connect(daemon: &Daemon, context: &ContextRc) -> CoreRc {
	let socket = daemon.socket();
	context
		.connect_rc(Some(properties! { *keys::REMOTE_NAME => socket.to_str().unwrap() }))
		.unwrap()
}

/// Run `mainloop` until the daemon has answered every request sent on `core` before this.
fn roundtrip(mainloop: &MainLoopRc, core: &CoreRc) {
	let pending = core.sync(0).unwrap();
	let _listener = core
		.add_listener_local()
		.done({
			let mainloop = mainloop.downgrade();
			move |id, seq| {
				if id == PW_ID_CORE && seq == pending {
					mainloop.upgrade().unwrap().quit();
				}
			}
		})
		.register();
	run(mainloop);
}

/// The global id of the daemon's `default` metadata.
fn default_metadata(mainloop: &MainLoopRc, core: &CoreRc, registry: &RegistryRc) -> u32 {
	let id = Rc::new(Cell::new(None));
	let _listener = registry
		.add_listener_local()
		.global({
			let id = id.clone();
			move |global| {
				if global.props.and_then(|props| props.get("metadata.name")) == Some("default") {
					id.set(Some(global.id));
				}
			}
		})
		.register();
	roundtrip(mainloop, core);
	id.get().expect("the daemon has default metadata")
}

fn metadata(registry: &RegistryRc, id: u32) -> Metadata {
	registry
		.bind(&GlobalObject {
			id,
			permissions: PermissionFlags::empty(),
			type_: ObjectType::Metadata,
			version: 0,
			props: None::<&DictRef>,
		})
		.unwrap()
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn proxy_and_registry_drop_in_their_own_callbacks() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let id = default_metadata(&mainloop, &core, &registry);

	// A metadata event drops its own proxy, whose destroy event must wait for the callback.
	let owner = Rc::new(RefCell::new(Some(metadata(&registry, id))));
	let events = Rc::new(RefCell::new(Vec::new()));
	let _destroyed = owner
		.borrow()
		.as_ref()
		.unwrap()
		.upcast_ref()
		.add_listener_local()
		.destroy({
			let events = events.clone();
			move || events.borrow_mut().push("destroyed")
		})
		.register();
	let _property = owner
		.borrow()
		.as_ref()
		.unwrap()
		.add_listener_local()
		.property({
			let (owner, events, mainloop) = (owner.clone(), events.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.dropped") {
					drop(owner.borrow_mut().take());
					events.borrow_mut().push("returned");
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	let other = metadata(&registry, id);
	other.set_property(0, "kodecs.dropped", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(*events.borrow(), ["returned", "destroyed"]);

	// A registry event drops the last owner of its registry, likewise.
	drop(registry);
	let owner = Rc::new(RefCell::new(Some(core.get_registry_rc().unwrap())));
	let events = Rc::new(RefCell::new(Vec::new()));
	let registry = owner.borrow().clone().unwrap();
	// A registry is a proxy, but no public handle exposes its destroy event; this borrowed
	// view never destroys it, and leaks only a core reference.
	// SAFETY: the registry is a live proxy `core` made.
	let view = std::mem::ManuallyDrop::new(unsafe {
		Proxy::new(
			std::ptr::NonNull::new(registry.as_raw_ptr().cast()).unwrap(),
			core.clone(),
		)
	});
	let _destroyed = view
		.add_listener_local()
		.destroy({
			let events = events.clone();
			move || events.borrow_mut().push("destroyed")
		})
		.register();
	let _global = registry
		.add_listener_local()
		.global({
			let (owner, events) = (owner.clone(), events.clone());
			move |_| {
				if owner.borrow_mut().take().is_some() {
					events.borrow_mut().push("returned");
				}
			}
		})
		.register();
	drop(registry);
	roundtrip(&mainloop, &core);
	assert_eq!(*events.borrow(), ["returned", "destroyed"]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn listener_outlives_its_proxy() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let id = default_metadata(&mainloop, &core, &registry);

	let first = metadata(&registry, id);
	let stale = first.add_listener_local().property(|_, _, _, _| 0).register();
	drop(first);
	// The daemon confirms the destroy, which frees the proxy unless the listener holds it.
	roundtrip(&mainloop, &core);

	// A freed proxy's memory goes to the next proxy of its size, whose listener list the
	// stale listener would then unlink itself from, dropping this listener with it.
	let second = metadata(&registry, id);
	let changes = Rc::new(Cell::new(0));
	let _listener = second
		.add_listener_local()
		.property({
			let (changes, mainloop) = (changes.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.outlives") {
					changes.set(changes.get() + 1);
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	drop(stale);
	second.set_property(0, "kodecs.outlives", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(changes.get(), 1);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn proxy_keeps_its_core_connected() {
	let (daemon, mainloop, context) = setup();
	let id = {
		let core = connect(&daemon, &context);
		let registry = core.get_registry_rc().unwrap();
		default_metadata(&mainloop, &core, &registry)
	};
	let (metadata, listener) = {
		let core = connect(&daemon, &context);
		let registry = core.get_registry_rc().unwrap();
		let listener = registry.add_listener_local().global(|_| ()).register();
		(metadata(&registry, id), listener)
	};
	// The registry, its core, and this proxy's listeners outlive every handle the test
	// dropped; a stranded proxy would dereference its disconnected core here.
	let changes = Rc::new(Cell::new(0));
	let _changes = metadata
		.add_listener_local()
		.property({
			let (changes, mainloop) = (changes.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.connected") {
					changes.set(changes.get() + 1);
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	assert!(matches!(
		metadata.set_property(0, "kodecs\0connected", None, Some("1")),
		Err(Error::InteriorNul)
	));
	metadata.set_property(0, "kodecs.connected", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(changes.get(), 1);
	drop(metadata);
	drop(listener);
}

thread_local! {
	// Callback environments dropped so far on this test's thread.
	static DROPPED: Cell<u32> = const { Cell::new(0) };
}

/// Counts its drop in [`DROPPED`], read without touching the environment that held it.
struct Canary;

impl Drop for Canary {
	fn drop(&mut self) {
		DROPPED.set(DROPPED.get() + 1);
	}
}

/// Drop the handle in `slot` from its own callback, returning whether the callback's
/// environment survived until the callback returned.
fn drop_self<T>(slot: &RefCell<Option<T>>) -> bool {
	let before = DROPPED.get();
	drop(slot.borrow_mut().take());
	DROPPED.get() == before
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn callbacks_drop_their_own_listener() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let survived = Rc::new(RefCell::new(Vec::new()));

	let registry_slot = Rc::new(RefCell::new(None));
	*registry_slot.borrow_mut() = Some(
		registry
			.add_listener_local()
			.global({
				let (slot, survived, canary) = (Rc::downgrade(&registry_slot), survived.clone(), Canary);
				move |_| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("registry", drop_self(&slot)));
					}
				}
			})
			.register(),
	);

	let core_slot = Rc::new(RefCell::new(None));
	*core_slot.borrow_mut() = Some(
		core.add_listener_local()
			.done({
				let (slot, survived, canary) = (Rc::downgrade(&core_slot), survived.clone(), Canary);
				move |_, _| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("core", drop_self(&slot)));
					}
				}
			})
			.register(),
	);

	let stream = StreamRc::new(
		core.clone(),
		"kodecs-self-drop",
		properties! { *keys::MEDIA_TYPE => "Video" },
	)
	.unwrap();
	let stream_slot = Rc::new(RefCell::new(None));
	*stream_slot.borrow_mut() = Some(
		stream
			.add_local_listener::<()>()
			.state_changed({
				let (slot, survived, canary) = (Rc::downgrade(&stream_slot), survived.clone(), Canary);
				move |_, _, _, _| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("stream", drop_self(&slot)));
					}
				}
			})
			.register()
			.unwrap(),
	);
	// Connecting enters the connecting state from inside this call.
	let video = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	stream
		.connect(
			Direction::Input,
			None,
			StreamFlags::empty(),
			&mut [Pod::from_bytes(&video).unwrap()],
		)
		.unwrap();

	roundtrip(&mainloop, &core);

	// A leaked loop lets the timer own its source.
	let leaked = leak_main_loop(&mainloop);
	let timer_slot = Rc::new(RefCell::new(None));
	let timer = leaked.loop_().add_timer({
		let (slot, survived, canary) = (Rc::downgrade(&timer_slot), survived.clone(), Canary);
		move |_| {
			let _ = &canary;
			if let Some(slot) = slot.upgrade() {
				survived.borrow_mut().push(("timer", drop_self(&slot)));
				leaked.quit();
			}
		}
	});
	timer
		.update_timer(Some(Duration::from_millis(1)), None)
		.into_result()
		.unwrap();
	*timer_slot.borrow_mut() = Some(timer);
	run(&mainloop);
	let mut survived = survived.take();
	survived.sort();
	assert_eq!(
		survived,
		[("core", true), ("registry", true), ("stream", true), ("timer", true)]
	);
	assert_eq!(DROPPED.get(), 4);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn stream_listener_outlives_its_stream() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let stream = StreamRc::new(core, "kodecs-outlived", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let listener = stream.add_local_listener::<()>().drained(|_, _| ()).register().unwrap();
	assert!(listener.linked());
	drop(stream);
	// Destroying the stream unlinked the hook, so dropping the listener leaves the freed list alone.
	assert!(!listener.linked());
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn unconnected_stream_has_no_node() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	assert!(matches!(
		StreamRc::new(core.clone(), "kodecs\0unconnected", video.clone()),
		Err(Error::InteriorNul)
	));
	assert!(matches!(
		core.create_object::<Link>("link\0factory", &video),
		Err(Error::InteriorNul)
	));
	let stream = StreamRc::new(core, "kodecs-unconnected", video).unwrap();
	// Shared owners can put the stream in error, but not with a message C cannot hold.
	assert!(matches!(
		stream.set_error(-libc::EIO, "kodecs\0error"),
		Err(Error::InteriorNul)
	));
	assert_eq!(errno(stream.set_error(libc::EIO, "positive")), Some(libc::EINVAL));
	let unconnected = |stream: &StreamRc| {
		assert!(!stream.is_driving());
		assert_eq!(errno(stream.trigger_process()), Some(libc::ENOTCONN));
		// libpipewire 0.3 dereferences the missing node for both.
		assert_eq!(errno(stream.flush(false)), Some(libc::ENOTCONN));
		assert_eq!(errno(stream.set_control(0, &[])), Some(libc::ENOTCONN));
	};
	unconnected(&stream);

	// PipeWire's realtime flag is refused before it creates a node.
	let realtime = StreamFlags::from_bits_retain(crate::sys::PW_STREAM_FLAG_RT_PROCESS);
	assert!(matches!(
		stream.connect(Direction::Input, None, realtime, &mut []),
		Err(Error::UnsupportedFlags)
	));
	unconnected(&stream);

	stream
		.connect(Direction::Input, None, StreamFlags::DRIVER, &mut [])
		.unwrap();
	assert!(stream.is_driving());
	// libpipewire 0.3 would build a second node over the first.
	assert_eq!(
		errno(stream.connect(Direction::Input, None, StreamFlags::DRIVER, &mut [])),
		Some(libc::EBUSY)
	);
	stream.disconnect().unwrap();
	unconnected(&stream);

	// A data loop would run the `!Send` process callback on its own thread.
	let core = connect(&daemon, &context);
	let realtime = StreamRc::new(
		core,
		"kodecs-data-loop",
		properties! { *keys::MEDIA_TYPE => "Video", "node.loop.class" => "data.rt" },
	)
	.unwrap();
	assert_eq!(
		errno(realtime.connect(Direction::Input, None, StreamFlags::empty(), &mut [])),
		Some(libc::ENOTSUP)
	);
	unconnected(&realtime);
}

/// Client configuration that puts one stream's node on a data loop, through `node.rules`,
/// which changes the node's properties but not the stream's.
const NODE_RULES: &str = r#"
node.rules = [
	{
		matches = [ { node.name = "kodecs-node-rules" } ]
		actions = { update-props = { node.loop.class = "data.rt" } }
	}
]
"#;

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn node_rules_data_loop_is_refused() {
	let (daemon, mainloop, _) = setup();
	std::fs::write(daemon.dir.join("kodecs-client.conf"), NODE_RULES).unwrap();
	let context = ContextRc::new(
		&mainloop,
		Some(properties! {
			"config.override.prefix" => daemon.dir.to_str().unwrap(),
			"config.override.name" => "kodecs-client.conf",
		}),
	)
	.unwrap();
	let core = connect(&daemon, &context);
	// libpipewire applies `node.rules` before picking the loop only when it builds an adapter,
	// which takes a raw audio or video format.
	let format = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	let stream = |name| {
		let properties = properties! { *keys::MEDIA_TYPE => "Video", *keys::NODE_NAME => name };
		let stream = StreamRc::new(core.clone(), name, properties).unwrap();
		let result = stream.connect(
			Direction::Input,
			None,
			StreamFlags::empty(),
			&mut [Pod::from_bytes(&format).unwrap()],
		);
		(stream, result)
	};

	// The rule matches only its own node.
	let (main, result) = stream("kodecs-main-loop");
	result.unwrap();
	main.disconnect().unwrap();

	let (rules, result) = stream("kodecs-node-rules");
	assert_eq!(rules.properties().get("node.loop.class"), Some("main"));
	if crate::loader::stream_get_data_loop().is_some() {
		assert_eq!(errno(result), Some(libc::ENOTSUP));
		assert!(!rules.is_driving());
		assert_eq!(errno(rules.flush(false)), Some(libc::ENOTCONN));
	} else {
		// Before 1.1 every node runs on the main loop.
		result.unwrap();
	}
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn properties_are_snapshots() {
	let (daemon, _mainloop, context) = setup();
	// Each value is long enough that a freed copy loses its first bytes to the allocator.
	const OLD: &str = "kodecs-snapshot-old-value";
	context.update_properties(properties! { "kodecs.snapshot" => OLD }.dict());
	let props = context.properties();
	let value = props.get("kodecs.snapshot").unwrap();
	context.update_properties(properties! { "kodecs.snapshot" => "kodecs-snapshot-new-value" }.dict());
	assert_eq!(value, OLD);
	assert_eq!(
		context.properties().get("kodecs.snapshot"),
		Some("kodecs-snapshot-new-value")
	);

	// Connecting overwrites `node.async`.
	let core = connect(&daemon, &context);
	let stream = StreamRc::new(
		core,
		"kodecs-snapshot",
		properties! { *keys::MEDIA_TYPE => "Video", "node.async" => OLD },
	)
	.unwrap();
	let props = stream.properties();
	let value = props.get("node.async").unwrap();
	stream
		.connect(Direction::Input, None, StreamFlags::empty(), &mut [])
		.unwrap();
	assert_eq!(value, OLD);
	assert_eq!(stream.properties().get("node.async"), Some("true"));
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn owners_dropped_in_callbacks() {
	let (daemon, mainloop, context) = setup();

	// A core event drops the last owners of its core and their context.
	let core = connect(&daemon, &context);
	let owners = Rc::new(RefCell::new(Some((core.clone(), context))));
	let pending = core.sync(0).unwrap();
	let _core_listener = core
		.add_listener_local()
		.done({
			let (owners, mainloop) = (owners.clone(), mainloop.downgrade());
			move |id, seq| {
				if id == PW_ID_CORE && seq == pending {
					drop(owners.borrow_mut().take());
					mainloop.upgrade().unwrap().quit();
				}
			}
		})
		.register();
	drop(core);
	run(&mainloop);
	assert!(owners.borrow().is_none());

	// A stream event drops the last owner of its stream, which owns the last core and context.
	let context = ContextRc::new(&mainloop, None).unwrap();
	let core = connect(&daemon, &context);
	drop(context);
	let stream = StreamRc::new(core, "kodecs-dropped", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let owner = Rc::new(RefCell::new(None));
	// Whether the listener was still linked after the drop, which destroying the stream undoes.
	let linked = Rc::new(Cell::new(None));
	let stream_listener: Rc<OnceCell<StreamListener<()>>> = Rc::default();
	let registered = stream
		.add_local_listener::<()>()
		.state_changed({
			let (owner, linked, listener, mainloop) = (
				owner.clone(),
				linked.clone(),
				Rc::downgrade(&stream_listener),
				mainloop.downgrade(),
			);
			move |stream, _, _, new| {
				if new == StreamState::Paused {
					drop(owner.borrow_mut().take());
					// The stream lives until this callback returns.
					linked.set(Some(listener.upgrade().unwrap().get().unwrap().linked()));
					assert_eq!(stream.name(), "kodecs-dropped");
					mainloop.upgrade().unwrap().quit();
				}
			}
		})
		.register()
		.unwrap();
	assert!(stream_listener.set(registered).is_ok());
	stream
		.connect(Direction::Input, None, StreamFlags::empty(), &mut [])
		.unwrap();
	*owner.borrow_mut() = Some(stream);
	run(&mainloop);
	assert_eq!(linked.get(), Some(true));
	// The loop destroyed the stream once its callback returned, unlinking its listener.
	assert!(!stream_listener.get().unwrap().linked());
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn disconnect_during_connect_is_refused() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let stream = StreamRc::new(core, "kodecs-reentrant", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let refused = Rc::new(RefCell::new(Vec::new()));
	let _listener = stream
		.add_local_listener::<()>()
		.state_changed({
			let refused = refused.clone();
			move |stream, _, _, new| {
				// `connect` emits this before it builds the node it goes on to use.
				if new == StreamState::Connecting {
					refused.borrow_mut().push(errno(stream.disconnect()));
				}
			}
		})
		.register()
		.unwrap();
	stream
		.connect(Direction::Input, None, StreamFlags::DRIVER, &mut [])
		.unwrap();
	assert_eq!(*refused.borrow(), [Some(libc::EBUSY)]);
	assert!(stream.is_driving());
	stream.disconnect().unwrap();
	assert!(!stream.is_driving());
}
