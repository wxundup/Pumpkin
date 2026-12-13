//! The translator for 26.1, 26.1.1 and 26.1.2 clients. `translate.rs` is built once for each version, over that
//! version's tables. Its packet layouts are those of 26.2, apart from the flag removed here.

#[rustfmt::skip]
#[path = "tables_26_1.rs"]
pub mod tables;
#[expect(
    clippy::duplicate_mod,
    reason = "built once per client version over its tables"
)]
#[path = "translate.rs"]
mod translate;

pub use translate::serverbound;

pub fn clientbound(
    state: pumpkin_protocol::ConnectionState,
    id: i32,
    payload: &[u8],
    zombies: &mut std::collections::HashSet<i32>,
) -> super::buf::Res<Option<(i32, Vec<u8>)>> {
    let mut translated = translate::clientbound(state, id, payload, zombies)?;
    if state == pumpkin_protocol::ConnectionState::Play
        && id == pumpkin_data::packet::clientbound::play::LOGIN.0
        && let Some((_, bytes)) = &mut translated
    {
        // 26.2 added online_mode immediately before enforce_secure_chat.
        let tail = bytes.last().copied().ok_or(super::buf::Malformed)?;
        let keep = bytes.len().checked_sub(2).ok_or(super::buf::Malformed)?;
        bytes.truncate(keep);
        bytes.push(tail);
    }
    Ok(translated)
}
