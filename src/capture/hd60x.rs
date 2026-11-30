use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

unsafe extern "C" {
    fn vice_hd60x_open(camera: *const u16) -> *mut c_void;
    fn vice_hd60x_signal(card: *mut c_void) -> i32;
    fn vice_hd60x_close(card: *mut c_void);
}

struct Card(*mut c_void);
impl Drop for Card {
    fn drop(&mut self) {
        unsafe { vice_hd60x_close(self.0) }
    }
}

// The capture thread only reads an atomic flag. HID requests run independently of video timing.
pub(super) struct Signal {
    pub pq: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Signal {
    pub fn matches(link: &str) -> bool {
        let path = link.to_ascii_lowercase();
        path.contains("vid_0fd9&pid_0082") || path.contains("vid_0fd9&pid_008a")
    }
    pub fn start(link: &str) -> anyhow::Result<Self> {
        let camera: Vec<u16> = link
            .trim_start_matches("mf:")
            .encode_utf16()
            .chain([0])
            .collect();
        let pq = Arc::new(AtomicBool::new(false));
        let status = pq.clone();
        let (stop, done) = mpsc::channel();
        let (ready, initialized) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("hd60x-hdr".into())
            .spawn(move || {
                let card = Card(unsafe { vice_hd60x_open(camera.as_ptr()) });
                let mut prior = None;
                let mut startup = Some(ready);
                loop {
                    let signal = if card.0.is_null() {
                        -1
                    } else {
                        unsafe { vice_hd60x_signal(card.0) }
                    };
                    if prior != Some(signal) {
                        eprintln!(
                            "HD60 X · {}",
                            match signal {
                                1 => "HDMI HDR10 verified · card tone mapping off",
                                0 => "HDMI source is SDR",
                                _ => "HDR signal unverified · using SDR preview",
                            }
                        );
                        prior = Some(signal);
                    }
                    status.store(signal == 1, Ordering::Release);
                    if let Some(tx) = startup.take() {
                        let _ = tx.send(());
                    }
                    if card.0.is_null()
                        || done.recv_timeout(Duration::from_secs(2))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })?;
        initialized.recv()?;
        Ok(Self {
            pq,
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Signal {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
