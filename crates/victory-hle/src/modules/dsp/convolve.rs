//! The DSP's convolution, computed on the CPU.
//!
//! The title hands over each impulse response already in the coprocessor's
//! layout. Read from the responses the retail title passes to `XDspActivate`
//! (every block below checked against its neighbours): blocks of 2048 floats, each
//! the unscaled 2048-point FFT of a 2048-sample window of the response that
//! starts one block (1024 samples) before that block's own 1024 samples
//! (window k covers samples (k-1)*1024 .. (k+1)*1024, zeros before 0). The
//! bins are interleaved re/im, 0 to 1023 in natural order; bin 0's imaginary
//! slot is 0 (the Nyquist bin is not kept). A last block that starts with
//! the word 0xFFFFACE1 holds the hardware's schedule and is not response data.
//!
//! With windows like that, an input block zero-padded to 2048 samples and
//! multiplied with window k gives, in the second half of the inverse FFT,
//! that block's part of the output k blocks later: each output block is the
//! second half of IFFT(sum over k of X[t-k] * H[k]) / 2048. How the hardware
//! scales its result is not known; `dsp::GAIN` makes up for it.

pub(super) const N: usize = 2048;
const B: usize = 1024;
const TRAILER: u32 = 0xFFFF_ACE1;

/// A complex radix-2 FFT of 2048 points.
struct Fft {
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<u16>,
}

fn fft() -> &'static Fft {
    static FFT: std::sync::OnceLock<Fft> = std::sync::OnceLock::new();
    FFT.get_or_init(|| {
        let bits = N.trailing_zeros();
        let rev = (0..N).map(|i| (i.reverse_bits() >> (usize::BITS - bits)) as u16).collect();
        let (cos, sin) = (0..N / 2)
            .map(|k| {
                let a = -2.0 * std::f64::consts::PI * k as f64 / N as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .unzip();
        Fft { cos, sin, rev }
    })
}

impl Fft {
    /// In place; `inverse` flips the sign of the exponent and does not scale.
    fn run(&self, re: &mut [f32; N], im: &mut [f32; N], inverse: bool) {
        for i in 0..N {
            let j = self.rev[i] as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { -1.0 } else { 1.0 };
        let mut len = 2;
        while len <= N {
            let half = len / 2;
            let step = N / len;
            for start in (0..N).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], sign * self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let (br, bi) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                    re[b] = re[a] - br;
                    im[b] = im[a] - bi;
                    re[a] += br;
                    im[a] += bi;
                }
            }
            len *= 2;
        }
    }
}

/// One mono convolution stream's state.
pub(super) struct Convolver {
    /// The response's windows: `parts` blocks of 1024 bins, split re/im.
    h_re: Vec<f32>,
    h_im: Vec<f32>,
    parts: usize,
    /// The last `parts` input spectra, a ring; `head` is the newest.
    x_re: Vec<f32>,
    x_im: Vec<f32>,
    head: usize,
    /// Input blocks in a row that were silent: once the ring holds only
    /// silence, the output is silence without any arithmetic.
    quiet: usize,
}

impl Convolver {
    /// `None` when the response is not in the layout described above.
    pub(super) fn new(ir: &[f32]) -> Option<Self> {
        if ir.is_empty() || !ir.len().is_multiple_of(N) {
            return None;
        }
        if !avx2_fma() {
            // The launcher requires AVX2; a CPU without FMA is deliberately unhandled (rule 36).
            crate::loud::fail("audio DSP: no AVX2+FMA on this CPU, convolutions left silent (deliberately unhandled)", String::new);
            return None;
        }
        let mut blocks = ir.len() / N;
        if ir[(blocks - 1) * N].to_bits() == TRAILER {
            blocks -= 1;
        }
        // trailing windows of zeros add nothing
        while blocks > 0 && ir[(blocks - 1) * N..blocks * N].iter().all(|&v| v == 0.0) {
            blocks -= 1;
        }
        let parts = blocks.max(1);
        let mut h_re = vec![0f32; parts * B];
        let mut h_im = vec![0f32; parts * B];
        let mut bad = 0;
        for k in 0..blocks {
            let block = &ir[k * N..(k + 1) * N];
            for bin in 0..B {
                let (r, i) = (block[2 * bin], block[2 * bin + 1]);
                // a non-finite value is not response data; zeroed (the
                // hardware's behaviour is unknown), counted (rule 9), never
                // spread into the mix
                h_re[k * B + bin] = if r.is_finite() { r } else { bad += 1; 0.0 };
                h_im[k * B + bin] = if i.is_finite() { i } else { bad += 1; 0.0 };
            }
        }
        if bad > 0 {
            crate::loud::fail("audio DSP: non-finite words in a convolution's impulse response, zeroed", || {
                format!("{bad} of {} floats", ir.len())
            });
        }
        Some(Self {
            h_re,
            h_im,
            parts,
            x_re: vec![0f32; parts * B],
            x_im: vec![0f32; parts * B],
            head: 0,
            quiet: usize::MAX,
        })
    }

    /// One block: 1024 input samples in, 1024 output samples out, times `gain`.
    pub(super) fn process(&mut self, input: &[f32], output: &mut [f32], gain: f32) {
        if input.iter().any(|&v| !v.is_finite()) {
            // zeroed (the hardware's behaviour is unknown), counted (rule
            // 32); a NaN spread through the mix would silence everything
            crate::loud::fail("audio DSP: non-finite samples in a convolution block's input, zeroed", || {
                format!("{} of {} samples", input.iter().filter(|&&v| !v.is_finite()).count(), input.len())
            });
        }
        let silent = input.iter().all(|&v| v == 0.0 || !v.is_finite());
        self.quiet = if silent { self.quiet.saturating_add(1) } else { 0 };
        self.head = (self.head + 1) % self.parts;
        let slot = self.head * B;
        if silent {
            self.x_re[slot..slot + B].fill(0.0);
            self.x_im[slot..slot + B].fill(0.0);
            if self.quiet >= self.parts {
                output.fill(0.0);
                return;
            }
        } else {
            let mut re = [0f32; N];
            let mut im = [0f32; N];
            for (r, &v) in re.iter_mut().zip(input) {
                *r = if v.is_finite() { v } else { 0.0 };
            }
            fft().run(&mut re, &mut im, false);
            self.x_re[slot..slot + B].copy_from_slice(&re[..B]);
            self.x_im[slot..slot + B].copy_from_slice(&im[..B]);
        }
        // sum over k of X[t-k] * H[k]
        let mut yr = [0f32; N];
        let mut yi = [0f32; N];
        for k in 0..self.parts {
            let x = ((self.head + self.parts - k) % self.parts) * B;
            let h = k * B;
            let (xr, xi) = (&self.x_re[x..x + B], &self.x_im[x..x + B]);
            let (hr, hi) = (&self.h_re[h..h + B], &self.h_im[h..h + B]);
            mac(&mut yr[..B], &mut yi[..B], xr, xi, hr, hi);
        }
        // the spectrum of a real signal: the upper half mirrors the lower (Nyquist bin stays 0)
        for bin in 1..B {
            yr[N - bin] = yr[bin];
            yi[N - bin] = -yi[bin];
        }
        yi[0] = 0.0;
        fft().run(&mut yr, &mut yi, true);
        let scale = gain / N as f32;
        for (o, &v) in output.iter_mut().zip(&yr[B..]) {
            *o = v * scale;
        }
    }
}

/// Adds one response window's spectrum into the output spectrum, bin for
/// bin: `yr += xr*hr - xi*hi`, `yi += xr*hi + xi*hr`. The dominant per-block
/// cost (parts x 1024 complex MACs; the two 2048-point FFTs are ~18x less at
/// a 1100-window reverb), so it runs eight bins at a time under AVX2+FMA.
/// The launcher refuses to run without AVX2 (apps/victory run.rs) and
/// `Convolver::new` checks FMA too, so there is no other path (rule 36; the
/// scalar loop is the tests' reference). Bins, not windows, are the vector lanes,
/// so each bin still sums over k in the scalar order: the results differ
/// from scalar only by FMA contraction, which rounds tighter, not wider.
fn mac(yr: &mut [f32], yi: &mut [f32], xr: &[f32], xi: &[f32], hr: &[f32], hi: &[f32]) {
    debug_assert_eq!(yr.len(), B);
    // SAFETY: `Convolver::new` refused to make a convolver without AVX2 and FMA.
    unsafe { mac_avx2(yr, yi, xr, xi, hr, hi) };
}

/// AVX2+FMA on this CPU, decided once (`is_x86_feature_detected` reads an
/// atomic per call).
fn avx2_fma() -> bool {
    static AVX2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVX2.get_or_init(|| std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma"))
}

#[cfg(test)]
fn mac_scalar(yr: &mut [f32], yi: &mut [f32], xr: &[f32], xi: &[f32], hr: &[f32], hi: &[f32]) {
    for bin in 0..B {
        yr[bin] += xr[bin] * hr[bin] - xi[bin] * hi[bin];
        yi[bin] += xr[bin] * hi[bin] + xi[bin] * hr[bin];
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn mac_avx2(yr: &mut [f32], yi: &mut [f32], xr: &[f32], xi: &[f32], hr: &[f32], hi: &[f32]) {
    use std::arch::x86_64::*;
    for bin in (0..B).step_by(8) {
        // SAFETY: B is a multiple of 8 and every slice is B long, so the
        // eight-float windows at `bin` are in bounds in each slice.
        unsafe {
            let yri = _mm256_loadu_ps(yr.as_ptr().add(bin));
            let yii = _mm256_loadu_ps(yi.as_ptr().add(bin));
            let xri = _mm256_loadu_ps(xr.as_ptr().add(bin));
            let xii = _mm256_loadu_ps(xi.as_ptr().add(bin));
            let hri = _mm256_loadu_ps(hr.as_ptr().add(bin));
            let hii = _mm256_loadu_ps(hi.as_ptr().add(bin));
            // yr += xr*hr - xi*hi, yi += xr*hi + xi*hr
            _mm256_storeu_ps(
                yr.as_mut_ptr().add(bin),
                _mm256_fmadd_ps(xri, hri, _mm256_fnmadd_ps(xii, hii, yri)),
            );
            _mm256_storeu_ps(
                yi.as_mut_ptr().add(bin),
                _mm256_fmadd_ps(xri, hii, _mm256_fmadd_ps(xii, hri, yii)),
            );
        }
    }
}

/// Builds a response in the hardware layout from time-domain samples, as
/// the title's responses were found to be laid out.
#[cfg(test)]
pub(super) fn layout(ir: &[f32]) -> Vec<f32> {
    // one window more than the response has blocks: its first half holds the last block
    let blocks = ir.len().div_ceil(B) + 1;
    let mut out = vec![0f32; (blocks + 1) * N];
    for k in 0..blocks {
        let mut re = [0f32; N];
        let mut im = [0f32; N];
        for (i, r) in re.iter_mut().enumerate() {
            let t = (k * B + i) as isize - B as isize;
            if t >= 0 && (t as usize) < ir.len() {
                *r = ir[t as usize];
            }
        }
        fft().run(&mut re, &mut im, false);
        for bin in 0..B {
            out[k * N + 2 * bin] = re[bin];
            out[k * N + 2 * bin + 1] = if bin == 0 { 0.0 } else { im[bin] };
        }
    }
    out[blocks * N] = f32::from_bits(TRAILER);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_direct_convolution_across_blocks() {
        let ir: Vec<f32> = (0..2500).map(|i| ((i * 37 % 101) as f32 - 50.0) / 400.0 * (-(i as f32) / 900.0).exp()).collect();
        let mut c = Convolver::new(&layout(&ir)).unwrap();
        let input: Vec<f32> = (0..B * 5).map(|i| ((i * 13 % 29) as f32 - 14.0) / 20.0).collect();
        let mut got = vec![0f32; B * 5];
        for (i, o) in input.chunks(B).zip(got.chunks_mut(B)) {
            c.process(i, o, 1.0);
        }
        for n in 0..B * 5 {
            let want: f32 = (0..=n).filter(|&m| n - m < ir.len()).map(|m| input[m] * ir[n - m]).sum();
            assert!((got[n] - want).abs() < 2e-3, "sample {n}: {} vs {want}", got[n]);
        }
    }

    #[test]
    fn a_silent_ring_gives_silence() {
        let mut c = Convolver::new(&layout(&[1.0, 0.5])).unwrap();
        let mut out = vec![1f32; B];
        for _ in 0..4 {
            c.process(&[0.0; B], &mut out, 1.0);
        }
        assert!(out.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_non_finite_ir_word_is_zeroed_and_counted() {
        let kind = "audio DSP: non-finite words in a convolution's impulse response, zeroed";
        let before = crate::loud::count(kind);
        let mut ir = layout(&[1.0]);
        ir[3] = f32::NAN;
        Convolver::new(&ir).unwrap();
        assert!(crate::loud::count(kind) > before);
    }

    #[test]
    fn non_finite_input_samples_are_zeroed_and_counted() {
        let kind = "audio DSP: non-finite samples in a convolution block's input, zeroed";
        let before = crate::loud::count(kind);
        let mut c = Convolver::new(&layout(&[1.0])).unwrap();
        let mut input = vec![0f32; B];
        input[5] = f32::NAN;
        let mut out = vec![0f32; B];
        c.process(&input, &mut out, 1.0);
        assert!(crate::loud::count(kind) > before);
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn the_wide_mac_matches_the_scalar_one() {
        let xr: Vec<f32> = (0..B).map(|i| ((i * 7 % 31) as f32 - 15.0) / 16.0).collect();
        let xi: Vec<f32> = (0..B).map(|i| ((i * 11 % 23) as f32 - 11.0) / 12.0).collect();
        let hr: Vec<f32> = (0..B).map(|i| ((i * 13 % 19) as f32 - 9.0) / 10.0).collect();
        let hi: Vec<f32> = (0..B).map(|i| ((i * 17 % 29) as f32 - 14.0) / 15.0).collect();
        for parts in [1, 3, 33] {
            let (mut yr1, mut yi1) = ([0f32; B], [0f32; B]);
            let (mut yr2, mut yi2) = ([0f32; B], [0f32; B]);
            for _ in 0..parts {
                mac_scalar(&mut yr1, &mut yi1, &xr, &xi, &hr, &hi);
                assert!(avx2_fma(), "the tests need AVX2+FMA, as the game does");
                // SAFETY: checked just above.
                unsafe { mac_avx2(&mut yr2, &mut yi2, &xr, &xi, &hr, &hi) };
            }
            for bin in 0..B {
                assert!((yr1[bin] - yr2[bin]).abs() < 1e-4 * yr1[bin].abs().max(1.0), "yr bin {bin}");
                assert!((yi1[bin] - yi2[bin]).abs() < 1e-4 * yi1[bin].abs().max(1.0), "yi bin {bin}");
            }
        }
    }
}
