//! FP and AdvSIMD semantics for the helper interpreter.
use super::{
    State,
    interp::{R, Undefined},
};

/// Write a V register (loads zero the unused upper bits).
pub(crate) fn set_v(st: &mut State, r: u32, v: u128) -> R<()> {
    st.v[r as usize] = v;
    Ok(())
}

/// One FP/AdvSIMD data-processing instruction.
pub(crate) fn exec(st: &mut State, w: u32) -> R<()> {
    match crate::fp::decode(w, 0) {
        Some(Ok(op)) => st
            .with_cpu(|cpu| crate::fp::execute(cpu, op, None, 0))
            .map_err(|_| Undefined),
        _ => Err(Undefined),
    }
}

/// AdvSIMD load/store multiple/single structures.
pub(crate) fn structure(_st: &mut State, _w: u32) -> R<()> {
    Err(Undefined)
}
