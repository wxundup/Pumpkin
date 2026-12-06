use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use crate::chain::{ReentryContext, RootAdmission, RootAdmissionGuard, scope};

const UNDECIDED: u8 = 0;
const ISOLATED: u8 = 1;
const SHARED: u8 = 2;

mod sealed {
    pub trait StorePolicy {}
}

#[doc(hidden)]
pub trait StorePolicy: sealed::StorePolicy + Clone + Send + Sync + 'static {
    const NAME: &'static str;
}

/// Serializes synchronous guest roots while allowing callbacks from the active
/// causal chain to re-enter stores already on that chain.
#[derive(Clone, Debug)]
pub struct LegacySyncReentry {
    root_admission: RootAdmission,
    own_admission: RootAdmission,
    isolation: Arc<AtomicU8>,
}

impl LegacySyncReentry {
    pub const NAME: &'static str = "LegacySyncReentry";

    /// Creates one admission authority. Clone and share this policy across all
    /// Stores that can participate in the same synchronous plugin call graph.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root_admission: RootAdmission::new(),
            own_admission: RootAdmission::new(),
            isolation: Arc::new(AtomicU8::new(UNDECIDED)),
        }
    }

    /// This policy for one more Store, which can later leave the shared admission with
    /// [`Self::isolate`].
    #[must_use]
    pub fn for_store(&self) -> Self {
        Self {
            root_admission: self.root_admission.clone(),
            own_admission: RootAdmission::new(),
            isolation: Arc::new(AtomicU8::new(UNDECIDED)),
        }
    }

    /// Gives the Store its own admission unless [`Self::share`] ran first. Only sound while no
    /// other Store's chain can call into this one, such as a plugin without event handlers.
    // ponytail: a command or IPC call from another plugin's chain back into an isolated Store can
    // still deadlock if that Store calls into the caller's chain. Gate those too if one shows up.
    pub fn isolate(&self) {
        let _ = self.isolation.compare_exchange(
            UNDECIDED,
            ISOLATED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Keeps the Store on the shared admission from now on.
    pub fn share(&self) {
        self.isolation.store(SHARED, Ordering::Release);
    }

    fn admission(&self) -> &RootAdmission {
        if self.isolation.load(Ordering::Acquire) == ISOLATED {
            &self.own_admission
        } else {
            &self.root_admission
        }
    }

    #[must_use]
    pub(crate) fn inherited_context(&self) -> Option<ReentryContext> {
        ReentryContext::current().filter(|context| self.admission().admits(*context))
    }

    pub(crate) async fn acquire_root(&self) -> wasmtime::Result<RootAdmissionGuard> {
        self.admission().acquire_root().await
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn root_context(&self) -> ReentryContext {
        self.root_admission.root_context()
    }

    /// Runs Store bootstrap work under the same admission authority used by
    /// subsequent guest calls.
    pub async fn scope_bootstrap<T>(
        &self,
        future: impl Future<Output = wasmtime::Result<T>>,
    ) -> wasmtime::Result<T> {
        if let Some(context) = self.inherited_context() {
            tracing::trace!(
                wasm_plugin_admission_id = context.admission_id,
                wasm_plugin_chain_id = context.chain_id,
                wasm_plugin_reentry_depth = context.depth,
                "Inherited legacy Wasm plugin root admission"
            );
            return scope(context, future).await;
        }

        let admission = self.acquire_root().await?;
        let context = admission.context();
        let output = scope(context, future).await;
        drop(admission);
        output
    }
}

impl Default for LegacySyncReentry {
    fn default() -> Self {
        Self::new()
    }
}

impl sealed::StorePolicy for LegacySyncReentry {}

impl StorePolicy for LegacySyncReentry {
    const NAME: &'static str = Self::NAME;
}
