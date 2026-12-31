//! Short-lived tap after equalizer and effect, before the volume. No FFT, locks or allocation in the callback.
use crate::eq::EqShared;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use symphonia::core::dsp::{complex::Complex, fft::Fft};

const N: usize = 4096;
const CAP: usize = N * 2;
#[derive(Debug)]
pub(crate) struct Tap {
    ring: Box<[AtomicU64]>,
    head: AtomicUsize,
    lease: AtomicU32,
}
impl Default for Tap {
    fn default() -> Self {
        Self {
            ring: (0..CAP).map(|_| AtomicU64::new(0)).collect(),
            head: AtomicUsize::new(0),
            lease: AtomicU32::new(0),
        }
    }
}
impl Tap {
    pub fn requested(&self) -> bool {
        self.lease
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
    }
    pub fn push(&self, frame: &[f32]) {
        let l = frame[0].to_bits() as u64;
        let r = frame.get(1).copied().unwrap_or(frame[0]).to_bits() as u64;
        let h = self.head.load(Ordering::Relaxed);
        self.ring[h % CAP].store(l | (r << 32), Ordering::Relaxed);
        self.head.store(h.wrapping_add(1), Ordering::Release);
    }
}
pub struct Spectrum {
    fft: Fft,
    bins: Vec<Complex>,
    window: Vec<f32>,
    last: usize,
}
impl Default for Spectrum {
    fn default() -> Self {
        Self {
            fft: Fft::new(N),
            bins: vec![Complex::new(0., 0.); N],
            window: (0..N)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())
                .collect(),
            last: 0,
        }
    }
}
impl Spectrum {
    /// Hann window. Pack L and R into a single complex transform and sum
    /// power in conjugate bins, so out-of-phase stereo stays visible.
    pub fn read(&mut self, eq: &EqShared, edges: &[f32], levels: &mut [f32]) {
        assert_eq!(edges.len(), levels.len() + 1);
        let tap = &eq.tap;
        tap.lease.store(24, Ordering::Relaxed);
        let h = tap.head.load(Ordering::Acquire);
        if h == self.last {
            return;
        }
        self.last = h;
        for i in 0..N {
            let bits = tap.ring[h.wrapping_sub(N).wrapping_add(i) % CAP].load(Ordering::Relaxed);
            self.bins[i] = Complex::new(
                f32::from_bits(bits as u32),
                f32::from_bits((bits >> 32) as u32),
            )
            .scale(self.window[i]);
        }
        self.fft.fft_inplace(&mut self.bins);
        let per = eq.sample_rate() as f32 / N as f32;
        let power = |k: usize| {
            let a = self.bins[k];
            a.re * a.re + a.im * a.im
        };
        for (pair, v) in edges.windows(2).zip(levels) {
            let start = ((pair[0] / per).round() as usize).max(1);
            let end = ((pair[1] / per).round() as usize).max(start + 1).min(N / 2);
            let p = (start..end)
                .map(|k| power(k) + power(N - k))
                .fold(0., f32::max);
            let db = 10. * (p * 4. / (N * N) as f32).max(1e-10).log10();
            let t = ((db + 78.) / 78.).clamp(0., 1.);
            *v += (t - *v) * if t > *v { 0.72 } else { 0.21 };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locates_antiphase_tone_and_sleeps_when_hidden() {
        let eq = EqShared::new();
        let mut fft = Spectrum::default();
        let mut levels = [0.; 3];
        let edges = [20., 800., 1200., 20000.];
        assert!(!eq.tap.requested());
        fft.read(&eq, &edges, &mut levels);
        assert!(eq.tap.requested());
        for i in 0..N {
            let x = (i as f32 * std::f32::consts::TAU * 1000. / 48000.).sin() * 0.5;
            eq.tap.push(&[x, -x]);
        }
        fft.read(&eq, &edges, &mut levels);
        assert!(
            levels[1] > 0.6 && levels[0] < 0.15 && levels[2] < 0.15,
            "{levels:?}"
        );
        for _ in 0..24 {
            eq.tap.requested();
        }
        assert!(!eq.tap.requested());
    }
    #[test]
    fn level_does_not_depend_on_the_volume() {
        let level = |volume| {
            let eq = std::sync::Arc::new(EqShared::new());
            let (mut fft, mut levels) = (Spectrum::default(), [0.]);
            fft.read(&eq, &[800., 1200.], &mut levels);
            let mut fx = crate::eq::EqRuntime::new(eq.clone(), 48000., 2);
            fx.begin_buffer();
            for i in 0..N {
                let x = (i as f32 * std::f32::consts::TAU * 1000. / 48000.).sin() * 0.5;
                fx.frame(&mut [x, x], volume);
            }
            fft.read(&eq, &[800., 1200.], &mut levels);
            levels[0]
        };
        assert!(level(1.) > 0.6);
        assert_eq!(level(1.), level(0.));
    }
}
