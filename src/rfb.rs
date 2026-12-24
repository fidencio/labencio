//! RFB 3.8 inside an already authenticated AMT redirection connection.
use anyhow::{bail, ensure, Result};
use std::io::{Read, Write};

#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}
impl Frame {
    pub fn new(w: usize, h: usize) -> Result<Self> {
        ensure!(
            (1..=8192).contains(&w) && (1..=8192).contains(&h) && w * h <= 16_777_216,
            "Invalid framebuffer dimensions {w}x{h}"
        );
        Ok(Self {
            width: w,
            height: h,
            pixels: vec![0; w * h],
        })
    }
    pub fn request(&self, s: &mut impl Write, incremental: bool) -> Result<()> {
        let mut req = [3, incremental as u8, 0, 0, 0, 0, 0, 0, 0, 0];
        req[6..8].copy_from_slice(&(self.width as u16).to_be_bytes());
        req[8..].copy_from_slice(&(self.height as u16).to_be_bytes());
        s.write_all(&req)?;
        Ok(())
    }
    pub fn receive(&mut self, s: &mut impl Read) -> Result<bool> {
        loop {
            match read::<1>(s)?[0] {
                0 => break,
                2 => continue,
                3 => {
                    let b = read::<7>(s)?;
                    let n = u32::from_be_bytes(b[3..].try_into()?) as usize;
                    ensure!(n <= 1048576, "Excessive server text");
                    s.read_exact(&mut vec![0; n])?;
                }
                n => bail!("Unknown RFB message {n}"),
            }
        }
        let hdr = read::<3>(s)?;
        let count = u16::from_be_bytes([hdr[1], hdr[2]]);
        ensure!(count <= 8192, "Too many rectangles");
        let mut area = 0;
        for _ in 0..count {
            let [x, y, w, h] = [u16be(s)?, u16be(s)?, u16be(s)?, u16be(s)?];
            let enc = i32::from_be_bytes(read::<4>(s)?);
            if enc == -223 {
                *self = Self::new(w, h)?;
                return Ok(true);
            }
            ensure!(
                enc == 0 && w > 0 && h > 0 && x + w <= self.width && y + h <= self.height,
                "Invalid rectangle or encoding {enc}"
            );
            area += w * h;
            ensure!(area <= self.width * self.height * 4, "Excessive update");
            let mut row = vec![0; 2 * w];
            for j in y..y + h {
                s.read_exact(&mut row)?;
                let start = j * self.width + x;
                for (dst, bytes) in self.pixels[start..start + w]
                    .iter_mut()
                    .zip(row.chunks_exact(2))
                {
                    let rgb = u16::from_le_bytes([bytes[0], bytes[1]]) as u32;
                    *dst = (((rgb >> 11) * 255 / 31) << 16)
                        | ((((rgb >> 5) & 63) * 255 / 63) << 8)
                        | ((rgb & 31) * 255 / 31);
                }
            }
        }
        // Empty updates need a fresh frame, just like desktop resizes.
        Ok(count == 0)
    }
}
fn read<const N: usize>(s: &mut impl Read) -> Result<[u8; N]> {
    let mut b = [0; N];
    s.read_exact(&mut b)?;
    Ok(b)
}
fn u16be(s: &mut impl Read) -> Result<usize> {
    Ok(u16::from_be_bytes(read(s)?) as usize)
}
pub fn start(s: &mut (impl Read + Write)) -> Result<Frame> {
    s.write_all(b"RFB 003.008\n")?;
    let mut options = vec![0; read::<1>(s)?[0] as usize];
    s.read_exact(&mut options)?;
    ensure!(
        options.contains(&1),
        "Unexpected RFB security mode after AMT authentication"
    );
    s.write_all(&[1])?;
    ensure!(read::<4>(s)? == [0; 4], "RFB authentication refused");
    s.write_all(&[1])?;
    let (w, h) = (u16be(s)?, u16be(s)?);
    read::<16>(s)?;
    let len = u32::from_be_bytes(read(s)?) as usize;
    ensure!(len <= 4096, "Oversize display name");
    s.read_exact(&mut vec![0; len])?;
    // 16-bit little-endian RGB565. Raw pixels and DesktopSize.
    s.write_all(&[
        0, 0, 0, 0, 16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0,
    ])?;
    s.write_all(&[2, 0, 0, 2, 0, 0, 0, 0, 255, 255, 255, 33])?;
    let f = Frame::new(w, h)?;
    f.request(s, false)?;
    Ok(f)
}

pub struct Input<W> {
    pub stream: W,
}
impl<W: Write> Input<W> {
    pub fn key(&mut self, key: u32, down: bool) -> Result<()> {
        let mut b = [4, down as u8, 0, 0, 0, 0, 0, 0];
        b[4..].copy_from_slice(&key.to_be_bytes());
        self.stream.write_all(&b)?;
        Ok(())
    }
    pub fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Result<()> {
        let mut b = [5, buttons, 0, 0, 0, 0];
        b[2..4].copy_from_slice(&x.to_be_bytes());
        b[4..].copy_from_slice(&y.to_be_bytes());
        self.stream.write_all(&b)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rgb() {
        let mut f = Frame::new(2, 1).unwrap();
        f.receive(
            &mut &[
                0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 0, 248, 31, 0,
            ][..],
        )
        .unwrap();
        assert_eq!(f.pixels, [0xff0000, 255]);
    }
    #[test]
    fn bounds() {
        assert!(Frame::new(0, 0).is_err());
        assert!(Frame::new(1, 1)
            .unwrap()
            .receive(&mut &[0, 0, 0, 1, 0, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0][..])
            .is_err());
    }
    #[test]
    fn keyboard_and_pointer() {
        let mut i = Input { stream: vec![] };
        i.key(0xff0d, true).unwrap();
        i.pointer(128, 300, 1).unwrap();
        assert_eq!(i.stream, [4, 1, 0, 0, 0, 0, 255, 13, 5, 1, 0, 128, 1, 44])
    }
}
