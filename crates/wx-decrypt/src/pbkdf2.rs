//! Pure-Rust RFC 2898 PBKDF2-HMAC-SHA1 & PBKDF2-HMAC-SHA512.

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::Sha512;

pub fn pbkdf2_hmac_sha1(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    pbkdf2_impl::<Hmac<Sha1>, 20>(password, salt, iterations, out);
}

pub fn pbkdf2_hmac_sha512(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    pbkdf2_impl::<Hmac<Sha512>, 64>(password, salt, iterations, out);
}

fn pbkdf2_impl<M, const HASH_LEN: usize>(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    out: &mut [u8],
) where
    M: Mac + KeyInit,
{
    assert!(iterations > 0);
    let mut block_index = 1u32;
    for chunk in out.chunks_mut(HASH_LEN) {
        let mut mac = <M as KeyInit>::new_from_slice(password).expect("HMAC accepts any key length");
        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u.clone();

        for _ in 1..iterations {
            let mut mac =
                <M as KeyInit>::new_from_slice(password).expect("HMAC accepts any key length");
            mac.update(&u);
            u = mac.finalize().into_bytes();
            for (ti, ui) in t.iter_mut().zip(u.iter()) {
                *ti ^= *ui;
            }
        }

        chunk.copy_from_slice(&t[..chunk.len()]);
        block_index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6070_sha1_vectors() {
        let mut out = [0u8; 20];
        pbkdf2_hmac_sha1(b"password", b"salt", 1, &mut out);
        assert_eq!(
            hex::encode(out),
            "0c60c80f961f0e71f3a9b524af6012062fe037a6"
        );

        pbkdf2_hmac_sha1(b"password", b"salt", 2, &mut out);
        assert_eq!(
            hex::encode(out),
            "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"
        );
    }
}
