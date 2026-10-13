//! The CIC-NUS-6105/7105 challenge (PIF command bit 02h): 15 bytes at PIF RAM 30h, read as 30
//! nibbles (high nibble first), transformed, and written back in place (n64brew "PIF-NUS",
//! "CIC-NUS" for the protocol).
//!
//! The transform is written from jago85/UltraCIC_C (MIT licence), `cic_c.c` lines 292-322 at
//! commit 3450b4403a1df190b9abb2dbe071ce07a546179b, which n64brew links as the reference. No
//! other part of that repository was read, and the transform uses no tables.
//! docs/CLEAN-ROOM.md.

/// The 6105's response to `challenge`.
pub fn respond(challenge: &[u8; 15]) -> [u8; 15] {
    let mut n = [0u8; 30];
    for (i, b) in challenge.iter().enumerate() {
        n[2 * i] = b >> 4;
        n[2 * i + 1] = b & 15;
    }
    let mut a: u8 = 5;
    let mut carry = true;
    for x in n.iter_mut() {
        if *x & 1 == 0 {
            a = a.wrapping_add(8);
        }
        if a & 2 == 0 {
            a = a.wrapping_add(4);
        }
        a = a.wrapping_add(*x) & 15;
        *x = a;
        if !carry {
            a = a.wrapping_add(7);
        }
        a = a.wrapping_add(*x) & 15;
        let sum = a + *x + carry as u8;
        carry = sum >= 16;
        a = !(sum & 15) & 15;
        *x = a;
    }
    std::array::from_fn(|i| n[2 * i] << 4 | n[2 * i + 1])
}

/// What every other CIC answers: the challenge bit-inverted (n64brew "CIC-NUS").
pub fn respond_dummy(challenge: &[u8; 15]) -> [u8; 15] {
    challenge.map(|b| !b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_nibble_wise() {
        let c = [0u8; 15];
        let r = respond(&c);
        assert_eq!(respond(&c), r);
        // The transform carries from nibble to nibble: changing the last nibble leaves the rest.
        let mut c2 = c;
        c2[14] = 1;
        let r2 = respond(&c2);
        assert_eq!(r[..14], r2[..14]);
        assert_ne!(r[14], r2[14]);
    }
}
