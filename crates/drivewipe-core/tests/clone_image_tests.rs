// Clone images are part of the optional drive tools.
#![cfg(feature = "drive-tools")]

mod common;

use drivewipe_core::clone::ops::{clone_device_to_image, restore_image_to_device};
use drivewipe_core::clone::{CloneConfig, CloneMode, CompressionMode};
use drivewipe_core::session::CancellationToken;

use common::MockDevice;

const CAPACITY: u64 = 256 * 1024;
const MARKER: &[u8] = b"PLAINTEXT-MARKER-THAT-MUST-NOT-APPEAR-IN-AN-ENCRYPTED-IMAGE";

fn source() -> MockDevice {
    let mut dev = MockDevice::new(CAPACITY);
    let mut offset = 0;
    while offset + MARKER.len() as u64 <= CAPACITY {
        drivewipe_core::io::RawDeviceIo::write_at(&mut dev, offset, MARKER).unwrap();
        offset += 4096;
    }
    dev
}

fn config(encrypt: bool, password: Option<&str>) -> CloneConfig {
    CloneConfig {
        mode: CloneMode::Image,
        compression: CompressionMode::None,
        encrypt,
        password: password.map(String::from),
        block_size: 64 * 1024,
        ..CloneConfig::default()
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn encryption_without_a_password_is_refused_and_writes_nothing() {
    // It used to fall back to a plaintext image, leaving the user believing
    // their image was encrypted.
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("backup.dwc");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let result = clone_device_to_image(
        &mut source(),
        &image,
        &config(true, None),
        &tx,
        &CancellationToken::new(),
    )
    .await;
    assert!(result.is_err(), "an encrypted image needs a password");
    assert!(
        !image.exists(),
        "a refused request left an image file behind"
    );
}

#[tokio::test]
async fn an_encrypted_image_hides_the_data_and_restores_with_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("backup.dwc");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let cancel = CancellationToken::new();
    let original = source();
    let mut src = source();

    clone_device_to_image(&mut src, &image, &config(true, Some("pw")), &tx, &cancel)
        .await
        .unwrap();
    let bytes = std::fs::read(&image).unwrap();
    assert!(
        !contains(&bytes, MARKER),
        "the encrypted image contains the source's plaintext"
    );

    let mut without_password = MockDevice::new(CAPACITY);
    assert!(
        restore_image_to_device(
            &image,
            &mut without_password,
            &config(false, None),
            &tx,
            &cancel
        )
        .await
        .is_err(),
        "an encrypted image restored without a password"
    );

    let mut restored = MockDevice::new(CAPACITY);
    restore_image_to_device(
        &image,
        &mut restored,
        &config(true, Some("pw")),
        &tx,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(restored.data(), original.data());
}

#[tokio::test]
async fn an_unencrypted_image_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("backup.dwc");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let cancel = CancellationToken::new();
    let original = source();

    clone_device_to_image(&mut source(), &image, &config(false, None), &tx, &cancel)
        .await
        .unwrap();
    let mut restored = MockDevice::new(CAPACITY);
    restore_image_to_device(&image, &mut restored, &config(false, None), &tx, &cancel)
        .await
        .unwrap();
    assert_eq!(restored.data(), original.data());
}
