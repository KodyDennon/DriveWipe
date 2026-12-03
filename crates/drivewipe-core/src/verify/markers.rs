//! Marker-sample verification for firmware erases.
//!
//! A drive's own sanitize runs inside the controller, so the host cannot
//! watch it happen. To prove it happened, DriveWipe writes a unique marker
//! block to a spread of logical blocks (the first, the last, and up to
//! [`MAX_SAMPLES`] in between) before issuing the command, confirms they
//! landed, and reads the same blocks back afterwards. Any block that still
//! holds its marker survived the erase, and the wipe fails.
//!
//! This is IEEE 2883-style representative sampling. It works for every kind of
//! device erase, including cryptographic erase, where the post-erase contents
//! are unpredictable but can never reproduce a 4 KiB pseudorandom marker.

use uuid::Uuid;

use crate::io::{RawDeviceIo, allocate_aligned_buffer};

/// Sample blocks between the first and the last.
pub const MAX_SAMPLES: u64 = 1024;

/// The blocks to mark and how to fill them.
#[derive(Debug, Clone)]
pub struct MarkerPlan {
    session_id: Uuid,
    block_size: usize,
    lbas: Vec<u64>,
}

/// What the post-erase read-back found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkerCheck {
    pub checked: usize,
    /// Blocks that still hold their marker.
    pub survived: Vec<u64>,
    /// Blocks that could not be read back.
    pub unreadable: Vec<(u64, String)>,
}

impl MarkerCheck {
    pub fn passed(&self) -> bool {
        self.checked > 0 && self.survived.is_empty() && self.unreadable.is_empty()
    }

    /// Human-readable reason for a failure, for the report.
    pub fn describe_failure(&self) -> String {
        let mut parts = Vec::new();
        if !self.survived.is_empty() {
            parts.push(format!(
                "{} of {} marker blocks survived the erase (first at LBA {})",
                self.survived.len(),
                self.checked,
                self.survived[0]
            ));
        }
        if let Some((lba, e)) = self.unreadable.first() {
            parts.push(format!(
                "{} marker blocks could not be read back (LBA {lba}: {e})",
                self.unreadable.len()
            ));
        }
        if self.checked == 0 {
            parts.push("no marker blocks were checked".into());
        }
        format!("Firmware erase verification failed: {}", parts.join("; "))
    }
}

impl MarkerPlan {
    /// Plan markers for a device of `capacity` bytes with `block_size`-byte
    /// logical blocks.
    pub fn new(session_id: Uuid, capacity: u64, block_size: u32) -> Self {
        let block_size = block_size.max(512) as usize;
        let blocks = capacity / block_size as u64;
        let mut lbas = Vec::new();
        if blocks > 0 {
            let last = blocks - 1;
            lbas.push(0);
            for i in 1..=MAX_SAMPLES {
                lbas.push(
                    ((u128::from(last) * u128::from(i)) / u128::from(MAX_SAMPLES + 1)) as u64,
                );
            }
            lbas.push(last);
            lbas.sort_unstable();
            lbas.dedup();
        }
        Self {
            session_id,
            block_size,
            lbas,
        }
    }

    pub fn lbas(&self) -> &[u64] {
        &self.lbas
    }

    /// Short description for the report's verification method.
    pub fn method_description(&self) -> String {
        format!(
            "Marker sampling: {} unique blocks (first, last and evenly spaced) written before \
             the device erase and read back after it",
            self.lbas.len()
        )
    }

    /// The marker content for `lba`: a recognisable header followed by a
    /// pseudorandom fill keyed to the session and block.
    fn marker(&self, lba: u64, out: &mut [u8]) {
        out[..8].copy_from_slice(b"DWMARKER");
        out[8..24].copy_from_slice(self.session_id.as_bytes());
        out[24..32].copy_from_slice(&lba.to_le_bytes());
        let (hi, lo) = self.session_id.as_u64_pair();
        let mut state = hi ^ lo.rotate_left(17) ^ lba.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for chunk in out[32..].chunks_mut(8) {
            // splitmix64
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
    }

    /// Write every marker and read each one back, so a later "marker gone"
    /// result cannot come from a write that never reached the media.
    pub fn arm(&self, device: &mut dyn RawDeviceIo) -> std::result::Result<(), String> {
        if self.lbas.is_empty() {
            return Err("device is too small to sample".into());
        }
        let mut expected = vec![0u8; self.block_size];
        let mut buf = allocate_aligned_buffer(self.block_size, 4096);
        for &lba in &self.lbas {
            self.marker(lba, &mut expected);
            buf.copy_from_slice(&expected);
            let offset = lba * self.block_size as u64;
            match device.write_at(offset, &buf) {
                Ok(n) if n == self.block_size => {}
                Ok(n) => return Err(format!("short write at LBA {lba} ({n} bytes)")),
                Err(e) => return Err(format!("write at LBA {lba} failed: {e}")),
            }
        }
        device
            .sync()
            .map_err(|e| format!("flushing marker blocks failed: {e}"))?;
        for &lba in &self.lbas {
            self.marker(lba, &mut expected);
            buf.fill(0);
            let offset = lba * self.block_size as u64;
            match device.read_at(offset, &mut buf) {
                Ok(n) if n == self.block_size && buf[..] == expected[..] => {}
                Ok(_) => return Err(format!("marker at LBA {lba} did not read back")),
                Err(e) => return Err(format!("reading marker at LBA {lba} failed: {e}")),
            }
        }
        Ok(())
    }

    /// Read every marked block back after the erase.
    pub fn check(&self, device: &mut dyn RawDeviceIo) -> MarkerCheck {
        let mut result = MarkerCheck::default();
        let mut expected = vec![0u8; self.block_size];
        let mut buf = allocate_aligned_buffer(self.block_size, 4096);
        for &lba in &self.lbas {
            self.marker(lba, &mut expected);
            buf.fill(0);
            result.checked += 1;
            match device.read_at(lba * self.block_size as u64, &mut buf) {
                Ok(n) if n == self.block_size => {
                    if buf[..] == expected[..] {
                        result.survived.push(lba);
                    }
                }
                Ok(n) => result
                    .unreadable
                    .push((lba, format!("short read ({n} bytes)"))),
                Err(e) => result.unreadable.push((lba, e.to_string())),
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;

    struct MemDevice {
        data: Vec<u8>,
        block: u32,
        drop_writes: bool,
        fail_reads_at: Option<u64>,
    }

    impl MemDevice {
        fn new(blocks: usize, block: u32) -> Self {
            Self {
                data: vec![0xAB; blocks * block as usize],
                block,
                drop_writes: false,
                fail_reads_at: None,
            }
        }
    }

    impl RawDeviceIo for MemDevice {
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<usize> {
            if !self.drop_writes {
                let o = offset as usize;
                self.data[o..o + buf.len()].copy_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            if self.fail_reads_at == Some(offset) {
                return Err(crate::error::DriveWipeError::IoGeneric(
                    std::io::Error::other("unrecovered read error"),
                ));
            }
            let o = offset as usize;
            buf.copy_from_slice(&self.data[o..o + buf.len()]);
            Ok(buf.len())
        }
        fn capacity(&self) -> u64 {
            self.data.len() as u64
        }
        fn block_size(&self) -> u32 {
            self.block
        }
        fn sync(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn plan_covers_first_last_and_spread() {
        let p = MarkerPlan::new(Uuid::new_v4(), 1_000_000 * 512, 512);
        assert_eq!(p.lbas()[0], 0);
        assert_eq!(*p.lbas().last().unwrap(), 999_999);
        assert_eq!(p.lbas().len() as u64, MAX_SAMPLES + 2);
        // Small device: every block, no duplicates.
        let small = MarkerPlan::new(Uuid::new_v4(), 10 * 4096, 4096);
        assert_eq!(small.lbas(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn erased_device_passes() {
        let mut dev = MemDevice::new(4096, 512);
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        plan.arm(&mut dev).unwrap();
        dev.data.fill(0); // the drive erased everything
        assert!(plan.check(&mut dev).passed());
    }

    #[test]
    fn crypto_erased_device_passes() {
        let mut dev = MemDevice::new(4096, 512);
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        plan.arm(&mut dev).unwrap();
        // New media key: every block decrypts to unrelated bytes.
        for (i, b) in dev.data.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31) ^ 0x5A;
        }
        assert!(plan.check(&mut dev).passed());
    }

    #[test]
    fn erase_that_did_nothing_fails() {
        let mut dev = MemDevice::new(4096, 512);
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        plan.arm(&mut dev).unwrap();
        let check = plan.check(&mut dev);
        assert!(!check.passed());
        assert_eq!(check.survived.len(), plan.lbas().len());
        assert!(check.describe_failure().contains("survived"));
    }

    #[test]
    fn partial_erase_fails() {
        let mut dev = MemDevice::new(4096, 512);
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        plan.arm(&mut dev).unwrap();
        let half = dev.data.len() / 2;
        dev.data[..half].fill(0); // only the first half was erased
        let check = plan.check(&mut dev);
        assert!(!check.passed());
        assert!(check.survived.contains(&4095));
    }

    #[test]
    fn unreadable_block_fails() {
        let mut dev = MemDevice::new(4096, 512);
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        plan.arm(&mut dev).unwrap();
        dev.data.fill(0);
        dev.fail_reads_at = Some(0);
        assert!(!plan.check(&mut dev).passed());
    }

    #[test]
    fn markers_that_never_landed_cannot_arm() {
        let mut dev = MemDevice::new(4096, 512);
        dev.drop_writes = true;
        let plan = MarkerPlan::new(Uuid::new_v4(), dev.capacity(), 512);
        assert!(plan.arm(&mut dev).is_err());
    }

    #[test]
    fn markers_differ_per_session_and_block() {
        let a = MarkerPlan::new(Uuid::new_v4(), 1 << 20, 512);
        let b = MarkerPlan::new(Uuid::new_v4(), 1 << 20, 512);
        let (mut x, mut y, mut z) = (vec![0u8; 512], vec![0u8; 512], vec![0u8; 512]);
        a.marker(5, &mut x);
        a.marker(6, &mut y);
        b.marker(5, &mut z);
        assert_ne!(x, y);
        assert_ne!(x, z);
    }
}
