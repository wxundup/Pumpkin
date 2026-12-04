//! Lets Java clients of older versions play.
//!
//! The server only speaks its own version, 26.3. For a client of another accepted version every
//! packet passes through here: clientbound packets are rewritten from 26.3 to the client's
//! version before they are queued, serverbound packets are rewritten to 26.3 before they are
//! handled. Ids are mapped through tables generated from Mojang's data reports
//! (`tools/multiversion/gen_tables.py`).

use bytes::Bytes;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{ConnectionState, RawPacket};
use pumpkin_util::version::JavaMinecraftVersion;
use tracing::debug;

pub mod buf;
#[rustfmt::skip]
mod tables_26_2;
mod v26_2;

/// The older versions this build can translate, newest first.
pub const TRANSLATED_VERSIONS: &[JavaMinecraftVersion] = &[JavaMinecraftVersion::V_26_2];

/// Whether packets of a client of `version` pass through the translation.
#[must_use]
pub fn translates(version: JavaMinecraftVersion) -> bool {
    TRANSLATED_VERSIONS.contains(&version)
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

/// Rewrites a framed 26.3 packet (id and payload) for a client of `version`.
/// `None` when that client gets no packet.
#[must_use]
pub fn clientbound(
    version: JavaMinecraftVersion,
    state: ConnectionState,
    packet: Bytes,
) -> Option<Bytes> {
    if !translates(version) {
        return Some(packet);
    }
    let mut input = buf::Tx::new(&packet);
    let id = input.read_var_int().ok()?;
    match v26_2::clientbound(state, id, input.input) {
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

/// Rewrites a packet of a client of `version` to 26.3. `None` when the server gets no packet.
#[must_use]
pub fn serverbound(
    version: JavaMinecraftVersion,
    state: ConnectionState,
    packet: &RawPacket,
) -> Option<RawPacket> {
    if !translates(version) {
        return Some(RawPacket {
            id: packet.id,
            payload: packet.payload.clone(),
        });
    }
    match v26_2::serverbound(state, packet.id, &packet.payload) {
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
    fn translate_samples() {
        let (Ok(input), Ok(output)) = (
            std::env::var("MULTIVERSION_SAMPLES"),
            std::env::var("MULTIVERSION_TRANSLATED"),
        ) else {
            return;
        };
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
                v26_2::clientbound(state, id, &payload)
            } else {
                v26_2::serverbound(state, id, &payload)
            };
            let translated = match result {
                Ok(Some((id, bytes))) => {
                    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
                    format!("{id} {hex}")
                }
                Ok(None) => "drop".to_string(),
                Err(_) => {
                    malformed.push(parts[2]);
                    continue;
                }
            };
            out.push_str(&format!(
                "{} {} {} {translated}\n",
                parts[0], parts[1], parts[2]
            ));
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
        assert!(!accepts(
            JavaMinecraftVersion::V_26_1,
            &["26.1".to_string()]
        ));
        assert!(!accepts(JavaMinecraftVersion::Unknown, &listed));
    }

    #[test]
    fn current_version_packets_pass_untouched() {
        let packet = Bytes::from_static(&[0x2c, 1, 2, 3]);
        assert_eq!(
            clientbound(CURRENT_MC_VERSION, ConnectionState::Play, packet.clone()),
            Some(packet)
        );
    }
}
