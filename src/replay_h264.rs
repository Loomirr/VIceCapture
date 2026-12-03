use super::H264Decoder;
use crate::nvidia::encoder::H264Encoder;
use crate::replay::{AccessUnit, Shot};
use anyhow::Result;
use std::{borrow::Cow, sync::Arc};

#[derive(Default)]
pub(super) struct TrimPackets {
    last_copy: Option<Arc<AccessUnit>>,
    repair: Option<(H264Decoder, H264Encoder)>,
    repaired: u32,
}

impl TrimPackets {
    // Copy every intact GOP. If the selection begins in the middle, or CFR
    // sampling omits/repeats a reference, rebuild just the affected suffix
    // up to the next native IDR. Both encoder sessions use identical settings.
    pub(super) fn next<'a>(
        &mut self,
        shot: &Shot,
        packet: &'a Arc<AccessUnit>,
        fps: u32,
    ) -> Result<(Cow<'a, [u8]>, bool)> {
        let key = packet.previous.is_none();
        let linked = self
            .last_copy
            .as_ref()
            .zip(packet.previous.as_ref())
            .is_some_and(|(last, prior)| Arc::ptr_eq(last, prior));
        if key || linked {
            self.last_copy = Some(packet.clone());
            self.repaired = 0;
            return Ok((Cow::Borrowed(&packet.h264), key));
        }
        self.last_copy = None;
        let gop = (fps / 2).max(1);
        if self.repair.is_none() {
            let (w, h) = (packet.width, packet.height);
            self.repair = Some((
                H264Decoder::new(w, h)?,
                H264Encoder::new(packet.adapter, w, h, fps, gop)?,
            ));
        }
        let (decoder, encoder) = self.repair.as_mut().unwrap();
        if self.repaired == 0 {
            encoder.start_group();
        }
        let bytes = encoder.frame(&decoder.read(shot, packet)?.pixels)?;
        let key = self.repaired.is_multiple_of(gop);
        self.repaired += 1;
        Ok((Cow::Owned(bytes), key))
    }
}
