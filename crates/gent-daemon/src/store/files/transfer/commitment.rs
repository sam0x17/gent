//! A commitment to the acknowledged prefix, independent of transport ranges.
//! Full blocks extend a SHA-256 chain. Only the digest of the last short block
//! is stored, so an interrupted job can continue without storing any payload.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, os::unix::fs::FileExt};

const BLOCK: usize = 64 * 1024;
type Hash = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Commitment {
    chain: Hash,
    tail: Hash,
}

impl Default for Commitment {
    fn default() -> Self {
        Self {
            chain: [0; 32],
            tail: Sha256::digest([]).into(),
        }
    }
}

impl Commitment {
    fn block(&mut self, bytes: &[u8]) {
        debug_assert_eq!(bytes.len(), BLOCK);
        self.chain = Sha256::new()
            .chain_update(self.chain)
            .chain_update(bytes)
            .finalize()
            .into();
    }

    pub(super) fn extend(&self, file: &File, offset: u64, mut data: &[u8]) -> Result<Self> {
        let mut result = self.clone();
        let tail_len = (offset % BLOCK as u64) as usize;
        if tail_len > 0 {
            let mut tail = vec![0; tail_len];
            file.read_exact_at(&mut tail, offset - tail_len as u64)?;
            ensure!(
                Hash::from(Sha256::digest(&tail)) == self.tail,
                "acknowledged file tail changed"
            );
            let joined = data.len().min(BLOCK - tail_len);
            tail.extend_from_slice(&data[..joined]);
            if tail.len() < BLOCK {
                result.tail = Sha256::digest(&tail).into();
                return Ok(result);
            }
            result.block(&tail);
            data = &data[joined..];
        }
        let (blocks, tail) = data.as_chunks::<BLOCK>();
        for bytes in blocks {
            result.block(bytes);
        }
        result.tail = Sha256::digest(tail).into();
        Ok(result)
    }

    pub(super) fn verify(
        &self,
        file: &File,
        length: u64,
        mut keep_going: impl FnMut() -> bool,
    ) -> Result<()> {
        let mut observed = Self::default();
        let mut buf = vec![0; BLOCK];
        let mut offset = 0;
        ensure!(keep_going(), "direct file verification interrupted");
        while offset < length {
            if offset != 0 && offset.is_multiple_of(8 * 1024 * 1024) {
                ensure!(keep_going(), "direct file verification interrupted");
            }
            let count = (length - offset).min(BLOCK as u64) as usize;
            file.read_exact_at(&mut buf[..count], offset)?;
            if count == BLOCK {
                observed.block(&buf);
            } else {
                observed.tail = Sha256::digest(&buf[..count]).into();
            }
            offset += count as u64;
        }
        ensure!(observed == *self, "acknowledged file prefix changed");
        Ok(())
    }
}
