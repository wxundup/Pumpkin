//! The translator for 26.1, 26.1.1 and 26.1.2 clients. `translate.rs` is built once for each version, over that
//! version's tables. The packet layouts it writes are those of 26.2, which 26.1 shares.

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
) -> super::buf::Res<Option<(i32, Vec<u8>)>> {
    if state == pumpkin_protocol::ConnectionState::Login
        && id == pumpkin_data::packet::clientbound::login::LOGIN_FINISHED.0
    {
        let mut tx = super::buf::Tx::new(payload);
        tx.copy(16)?;
        tx.copy_string()?;
        tx.copy_list(|tx| {
            tx.copy_string()?;
            tx.copy_string()?;
            if tx.copy_bool()? {
                tx.copy_string()?;
            }
            Ok(())
        })?;
        tx.take(16)?; // Session UUID was added in 26.2.
        if !tx.input.is_empty() {
            return Err(super::buf::Malformed);
        }
        return Ok(Some((id, tx.out)));
    }
    let mut translated = translate::clientbound(state, id, payload)?;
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
