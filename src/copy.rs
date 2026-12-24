use crate::rfb::Frame;
use anyhow::{ensure, Context, Result};
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

static BUSY: AtomicBool = AtomicBool::new(false);
pub fn start(frame: &Frame, text: bool) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let f = frame.clone();
    std::thread::spawn(move || {
        match copy(&f, text) {
            Ok(()) => eprintln!(
                "Copied {} to the local clipboard",
                if text {
                    "recognized text"
                } else {
                    "console image"
                }
            ),
            Err(e) => eprintln!("Copy failed: {e:#}"),
        }
        BUSY.store(false, Ordering::Release);
    });
}
fn pipe(tool: &str, args: &[&str], data: &[u8], capture: bool) -> Result<Vec<u8>> {
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .with_context(|| format!("Starting {tool}"))?;
    let result = child.stdin.take().unwrap().write_all(data);
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "{tool} exited with {}", out.status);
    result?;
    Ok(out.stdout)
}
fn copy(f: &Frame, text: bool) -> Result<()> {
    let mut image = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut image, f.width as u32, f.height as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut rgb = Vec::with_capacity(f.pixels.len() * 3);
        for p in &f.pixels {
            rgb.extend_from_slice(&p.to_be_bytes()[1..]);
        }
        enc.write_header()?.write_image_data(&rgb)?;
    }
    let data = if text {
        let out = pipe(
            "tesseract",
            &["stdin", "stdout", "-l", "eng", "--psm", "6"],
            &image,
            true,
        )?;
        ensure!(
            !out.iter().all(u8::is_ascii_whitespace),
            "No text recognized"
        );
        out
    } else {
        image
    };
    #[cfg(target_os = "macos")]
    if text {
        pipe("pbcopy", &[], &data, false)?;
    } else {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(&data)?;
        let status = Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "set the clipboard to (read (POSIX file (item 1 of argv)) as «class PNGf»)",
                "-e",
                "end run",
            ])
            .arg(file.path())
            .status()?;
        ensure!(status.success(), "Could not copy image");
    }
    #[cfg(not(target_os = "macos"))]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        pipe(
            "wl-copy",
            &[
                "--type",
                if text {
                    "text/plain;charset=utf-8"
                } else {
                    "image/png"
                },
            ],
            &data,
            false,
        )?;
    } else {
        pipe(
            "xclip",
            &[
                "-selection",
                "clipboard",
                "-t",
                if text { "UTF8_STRING" } else { "image/png" },
            ],
            &data,
            false,
        )?;
    }
    Ok(())
}
