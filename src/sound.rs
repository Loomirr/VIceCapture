use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE};
#[derive(Clone, Copy)]
pub struct Pcm {
    width: usize,
    float: bool,
    channels: usize,
}
impl Pcm {
    /// The pointer comes from IAudioClient::GetMixFormat, which owns the extension too.
    pub unsafe fn from_mix(p: *const WAVEFORMATEX) -> Option<Self> {
        let f = unsafe { *p };
        let tag = if f.wFormatTag == 0xfffe && f.cbSize >= 22 {
            unsafe { (*p.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat.data1 }
        } else {
            f.wFormatTag as u32
        };
        let channels = f.nChannels as usize;
        let width = (f.wBitsPerSample / 8) as usize;
        (channels > 0
            && (tag == 1 && matches!(f.wBitsPerSample, 8 | 16 | 24 | 32)
                || tag == 3 && f.wBitsPerSample == 32)
            && width * channels == f.nBlockAlign as usize)
            .then_some(Self {
                width,
                float: tag == 3,
                channels,
            })
    }
    fn read(self, b: &[u8]) -> f32 {
        if self.float {
            let v = f32::from_le_bytes(b[..4].try_into().unwrap());
            return if v.is_finite() { v } else { 0. };
        }
        match self.width {
            1 => (b[0] as f32 - 128.) / 128.,
            2 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.,
            3 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2147483648.,
            _ => i32::from_le_bytes(b[..4].try_into().unwrap()) as f32 / 2147483648.,
        }
    }
    fn write(self, b: &mut [u8], v: f32) {
        if self.float {
            b.copy_from_slice(&v.to_le_bytes());
            return;
        }
        let v = v.clamp(-1., 1.);
        match self.width {
            1 => b[0] = (v * 128. + 128.).round() as u8,
            2 => b.copy_from_slice(&((v * 32768.).round() as i16).to_le_bytes()),
            3 => b.copy_from_slice(
                &((v * 8388608.).round().clamp(-8388608., 8388607.) as i32).to_le_bytes()[..3],
            ),
            _ => b.copy_from_slice(&((v * 2147483648.).round() as i32).to_le_bytes()),
        }
    }
    pub fn write_preview(self, out: &mut [u8], stereo: &[i16], cursor: u64, rate: u32) -> u64 {
        let frame_bytes = self.width * self.channels;
        for (i, frame) in out.chunks_exact_mut(frame_bytes).enumerate() {
            let src = ((cursor + i as u64) * 48_000 / u64::from(rate.max(1))) as usize * 2;
            let left = f32::from(*stereo.get(src).unwrap_or(&0)) / 32768.;
            let right = f32::from(*stereo.get(src + 1).unwrap_or(&0)) / 32768.;
            for (c, channel) in frame.chunks_exact_mut(self.width).enumerate() {
                self.write(
                    channel,
                    match (self.channels, c) {
                        (1, _) => (left + right) * 0.5,
                        (_, 0) => left,
                        (_, 1) => right,
                        _ => 0.,
                    },
                );
            }
        }
        (out.len() / frame_bytes) as u64
    }
    pub fn stereo(self, b: &[u8]) -> Vec<i16> {
        let mut out = Vec::with_capacity(b.len() / (self.width * self.channels) * 2);
        for f in b.chunks_exact(self.width * self.channels) {
            for c in [0, usize::from(self.channels > 1)] {
                out.push((self.read(&f[c * self.width..]) * 32768.).round() as i16);
            }
        }
        out
    }
}
pub struct Night {
    gain: f32,
    release: f32,
}
impl Night {
    pub fn new(rate: u32) -> Self {
        Self {
            gain: 1.,
            release: 1. - (-1. / (rate.max(1) as f32 * 0.12)).exp(),
        }
    }
    pub fn process(&mut self, pcm: Pcm, samples: &mut [u8], strength: u32) {
        if strength == 0 {
            self.gain = 1.;
            return;
        }
        let s = strength.min(100) as f32 / 100.;
        for f in samples.chunks_exact_mut(pcm.channels * pcm.width) {
            let peak = f
                .chunks_exact(pcm.width)
                .map(|x| pcm.read(x).abs())
                .fold(0f32, f32::max);
            let target = (1. + s) / (1. + 2. * s * peak);
            if target < self.gain {
                self.gain = target;
            } else {
                self.gain += (target - self.gain) * self.release;
            }
            for ch in f.chunks_exact_mut(pcm.width) {
                pcm.write(ch, (pcm.read(ch) * self.gain).clamp(-1., 1.));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_audio_routes_stereo_and_returns_to_live() {
        let sound = crate::replay::Sound::default();
        let pcm = Pcm {
            width: 2,
            float: false,
            channels: 2,
        };
        let start = std::time::Instant::now();
        sound.preview(start, Some(vec![100, -100, 200, -200]));
        let mut buf = [0u8; 8];
        assert!(sound.render_preview(Some(pcm), &mut buf, 96000, start));
        assert_eq!(pcm.stereo(&buf), [100, -100, 100, -100]);
        assert!(sound.render_preview(Some(pcm), &mut buf, 96000, start));
        assert_eq!(pcm.stereo(&buf), [200, -200, 200, -200]);
        sound.end_preview();
        assert!(!sound.render_preview(Some(pcm), &mut buf, 96000, start));
        assert_eq!(pcm.stereo(&buf), [200, -200, 200, -200]);
    }

    #[test]
    fn night_lifts_dialogue_limits_first_peak_and_keeps_stereo() {
        let pcm = Pcm {
            width: 2,
            float: false,
            channels: 2,
        };
        let mut fx = Night::new(48000);
        let frame = |a: i16, b: i16| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let mut quiet = frame(1000, 500).repeat(48000);
        fx.process(pcm, &mut quiet, 100);
        assert!(pcm.stereo(&quiet).last().unwrap() > &900);
        let mut loud = frame(32000, -16000);
        fx.process(pcm, &mut loud, 100);
        let pair = pcm.stereo(&loud);
        assert!(pair[0] < 24000 && (pair[0] + 2 * pair[1]).abs() <= 1);
        let original = loud.clone();
        fx.process(pcm, &mut loud, 0);
        assert_eq!(loud, original);
        let mut times = Vec::new();
        let mut packet = frame(10000, -20000).repeat(480);
        for _ in 0..1000 {
            let t = std::time::Instant::now();
            fx.process(pcm, &mut packet, 100);
            times.push(t.elapsed());
        }
        times.sort();
        eprintln!(
            "Night audio: 480 stereo PCM16 frames, p95 {:?} processing, zero lookahead",
            times[949]
        );
    }
}
