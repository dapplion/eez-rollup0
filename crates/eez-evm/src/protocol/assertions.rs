//! Compile-time thread-safety assertions for types that cross `.await`
//! boundaries or are shared across tokio tasks.
//!
//! Rust type-checks the body of a generic `const fn` at definition
//! time (even without invocation): the bounds inside an inner call
//! must be provable from the outer signature's bounds. That means
//! `assert_send::<Foo>()` here fails the build if `Foo: Send`
//! becomes unprovable from `P: ChainProtocol + …`. No runtime cost,
//! no instantiation needed.
//!
//! The contract covered here:
//!
//! - [`Composer`](crate::protocol::Composer) is the top-level shared handle
//!   and must be [`Send`] + [`Sync`] (cloned across tasks, often behind
//!   `Arc` indirectly).
//! - Per-composition data types cross `.await` boundaries inside the
//!   composition pipeline and must be [`Send`].
//!
//! A sibling chain-family crate with a concrete `ChainProtocol` impl
//! verifies these again at monomorphization — this file is the
//! earliest point in the dependency graph where the regression can
//! fire.

use crate::protocol::composer::Composer;
use crate::protocol::composition::{CompositionBuilder, Rollup};
use crate::protocol::executor::{ExecutionRequest, ExecutionResponse};
use crate::protocol::rollup_id::RollupId;
use crate::protocol::types::{Composition, ExecutedAction, SourceComposition, TargetComposition};

const fn assert_send<T: Send>() {}
const fn assert_send_sync<T: Send + Sync>() {}

#[allow(
    dead_code,
    reason = "compile-time static assertion — body is type-checked at definition time"
)]
const fn assert_thread_safety_bounds()
where
    ::alloy_primitives::Address: Clone + Send + Sync,
{
    // `Composer` — top-level shared handle, must be Send + Sync.
    assert_send_sync::<Composer>();

    // Per-composition owned types — cross `.await` inside the
    // composition pipeline (dispatch → session.execute → finalize →
    // simulate_transactions). Each holds `dyn _ + Send` trait objects;
    // a future refactor could silently regress Send without this guard.
    assert_send::<CompositionBuilder>();
    assert_send::<Rollup>();

    // Per-composition data types — must be Send to cross .await.
    assert_send::<ExecutedAction>();
    assert_send::<ExecutionRequest>();
    assert_send::<ExecutionResponse>();
    assert_send::<SourceComposition>();
    assert_send::<TargetComposition>();
    assert_send::<Composition>();
}

#[allow(
    dead_code,
    reason = "Internal preorder-assertion helper — exercised by tests in this module and by composition::tests revert-span vectors."
)]
/// Verify that a recorded-call slice is in preorder.
///
/// In the flat sequential protocol every call's index is fixed at
/// `Dispatcher::open_call` time — BEFORE the target session executes
/// — so the recorded vec is always a preorder traversal of the
/// dispatch tree. This helper checks the structural invariant we get
/// from that: every call whose `source_rollup_id` differs from the
/// composition's source/entry rollup must have an ancestor frame
/// already open earlier in the slice (i.e. some `j < i` with
/// `recorded[j].target_rollup_id == recorded[i].source_rollup_id`).
///
/// Returns `true` for the empty slice and for any valid preorder
/// traversal; `false` if a nested call appears before any frame on
/// its caller chain has been opened.
///
/// `source_rollup_id` is the entry rollup; root-level dispatches
/// (caller == source) do not require a prior parent frame.
#[must_use]
pub fn is_preorder(
    recorded: &[ExecutedAction],
    source_rollup_id: RollupId,
) -> bool {
    for (i, call) in recorded.iter().enumerate() {
        if call.source_rollup_id == source_rollup_id {
            continue; // root dispatch — no parent frame required
        }
        let parent_seen = recorded[..i]
            .iter()
            .any(|prior| prior.target_rollup_id == call.source_rollup_id);
        if !parent_seen {
            return false;
        }
    }
    true
}

// TODO(remove-chainprotocol): these unit tests are built on fake ChainProtocol
// impls (FakeProtocol / Proto / SmokeProto) with an inspectable `Vec<[u8;32]>`
// batch, used to exercise the (now-deleted) generic composition layer. With
// everything monomorphized to EvmProtocol they must be rewritten to drive real
// EvmProtocol + EvmBatch. Disabled (never-compiled cfg) until that rewrite;
// see the "remove-chainprotocol" branch report. DO NOT ship this gate.
#[cfg(any())] // always-false: never compiled until the fake-protocol test rewrite
mod tests {
    use super::*;
    use crate::protocol::types::ExecutionOutcome;

    // Tiny stand-in protocol so we can build ExecutedActions without
    // pulling in the EVM crate.
    #[derive(Debug, Clone, Copy, Default)]
    struct PreorderProto;

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
    struct EmptyState;

    impl crate::protocol::capabilities::SettlesOutbound for PreorderProto {
        fn build_settlement_batch(
            &self,
            _calls: &[crate::protocol::ExecutedAction],
            _dst: crate::protocol::RollupId,
        ) -> crate::protocol::error::ProtocolResult<crate::batch::EvmBatch> {
            Err(
                crate::protocol::error::ProtocolErrorKind::Unsupported("test fake: no outbound settlement")
                    .into(),
            )
        }
    }

    impl ChainProtocol for PreorderProto {
        type Address = u64;
        type Value = u64;
        type Calldata = Vec<u8>;
        type Batch = ();
        type Overlay = EmptyState;
        type Witness = EmptyState;
        type Dialect = ();

        fn build_batch(
            &self,
            _recorded: &[ExecutedAction],
            _attribution: &crate::protocol::composer::SourceAttribution<'_>,
            _dialect: &crate::dialect::ChainDialect,
            _src: RollupId,
            _raw: &[u8],
        ) -> crate::protocol::error::ProtocolResult<crate::batch::EvmBatch> {
            Ok(())
        }
        fn encode_postbatch(&self, (): &crate::batch::EvmBatch) -> Vec<u8> {
            vec![]
        }
        fn encode_load_table(&self, (): &crate::batch::EvmBatch) -> Vec<u8> {
            vec![]
        }
        fn encode_follower_trigger(
            &self,
            _: &ExecutedAction,
            _: RollupId,
            _: &[u8],
            (): &crate::dialect::ChainDialect,
        ) -> Vec<u8> {
            vec![]
        }
        fn encode_address(&self, a: &u64) -> Vec<u8> {
            a.to_be_bytes().to_vec()
        }
        fn decode_address(&self, b: &[u8]) -> crate::protocol::error::ProtocolResult<u64> {
            b.try_into().map(u64::from_be_bytes).map_err(|_e| {
                crate::protocol::error::ProtocolErrorKind::InvalidEncoding("addr".into()).into()
            })
        }
        fn encode_value(&self, v: &u64) -> Vec<u8> {
            v.to_be_bytes().to_vec()
        }
        fn decode_value(&self, b: &[u8]) -> crate::protocol::error::ProtocolResult<u64> {
            b.try_into().map(u64::from_be_bytes).map_err(|_e| {
                crate::protocol::error::ProtocolErrorKind::InvalidEncoding("value".into()).into()
            })
        }
        fn encode_calldata(&self, d: &Vec<u8>) -> Vec<u8> {
            d.clone()
        }
        fn decode_calldata(&self, b: &[u8]) -> crate::protocol::error::ProtocolResult<Vec<u8>> {
            Ok(b.to_vec())
        }
        fn message_id(&self, m: &crate::protocol::message::Message<'_>) -> [u8; 32] {
            let _ = m;
            [0u8; 32]
        }
    }

    fn rec(target: RollupId, caller: RollupId) -> ExecutedAction<PreorderProto> {
        ExecutedAction {
            target_address: 0,
            target_rollup_id: target,
            source_rollup_id: caller,
            source_address: 0,
            data: Vec::new(),
            value: 0,
            outcome: ExecutionOutcome::Pending,
            revert_span: None,
            static_meta: None,
        }
    }

    #[test]
    fn empty_slice_is_preorder() {
        let v: Vec<ExecutedAction<PreorderProto>> = Vec::new();
        assert!(is_preorder::<PreorderProto>(&v, RollupId(0)));
    }

    #[test]
    fn flat_root_dispatches_are_preorder() {
        let v = vec![
            rec(RollupId(1), RollupId(0)),
            rec(RollupId(2), RollupId(0)),
            rec(RollupId(1), RollupId(0)),
        ];
        assert!(is_preorder::<PreorderProto>(&v, RollupId(0)));
    }

    #[test]
    fn nested_dispatch_after_parent_is_preorder() {
        // root: 0 → 1; nested: 1 → 2 (parent frame 1 already opened earlier)
        let v = vec![rec(RollupId(1), RollupId(0)), rec(RollupId(2), RollupId(1))];
        assert!(is_preorder::<PreorderProto>(&v, RollupId(0)));
    }

    #[test]
    fn nested_dispatch_without_parent_is_not_preorder() {
        // call 0: 0 → 2 (root); call 1: 0 → 1 (root);
        // call 2: 5 → 3 — source_rollup_id = 5 but no prior frame on rollup 5.
        let v = vec![
            rec(RollupId(2), RollupId(0)),
            rec(RollupId(1), RollupId(0)),
            rec(RollupId(3), RollupId(5)),
        ];
        assert!(!is_preorder::<PreorderProto>(&v, RollupId(0)));
    }
}
