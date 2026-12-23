//! DES (FIPS 46-3) in pure safe Rust, used only for the legacy VNC
//! challenge/response authentication.
//!
//! The implementation is a straightforward textbook bit-sliced variant:
//! bit vectors (`Vec<bool>`, MSB first) flow through the standard
//! permutation tables. Performance is irrelevant (16 bytes per
//! connection) and clarity plus testability are worth more here.
//!
//! VNC specifics (`vnc_key_from_password`): the password is truncated to
//! 8 bytes / zero-padded on the right, and **the bit order of every key
//! byte is reversed** before it is used as a DES key. This mirrors the
//! reference implementations (AT&T vncauth.c + d3des.c where the
//! `bytebit[]` table was reversed so the *most* significant bit of each
//! key byte is ignored, not the least significant one). The challenge is
//! encrypted in ECB mode as two independent 8-byte blocks.

// 1-based bit positions (bit 1 == most significant bit) selected from the
// 64-bit key into the 56-bit permuted choice.
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];

// Left rotations per round for the two 28-bit halves.
const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

// 1-based positions selected from the 56 concatenated C/D halves into the
// 48-bit round key.
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

// Initial permutation of the 64-bit block.
const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

// Inverse initial permutation.
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

// 32 -> 48 bit expansion of the right half.
const EXPANSION: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

// 32-bit permutation of the S-box output.
const PBOX: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

// The eight substitution boxes. Index = row * 16 + column where the row is
// formed from the outer two bits (first and last) of the 6-bit group.
const SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

fn bits_from_bytes(bytes: &[u8]) -> Vec<bool> {
    let mut bits = Vec::with_capacity(bytes.len() * 8);
    for b in bytes {
        for i in (0..8).rev() {
            bits.push((b >> i) & 1 == 1);
        }
    }
    bits
}

fn bits_to_bytes(bits: &[bool]) -> [u8; 8] {
    let mut out = [0u8; 8];
    for (i, bit) in bits.iter().take(64).enumerate() {
        if *bit {
            out[i / 8] |= 1 << (7 - (i % 8));
        }
    }
    out
}

/// Extract `table.len()` bits: table entries are 1-based positions into
/// `bits` (bit 1 = index 0, i.e. the most significant bit).
fn permute(bits: &[bool], table: &[u8]) -> Vec<bool> {
    table
        .iter()
        .map(|&pos| bits.get(pos as usize - 1).copied().unwrap_or(false))
        .collect()
}

fn rotate_left(bits: &mut [bool], n: u32) {
    let len = bits.len();
    if len == 0 {
        return;
    }
    let n = (n as usize) % len;
    bits.rotate_left(n);
}

/// Expand an 8-byte key into the 16 round keys (each 48 bits, stored as
/// bit vectors).
fn subkeys(key: &[u8; 8]) -> Vec<Vec<bool>> {
    let key_bits = bits_from_bytes(key);
    let mut cd = permute(&key_bits, &PC1); // 56 bits
    let mut out = Vec::with_capacity(16);
    for &shift in &SHIFTS {
        rotate_left(&mut cd[..28], shift);
        rotate_left(&mut cd[28..], shift);
        out.push(permute(&cd, &PC2));
    }
    out
}

/// The Feistel function f(R, K): expansion, key mixing, S-boxes, P-box.
fn feistel(right: &[bool], round_key: &[bool]) -> Vec<bool> {
    let expanded = permute(right, &EXPANSION);
    let mut mixed: Vec<bool> = expanded
        .iter()
        .zip(round_key.iter())
        .map(|(a, b)| a ^ b)
        .collect();
    let mut s_out = Vec::with_capacity(32);
    for group in mixed.chunks_mut(6) {
        let row = (u8::from(group[0]) << 1) | u8::from(group[5]);
        let col = (u8::from(group[1]) << 3)
            | (u8::from(group[2]) << 2)
            | (u8::from(group[3]) << 1)
            | u8::from(group[4]);
        let value = SBOX[s_out.len() / 4][(row as usize) * 16 + col as usize];
        for i in (0..4).rev() {
            s_out.push((value >> i) & 1 == 1);
        }
    }
    permute(&s_out, &PBOX)
}

/// Encrypt one 8-byte block with DES-ECB under `key`.
pub fn encrypt_block(key: &[u8; 8], block: &[u8; 8]) -> [u8; 8] {
    let keys = subkeys(key);
    let block_bits = bits_from_bytes(block);
    let state = permute(&block_bits, &IP); // 64 bits
    let (mut left, mut right) = (state[..32].to_vec(), state[32..].to_vec());
    for round_key in &keys {
        let f = feistel(&right, round_key);
        let new_right: Vec<bool> = left.iter().zip(f.iter()).map(|(a, b)| a ^ b).collect();
        left = right;
        right = new_right;
    }
    // Final swap of halves before the inverse permutation.
    let mut combined = right;
    combined.extend_from_slice(&left);
    let final_bits = permute(&combined, &FP);
    bits_to_bytes(&final_bits)
}

/// Derive the 8-byte DES key from a VNC password: truncate to 8 bytes,
/// zero-pad on the right, then reverse the bit order of every byte (see
/// module docs for why this is the historically correct transformation).
pub fn vnc_key_from_password(password: &[u8]) -> [u8; 8] {
    let mut key = [0u8; 8];
    for (i, byte) in password.iter().take(8).enumerate() {
        key[i] = byte.reverse_bits();
    }
    key
}

/// Compute the 16-byte VNC authentication response for `challenge` using
/// `password` (DES-ECB over the two challenge halves).
pub fn vnc_auth_response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    let key = vnc_key_from_password(password);
    let mut first = [0u8; 8];
    let mut second = [0u8; 8];
    first.copy_from_slice(&challenge[..8]);
    second.copy_from_slice(&challenge[8..16]);
    let mut response = [0u8; 16];
    let a = encrypt_block(&key, &first);
    let b = encrypt_block(&key, &second);
    response[..8].copy_from_slice(&a);
    response[8..].copy_from_slice(&b);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// d3des.c / NIST interop validation set.
    #[test]
    fn des_vector_d3des() {
        let key = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let plain = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xe7];
        let out = encrypt_block(&key, &plain);
        assert_eq!(hex(&out), "c95744256a5ed31d");
    }

    /// The classic worked example from J. Orlin Grabbe, "The DES Algorithm
    /// Illustrated".
    #[test]
    fn des_vector_grabbe() {
        let key = [0x13, 0x34, 0x57, 0x79, 0x9b, 0xbc, 0xdf, 0xf1];
        let plain = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let out = encrypt_block(&key, &plain);
        assert_eq!(hex(&out), "85e813540f0ab405");
    }

    /// Well-known teaching vector with an all-zero ciphertext.
    #[test]
    fn des_vector_zero_cipher() {
        let key = [0x0e, 0x32, 0x92, 0x32, 0xea, 0x6d, 0x0d, 0x73];
        let plain = [0x87; 8];
        let out = encrypt_block(&key, &plain);
        assert_eq!(hex(&out), "0000000000000000");
    }

    /// Password key derivation: pad + per-byte bit reversal.
    #[test]
    fn vnc_key_derivation() {
        // "PassWord" -> each byte reversed:
        // 'P'=0x50->0x0a, 'a'=0x61->0x86, 's'=0x73->0xce, 's'->0xce,
        // 'W'=0x57->0xea, 'o'=0x6f->0xf6, 'r'=0x72->0x4e, 'd'=0x64->0x26
        let key = vnc_key_from_password(b"PassWord");
        assert_eq!(key, [0x0a, 0x86, 0xce, 0xce, 0xea, 0xf6, 0x4e, 0x26]);
        // Truncation to 8 bytes.
        assert_eq!(vnc_key_from_password(b"PassWordXYZ"), key);
        // Zero padding on the right. 'a'=0x61 (0110_0001) -> 0x86, 'b'=0x62 -> 0x46.
        assert_eq!(vnc_key_from_password(b"ab"), [0x86, 0x46, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn vnc_response_blocks_are_independent() {
        let challenge = [0x10u8; 16];
        let r1 = vnc_auth_response(b"pw", &challenge);
        let mut c2 = challenge;
        c2[8] = 0x42;
        let r2 = vnc_auth_response(b"pw", &c2);
        assert_eq!(
            r1[..8],
            r2[..8],
            "first block must not depend on second half"
        );
        assert_ne!(r1[8..], r2[8..]);
    }
}
