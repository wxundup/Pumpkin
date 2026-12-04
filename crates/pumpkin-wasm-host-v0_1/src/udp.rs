use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use pumpkin_core::server::Server;
use pumpkin_wasm_host_common::plugin::WasmPlugin;
use pumpkin_wasm_host_common::state::{PluginHostState, SocketAddrCheck, SocketAddrUse};
use tokio::net::UdpSocket as TokioUdpSocket;
use wasmtime::component::Resource;

use crate::pumpkin::plugin::udp::{Datagram, Host, HostUdpSocket, UdpSocket};

/// Datagrams kept for a plugin that falls behind. More than this is dropped, as UDP may.
const MAX_QUEUED: usize = 4096;

type Queue = Arc<Mutex<VecDeque<(SocketAddr, Vec<u8>)>>>;

/// A UDP socket the host reads for a plugin.
pub struct PluginUdpSocket {
    socket: Arc<TokioUdpSocket>,
    queue: Queue,
    reader: tokio::task::AbortHandle,
}

impl Drop for PluginUdpSocket {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Moves arriving datagrams into `queue` and calls `wake` once per burst. Ends when `wake`
/// returns false.
async fn read_datagrams<F, Fut>(
    socket: Arc<TokioUdpSocket>,
    queue: Queue,
    allowed: SocketAddrCheck,
    mut wake: F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut buffer = vec![0u8; 65_535];
    loop {
        let mut next = socket.recv_from(&mut buffer).await;
        if next.is_err() {
            // Some systems report a failed send here. Do not spin on an error that stays.
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        }
        let mut queued = false;
        while let Ok((size, from)) = next {
            let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
            if queue.len() >= MAX_QUEUED {
                // The rest stays in the kernel buffer until the plugin catches up.
                break;
            }
            if allowed(from, SocketAddrUse::UdpReceive) {
                queue.push_back((from, buffer.get(..size).unwrap_or_default().to_vec()));
                queued = true;
            }
            drop(queue);
            next = socket.try_recv_from(&mut buffer);
        }
        if queued && !wake().await {
            return;
        }
    }
}

/// Calls the plugin's task handler. False when the plugin is gone or the call failed.
async fn call_task_handler(
    plugin: &Weak<WasmPlugin>,
    server: Arc<Server>,
    handler_id: u32,
) -> bool {
    let Some(plugin) = plugin.upgrade() else {
        return false;
    };
    let function = plugin.instance::<crate::Plugin>().func_handle_task();
    let result = plugin
        .store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let (server_resource, server_rep) = guest.with(|mut store| {
                    let resource = store.data_mut().add(server)?;
                    let rep = resource.rep();
                    Ok::<_, wasmtime::Error>((resource, rep))
                })?;
                let result = guest.call(function, (handler_id, server_resource)).await;
                guest.with(|mut store| {
                    let _ = store
                        .data_mut()
                        .resource_table
                        .delete::<Arc<Server>>(Resource::new_own(server_rep));
                });
                result
            })
        })
        .await;
    if let Err(error) = &result {
        tracing::error!(handler_id, %error, "Wasm UDP handler failed, the socket stops waking it");
    }
    result.is_ok()
}

impl Host for PluginHostState {}

impl HostUdpSocket for PluginHostState {
    fn bind(
        &mut self,
        address: String,
        handler_id: u32,
    ) -> wasmtime::Result<Result<Resource<UdpSocket>, String>> {
        let server = self
            .server
            .clone()
            .ok_or_else(|| wasmtime::Error::msg("Server not available"))?;
        let plugin = self
            .plugin
            .clone()
            .ok_or_else(|| wasmtime::Error::msg("Plugin not found"))?;
        let Ok(address) = address.parse::<SocketAddr>() else {
            return Ok(Err(format!("'{address}' is not an ip:port address")));
        };
        if !(self.socket_addr_check)(address, SocketAddrUse::UdpBind) {
            return Ok(Err(format!(
                "The plugin may not bind UDP {address}. It needs network.udp.bind, and \
                 loopback_only = false for an address that is not loopback"
            )));
        }
        let bound = std::net::UdpSocket::bind(address).and_then(|socket| {
            socket.set_nonblocking(true)?;
            // The tick thread has no runtime of its own.
            let _runtime = server.runtime.enter();
            TokioUdpSocket::from_std(socket)
        });
        let socket = match bound {
            Ok(socket) => Arc::new(socket),
            Err(error) => return Ok(Err(format!("Cannot bind UDP {address}: {error}"))),
        };
        let queue = Queue::default();
        // Not `spawn_task`: the server waits for those at shutdown, and this one never ends.
        let reader = server
            .runtime
            .spawn(read_datagrams(
                socket.clone(),
                queue.clone(),
                self.socket_addr_check.clone(),
                {
                    let server = server.clone();
                    move || {
                        let (plugin, server) = (plugin.clone(), server.clone());
                        async move { call_task_handler(&plugin, server, handler_id).await }
                    }
                },
            ))
            .abort_handle();
        Ok(Ok(self.add(PluginUdpSocket {
            socket,
            queue,
            reader,
        })?))
    }

    fn receive(
        &mut self,
        socket: Resource<UdpSocket>,
        max: u32,
    ) -> wasmtime::Result<Vec<Datagram>> {
        let mut queue = self
            .get(&socket)?
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = queue.len().min(max as usize);
        Ok(queue
            .drain(..count)
            .map(|(from, data)| Datagram {
                address: from.to_string(),
                data,
            })
            .collect())
    }

    fn send_to(
        &mut self,
        socket: Resource<UdpSocket>,
        address: String,
        data: Vec<u8>,
    ) -> wasmtime::Result<Result<(), String>> {
        let Ok(address) = address.parse::<SocketAddr>() else {
            return Ok(Err(format!("'{address}' is not an ip:port address")));
        };
        if !(self.socket_addr_check)(address, SocketAddrUse::UdpSend) {
            return Ok(Err(format!("The plugin may not send UDP to {address}")));
        }
        Ok(self
            .get(&socket)?
            .socket
            .try_send_to(&data, address)
            .map(|_| ())
            .map_err(|error| error.to_string()))
    }

    fn local_address(&mut self, socket: Resource<UdpSocket>) -> wasmtime::Result<Option<String>> {
        Ok(self
            .get(&socket)?
            .socket
            .local_addr()
            .ok()
            .map(|address| address.to_string()))
    }

    fn drop(&mut self, socket: Resource<UdpSocket>) -> wasmtime::Result<()> {
        self.take(socket)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    async fn bound() -> (Arc<TokioUdpSocket>, SocketAddr) {
        let socket = TokioUdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        (Arc::new(socket), address)
    }

    #[tokio::test]
    async fn arriving_datagrams_are_queued_and_wake_the_plugin() {
        let (socket, address) = bound().await;
        let queue = Queue::default();
        let (woken, wakes) = tokio::sync::mpsc::unbounded_channel();
        let reader = tokio::spawn(read_datagrams(
            socket,
            queue.clone(),
            Arc::new(|_, _| true),
            move || {
                let woken = woken.clone();
                async move { woken.send(()).is_ok() }
            },
        ));
        let mut wakes = wakes;

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(b"voice", address).unwrap();
        tokio::time::timeout(Duration::from_secs(5), wakes.recv())
            .await
            .unwrap()
            .unwrap();

        let queued = queue.lock().unwrap().pop_front().unwrap();
        assert_eq!(queued, (sender.local_addr().unwrap(), b"voice".to_vec()));
        reader.abort();
    }

    #[tokio::test]
    async fn a_sender_the_policy_refuses_is_dropped_without_a_wake() {
        let (socket, address) = bound().await;
        let queue = Queue::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let refused = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let refused_address = refused.local_addr().unwrap();
        let reader = tokio::spawn(read_datagrams(
            socket,
            queue.clone(),
            Arc::new(move |from, _| from != refused_address),
            {
                let wakes = wakes.clone();
                move || {
                    wakes.fetch_add(1, Ordering::SeqCst);
                    async { false }
                }
            },
        ));

        refused.send_to(b"no", address).unwrap();
        let allowed = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        allowed.send_to(b"yes", address).unwrap();
        // The reader ends after its first wake, which only the allowed datagram causes.
        tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let queue = queue.lock().unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.front().unwrap().1, b"yes".to_vec());
    }
}
