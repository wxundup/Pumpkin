//! Lets Java clients of older versions play.
//!
//! The server only speaks its own version, 26.4. For a client of another accepted version every
//! packet passes through here: clientbound packets are rewritten from 26.4 to the client's
//! version before they are written, serverbound packets are rewritten to 26.4 before they are
//! handled. Ids are mapped through tables generated from Mojang's data reports
//! (`tools/multiversion/gen_tables.py`).

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use bytes::Bytes;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{ConnectionState, RawPacket};
use pumpkin_util::version::JavaMinecraftVersion;
use tracing::debug;

pub mod buf;
mod v26_1;
mod v26_2;
mod v26_3;

/// The older versions this build can translate, newest first.
pub const TRANSLATED_VERSIONS: &[JavaMinecraftVersion] = &[
    JavaMinecraftVersion::V_26_3,
    JavaMinecraftVersion::V_26_2,
    JavaMinecraftVersion::V_26_1,
];

/// The ids of the zombies a client was sent. Their metadata has another layout in 26.4, and a
/// metadata packet does not name the type of its entity.
pub type Zombies = Mutex<HashSet<i32>>;

type Translated = buf::Res<Option<(i32, Vec<u8>)>>;
type Clientbound = fn(ConnectionState, i32, &[u8], &mut HashSet<i32>) -> Translated;
type Serverbound = fn(ConnectionState, i32, &[u8]) -> Translated;

/// The clientbound and serverbound translators of a version.
fn translators(version: JavaMinecraftVersion) -> Option<(Clientbound, Serverbound)> {
    match version {
        JavaMinecraftVersion::V_26_3 => Some((v26_3::clientbound, v26_3::serverbound)),
        JavaMinecraftVersion::V_26_2 => Some((v26_2::clientbound, v26_2::serverbound)),
        JavaMinecraftVersion::V_26_1 => Some((v26_1::clientbound, v26_1::serverbound)),
        _ => None,
    }
}

/// Whether packets of a client of `version` pass through the translation.
#[must_use]
pub fn translates(version: JavaMinecraftVersion) -> bool {
    TRANSLATED_VERSIONS.contains(&version)
}

/// Login packets are not rewritten. The server writes and reads them in the version of the client,
/// because 26.4 logs in with another key exchange.
#[must_use]
pub const fn is_login(state: ConnectionState) -> bool {
    matches!(state, ConnectionState::Login | ConnectionState::Transfer)
}

/// Whether a client of `version` may log in: the server's own version, or a translated version
/// the configuration lists by name.
#[must_use]
pub fn accepts(version: JavaMinecraftVersion, accepted_versions: &[String]) -> bool {
    version == CURRENT_MC_VERSION
        || (translates(version)
            && accepted_versions
                .iter()
                .any(|name| name.trim() == version.to_string()))
}

/// Rewrites a framed 26.4 packet (id and payload) for a client of `version`.
/// `None` when that client gets no packet.
#[must_use]
pub fn clientbound(
    version: JavaMinecraftVersion,
    state: ConnectionState,
    packet: Bytes,
    zombies: &Zombies,
) -> Option<Bytes> {
    let Some((translate, _)) = translators(version).filter(|_| !is_login(state)) else {
        return Some(packet);
    };
    let mut input = buf::Tx::new(&packet);
    let id = input.read_var_int().ok()?;
    let mut zombies = zombies.lock().unwrap_or_else(PoisonError::into_inner);
    match translate(state, id, input.input, &mut zombies) {
        Ok(Some((id, payload))) => {
            let mut framed = Vec::with_capacity(payload.len() + 3);
            buf::put_var_int(&mut framed, id);
            framed.extend_from_slice(&payload);
            Some(framed.into())
        }
        Ok(None) => None,
        Err(buf::Malformed) => {
            debug!(
                "Dropped clientbound packet {id} in {state:?}: not valid for {CURRENT_MC_VERSION}"
            );
            None
        }
    }
}

/// Rewrites a packet of a client of `version` to 26.4. `None` when the server gets no packet.
#[must_use]
pub fn serverbound(
    version: JavaMinecraftVersion,
    state: ConnectionState,
    packet: &RawPacket,
) -> Option<RawPacket> {
    let Some((_, translate)) = translators(version).filter(|_| !is_login(state)) else {
        return Some(RawPacket {
            id: packet.id,
            payload: packet.payload.clone(),
        });
    };
    match translate(state, packet.id, &packet.payload) {
        Ok(Some((id, payload))) => Some(RawPacket {
            id,
            payload: payload.into(),
        }),
        Ok(None) => None,
        Err(buf::Malformed) => {
            debug!(
                "Dropped serverbound packet {} in {state:?}: not valid for {version}",
                packet.id
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Translates a file of sample packets so that Mojang's own codecs can read the result:
    /// see `pumpkin/versions-test` in the Marked SMP repository. Each line is
    /// `state direction name id hex`. Does nothing unless both variables are set.
    #[test]
    #[expect(clippy::print_stdout, reason = "reports the packets left untranslated")]
    fn translate_samples() {
        use std::fmt::Write;

        let (Ok(input), Ok(output)) = (
            std::env::var("MULTIVERSION_SAMPLES"),
            std::env::var("MULTIVERSION_TRANSLATED"),
        ) else {
            return;
        };
        let version = match std::env::var("MULTIVERSION_VERSION").as_deref() {
            Ok("26.1") => JavaMinecraftVersion::V_26_1,
            Ok("26.2") => JavaMinecraftVersion::V_26_2,
            _ => JavaMinecraftVersion::V_26_3,
        };
        let (clientbound, serverbound) = translators(version).unwrap();
        let mut out = String::new();
        let mut malformed = Vec::new();
        let samples = std::fs::read_to_string(input).unwrap();
        for line in samples.lines() {
            let parts: Vec<&str> = line.split(' ').collect();
            let state = match parts[0] {
                "configuration" => ConnectionState::Config,
                _ => ConnectionState::Play,
            };
            let hex = parts[4].as_bytes();
            let payload: Vec<u8> = hex
                .chunks(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect();
            let id = parts[3].parse().unwrap();
            let result = if parts[1] == "clientbound" {
                clientbound(state, id, &payload, &mut HashSet::new())
            } else {
                serverbound(state, id, &payload)
            };
            let translated = match result {
                Ok(Some((id, bytes))) => {
                    let mut line = format!("{id} ");
                    for byte in &bytes {
                        let _ = write!(line, "{byte:02x}");
                    }
                    line
                }
                Ok(None) => "drop".to_string(),
                Err(_) => {
                    malformed.push(parts[2]);
                    continue;
                }
            };
            let _ = writeln!(out, "{} {} {} {translated}", parts[0], parts[1], parts[2]);
        }
        std::fs::write(output, out).unwrap();
        malformed.dedup();
        println!("not translated: {} {malformed:?}", malformed.len());
    }

    #[test]
    fn only_listed_versions_are_accepted() {
        let listed = vec!["26.2".to_string()];
        assert!(accepts(CURRENT_MC_VERSION, &[]));
        assert!(!accepts(JavaMinecraftVersion::V_26_2, &[]));
        assert!(accepts(JavaMinecraftVersion::V_26_2, &listed));
        assert!(accepts(JavaMinecraftVersion::V_26_1, &["26.1".to_string()]));
        assert!(!accepts(
            JavaMinecraftVersion::V_1_21_11,
            &["1.21.11".to_string()]
        ));
        assert!(!accepts(JavaMinecraftVersion::Unknown, &listed));
    }

    #[test]
    fn current_version_packets_pass_untouched() {
        let packet = Bytes::from_static(&[0x2c, 1, 2, 3]);
        assert_eq!(
            clientbound(
                CURRENT_MC_VERSION,
                ConnectionState::Play,
                packet.clone(),
                &Zombies::default()
            ),
            Some(packet)
        );
    }
}
