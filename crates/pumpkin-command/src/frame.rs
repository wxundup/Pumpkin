//! Vanilla `ExecutionContext` frames: a `return` ends the innermost function call.

use std::cell::RefCell;

use crate::source::ReturnValue;

#[derive(Default)]
struct Frame {
    result: Option<ReturnValue>,
    discarded: bool,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// A function call's frame, popped when dropped.
pub struct FrameGuard(());

impl FrameGuard {
    /// What the frame returned so far; a discarded frame without a result fell through.
    #[must_use]
    pub fn returned(&self) -> Option<ReturnValue> {
        FRAMES.with_borrow(|frames| {
            frames.last().and_then(|frame| {
                frame
                    .result
                    .or(frame.discarded.then_some(ReturnValue::Failure))
            })
        })
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        FRAMES.with_borrow_mut(Vec::pop);
    }
}

/// Pushes a new frame for a function call.
#[must_use]
pub fn enter() -> FrameGuard {
    FRAMES.with_borrow_mut(|frames| frames.push(Frame::default()));
    FrameGuard(())
}

/// Vanilla `Frame.returnSuccess`/`returnFailure` followed by `discard`.
pub fn return_value(value: ReturnValue) {
    FRAMES.with_borrow_mut(|frames| {
        if let Some(frame) = frames.last_mut() {
            frame.result = Some(value);
            frame.discarded = true;
        }
    });
}

/// Vanilla `Frame.discard` for `return run`: the frame returns the first result the rest of
/// the command reports, or fails when it reports none. False outside a function.
#[must_use]
pub fn discard() -> bool {
    FRAMES.with_borrow_mut(|frames| {
        frames.last_mut().is_some_and(|frame| {
            frame.discarded = true;
            true
        })
    })
}

/// Hands a `return run` command's result to the innermost frame unless it already has one.
pub fn offer_result(value: ReturnValue) {
    FRAMES.with_borrow_mut(|frames| {
        if let Some(frame) = frames.last_mut() {
            frame.result.get_or_insert(value);
        }
    });
}

/// Whether the innermost frame was discarded, so nothing more of it may run.
#[must_use]
pub fn is_discarded() -> bool {
    FRAMES.with_borrow(|frames| frames.last().is_some_and(|frame| frame.discarded))
}
