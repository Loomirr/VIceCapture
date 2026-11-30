// Media Foundation's MP4 sink accepts one audio stream. Keep its encoded game
// track and append the independently encoded AAC microphone samples without transcoding.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
pub(super) struct Sidecar {
    pub path: PathBuf,
}
impl Sidecar {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.with_extension("mic.partial.m4a"),
        }
    }
}
impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
fn int(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(
        b.get(i..i + 4).context("Short MP4 field")?.try_into()?,
    ))
}
fn boxed(kind: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut v = Vec::with_capacity(data.len() + 8);
    v.extend(u32::try_from(data.len() + 8)?.to_be_bytes());
    v.extend(kind);
    v.extend(data);
    Ok(v)
}
fn children(mut data: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    let mut parts = vec![];
    while !data.is_empty() {
        let n = int(data, 0)? as usize;
        ensure!(n >= 8 && n <= data.len(), "Invalid MP4 child");
        parts.push((&data[4..8], &data[8..n]));
        data = &data[n..];
    }
    Ok(parts)
}
struct Atom {
    pos: u64,
    len: u64,
    header: u64,
}
fn locate(file: &mut File, kind: &[u8]) -> Result<Atom> {
    let end = file.metadata()?.len();
    let mut pos = 0;
    while pos + 8 <= end {
        file.seek(SeekFrom::Start(pos))?;
        let mut h = [0; 8];
        file.read_exact(&mut h)?;
        let (len, header) = match int(&h, 0)? {
            0 => (end - pos, 8),
            1 => {
                let mut b = [0; 8];
                file.read_exact(&mut b)?;
                (u64::from_be_bytes(b), 16)
            }
            n => (u64::from(n), 8),
        };
        ensure!(len >= header && len <= end - pos, "Invalid MP4 box length");
        if &h[4..] == kind {
            return Ok(Atom { pos, len, header });
        }
        pos += len;
    }
    anyhow::bail!("Missing MP4 box {}", String::from_utf8_lossy(kind))
}
fn movie(file: &mut File) -> Result<(Atom, Vec<u8>)> {
    let atom = locate(file, b"moov")?;
    ensure!(atom.len <= 64 * 1024 * 1024, "Oversized MP4 index");
    let mut data = vec![0; (atom.len - atom.header) as usize];
    file.read_exact(&mut data)?;
    Ok((atom, data))
}
// MP4 players use the enabled flag and alternate group to choose the initial audio track.
fn audio_header(data: &[u8], default_track: bool) -> Result<Vec<u8>> {
    let mut header = data.to_vec();
    let group = if data.first() == Some(&1) { 46 } else { 34 };
    header
        .get_mut(group..group + 2)
        .context("Short audio track header")?
        .copy_from_slice(&1u16.to_be_bytes());
    if default_track {
        header[3] |= 1;
    } else {
        header[3] &= !1;
    }
    Ok(header)
}
fn relocate(kind: &[u8], data: &[u8], id: u32, mdat: &Atom, dest: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match kind {
        b"trak" | b"mdia" | b"minf" | b"stbl" => {
            for (k, body) in children(data)? {
                out.extend(relocate(k, body, id, mdat, dest)?);
            }
        }
        b"tkhd" => {
            out = audio_header(data, false)?;
            let i = if data.first() == Some(&1) { 20 } else { 12 };
            out.get_mut(i..i + 4)
                .context("Short track header")?
                .copy_from_slice(&id.to_be_bytes());
        }
        b"hdlr" if data.get(8..12) == Some(b"soun") => {
            out.extend(data.get(..24).context("Short audio handler")?);
            out.extend(b"Microphone\0");
        }
        b"stco" | b"co64" => {
            let n = int(data, 4)? as usize;
            let stride = if kind == b"stco" { 4 } else { 8 };
            ensure!(data.len() == 8 + n * stride, "Invalid chunk table");
            out.extend(&data[..8]);
            for entry in data[8..].chunks_exact(stride) {
                let old = if stride == 4 {
                    u64::from(int(entry, 0)?)
                } else {
                    u64::from_be_bytes(entry.try_into()?)
                };
                ensure!(
                    (mdat.pos + mdat.header..mdat.pos + mdat.len).contains(&old),
                    "Audio chunk outside media data"
                );
                out.extend((dest + (old - mdat.pos)).to_be_bytes());
            }
            return boxed(b"co64", &out);
        }
        _ => out.extend(data),
    }
    boxed(kind, &out)
}
fn label_game_track(body: &[u8]) -> Result<Vec<u8>> {
    let parts = children(body)?;
    let Some((_, media)) = parts.iter().find(|p| p.0 == b"mdia") else {
        return boxed(b"trak", body);
    };
    if !children(media)?
        .iter()
        .any(|(k, b)| *k == b"hdlr" && b.get(8..12) == Some(b"soun"))
    {
        return boxed(b"trak", body);
    }
    let mut out = vec![];
    for (kind, b) in parts {
        if kind == b"mdia" {
            let mut md = vec![];
            for (k, m) in children(b)? {
                if k == b"hdlr" {
                    let mut h = m.get(..24).context("Short game handler")?.to_vec();
                    h.extend(b"Game\0");
                    md.extend(boxed(k, &h)?);
                } else {
                    md.extend(boxed(k, m)?);
                }
            }
            out.extend(boxed(kind, &md)?);
        } else if kind == b"tkhd" {
            out.extend(boxed(kind, &audio_header(b, true)?)?);
        } else {
            out.extend(boxed(kind, b)?);
        }
    }
    boxed(b"trak", &out)
}

pub(super) fn append_mic(path: &Path, mic: &Path) -> Result<()> {
    let mut main = OpenOptions::new().read(true).write(true).open(path)?;
    let mut src = File::open(mic)?;
    let (old, main_data) = movie(&mut main)?;
    let (_, mic_data) = movie(&mut src)?;
    let mdat = locate(&mut src, b"mdat")?;
    let dest = main.seek(SeekFrom::End(0))?;
    let mut new = vec![];
    let mut next = None;
    let mic_parts = children(&mic_data)?;
    let find = |kind: &[u8]| {
        mic_parts
            .iter()
            .find(|p| p.0 == kind)
            .map(|p| p.1)
            .context("Missing mic track")
    };
    for (kind, body) in children(&main_data)? {
        if kind == b"mvhd" {
            let timescale = |s: &[u8]| int(s, if s.first() == Some(&1) { 20 } else { 12 });
            ensure!(
                timescale(body)? == timescale(find(b"mvhd")?)?,
                "Movie timescale mismatch"
            );
            let mut h = body.to_vec();
            let i = h.len().checked_sub(4).context("Short movie header")?;
            let id = int(&h, i)?;
            h[i..].copy_from_slice(
                &id.checked_add(1)
                    .context("Invalid next track ID")?
                    .to_be_bytes(),
            );
            next = Some(id);
            new.extend(boxed(kind, &h)?);
        } else if kind == b"trak" {
            new.extend(label_game_track(body)?);
        } else {
            new.extend(boxed(kind, body)?);
        }
    }
    new.extend(relocate(
        b"trak",
        find(b"trak")?,
        next.context("Missing movie header")?,
        &mdat,
        dest,
    )?);
    src.seek(SeekFrom::Start(mdat.pos))?;
    ensure!(
        std::io::copy(&mut src.take(mdat.len), &mut main)? == mdat.len,
        "Incomplete mic data"
    );
    main.write_all(&boxed(b"moov", &new)?)?;
    main.seek(SeekFrom::Start(old.pos + 4))?;
    main.write_all(b"free")?;
    main.flush()?;
    Ok(())
}
