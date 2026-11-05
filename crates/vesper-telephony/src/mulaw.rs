//! G.711 μ-law: the 8-bit, 8 kHz encoding phone networks (and Twilio's
//! media streams) carry voice in.

const BIAS: i32 = 0x84;
const CLIP: i32 = 32_635;

/// One 16-bit sample as μ-law.
pub fn encode(sample: i16) -> u8 {
    let mut s = sample as i32;
    let sign = if s < 0 {
        s = -s;
        0x80
    } else {
        0
    };
    s = s.min(CLIP) + BIAS;
    let exponent = (7 - (s.leading_zeros() as i32 - 17)).clamp(0, 7);
    let mantissa = (s >> (exponent + 3)) & 0x0F;
    !(sign | (exponent << 4) | mantissa) as u8
}

/// One μ-law byte as a 16-bit sample.
pub fn decode(byte: u8) -> i16 {
    let u = !byte as i32;
    let sign = u & 0x80;
    let exponent = (u >> 4) & 0x07;
    let mantissa = u & 0x0F;
    let magnitude = (((mantissa << 3) + BIAS) << exponent) - BIAS;
    (if sign != 0 { -magnitude } else { magnitude }) as i16
}

/// μ-law bytes → i16 LE PCM bytes (same rate).
pub fn to_pcm(mulaw: &[u8]) -> Vec<u8> {
    mulaw.iter().flat_map(|b| decode(*b).to_le_bytes()).collect()
}

/// i16 LE PCM bytes → μ-law bytes (same rate).
pub fn from_pcm(pcm: &[u8]) -> Vec<u8> {
    pcm.chunks_exact(2).map(|b| encode(i16::from_le_bytes([b[0], b[1]]))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(encode(0), 0xFF);
        assert_eq!(decode(0xFF), 0);
        assert_eq!(decode(0x7F), 0);
        assert_eq!(encode(32_767), 0x80);
        assert_eq!(encode(-32_768), 0x00);
        assert_eq!(decode(0x80), 32_124);
        assert_eq!(decode(0x00), -32_124);
    }

    #[test]
    fn a_round_trip_stays_within_the_quantisation_step() {
        for s in (-32_000i32..32_000).step_by(37) {
            let back = decode(encode(s as i16)) as i32;
            // μ-law's step grows with the magnitude: about 3 % of it, at least a few units.
            let tolerance = (s.abs() / 16).max(8);
            assert!((back - s).abs() <= tolerance, "{s} → {back}");
        }
    }
}
