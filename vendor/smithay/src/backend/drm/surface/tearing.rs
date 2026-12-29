//! uwc: page flips that do not wait for the vertical blanking.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use tracing::warn;

/// Whether page flips may happen outside of the vertical blanking
#[derive(Debug, Default)]
pub(super) struct Tearing {
    wanted: AtomicBool,
    /// How many were refused in a row
    refused: AtomicU32,
    /// The last page flip was one
    pub(super) torn: AtomicBool,
}

impl Tearing {
    /// A driver that refused this many in a row is not asked again.
    const PATIENCE: u32 = 10;

    pub(super) fn use_it(&self, wanted: bool) {
        if self.wanted.swap(wanted, Ordering::Relaxed) != wanted {
            self.refused.store(0, Ordering::Relaxed);
        }
    }

    pub(super) fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed) && self.refused.load(Ordering::Relaxed) < Self::PATIENCE
    }

    /// `flip` is what became of an attempt. Returns whether it is done.
    pub(super) fn tried(&self, flip: std::io::Result<()>) -> bool {
        match flip {
            Ok(()) => self.refused.store(0, Ordering::Relaxed),
            Err(err) => {
                if self.refused.fetch_add(1, Ordering::Relaxed) + 1 == Self::PATIENCE {
                    warn!("No tearing, the driver keeps refusing it: {}", err);
                }
                return false;
            }
        }
        true
    }
}
