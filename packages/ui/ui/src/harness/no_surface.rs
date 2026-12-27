//! Zero-size snapshot surface state for builds without snapshot support.

#[derive(Clone, Debug, Default)]
pub(crate) struct SurfaceStack;

pub(crate) type SurfaceSlot = ();

impl SurfaceStack {
    #[inline(always)]
    pub(crate) fn enter(&mut self, _: &SurfaceSlot) -> usize {
        0
    }

    #[inline(always)]
    pub(crate) fn truncate(&mut self, _: usize) {}
}
