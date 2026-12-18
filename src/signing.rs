fn release_signing_payload(data: &[u8]) -> Vec<u8> {
    let mut message = b"zapret-personal-release-v1:".to_vec();
    message.extend_from_slice(&Sha256::digest(data));
    message
}
