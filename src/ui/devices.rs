use crate::{audio, capture, platform::Com};
use anyhow::Result;
use std::sync::mpsc::{self, Receiver};
#[derive(Clone, Copy)]
pub enum Kind {
    Video,
    Input,
    Output,
}
pub type Choices = Vec<(String, String)>;
#[derive(Default)]
pub struct Devices {
    video: Choices,
    input: Choices,
    output: Choices,
    pub errors: Vec<String>,
}
impl Devices {
    pub fn scan() -> std::io::Result<Receiver<Self>> {
        let (send, recv) = mpsc::channel();
        std::thread::Builder::new()
            .name("device-list".into())
            .spawn(move || {
                let mut result = Self::default();
                let scan = (|| -> Result<()> {
                    let _com = Com::init()?;
                    let video = (|| -> Result<_> {
                        let _mf = capture::Foundation::start()?;
                        Ok(capture::devices()?
                            .into_iter()
                            .map(|d| (d.id, d.name))
                            .collect())
                    })();
                    for (dest, choices) in [
                        (&mut result.video, video),
                        (&mut result.input, audio::device_choices(true)),
                        (&mut result.output, audio::device_choices(false)),
                    ] {
                        match choices {
                            Ok(found) => *dest = found,
                            Err(e) => result.errors.push(e.to_string()),
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = scan {
                    result.errors.push(e.to_string());
                }
                let _ = send.send(result);
            })?;
        Ok(recv)
    }
    pub fn choices(&self, kind: Kind, current: &str) -> Choices {
        let mut choices = match kind {
            Kind::Video => self.video.clone(),
            Kind::Input => self.input.clone(),
            Kind::Output => self.output.clone(),
        };
        for i in (0..choices.len()).rev() {
            let name = &choices[i].1;
            let ordinal = choices[..i].iter().filter(|(_, n)| n == name).count() + 1;
            if ordinal > 1 {
                choices[i].1 = format!("{name} ({ordinal})");
            }
        }
        match kind {
            Kind::Output => choices.insert(0, (String::new(), "Windows default output".into())),
            Kind::Input => choices.insert(0, ("off".into(), "Audio off".into())),
            _ => {}
        }
        if !choices.iter().any(|(key, _)| key == current) {
            choices.insert(0, (current.into(), format!("Current · {current}")));
        }
        choices
    }
}
