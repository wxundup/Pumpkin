//! UDP sockets the server reads for the plugin.
//!
//! A `std::net::UdpSocket` works in a plugin too, but it can only be polled from a task, once per
//! tick at most. The server calls the handler of these sockets as soon as datagrams arrive.
//!
//! ```rust,ignore
//! static SOCKET: OnceLock<UdpSocket> = OnceLock::new();
//!
//! let socket = UdpSocket::bind("0.0.0.0:24454".parse()?, |_server| {
//!     if let Some(socket) = SOCKET.get() {
//!         for (from, data) in socket.receive(256) {
//!             let _ = socket.send_to(from, &data);
//!         }
//!     }
//! })?;
//! let _ = SOCKET.set(socket);
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use crate::scheduler::TASK_HANDLERS;
use crate::wit::pumpkin::plugin::context::Server;
use crate::wit::pumpkin::plugin::udp;

/// A bound UDP socket. Dropping it closes it.
pub struct UdpSocket(udp::UdpSocket);

impl UdpSocket {
    /// Binds a socket and calls `on_datagrams` whenever datagrams have arrived.
    ///
    /// One call can stand for many datagrams, so the handler should call [`Self::receive`] until
    /// it returns nothing. Needs the `network.udp.bind` permission.
    ///
    /// # Errors
    /// Returns the reason when the server refuses the address or cannot bind it.
    pub fn bind<F>(address: SocketAddr, on_datagrams: F) -> Result<Self, String>
    where
        F: Fn(Server) + Send + Sync + 'static,
    {
        let handler_id = TASK_HANDLERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .register(Arc::new(on_datagrams));
        udp::UdpSocket::bind(&address.to_string(), handler_id).map(Self)
    }

    /// Takes up to `max` waiting datagrams, oldest first. Never waits.
    #[must_use]
    pub fn receive(&self, max: u32) -> Vec<(SocketAddr, Vec<u8>)> {
        self.0
            .receive(max)
            .into_iter()
            .filter_map(|datagram| Some((datagram.address.parse().ok()?, datagram.data)))
            .collect()
    }

    /// Sends `data` to `address` without waiting.
    ///
    /// # Errors
    /// Returns the reason when the plugin may not send there or the send buffer is full.
    pub fn send_to(&self, address: SocketAddr, data: &[u8]) -> Result<(), String> {
        self.0.send_to(&address.to_string(), data)
    }

    /// The address the socket is bound to, with the real port when it was bound to port 0.
    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.0.local_address()?.parse().ok()
    }
}
