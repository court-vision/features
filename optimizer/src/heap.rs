//! The memory a burst of plans used, given back to the system when the last of them ends.
//!
//! The solver frees what it took, but the allocator keeps those pages for the next time: a few
//! seconds of plans left the service holding 200 to 500 MB until its next deploy, against the 30 MB
//! or so it needs between them. Railway bills what a process holds, used or not. A plan takes its
//! turn from `Plans`, and the turn that ends with no other plan running hands the free pages back.
//! The pricing engine's rebuilds and refits hand theirs back themselves, as each one ends.

use std::sync::Arc;

use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

/// The plans that may be worked out at once.
#[derive(Clone)]
pub struct Plans {
    pub free: Arc<Semaphore>,
    at_once: usize,
}

impl Plans {
    pub fn new(at_once: usize) -> Self {
        Plans { free: Arc::new(Semaphore::new(at_once)), at_once }
    }

    /// A plan's turn, once there is one free. It goes with the work: dropped where the work ends.
    pub async fn turn(&self) -> Result<Turn, AcquireError> {
        let permit = self.free.clone().acquire_owned().await?;
        Ok(Turn { permit: Some(permit), plans: self.clone() })
    }
}

pub struct Turn {
    permit: Option<OwnedSemaphorePermit>,
    plans: Plans,
}

impl Drop for Turn {
    fn drop(&mut self) {
        // a plan that was waiting has this one's turn as soon as it is let go, so every turn is
        // free only when a burst is over
        drop(self.permit.take());
        if self.plans.free.available_permits() == self.plans.at_once {
            give_back();
        }
    }
}

/// Hands every free page of the heap back to the system.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn give_back() {
    // SAFETY: malloc_trim takes the allocator's own locks and touches no live allocation.
    unsafe { libc::malloc_trim(0) };
}

/// Other allocators (a Mac's, when the service runs there) are left to themselves.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn give_back() {}
