//! OFT message codec — matches LayerZero V2 OFT msg_codec format.
//!
//! The OFT message payload has this structure:
//! - `send_to` (32 bytes): recipient address on destination chain
//! - `amount_sd` (8 bytes, big-endian): amount in shared decimals
//! - `compose_msg` (optional, rest): compose message data
//!
//! This module provides encode/decode functions for building test payloads
//! that real OFT programs will accept.

/// Encode an OFT message payload.
pub fn encode_oft_message(
    send_to: &[u8; 32],
    amount_sd: u64,
    compose_msg: Option<&[u8]>,
) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(40 + compose_msg.map(|m| 32 + m.len()).unwrap_or(0));
    encoded.extend_from_slice(send_to);
    encoded.extend_from_slice(&amount_sd.to_be_bytes());
    if let Some(msg) = compose_msg {
        // When compose is present, the sender pubkey (32 bytes) is inserted before the compose data
        // This matches the OFT's compose_msg_codec expectations
        encoded.extend_from_slice(&[0u8; 32]); // sender placeholder (filled by OApp on send)
        encoded.extend_from_slice(msg);
    }
    encoded
}

/// Decode the `send_to` address from an OFT message payload.
pub fn decode_send_to(message: &[u8]) -> Option<[u8; 32]> {
    if message.len() < 32 {
        return None;
    }
    let mut send_to = [0u8; 32];
    send_to.copy_from_slice(&message[0..32]);
    Some(send_to)
}

/// Decode the amount in shared decimals from an OFT message payload.
pub fn decode_amount_sd(message: &[u8]) -> Option<u64> {
    if message.len() < 40 {
        return None;
    }
    Some(u64::from_be_bytes(message[32..40].try_into().ok()?))
}

/// Check if the message has a compose component.
pub fn has_compose_msg(message: &[u8]) -> bool {
    message.len() > 40
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_no_compose() {
        let send_to = [0xbb; 32];
        let amount_sd: u64 = 1_000_000;

        let encoded = encode_oft_message(&send_to, amount_sd, None);
        assert_eq!(encoded.len(), 40); // 32 + 8

        assert_eq!(decode_send_to(&encoded).unwrap(), send_to);
        assert_eq!(decode_amount_sd(&encoded).unwrap(), 1_000_000);
        assert!(!has_compose_msg(&encoded));
    }

    #[test]
    fn encode_decode_roundtrip_with_compose() {
        let send_to = [0xcc; 32];
        let amount_sd: u64 = 500;
        let compose = vec![0x01, 0x02, 0x03];

        let encoded = encode_oft_message(&send_to, amount_sd, Some(&compose));
        assert_eq!(encoded.len(), 40 + 32 + 3); // 32 + 8 + 32(sender) + 3(compose)

        assert_eq!(decode_send_to(&encoded).unwrap(), send_to);
        assert_eq!(decode_amount_sd(&encoded).unwrap(), 500);
        assert!(has_compose_msg(&encoded));
    }

    #[test]
    fn amount_sd_is_big_endian() {
        // OFT uses big-endian for amount_sd — this must match exactly
        let send_to = [0; 32];
        let amount: u64 = 0x0102030405060708;

        let encoded = encode_oft_message(&send_to, amount, None);
        // Bytes 32..40 should be big-endian
        assert_eq!(
            &encoded[32..40],
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
        );
    }

    #[test]
    fn decode_rejects_truncated() {
        assert!(decode_send_to(&[0; 31]).is_none());
        assert!(decode_amount_sd(&[0; 39]).is_none());
    }
}
