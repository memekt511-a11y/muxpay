//! Minimal SEP-0023 strkey encoding for muxed contract addresses (W...).
//!
//! The Soroban SDK can *parse* W addresses (`MuxedAddress::from_string`) and
//! render any `MuxedAddress` (`to_strkey`), but a contract cannot construct a
//! muxed contract `MuxedAddress` value from `(contract, id)` on-chain. So the
//! vault derives the W... string itself: version byte 0xB0, the 32-byte
//! contract id, the big-endian u64 mux id, and a CRC16-XModem checksum
//! (little-endian), encoded with RFC 4648 base32.

use soroban_sdk::{Address, Env, String};

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const VERSION_MUXED_CONTRACT: u8 = 0xB0; // 'W'
const VERSION_CONTRACT: u8 = 0x10; // 'C'

fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn b32_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'2'..=b'7' => Some(c - b'2' + 26),
        _ => None,
    }
}

/// Decode a C... contract strkey into its 32-byte contract id.
fn decode_contract(s: &[u8]) -> Option<[u8; 32]> {
    if s.len() != 56 {
        return None;
    }
    let mut raw = [0u8; 35];
    let mut bits: u32 = 0;
    let mut acc: u32 = 0;
    let mut n = 0usize;
    for &c in s {
        acc = (acc << 5) | b32_value(c)? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if n >= raw.len() {
                return None;
            }
            raw[n] = ((acc >> bits) & 0xff) as u8;
            n += 1;
        }
    }
    if n != 35 || raw[0] != VERSION_CONTRACT {
        return None;
    }
    let crc = crc16_xmodem(&raw[..33]);
    if raw[33] != (crc & 0xff) as u8 || raw[34] != (crc >> 8) as u8 {
        return None;
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(&raw[1..33]);
    Some(id)
}

fn base32_encode_43(raw: &[u8; 43], out: &mut [u8; 69]) {
    // 43 bytes = 344 bits = 68 full base32 chars + 4 bits padded to 5.
    let mut bits: u32 = 0;
    let mut acc: u32 = 0;
    let mut n = 0usize;
    for &b in raw {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out[n] = ALPHABET[((acc >> bits) & 0x1f) as usize];
            n += 1;
        }
    }
    if bits > 0 {
        out[n] = ALPHABET[((acc << (5 - bits)) & 0x1f) as usize];
        n += 1;
    }
    debug_assert!(n == 69);
}

/// Return the W... address for (`contract`, `id`). If `contract` is not a
/// contract address (should never happen for the vault itself), falls back to
/// the plain address string.
pub fn muxed_contract_strkey(env: &Env, contract: &Address, id: u64) -> String {
    let cstr = contract.to_string();
    if cstr.len() != 56 {
        return cstr;
    }
    let mut cbuf = [0u8; 56];
    cstr.copy_into_slice(&mut cbuf);
    let Some(cid) = decode_contract(&cbuf) else {
        return cstr;
    };
    let mut raw = [0u8; 43];
    raw[0] = VERSION_MUXED_CONTRACT;
    raw[1..33].copy_from_slice(&cid);
    raw[33..41].copy_from_slice(&id.to_be_bytes());
    let crc = crc16_xmodem(&raw[..41]);
    raw[41] = (crc & 0xff) as u8;
    raw[42] = (crc >> 8) as u8;
    let mut out = [0u8; 69];
    base32_encode_43(&raw, &mut out);
    String::from_bytes(env, &out)
}

#[cfg(test)]
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::MuxedAddress as _;

    fn to_std(s: &String) -> std::string::String {
        let mut buf = std::vec![0u8; s.len() as usize];
        s.copy_into_slice(&mut buf);
        std::string::String::from_utf8(buf).unwrap()
    }

    #[test]
    fn matches_sdk_encoding() {
        let env = Env::default();
        for c in ["CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM"] {
            let contract = Address::from_str(&env, c);
            for id in [0u64, 1, 7, 42, u64::MAX] {
                let ours = to_std(&muxed_contract_strkey(&env, &contract, id));
                let sdk = to_std(&soroban_sdk::MuxedAddress::new(contract.clone(), id).to_strkey());
                assert_eq!(ours, sdk, "id {id}");
            }
        }
    }
}
