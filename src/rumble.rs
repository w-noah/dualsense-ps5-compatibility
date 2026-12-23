//! The motor levels as the PS5 build makes them.
//!
//! Besides the single-strength curve (`the layer's ps5_rumble`), two small
//! functions split a strength between the two motors. Each is replaced at its
//! entry by one that splits as the PS5 build does while a PlayStation pad is
//! open, and as the Xbox build does otherwise:
//!
//! - the pad-shake helper `0x14112d920` (28 callers: vehicles, weapons,
//!   impacts), duration, intensity and delay, levels of 256:
//!   - PS5 (`0x270f220`): both motors at `254 v + 1`;
//!   - Xbox: below 0.2 the light motor only, at `249 v + 1`; from 0.2 the
//!     heavy one at `160 v + 40`; above 0.9 the light one at 250;
//! - its copy `0x142234860`, with no delay, whose only caller (`0x140538ba0`)
//!   plays the Xbox build's rumble tracks: envelopes some sounds carry for
//!   its motors (engine, driving, burnout). The PS5 build reads none of
//!   them for its motors (its control update has no such call; its pad
//!   plays the sounds' haptics instead), so with a DualSense they are
//!   dropped.
//!
//! The helpers hand their levels to the title's two-motor submit
//! (`0x14112d9d0`) as the originals do.
//!
//! Ported from DualSense PS5 Parity 1.3
//! (github.com/Chris346logo/dualsense-ps5-parity, GPL-3.0-or-later), without
//! its tracing. Addresses are title offsets of game 1.0.2.1; every placement
//! compares the bytes it replaces first.
//!
//! Both functions start by scaling the intensity by the title's factor for its Vibration & Haptics Strength `s`,
//! `(s / 10)^2` (the `vmulss` in their entries reads it), and so do the ones put here.
//!
//! VODKA 0.9.2 puts its own copy of these (its `ps5_rumble.rs`) on the same entries, as a `jmp rel32` with traps
//! after it. Where its copy came first, its pad shake stays (the same PS5 levels), and its jump into the rumble
//! tracks is sent through [`tracks_then`], which drops them while a DualSense is here, as the PS5 does; VODKA's own
//! copy drops them only while its own haptics play, which the mod has switched off.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const SHAKE: usize = 0x112_d920;
/// `sub rsp, 0x38; vmulss xmm0, xmm1, [rip+..]`.
const SHAKE_ENTRY: [u8; 12] = [0x48, 0x83, 0xec, 0x38, 0xc5, 0xf2, 0x59, 0x05, 0x64, 0xa8, 0x71, 0x05];
const TRACKS: usize = 0x223_4860;
const TRACKS_ENTRY: [u8; 12] = [0x48, 0x83, 0xec, 0x38, 0xc5, 0xf2, 0x59, 0x05, 0x24, 0x39, 0x61, 0x04];
/// The two-motor submit and the pad-shake manager the helpers hand it.
const SUBMIT: usize = 0x112_d9d0;
const MANAGER: usize = 0xab7_78d0;
/// The factor both entries' `vmulss` reads (their displacements name it).
const FACTOR: usize = 0x684_8190;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// Where a layer's jump into the rumble tracks went.
static TRACKS_NEXT: AtomicUsize = AtomicUsize::new(0);

/// What stands at an entry.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    Stock,
    /// A layer's replacement (`jmp rel32` and traps over the rest), to this address.
    Layers(usize),
    Other,
}

fn found(at: usize, bytes: &[u8], entry: &[u8]) -> Found {
    if bytes == entry {
        Found::Stock
    } else if bytes[0] == 0xE9 && bytes[5..].iter().all(|&b| b == 0xCC) {
        let rel = i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
        Found::Layers((at + 5).wrapping_add_signed(rel as isize))
    } else {
        Found::Other
    }
}

/// The title's factor now (1 until it is a factor at all).
fn factor() -> f32 {
    // SAFETY: an aligned f32 of the mapped image, which the title writes whole.
    let f = f32::from_bits(unsafe { &*((BASE.load(Ordering::Acquire) + FACTOR) as *const AtomicU32) }.load(Ordering::Relaxed));
    if (0.0..=1.0).contains(&f) { f } else { 1.0 }
}
/// Puts the two functions in place. The single-strength curve is
/// `the layer's ps5_rumble`'s.
///
/// # Safety
/// The image of `the supported build` is mapped at `base` and no title
/// code runs yet.
pub unsafe fn install(base: usize) -> Result<(), String> {
    BASE.store(base, Ordering::Release);
    // SAFETY: the caller's; mapped code.
    let look = |rva: usize| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, SHAKE_ENTRY.len()) }.to_vec();
    let (shake_at, tracks_at) = (base + SHAKE, base + TRACKS);
    match (found(shake_at, &look(SHAKE), &SHAKE_ENTRY), found(tracks_at, &look(TRACKS), &TRACKS_ENTRY)) {
        // Both the title's: ours (each is compared again as it is written).
        (Found::Stock, Found::Stock) => {
            crate::hook::replace(shake_at, &SHAKE_ENTRY, shake as *const () as usize)
                .and_then(|()| crate::hook::replace(tracks_at, &TRACKS_ENTRY, tracks as *const () as usize))
        }
        // The layer's copy came first: its shake stays, its tracks go through ours.
        (Found::Layers(_), Found::Layers(next)) => {
            TRACKS_NEXT.store(next, Ordering::Release);
            let first: [u8; 5] = look(TRACKS)[..5].try_into().unwrap();
            crate::hook::near_jump(tracks_at, &first, tracks_then as *const () as usize)?;
            crate::log!("shake and impact rumble: the layer's own copy of the PS5's levels came first and serves; its rumble tracks are dropped here while a DualSense is here");
            Ok(())
        }
        _ => Err("the game's pad shake functions are not the expected code".into()),
    }
}

/// The PS5's pad-shake levels for intensity `v`: (heavy, light) of 256,
/// `min(v, 1) * 254 + 1` (a negative intensity as 0).
fn ps5_shake(v: f32) -> (i32, i32) {
    let level = if v.is_nan() || v < 0.0 { 1 } else { v.min(1.0).mul_add(254.0, 1.0) as i32 };
    (level, level)
}

/// The Xbox build's, exactly as `0x14112d920` makes them.
fn xbox_shake(v: f32) -> (i32, i32) {
    let v = if v.is_nan() || v < 0.0 { 0.0 } else { v.min(1.0) };
    if v == 0.0 {
        return (0, 0);
    }
    let light = v.mul_add(249.0, 1.0) as i32;
    if v < 0.2 {
        (0, light)
    } else if v > 0.9 {
        (v.mul_add(160.0, 40.0) as i32, 250)
    } else {
        (v.mul_add(160.0, 40.0) as i32, light)
    }
}

/// The title's submit: manager; heavy motor's duration and level; light
/// motor's; delay.
fn submit(duration: i32, (heavy, light): (i32, i32), delay: i32) -> usize {
    let base = BASE.load(Ordering::Acquire);
    // SAFETY: the title's function, called as the helpers call it.
    let submit: extern "system" fn(usize, i32, i32, i32, i32, i32) -> usize =
        unsafe { std::mem::transmute(base + SUBMIT) };
    submit(base + MANAGER, duration, heavy, duration, light, delay)
}

/// In place of the pad-shake helper: duration (ms), intensity, delay.
extern "system" fn shake(duration: i32, intensity: f32, delay: i32) -> usize {
    let intensity = intensity * factor();
    let levels = if crate::pad::present() { ps5_shake(intensity) } else { xbox_shake(intensity) };
    submit(duration, levels, delay)
}

/// In place of its copy, the rumble tracks' way to the motors.
extern "system" fn tracks(duration: i32, intensity: f32) -> usize {
    if crate::pad::present() {
        return 0;
    }
    submit(duration, xbox_shake(intensity * factor()), 0)
}

/// In the way of a layer's jump into its own copy of the rumble tracks.
extern "system" fn tracks_then(duration: i32, intensity: f32) -> usize {
    if crate::pad::present() {
        return 0;
    }
    // SAFETY: where the layer's jump went, which takes the function's own arguments.
    let next: extern "system" fn(i32, f32) -> usize = unsafe { std::mem::transmute(TRACKS_NEXT.load(Ordering::Acquire)) };
    next(duration, intensity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_the_titles_a_layers_replacement_or_neither() {
        let at = 0x7ff6_4112_d920usize;
        assert_eq!(found(at, &SHAKE_ENTRY, &SHAKE_ENTRY), Found::Stock);
        let mut theirs = [0xCCu8; 12];
        theirs[0] = 0xE9;
        theirs[1..5].copy_from_slice(&(-0x2000i32).to_le_bytes());
        assert_eq!(found(at, &theirs, &SHAKE_ENTRY), Found::Layers(at + 5 - 0x2000));
        theirs[7] = 0x90;
        assert_eq!(found(at, &theirs, &SHAKE_ENTRY), Found::Other);
        assert_eq!(found(at, &TRACKS_ENTRY, &SHAKE_ENTRY), Found::Other);
    }

    #[test]
    fn both_entries_scale_by_the_factor_here() {
        // `vmulss xmm0, xmm1, [rip+disp]` ends at entry + 12.
        let target = |rva: usize, e: &[u8; 12]| rva + 12 + i32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        assert_eq!(target(SHAKE, &SHAKE_ENTRY), FACTOR);
        assert_eq!(target(TRACKS, &TRACKS_ENTRY), FACTOR);
    }

    #[test]
    fn shake_levels() {
        assert_eq!(xbox_shake(0.0), (0, 0));
        assert_eq!(xbox_shake(0.02), (0, 5));
        assert_eq!(xbox_shake(0.5), (120, 125));
        assert_eq!(xbox_shake(0.95), (192, 250));
        assert_eq!(xbox_shake(-1.0), (0, 0));
        assert_eq!(ps5_shake(0.02), (6, 6));
        assert_eq!(ps5_shake(0.5), (128, 128));
        assert_eq!(ps5_shake(2.0), (255, 255));
        assert_eq!(ps5_shake(0.0), (1, 1));
        assert_eq!(ps5_shake(-1.0), (1, 1));
    }
}
