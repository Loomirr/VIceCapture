use crate::replay::{IntraDecoder, Shot};
use anyhow::{Context, Result};
use std::sync::{Arc, mpsc};
use std::thread;

type Reply = (usize, Result<Shot>);

pub(super) struct Preview {
    requests: mpsc::Sender<(usize, Arc<Shot>)>,
    replies: mpsc::Receiver<Reply>,
    busy: bool,
    pub failed: Option<usize>,
    picture: Option<(usize, Shot)>,
}

impl Preview {
    pub fn open() -> Result<Self> {
        let (requests, frames) = mpsc::channel::<(usize, Arc<Shot>)>();
        let (replies, results) = mpsc::channel();
        thread::Builder::new()
            .name("Rewind preview".into())
            .spawn(move || {
                // COM, Media Foundation and the decoder belong to this thread. Raw replay
                // modes need only the color conversion and never initialize a decoder.
                let mut session = None;
                for (index, shot) in frames {
                    let result = (|| -> Result<Shot> {
                        let mut image = if let Some(packet) = &shot.encoded {
                            let size = (packet.width, packet.height);
                            if session
                                .as_ref()
                                .is_none_or(|(current, _, _, _)| *current != size)
                            {
                                let com = crate::platform::Com::init()?;
                                let mf = crate::capture::Foundation::start()?;
                                let decoder = IntraDecoder::new(size.0, size.1)?;
                                // Tuple fields drop in order, releasing the decoder before its runtime.
                                session = Some((size, decoder, mf, com));
                            }
                            session.as_ref().unwrap().1.read(&shot, packet)?
                        } else {
                            (*shot).clone()
                        };
                        if image.nv12 {
                            image.pixels = image.bgrx().into_owned().into();
                            image.nv12 = false;
                        }
                        Ok(image)
                    })();
                    if replies.send((index, result)).is_err() {
                        break;
                    }
                }
            })
            .context("Starting the rewind preview worker")?;
        Ok(Self {
            requests,
            replies: results,
            busy: false,
            failed: None,
            picture: None,
        })
    }

    // Only one frame can be in flight. After a fast scrub, request the newest
    // selection directly instead of decoding the intervening slider positions.
    pub fn update(&mut self, index: usize, shot: &Arc<Shot>, playing: bool) -> bool {
        let mut changed = false;
        if let Ok((ready, result)) = self.replies.try_recv() {
            self.busy = false;
            match result {
                Ok(picture) if ready == index || playing && ready <= index => {
                    self.picture = Some((ready, picture));
                    self.failed = None;
                    changed = true;
                }
                Ok(_) => {}
                Err(e) => {
                    if self.failed.is_none() {
                        eprintln!("Rewind preview: {e:#}");
                    }
                    self.failed = Some(ready);
                    changed = true;
                }
            }
        }
        if (shot.encoded.is_some() || shot.nv12)
            && !self.busy
            && self.failed != Some(index)
            && self
                .picture
                .as_ref()
                .is_none_or(|(ready, _)| *ready != index)
        {
            self.busy = self.requests.send((index, shot.clone())).is_ok();
            if !self.busy {
                self.failed = Some(index);
            }
        }
        changed
    }

    pub fn picture(&self, index: usize, playing: bool, first: usize) -> Option<&Shot> {
        self.picture
            .as_ref()
            .filter(|(ready, _)| *ready == index || playing && (first..=index).contains(ready))
            .map(|(_, shot)| shot)
    }
}
