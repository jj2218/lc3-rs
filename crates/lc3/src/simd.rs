//! The only non-test module allowed to use `unsafe`: SSE2 (x86-64) and NEON (aarch64) intrinsics
//! bodies where LLVM's lanes stay poor. Both are their target's baseline, so there is no runtime check; each kernel's
//! portable body (in its module) is the contract and the differential oracle, and
//! `--cfg portable` compiles these out (`just test` runs both paths).
#![allow(unsafe_code)] // the approved scope: SIMD kernels, below

/// Σ a[i]·b[i], exact, for equal lengths that are a multiple of 16 (≤ 2^11).
#[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(portable)))]
pub(crate) fn dot16(a: &[i16], b: &[i16]) -> i64 {
    assert!(a.len() == b.len() && a.len().is_multiple_of(16) && a.len() <= 1 << 11);
    // SAFETY: SSE2 is enabled (the `target_feature = "sse2"` gate; x86-64 baseline).
    unsafe { dot16_sse2(a, b) }
}

/// `ltpf::dot`'s exact sum with SSE2 `pmaddwd` (x86-64 baseline): tap pairs as
/// wrapping i32 sums, each in [−2^31 + 2^16, 2^31], so its offset from the lower end, mod
/// 2^32, is the exact pair sum as a u32; its 16-bit halves are summed apart in 32-bit lanes
/// (they fit for n ≤ 2^11). Equal to `ltpf::dot_portable`'s sum (its contract) for lengths a multiple of 16.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(portable)))]
#[target_feature(enable = "sse2")]
// SAFETY: (to call) needs SSE2, which every x86-64 CPU has; `dot16` is the safe entry.
unsafe fn dot16_sse2(a: &[i16], b: &[i16]) -> i64 {
    use std::arch::x86_64::*;
    const LO: i32 = i32::MIN + (1 << 16);
    debug_assert!(a.len() <= 1 << 11);
    let (lo_mask, off) = (_mm_set1_epi32(0xffff), _mm_set1_epi32(LO));
    let (mut hi, mut lo) = (_mm_setzero_si128(), _mm_setzero_si128());
    for (x, y) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        let (x, y) = (
            _mm_set_epi16(x[7], x[6], x[5], x[4], x[3], x[2], x[1], x[0]),
            _mm_set_epi16(y[7], y[6], y[5], y[4], y[3], y[2], y[1], y[0]),
        );
        let u = _mm_sub_epi32(_mm_madd_epi16(x, y), off);
        hi = _mm_add_epi32(hi, _mm_srli_epi32::<16>(u));
        lo = _mm_add_epi32(lo, _mm_and_si128(u, lo_mask));
    }
    let hi = _mm_add_epi32(hi, _mm_shuffle_epi32::<0b01_00_11_10>(hi));
    let hi = _mm_add_epi32(hi, _mm_shuffle_epi32::<0b10_11_00_01>(hi));
    let lo = _mm_add_epi32(lo, _mm_shuffle_epi32::<0b01_00_11_10>(lo));
    let lo = _mm_add_epi32(lo, _mm_shuffle_epi32::<0b10_11_00_01>(lo));
    let (hi, lo) = (
        i64::from(_mm_cvtsi128_si32(hi) as u32),
        i64::from(_mm_cvtsi128_si32(lo) as u32),
    );
    (hi << 16) + lo + i64::from(LO) * (a.len() / 2) as i64
}

/// Σ x[k]·h[k] as a wrapping i32 (`ltpf::dot_wrap_portable` is the contract): `pmaddwd`
/// pairs wrap mod 2^32 as the plain sum does, so any order is exact.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(portable)))]
pub(crate) fn dot_wrap(x: &[i16], h: &[i16]) -> i32 {
    let n = x.len().min(h.len());
    // SAFETY: SSE2 is enabled (the `target_feature = "sse2"` gate; x86-64 baseline).
    let v = unsafe { dot_wrap_sse2(&x[..n - n % 8], &h[..n - n % 8]) };
    x[n - n % 8..n]
        .iter()
        .zip(&h[n - n % 8..n])
        .fold(v, |s, (&a, &b)| s.wrapping_add(i32::from(a) * i32::from(b)))
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(portable)))]
#[target_feature(enable = "sse2")]
// SAFETY: (to call) needs SSE2, which every x86-64 CPU has; `dot_wrap` is the safe entry.
unsafe fn dot_wrap_sse2(x: &[i16], h: &[i16]) -> i32 {
    use std::arch::x86_64::*;
    let mut acc = _mm_setzero_si128();
    for (a, b) in x.as_chunks::<8>().0.iter().zip(h.as_chunks::<8>().0) {
        let a = _mm_set_epi16(a[7], a[6], a[5], a[4], a[3], a[2], a[1], a[0]);
        let b = _mm_set_epi16(b[7], b[6], b[5], b[4], b[3], b[2], b[1], b[0]);
        acc = _mm_add_epi32(acc, _mm_madd_epi16(a, b));
    }
    let acc = _mm_add_epi32(acc, _mm_shuffle_epi32::<0b01_00_11_10>(acc));
    let acc = _mm_add_epi32(acc, _mm_shuffle_epi32::<0b10_11_00_01>(acc));
    _mm_cvtsi128_si32(acc)
}

/// Σ a[i]·b[i], exact (`dot16_sse2`'s contract): NEON has cheap 64-bit lanes, so each product
/// (an exact i32, `smull`) is summed into i64 pairs (`sadalp`): integer sums, exact in any order.
#[cfg(all(target_arch = "aarch64", target_feature = "neon", not(portable)))]
pub(crate) fn dot16(a: &[i16], b: &[i16]) -> i64 {
    use core::arch::aarch64::*;
    assert!(a.len() == b.len() && a.len().is_multiple_of(16) && a.len() <= 1 << 11);
    // the loads read 8 lanes from 8-element chunks
    // SAFETY: NEON is enabled (the `target_feature = "neon"` gate; aarch64 baseline).
    unsafe {
        let (mut s0, mut s1) = (vdupq_n_s64(0), vdupq_n_s64(0));
        for (x, y) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
            let (x, y) = (vld1q_s16(x.as_ptr()), vld1q_s16(y.as_ptr()));
            s0 = vpadalq_s32(s0, vmull_s16(vget_low_s16(x), vget_low_s16(y)));
            s1 = vpadalq_s32(s1, vmull_high_s16(x, y));
        }
        vaddvq_s64(vaddq_s64(s0, s1))
    }
}

/// Σ x[k]·h[k] as a wrapping i32 (`ltpf::dot_wrap_portable` is the contract): `smlal` lanes
/// wrap mod 2^32 as the plain sum does, so any order is exact.
#[cfg(all(target_arch = "aarch64", target_feature = "neon", not(portable)))]
pub(crate) fn dot_wrap(x: &[i16], h: &[i16]) -> i32 {
    use core::arch::aarch64::*;
    let n = x.len().min(h.len());
    let m = n - n % 8;
    // the loads read 8 lanes from 8-element chunks
    // SAFETY: NEON is enabled (the `target_feature = "neon"` gate; aarch64 baseline).
    let v = unsafe {
        let (mut s0, mut s1) = (vdupq_n_s32(0), vdupq_n_s32(0));
        for (a, b) in x[..m]
            .as_chunks::<8>()
            .0
            .iter()
            .zip(h[..m].as_chunks::<8>().0)
        {
            let (a, b) = (vld1q_s16(a.as_ptr()), vld1q_s16(b.as_ptr()));
            s0 = vmlal_s16(s0, vget_low_s16(a), vget_low_s16(b));
            s1 = vmlal_high_s16(s1, a, b);
        }
        let s = vaddq_s32(s0, s1);
        // the horizontal sum wraps: `vaddvq_s32` is `addv` (mod 2^32)
        vaddvq_s32(s)
    };
    x[m..n]
        .iter()
        .zip(&h[m..n])
        .fold(v, |s, (&a, &b)| s.wrapping_add(i32::from(a) * i32::from(b)))
}

/// `ltpf::correlate` four lags per pass (liblc3's `neon_correlate` shape: one load of `x[a..]`
/// feeds four lags), each lag's sum exact as in `dot16`: `y[k] = Σ x[a+i]·x[b-k+i]` (i < n),
/// unrounded. `n` a multiple of 16 (≤ 2^11), `y.len()` a multiple of 4.
#[cfg(all(target_arch = "aarch64", target_feature = "neon", not(portable)))]
pub(crate) fn correlate4(x: &[i16], a: usize, b: usize, n: usize, y: &mut [i64]) {
    use core::arch::aarch64::*;
    assert!(n.is_multiple_of(16) && n <= 1 << 11 && y.len().is_multiple_of(4));
    assert!(a + n <= x.len() && b + n <= x.len() && y.len() <= b + 1);
    for (g, yg) in y.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let xa = &x[a..a + n];
        // lag 4g + j reads x[b - 4g - j..][..n]
        let xb: [&[i16]; 4] = core::array::from_fn(|j| &x[b - 4 * g - j..][..n]);
        // every load reads 8 lanes at `i + 8 ≤ n` of an n-element slice
        // SAFETY: NEON is enabled (the `target_feature = "neon"` gate; aarch64 baseline).
        unsafe {
            let z = vdupq_n_s64(0);
            let (mut lo, mut hi) = ([z; 4], [z; 4]);
            for i in (0..n).step_by(8) {
                let va = vld1q_s16(xa.as_ptr().add(i));
                for j in 0..4 {
                    let vb = vld1q_s16(xb[j].as_ptr().add(i));
                    lo[j] = vpadalq_s32(lo[j], vmull_s16(vget_low_s16(va), vget_low_s16(vb)));
                    hi[j] = vpadalq_s32(hi[j], vmull_high_s16(va, vb));
                }
            }
            for j in 0..4 {
                yg[j] = vaddvq_s64(vaddq_s64(lo[j], hi[j]));
            }
        }
    }
}

/// The lanes of `lows` above `q` as a bit mask (bit i: `lows[i] > q`), with `vcgtq_s16` over
/// both halves and a per-lane bit weight summed across (`addv`): integer compares, so the same
/// mask as [`crate::bits::Bits::get_symbol_q`]'s portable fold.
#[cfg(all(target_arch = "aarch64", target_feature = "neon", not(portable)))]
#[inline(always)]
pub(crate) fn lanes_above(lows: &[i16; 16], q: i16) -> u32 {
    use core::arch::aarch64::*;
    const W: [u16; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
    // the loads read lanes 0..8 and 8..16 of a 16-element array
    // SAFETY: NEON is enabled (the `target_feature = "neon"` gate; aarch64 baseline).
    unsafe {
        let (w, q) = (vld1q_u16(W.as_ptr()), vdupq_n_s16(q));
        let lo = vcgtq_s16(vld1q_s16(lows.as_ptr()), q);
        let hi = vcgtq_s16(vld1q_s16(lows.as_ptr().add(8)), q);
        u32::from(vaddvq_u16(vandq_u16(lo, w))) | u32::from(vaddvq_u16(vandq_u16(hi, w))) << 8
    }
}
