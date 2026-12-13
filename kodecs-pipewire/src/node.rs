// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Nodes are media processing elements that consume or produce buffers with data such as audio or
//! video.
//!
//! For receiving and consuming or producting and sending data from/to PipeWire, see
//! [streams](crate::stream).
//!
//! This module contains wrappers for [`pw_node`](crate::sys::pw_node) and related items.

use bitflags::bitflags;
use libc::c_void;
use std::{borrow::Cow, ptr};
use std::{fmt, mem};

use crate::listener::{Registration, dispatch};

use crate::spa::{pod::Pod, spa_interface_call_method};
use crate::{
	proxy::{Listener, Proxy},
	types::ObjectType,
};

/// A [proxy][Proxy] to a [node](self).
#[derive(Debug)]
pub struct Node {
	proxy: Proxy,
}

impl Node {
	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> NodeListenerLocalBuilder<'_> {
		NodeListenerLocalBuilder {
			node: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Subscribe to parameter changes
	///
	/// Automatically emit [`param`](NodeListenerLocalBuilder::param) events for the `ids` when they are changed
	///
	/// # Permissions
	/// Requires [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	// FIXME: Return result?
	pub fn subscribe_params(&self, ids: &[crate::spa::param::ParamType]) {
		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				subscribe_params,
				ids.as_ptr() as *mut _,
				// Clamping never matters: `u32::MAX` ids would fill 16 GiB.
				u32::try_from(ids.len()).unwrap_or(u32::MAX)
			);
		}
	}

	/// Enumerate node parameters
	///
	/// Start enumeration of node parameters. For each param, a
	/// [`param`](NodeListenerLocalBuilder::param) event will be emitted.
	///
	/// # Permissions
	/// Requires [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	///
	/// # Parameters
	/// `seq`: a sequence number to place in the reply \
	/// `id`: the parameter id to enum, or [`None`] to allow any id \
	/// `start`: the start index or 0 for the first param \
	/// `num`: the maximum number of params to retrieve ([`u32::MAX`] may be used to retrieve all params)
	// FIXME: Add filter parameter
	// FIXME: Return result?
	pub fn enum_params(&self, seq: i32, id: Option<crate::spa::param::ParamType>, start: u32, num: u32) {
		let id = id.map(|id| id.as_raw()).unwrap_or(crate::constants::ID_ANY);

		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				enum_params,
				seq,
				id,
				start,
				num,
				std::ptr::null()
			);
		}
	}

	/// Set a parameter on the node.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) permissions on the node.
	pub fn set_param(&self, id: crate::spa::param::ParamType, flags: u32, param: &Pod) {
		unsafe {
			spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_node_methods,
				set_param,
				id.as_raw(),
				flags,
				param.as_raw_ptr()
			);
		}
	}
}

crate::proxy::impl_proxy_wrapper!(Node, ObjectType::Node);

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	info: Option<Box<dyn Fn(&NodeInfoRef)>>,
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	param: Option<Box<dyn Fn(i32, crate::spa::param::ParamType, u32, u32, Option<&Pod>)>>,
}

/// A builder for registering node event callbacks.
///
/// Use [`Node::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`NodeListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::node::Node;
/// # use kodecs_pipewire::spa::pod::Pod;
/// # fn example(node: Node) {
/// let node_listener = node.add_listener_local()
///     .info(|info| println!("New node info: {info:?}"))
///     .param(|seq, param_type, index, next, param| {
///         println!("New node param: seq {seq}, param type {param_type:?}, index {index}, next {next}, param {:?}",
///             param.map(Pod::as_bytes));
///     })
///     .register();
/// # }
/// ```
pub struct NodeListenerLocalBuilder<'a> {
	node: &'a Node,
	cbs: ListenerLocalCallbacks,
}

/// Node information borrowed for the duration of an info callback.
#[repr(transparent)]
pub struct NodeInfoRef(crate::sys::pw_node_info);

impl NodeInfoRef {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_node_info {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_node_info {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Global ID of this node.
	pub fn id(&self) -> u32 {
		self.0.id
	}

	/// Maximum number of input ports.
	pub fn max_input_ports(&self) -> u32 {
		self.0.max_input_ports
	}

	/// Maximum number of output ports.
	pub fn max_output_ports(&self) -> u32 {
		self.0.max_output_ports
	}

	/// Fields updated by this event.
	pub fn change_mask(&self) -> NodeChangeMask {
		NodeChangeMask::from_bits_retain(self.0.change_mask)
	}

	/// Current number of input ports.
	pub fn n_input_ports(&self) -> u32 {
		self.0.n_input_ports
	}

	/// Current number of output ports.
	pub fn n_output_ports(&self) -> u32 {
		self.0.n_output_ports
	}

	/// Current processing state and any daemon error message.
	pub fn state(&self) -> NodeState<'_> {
		match self.0.state {
			crate::sys::PW_NODE_STATE_ERROR => NodeState::Error(unsafe { crate::lossy(self.0.error) }),
			crate::sys::PW_NODE_STATE_CREATING => NodeState::Creating,
			crate::sys::PW_NODE_STATE_SUSPENDED => NodeState::Suspended,
			crate::sys::PW_NODE_STATE_IDLE => NodeState::Idle,
			crate::sys::PW_NODE_STATE_RUNNING => NodeState::Running,
			raw => NodeState::Unknown(raw),
		}
	}

	/// Node properties, if supplied in this event.
	pub fn props(&self) -> Option<&crate::spa::utils::dict::DictRef> {
		let props_ptr: *mut crate::spa::utils::dict::DictRef = self.0.props.cast();
		ptr::NonNull::new(props_ptr).map(|ptr| unsafe { ptr.as_ref() })
	}

	/// Get the param infos for the node.
	pub fn params(&self) -> &[crate::spa::param::ParamInfo] {
		unsafe {
			let params_ptr = self.0.params;

			if params_ptr.is_null() {
				&[]
			} else {
				std::slice::from_raw_parts(params_ptr as *const _, self.0.n_params as usize)
			}
		}
	}
}

impl fmt::Debug for NodeInfoRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("NodeInfoRef")
			.field("id", &self.id())
			.field("max-input-ports", &self.max_input_ports())
			.field("max-output-ports", &self.max_output_ports())
			.field("change-mask", &self.change_mask())
			.field("n-input-ports", &self.n_input_ports())
			.field("n-output-ports", &self.n_output_ports())
			.field("state", &self.state())
			.field("props", &self.props())
			.field("params", &self.params())
			.finish()
	}
}

bitflags! {
	/// Fields updated in a node info event.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct NodeChangeMask: u64 {
		/// Input port count changed.
		const INPUT_PORTS = crate::sys::PW_NODE_CHANGE_MASK_INPUT_PORTS as u64;
		/// Output port count changed.
		const OUTPUT_PORTS = crate::sys::PW_NODE_CHANGE_MASK_OUTPUT_PORTS as u64;
		/// Processing state changed.
		const STATE = crate::sys::PW_NODE_CHANGE_MASK_STATE as u64;
		/// Node properties changed.
		const PROPS = crate::sys::PW_NODE_CHANGE_MASK_PROPS as u64;
		/// Parameter information changed.
		const PARAMS = crate::sys::PW_NODE_CHANGE_MASK_PARAMS as u64;
	}
}

/// A node's lifecycle state.
#[derive(Debug)]
#[non_exhaustive]
pub enum NodeState<'a> {
	/// Processing failed, with the daemon message converted lossily to UTF-8.
	Error(Cow<'a, str>),
	/// The node is being initialized.
	Creating,
	/// The node has released its resources.
	Suspended,
	/// The node is ready but not processing.
	Idle,
	/// The node is processing data.
	Running,
	/// A state this crate doesn't name, carrying the daemon's raw value.
	Unknown(i32),
}

/// An owned listener for node events.
///
/// This is created by [`NodeListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its proxy, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct NodeListener {
	_registration: Registration<crate::sys::pw_node_events, ListenerLocalCallbacks>,
}

impl Listener for NodeListener {}

impl<'a> NodeListenerLocalBuilder<'a> {
	/// Set the node `info` event callback of the listener.
	///
	/// # Callback parameters
	/// `info`: Info about the node.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::node::Node;
	/// # fn example(node: Node) {
	/// let node_listener = node.add_listener_local()
	///     .info(|info| println!("New node info: {info:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn info<F>(mut self, info: F) -> Self
	where
		F: Fn(&NodeInfoRef) + 'static,
	{
		self.cbs.info = Some(Box::new(info));
		self
	}

	/// Set the node `param` event callback of the listener.
	///
	/// This event is emitted as a result of [`enum_params`](Node::enum_params) or
	/// [`subscribe_params`](Node::subscribe_params).
	///
	/// # Callback parameters
	/// `seq`: The sequence number of the request  
	/// `param_type`: The param type  
	/// `index`: The param index  
	/// `next`: The param index of the next param  
	/// `param`: The param
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::node::Node;
	/// # use kodecs_pipewire::spa::pod::Pod;
	/// # fn example(node: Node) {
	/// let node_listener = node.add_listener_local()
	///     .param(|seq, param_type, index, next, param| {
	///         println!("New node param: seq {seq}, param type {param_type:?}, index {index}, next {next}, param {:?}",
	///             param.map(Pod::as_bytes));
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn param<F>(mut self, param: F) -> Self
	where
		F: Fn(i32, crate::spa::param::ParamType, u32, u32, Option<&Pod>) + 'static,
	{
		self.cbs.param = Some(Box::new(param));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> NodeListener {
		unsafe extern "C" fn node_events_info(data: *mut c_void, info: *const crate::sys::pw_node_info) {
			unsafe {
				// libpipewire never emits a NULL info, so skipping one costs nothing.
				let Some(info) = ptr::NonNull::new(info.cast_mut()) else {
					return;
				};
				let info = info.cast::<NodeInfoRef>().as_ref();
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.info {
						cb(info)
					}
				});
			}
		}

		unsafe extern "C" fn node_events_param(
			data: *mut c_void,
			seq: i32,
			id: u32,
			index: u32,
			next: u32,
			param: *const crate::spa::sys::spa_pod,
		) {
			unsafe {
				let id = crate::spa::param::ParamType::from_raw(id);
				let param = if !param.is_null() {
					Some(Pod::from_raw(param))
				} else {
					None
				};

				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.param {
						cb(seq, id, index, next, param)
					}
				});
			}
		}

		let e = unsafe {
			let mut e: crate::sys::pw_node_events = mem::zeroed();
			e.version = crate::sys::PW_VERSION_NODE_EVENTS;

			if self.cbs.info.is_some() {
				e.info = Some(node_events_info);
			}
			if self.cbs.param.is_some() {
				e.param = Some(node_events_param);
			}

			e
		};

		let proxy = self.node.proxy.as_ptr();
		// SAFETY: the proxy dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(proxy), |hook, events, data| {
				spa_interface_call_method!(
					proxy,
					crate::sys::pw_node_methods,
					add_listener,
					hook.cast(),
					events,
					data
				);
			})
		};

		NodeListener {
			_registration: registration,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A daemon newer than this crate can send a state it has no name for.
	#[test]
	fn unknown_state_is_not_a_panic() {
		// SAFETY: `pw_node_info` is plain C data; all-zero is a valid empty value.
		let mut raw: crate::sys::pw_node_info = unsafe { std::mem::zeroed() };
		raw.state = 42;
		// SAFETY: `NodeInfoRef` is `repr(transparent)` over `pw_node_info`.
		let info = unsafe { &*std::ptr::addr_of!(raw).cast::<NodeInfoRef>() };
		assert!(matches!(info.state(), NodeState::Unknown(42)));
		assert!(format!("{info:?}").contains("Unknown(42)"));
	}
}
