use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
include!("../src/signing.rs");
fn main() {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let seed: [u8; 32] = B64.decode(line.trim()).unwrap().try_into().unwrap();
    let key = SigningKey::from_bytes(&seed);
    let public = B64.encode(key.verifying_key().as_bytes());
    if let Some(path) = std::env::args().nth(1) {
        assert_eq!(
            std::fs::read_to_string("release.pub").unwrap().trim(),
            public
        );
        let hash = format!("{:x}", Sha256::digest(std::fs::read(&path).unwrap()));
        let message = format!("Zapret-Personal/v{}/{}", env!("CARGO_PKG_VERSION"), hash);
        let payload = release_signing_payload(message.as_bytes());
        let sig = key.sign(&payload);
        key.verifying_key().verify_strict(&payload, &sig).unwrap();
        std::fs::write(format!("{path}.sig"), B64.encode(sig.to_bytes())).unwrap();
        println!("{hash}");
    } else {
        println!("{public}")
    }
}
