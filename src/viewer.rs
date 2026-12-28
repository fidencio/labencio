use crate::rfb::{Frame, Input};
use anyhow::{anyhow, Result};
use softbuffer::{Context, Surface};
use std::{collections::HashMap, io::BufReader, net::Shutdown, num::NonZeroU32, rc::Rc, thread};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, NamedKey as N, PhysicalKey},
    window::{Window, WindowId},
};

type Win = Rc<Window>;
enum Event {
    Update(bool, Result<(Frame, bool)>),
    Connected(Result<(BufReader<crate::tls::Stream>, Frame)>),
}
pub type Reconnect = Box<dyn Fn() -> Result<crate::tls::Stream> + Send>;
pub type OnReady = Box<dyn FnOnce() -> Result<Reconnect>>;
struct App {
    proxy: winit::event_loop::EventLoopProxy<Event>,
    after_reset: bool,
    connecting: bool,
    on_ready: Option<OnReady>,
    received: bool,
    title: String,
    window: Option<Win>,
    surface: Option<Surface<Win, Win>>,
    frame: Frame,
    input: Input<crate::tls::Stream>,
    keys: HashMap<PhysicalKey, u32>,
    buttons: u8,
    pos: Option<(u16, u16)>,
    error: Option<anyhow::Error>,
}
fn keysym(k: &Key) -> Option<u32> {
    Some(match k {
        Key::Character(s) => {
            let c = s.chars().next()? as u32;
            if c <= 255 {
                c
            } else {
                0x01000000 | c
            }
        }
        Key::Named(n) => match n {
            N::Enter => 0xff0d,
            N::Space => 32,
            N::Escape => 0xff1b,
            N::Backspace => 0xff08,
            N::Tab => 0xff09,
            N::Delete => 0xffff,
            N::Home => 0xff50,
            N::ArrowLeft => 0xff51,
            N::ArrowUp => 0xff52,
            N::ArrowRight => 0xff53,
            N::ArrowDown => 0xff54,
            N::PageUp => 0xff55,
            N::PageDown => 0xff56,
            N::End => 0xff57,
            N::Insert => 0xff63,
            N::Shift => 0xffe1,
            N::Control => 0xffe3,
            N::Alt => 0xffe9,
            N::AltGraph => 0xfe03,
            N::Super | N::Meta => 0xffeb,
            N::CapsLock => 0xffe5,
            N::F1 => 0xffbe,
            N::F2 => 0xffbf,
            N::F3 => 0xffc0,
            N::F4 => 0xffc1,
            N::F5 => 0xffc2,
            N::F6 => 0xffc3,
            N::F7 => 0xffc4,
            N::F8 => 0xffc5,
            N::F9 => 0xffc6,
            N::F10 => 0xffc7,
            N::F11 => 0xffc8,
            N::F12 => 0xffc9,
            _ => return None,
        },
        _ => return None,
    })
}
fn viewport(w: usize, h: usize, f: &Frame) -> (usize, usize, usize, usize) {
    let scale = (w as f64 / f.width as f64).min(h as f64 / f.height as f64);
    let a = ((scale * f.width as f64).round() as usize).clamp(1, w);
    let b = ((scale * f.height as f64).round() as usize).clamp(1, h);
    ((w - a) / 2, (h - b) / 2, a, b)
}
impl App {
    fn setup(&mut self, el: &ActiveEventLoop) -> Result<()> {
        if self.window.is_some() {
            return Ok(());
        }
        let width = self.frame.width.min(1280) as f64;
        let height = width * self.frame.height as f64 / self.frame.width as f64;
        let win = Rc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title(&self.title)
                    .with_inner_size(LogicalSize::new(width, height.min(800.))),
            )?,
        );
        let ctx = Context::new(win.clone()).map_err(|e| anyhow!("{e}"))?;
        self.surface = Some(Surface::new(&ctx, win.clone()).map_err(|e| anyhow!("{e}"))?);
        self.window = Some(win);
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        for (_, key) in self.keys.drain() {
            self.input.key(key, false)?
        }
        if self.buttons != 0 {
            self.buttons = 0;
            self.pointer(0)?
        }
        Ok(())
    }
    fn pointer(&mut self, extra: u8) -> Result<()> {
        if let Some((x, y)) = self.pos {
            self.input.pointer(x, y, self.buttons | extra)?
        }
        Ok(())
    }
    fn handle(&mut self, el: &ActiveEventLoop, event: WindowEvent) -> Result<()> {
        let Some(win) = self.window.as_ref() else {
            return Ok(());
        };
        let size = win.inner_size();
        let (w, h) = (size.width as usize, size.height as usize);
        match event {
            WindowEvent::CloseRequested => {
                self.release()?;
                el.exit()
            }
            _ if self.connecting
                && !matches!(
                    event,
                    WindowEvent::RedrawRequested | WindowEvent::Resized(_)
                ) =>
            {
                ()
            }
            WindowEvent::Focused(false) => self.release()?,
            WindowEvent::Resized(_) => win.request_redraw(),
            WindowEvent::RedrawRequested if w * h > 0 => {
                let f = &self.frame;
                let (x, y, a, b) = viewport(w, h, f);
                let surf = self.surface.as_mut().unwrap();
                surf.resize(
                    NonZeroU32::new(size.width).unwrap(),
                    NonZeroU32::new(size.height).unwrap(),
                )
                .map_err(|e| anyhow!("{e}"))?;
                let mut buf = surf.buffer_mut().map_err(|e| anyhow!("{e}"))?;
                if w == f.width && h == f.height {
                    buf.copy_from_slice(&f.pixels)
                } else {
                    buf.fill(0x121418);
                    for j in 0..b {
                        let start = (j + y) * w + x;
                        let src = (j * f.height / b) * f.width;
                        for i in 0..a {
                            buf[start + i] = f.pixels[src + i * f.width / a];
                        }
                    }
                }
                buf.present().map_err(|e| anyhow!("{e}"))?;
                if self.received {
                    if let Some(start) = self.on_ready.take() {
                        let reconnect = start()?;
                        self.after_reset = true;
                        self.connecting = true;
                        self.received = false;
                        self.keys.clear();
                        self.buttons = 0;
                        self.pos = None;
                        let _ = self.input.stream.shutdown(Shutdown::Both);
                        self.frame.pixels.fill(0x121418);
                        win.set_title("Labencio · Reconnecting to firmware…");
                        win.request_redraw();
                        let proxy = self.proxy.clone();
                        thread::spawn(move || {
                            for n in 1..=8 {
                                thread::sleep(std::time::Duration::from_secs(if n == 1 {
                                    4
                                } else {
                                    2
                                }));
                                let result = fresh_console(&reconnect);
                                match result {
                                    Err(e) if n < 8 => eprintln!("Waiting for KVM ({n}/8): {e:#}"),
                                    done => {
                                        let _ = proxy.send_event(Event::Connected(done));
                                        break;
                                    }
                                }
                            }
                        });
                    }
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if event.state.is_pressed() {
                    if self.keys.values().any(|&k| k == 0xffe3)
                        && self.keys.values().any(|&k| k == 0xffe1)
                    {
                        if let Key::Character(c) = event.logical_key.as_ref() {
                            if matches!(c, "c" | "C" | "s" | "S") {
                                if !event.repeat && self.received {
                                    crate::copy::start(&self.frame, c.eq_ignore_ascii_case("c"));
                                }
                                return Ok(());
                            }
                        }
                    }
                    if let Some(k) = keysym(&event.logical_key) {
                        self.keys.insert(event.physical_key, k);
                        self.input.key(k, true)?
                    }
                } else if let Some(k) = self.keys.remove(&event.physical_key) {
                    self.input.key(k, false)?
                }
            }
            WindowEvent::CursorMoved { position, .. } if w * h > 0 => {
                let (x, y, a, b) = viewport(w, h, &self.frame);
                let i = (position.x as usize).saturating_sub(x).min(a - 1);
                let j = (position.y as usize).saturating_sub(y).min(b - 1);
                self.pos = Some((
                    (i * self.frame.width / a) as u16,
                    (j * self.frame.height / b) as u16,
                ));
                self.pointer(0)?
            }
            WindowEvent::MouseInput { button, state, .. } => {
                let mask = match button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Right => 4,
                    _ => 0,
                };
                if state.is_pressed() {
                    self.buttons |= mask
                } else {
                    self.buttons &= !mask
                }
                self.pointer(0)?
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if d != 0. {
                    self.pointer(if d > 0. { 8 } else { 16 })?;
                    self.pointer(0)?
                }
            }
            _ => (),
        }
        Ok(())
    }
    fn finish(&mut self, el: &ActiveEventLoop, r: Result<()>) {
        if let Err(e) = r {
            self.error = Some(e);
            el.exit();
        }
    }
}
impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let result = self.setup(el);
        self.finish(el, result)
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let r = self.handle(el, e);
        self.finish(el, r)
    }
    fn user_event(&mut self, el: &ActiveEventLoop, e: Event) {
        let r = (|| -> Result<()> {
            let (frame, needs_full_frame) = match e {
                Event::Update(generation, _) if generation != self.after_reset => return Ok(()),
                Event::Update(_, result) => result?,
                Event::Connected(result) => {
                    let (reader, frame) = result?;
                    self.input.stream = reader.get_ref().try_clone()?;
                    read_frames(reader, frame.clone(), self.proxy.clone(), true);
                    self.connecting = false;
                    if let Some(w) = &self.window {
                        w.set_title(&self.title);
                    }
                    eprintln!("KVM video restored");
                    (frame, false)
                }
            };
            self.received = !needs_full_frame;
            self.frame = frame;
            if let Some(w) = &self.window {
                w.request_redraw()
            }
            self.frame
                .request(&mut self.input.stream, !needs_full_frame)
        })();
        self.finish(el, r)
    }
}
pub fn show(mut stream: crate::tls::Stream, host: &str, on_ready: Option<OnReady>) -> Result<()> {
    let frame = crate::rfb::start(&mut stream)?;
    eprintln!(
        "{} × {}. Close the window to disconnect.",
        frame.width, frame.height
    );
    let el = EventLoop::<Event>::with_user_event().build()?;
    let proxy = el.create_proxy();
    let mut app = App {
        proxy: proxy.clone(),
        after_reset: false,
        connecting: false,
        on_ready,
        received: false,
        title: format!(
            "Labencio  ·  {host}  ·  Ctrl+Shift+C copy text  ·  Ctrl+Shift+S copy image"
        ),
        window: None,
        surface: None,
        frame: frame.clone(),
        input: Input {
            stream: stream.try_clone()?,
        },
        keys: HashMap::new(),
        buttons: 0,
        pos: None,
        error: None,
    };
    stream.set_read_timeout(None)?;
    read_frames(BufReader::new(stream), frame, proxy, false);
    el.run_app(&mut app)?;
    let _ = app.input.stream.shutdown(Shutdown::Both);
    if app.on_ready.is_some() {
        eprintln!("Console unavailable or closed before video arrived. No reset sent.");
    }
    if let Some(err) = app.error {
        return Err(err);
    }
    Ok(())
}

fn fresh_console(connect: &Reconnect) -> Result<(BufReader<crate::tls::Stream>, Frame)> {
    let mut stream = connect()?;
    let mut frame = crate::rfb::start(&mut stream)?;
    let mut reader = BufReader::new(stream);
    for _ in 0..16 {
        if !frame.receive(&mut reader)? {
            reader.get_ref().set_read_timeout(None)?;
            return Ok((reader, frame));
        }
        frame.request(reader.get_mut(), false)?;
    }
    Err(anyhow!("No video after reconnect"))
}
fn read_frames(
    mut reader: BufReader<crate::tls::Stream>,
    mut frame: Frame,
    proxy: winit::event_loop::EventLoopProxy<Event>,
    generation: bool,
) {
    thread::spawn(move || loop {
        let event = frame
            .receive(&mut reader)
            .map(|needs_full_frame| (frame.clone(), needs_full_frame));
        let failed = event.is_err();
        if proxy.send_event(Event::Update(generation, event)).is_err() || failed {
            break;
        }
    });
}
